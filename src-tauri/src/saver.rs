//! Writes the project file while recording goes on.
//!
//! Every group changes the project, about once a second. The task that receives the groups only says
//! that there is something new. This thread writes the newest version, so a slow disk under the project
//! never holds up the footage.

use crate::project_commands::autosave_project;
use crate::AppState;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const AT_MOST_EVERY: Duration = Duration::from_secs(1);

/// A failed save is tried again after this time, also if nothing new comes.
const RETRY_AFTER: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct Saver {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    wanted: bool,
    closed: bool,
}

impl Saver {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// There is a newer project.
    pub fn ask(&self) {
        self.state().wanted = true;
        self.changed.notify_all();
    }

    /// True while a queued save has not been written yet.
    pub fn is_wanted(&self) -> bool {
        self.state().wanted
    }

    /// Forget a pending save from a previous project when opening another.
    pub fn clear(&self) {
        self.state().wanted = false;
    }

    /// The thread ends. Whoever closes it writes the last version.
    pub fn close(&self) {
        self.state().closed = true;
        self.changed.notify_all();
    }

    /// Wait until there is something to write. False after `close`.
    fn next(&self, failed: &AtomicBool) -> bool {
        let idle = |state: &mut State| !state.wanted && !state.closed;
        loop {
            let was_failed = failed.load(SeqCst);
            let mut state = if was_failed {
                let waited = self
                    .changed
                    .wait_timeout_while(self.state(), RETRY_AFTER, idle);
                waited.unwrap_or_else(|e| e.into_inner()).0
            } else {
                let waited = self.changed.wait_while(self.state(), idle);
                waited.unwrap_or_else(|e| e.into_inner())
            };
            if state.closed {
                return false;
            }
            if state.wanted || failed.load(SeqCst) {
                state.wanted = false;
                return true;
            }
        }
    }

    fn rest(&self, time: Duration) {
        let _ = self
            .changed
            .wait_timeout_while(self.state(), time, |state| !state.closed);
    }
}

pub fn run(app: &AppState) {
    while app.saver.next(&app.autosave_failed) {
        let began = Instant::now();
        autosave_project(app);
        app.saver
            .rest(AT_MOST_EVERY.saturating_sub(began.elapsed()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_commands::{
        create_project_impl, open_project_impl, open_project_with_options, project_dir_for,
        rename_segment_impl,
    };

    #[test]
    fn many_changes_become_few_saves_and_the_last_one_counts() {
        let dir = tempfile::tempdir().unwrap();
        let app = AppState::new(dir.path().to_path_buf());
        let id = create_project_impl(&app, "Saver").unwrap().id;
        crate::project_commands::create_segment_impl(&app.project).unwrap();
        app.saves.store(0, SeqCst);
        std::thread::scope(|scope| {
            scope.spawn(|| run(&app));
            for i in 0..50 {
                rename_segment_impl(&app.project, 1, &format!("Name {i}")).unwrap();
                app.saver.ask();
                std::thread::sleep(Duration::from_millis(10));
            }
            std::thread::sleep(Duration::from_millis(1_300));
            app.saver.close();
        });
        assert!((1..=3).contains(&app.saves.load(SeqCst)));
        let saved = crate::storage::load_project(&project_dir_for(&app.data_dir, id)).unwrap();
        assert_eq!(saved.segments[0].label.as_deref(), Some("Name 49"));
    }

    #[test]
    fn opening_another_project_flushes_pending_save_of_first_without_rewriting_second() {
        let dir = tempfile::tempdir().unwrap();
        let app = AppState::new(dir.path().to_path_buf());
        let id_a = create_project_impl(&app, "Project A").unwrap().id;
        let id_b = create_project_impl(&app, "Project B").unwrap().id;
        let path_b = project_dir_for(&app.data_dir, id_b)
            .join(".retakeforge")
            .join("project.json");
        let bytes_b_before = std::fs::read(&path_b).unwrap();

        // Switch back to A, mutate A in memory with only a queued/failed save (not yet on disk).
        open_project_impl(&app, id_a).unwrap();
        crate::project_commands::create_segment_impl(&app.project).unwrap();
        rename_segment_impl(&app.project, 1, "Unsaved in A").unwrap();
        app.autosave_failed.store(true, SeqCst);
        app.saver.ask();
        app.saves.store(0, SeqCst);

        // Opening B flushes A to disk first, clears autosave_failed, and leaves B untouched on disk.
        open_project_impl(&app, id_b).unwrap();
        assert!(!app.autosave_failed.load(SeqCst));
        assert!(!app.saver.is_wanted());
        assert_eq!(app.saves.load(SeqCst), 1);
        assert_eq!(std::fs::read(&path_b).unwrap(), bytes_b_before);
        let saved_a = crate::storage::load_project(&project_dir_for(&app.data_dir, id_a)).unwrap();
        assert_eq!(
            saved_a.segments[0].label.as_deref(),
            Some("Unsaved in A"),
            "project A's pending change must be saved before switching to B"
        );
    }

    #[test]
    fn opening_another_project_refuses_when_current_project_cannot_be_saved() {
        let dir = tempfile::tempdir().unwrap();
        let app = AppState::new(dir.path().to_path_buf());
        let id_a = create_project_impl(&app, "Project A").unwrap().id;
        let id_b = create_project_impl(&app, "Project B").unwrap().id;
        let path_a = project_dir_for(&app.data_dir, id_a)
            .join(".retakeforge")
            .join("project.json");
        let path_b = project_dir_for(&app.data_dir, id_b)
            .join(".retakeforge")
            .join("project.json");
        let bytes_b_before = std::fs::read(&path_b).unwrap();

        // Switch back to A, mutate A, and block saving A by turning its project.json target into a folder.
        open_project_impl(&app, id_a).unwrap();
        crate::project_commands::create_segment_impl(&app.project).unwrap();
        rename_segment_impl(&app.project, 1, "Must not be lost").unwrap();
        std::fs::remove_file(&path_a).unwrap();
        std::fs::create_dir(&path_a).unwrap();
        autosave_project(&app);
        assert!(app.autosave_failed.load(SeqCst));

        // Switching to B must refuse with a plain reason and keep A open in memory.
        let err = open_project_impl(&app, id_b).unwrap_err();
        assert!(
            err.starts_with(crate::project_commands::SAVE_BEFORE_SWITCH_PREFIX),
            "unexpected error: {err}"
        );
        assert_eq!(app.project.read().unwrap().id, id_a);
        assert_eq!(
            app.project.read().unwrap().segments[0].label.as_deref(),
            Some("Must not be lost")
        );
        assert!(app.autosave_failed.load(SeqCst));
        assert_eq!(std::fs::read(&path_b).unwrap(), bytes_b_before);

        // Creating a new project also refuses before creating an orphan folder.
        let create_err = create_project_impl(&app, "Project C").unwrap_err();
        assert!(create_err.starts_with(crate::project_commands::SAVE_BEFORE_SWITCH_PREFIX));
        assert!(!project_dir_for(&app.data_dir, id_b + 1).exists());

        // Deliberate second press ("Open anyway and lose the unsaved changes") succeeds.
        open_project_with_options(&app, id_b, true).unwrap();
        assert_eq!(app.project.read().unwrap().id, id_b);
        assert!(!app.autosave_failed.load(SeqCst));
        assert!(!app.saver.is_wanted());
        assert_eq!(std::fs::read(&path_b).unwrap(), bytes_b_before);
    }

    #[test]
    fn open_anyway_saves_first_when_disk_recovers_by_second_press() {
        let dir = tempfile::tempdir().unwrap();
        let app = AppState::new(dir.path().to_path_buf());
        let id_a = create_project_impl(&app, "Project A").unwrap().id;
        let id_b = create_project_impl(&app, "Project B").unwrap().id;
        let path_a = project_dir_for(&app.data_dir, id_a)
            .join(".retakeforge")
            .join("project.json");

        open_project_impl(&app, id_a).unwrap();
        crate::project_commands::create_segment_impl(&app.project).unwrap();
        rename_segment_impl(&app.project, 1, "Recovered on second press").unwrap();
        std::fs::remove_file(&path_a).unwrap();
        std::fs::create_dir(&path_a).unwrap();
        autosave_project(&app);
        assert!(app.autosave_failed.load(SeqCst));

        // First press refuses while the disk cannot be written.
        let err = open_project_impl(&app, id_b).unwrap_err();
        assert!(err.starts_with(crate::project_commands::SAVE_BEFORE_SWITCH_PREFIX));

        // Disk recovers before the user clicks "Open anyway and lose the unsaved changes".
        std::fs::remove_dir(&path_a).unwrap();
        open_project_with_options(&app, id_b, true).unwrap();
        assert_eq!(app.project.read().unwrap().id, id_b);

        // Reopening Project A proves the second press retried the save and kept A's change.
        let reopened_a = open_project_impl(&app, id_a).unwrap();
        assert_eq!(
            reopened_a.segments[0].label.as_deref(),
            Some("Recovered on second press")
        );
    }

    #[test]
    fn stop_during_running_save_keeps_final_change_when_opening_another_project() {
        let dir = tempfile::tempdir().unwrap();
        let app = AppState::new(dir.path().to_path_buf());
        let id_a = create_project_impl(&app, "Project A").unwrap().id;
        let id_b = create_project_impl(&app, "Project B").unwrap().id;
        open_project_impl(&app, id_a).unwrap();
        crate::project_commands::create_segment_impl(&app.project).unwrap();
        rename_segment_impl(&app.project, 1, "Before stop").unwrap();
        app.slow_save_ms.store(250, SeqCst);

        // Start a slow background save of "Before stop".
        std::thread::scope(|scope| {
            let saving = scope.spawn(|| autosave_project(&app));
            // Wait until the slow save has already read "Before stop" and is writing it.
            let deadline = Instant::now() + Duration::from_secs(2);
            while app.saves.load(SeqCst) == 0 {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
            // While that save is still in flight, final groups / stop mutate A and ask for another save.
            rename_segment_impl(&app.project, 1, "Final groups after stop").unwrap();
            app.saver.ask();
            // Old slow save finishes; it must NOT clear the newer saver request!
            saving.join().unwrap();
        });

        assert!(
            app.saver.is_wanted(),
            "old save completing must not erase a newer saver.ask() request"
        );
        app.slow_save_ms.store(0, SeqCst);
        open_project_impl(&app, id_b).unwrap();

        let saved_a = crate::storage::load_project(&project_dir_for(&app.data_dir, id_a)).unwrap();
        assert_eq!(
            saved_a.segments[0].label.as_deref(),
            Some("Final groups after stop"),
            "final change queued during slow save must be flushed before opening project B"
        );
    }
}
