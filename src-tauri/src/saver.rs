//! Writes the project file while recording goes on.
//!
//! Every group changes the project, about once a second. The task that receives the groups only says
//! that there is something new. This thread writes the newest version, so a slow disk under the project
//! never holds up the footage.

use crate::project_commands::autosave_project;
use crate::AppState;
use std::sync::atomic::Ordering::SeqCst;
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

    /// The thread ends. Whoever closes it writes the last version.
    pub fn close(&self) {
        self.state().closed = true;
        self.changed.notify_all();
    }

    /// Wait until there is something to write. False after `close`.
    fn next(&self, failed: bool) -> bool {
        let idle = |state: &mut State| !state.wanted && !state.closed;
        let mut state = if failed {
            let waited = self
                .changed
                .wait_timeout_while(self.state(), RETRY_AFTER, idle);
            waited.unwrap_or_else(|e| e.into_inner()).0
        } else {
            let waited = self.changed.wait_while(self.state(), idle);
            waited.unwrap_or_else(|e| e.into_inner())
        };
        state.wanted = false;
        !state.closed
    }

    fn rest(&self, time: Duration) {
        let _ = self
            .changed
            .wait_timeout_while(self.state(), time, |state| !state.closed);
    }
}

pub fn run(app: &AppState) {
    while app.saver.next(app.autosave_failed.load(SeqCst)) {
        let began = Instant::now();
        autosave_project(app);
        app.saver
            .rest(AT_MOST_EVERY.saturating_sub(began.elapsed()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_commands::{create_project_impl, project_dir_for, rename_segment_impl};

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
}
