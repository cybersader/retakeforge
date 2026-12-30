//! What a person chose in the settings and on the start screen. The page cannot keep it, because its
//! private window forgets everything when it closes. Only the names and values below are ever stored.
use super::playhead::{trusted_document, VerifiedBinding};
use super::save_store::{patiently, regular, replace};
use super::{MAX_PLAY_MS, MIN_PLAY_MS};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tauri::Manager;

const FILE: &str = "replay-settings.json";
/// Always the same name, so a crash leaves at most one, and the next start removes it.
const NEW_FILE: &str = "replay-settings.json.new";
const VERSION: u8 = 1;
const MAX_BYTES: u64 = 4096;

/// The first value counts until a person chooses. The page has the same list.
/// `startView`, `startMode` and `previewBeforeStart` in older files belong to a start screen that is gone.
const KNOWN: &[(&str, &[&str])] = &[
    ("liveBeforeStart", &["on", "off"]),
    ("liveCorner", &["hide_10s", "stay_up"]),
    ("adjustOnTv", &["on", "off"]),
    ("remoteButtons", &["as_now", "back_replays", "left_replays"]),
    // How late Live Delay was last. Any other length that is possible fits too, see `seconds`.
    (LAST_DELAY, &["none", "12", "45"]),
    // Nobody sets this one. It says whether Live Delay last showed the video from OBS.
    ("videoFrom", &["auto", "obs"]),
    // One yes/no flag per hint, in the order in hint.ts.
    ("learnedHints", &["0000000000000", "1111111111111"]),
    // Opaque 64-hex camera IDs with experimental deinterlacing turned on (comma-separated, at most 16).
    (
        "deinterlaceCameras",
        &[
            "",
            "0000000000000000000000000000000000000000000000000000000000000001",
        ],
    ),
];
/// Someone may have limited what people can do on the TV. If that cannot be read, the limit stays.
const LIMIT: (&str, &str) = ("adjustOnTv", "off");

const LAST_DELAY: &str = "delaySeconds";

/// Always all known names.
type Choices = BTreeMap<&'static str, String>;

#[derive(Serialize, Deserialize)]
struct File<T> {
    version: u8,
    settings: T,
}

/// Milliseconds from a text such as "7" or "7.321".
fn seconds(value: &str) -> Option<u64> {
    let (whole, part) = value.split_once('.').unwrap_or((value, "0"));
    let digits =
        |s: &str, most| (1..=most).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole, 6) || !digits(part, 3) {
        return None;
    }
    Some(whole.parse::<u64>().ok()? * 1000 + format!("{part:0<3}").parse::<u64>().ok()?)
}

fn deinterlace_cameras_ok(value: &str) -> bool {
    if value.is_empty() {
        return true;
    }
    let mut ids: Vec<&str> = Vec::new();
    for id in value.split(',') {
        if ids.len() == 16
            || id.len() != 64
            || !id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            || ids.contains(&id)
        {
            return false;
        }
        ids.push(id);
    }
    !ids.is_empty()
}

fn known(name: &str, value: &str) -> Option<(&'static str, String)> {
    let (name, values) = KNOWN.iter().find(|(known, _)| *known == name)?;
    let possible = MIN_PLAY_MS..=MAX_PLAY_MS;
    let fits = values.contains(&value)
        || (*name == "learnedHints"
            && value.len() == 13
            && value.bytes().all(|b| matches!(b, b'0' | b'1')))
        || (*name == "deinterlaceCameras" && deinterlace_cameras_ok(value))
        || (*name == LAST_DELAY && seconds(value).is_some_and(|ms| possible.contains(&ms)));
    fits.then(|| (*name, value.into()))
}

/// As `known`, but a length that is not possible any more becomes the nearest one that is.
fn stored(name: &str, value: &str) -> Option<(&'static str, String)> {
    let nearest = || {
        let ms = seconds(value).filter(|_| name == LAST_DELAY)?;
        let ms = ms.clamp(MIN_PLAY_MS, MAX_PLAY_MS);
        Some((LAST_DELAY, (ms / 1000).to_string()))
    };
    known(name, value).or_else(nearest)
}

fn usual() -> Choices {
    KNOWN
        .iter()
        .map(|(name, all)| (*name, all[0].into()))
        .collect()
}

/// None only if there is nothing at all under this name. A link, a folder or a pipe is not a file.
fn content(dir: &Path) -> io::Result<Option<Map<String, Value>>> {
    let absent = |e: &io::Error| e.kind() == io::ErrorKind::NotFound;
    let file = match regular(&dir.join(FILE)) {
        // Something else in the place of the folder is not the same as no folder.
        Err(e)
            if absent(&e)
                && (dir.is_dir() || dir.symlink_metadata().is_err_and(|e| absent(&e))) =>
        {
            return Ok(None)
        }
        file => file?,
    };
    let mut json = String::new();
    file.take(MAX_BYTES + 1).read_to_string(&mut json)?;
    // Serde also accepts positional arrays for structs.
    if json.len() as u64 > MAX_BYTES || !json.trim_start().starts_with('{') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let file: File<Map<String, Value>> = serde_json::from_str(&json)?;
    if file.version != VERSION {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(file.settings))
}

/// The choices for the next start, and whether they could be read.
fn read(dir: &Path) -> (Choices, bool) {
    let mut choices = usual();
    let settings = match content(dir) {
        Ok(None) => return (choices, true),
        Ok(Some(settings)) => Some(settings),
        Err(error) => {
            tracing::warn!(name: "rf.settings_read", code=?error.kind());
            None
        }
    };
    choices.insert(LIMIT.0, LIMIT.1.into());
    let readable = settings.is_some();
    let settings = settings.unwrap_or_default();
    choices.extend(
        settings
            .iter()
            .filter_map(|(name, value)| stored(name, value.as_str()?)),
    );
    (choices, readable)
}

fn write(dir: &Path, settings: &Choices) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let _ = fs::remove_file(dir.join(NEW_FILE));
    let mut new = tempfile::Builder::new()
        .prefix(NEW_FILE)
        .rand_bytes(0)
        .tempfile_in(dir)?;
    let version = VERSION;
    serde_json::to_writer(&mut new, &File { version, settings })?;
    new.as_file().sync_all()?;
    replace(new, &dir.join(FILE))?;
    // The new name has to survive a power cut as well.
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

struct Current {
    dir: Option<PathBuf>,
    revision: u64,
    /// What counts until Replay closes.
    chosen: Choices,
    /// What the next start would use.
    stored: Choices,
    readable: bool,
}

pub(crate) struct StartSettings {
    current: Mutex<Current>,
    under_way: Arc<AtomicUsize>,
}

impl Default for StartSettings {
    fn default() -> Self {
        Self {
            current: Mutex::new(Current {
                dir: None,
                revision: 0,
                chosen: usual(),
                stored: usual(),
                readable: true,
            }),
            under_way: Arc::default(),
        }
    }
}

/// A request that has arrived and is not finished yet.
struct UnderWay(Arc<AtomicUsize>);
impl Drop for UnderWay {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}

impl StartSettings {
    pub(crate) fn load(&self, dir: &Path) {
        let _ = fs::remove_file(dir.join(NEW_FILE));
        let (choices, readable) = read(dir);
        *self.current() = Current {
            dir: Some(dir.to_path_buf()),
            revision: 0,
            chosen: choices.clone(),
            stored: choices,
            readable,
        };
    }

    fn current(&self) -> MutexGuard<'_, Current> {
        self.current.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn begin(&self) -> UnderWay {
        self.under_way.fetch_add(1, SeqCst);
        UnderWay(self.under_way.clone())
    }

    /// The window is gone. A change that was made right before still gets its moment.
    pub(crate) fn finish(&self) {
        let end = Instant::now() + Duration::from_secs(2);
        while self.under_way.load(SeqCst) > 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// `private` is asked only before the limit on the TV is lifted.
    fn answer(&self, request: &Request, private: impl FnOnce() -> bool) -> Reply {
        let mut now = self.current();
        if let Request::Set { name, value } = request {
            now.revision += 1;
            match known(name, value) {
                Some((name, value)) if name != LIMIT.0 || value == LIMIT.1 || private() => {
                    now.chosen.insert(name, value);
                    let stored = now.dir.as_deref().ok_or(io::ErrorKind::NotFound.into());
                    match stored.and_then(|dir| patiently(|| write(dir, &now.chosen))) {
                        Ok(()) => {
                            now.stored = now.chosen.clone();
                            now.readable = true;
                        }
                        Err(error) => tracing::warn!(name: "rf.settings_write", code=?error.kind()),
                    }
                }
                _ => tracing::warn!(name: "rf.settings_refused", code="denied"),
            }
        }
        Reply {
            revision: now.revision,
            chosen: now.chosen.clone(),
            stored: now.stored.clone(),
            readable: now.readable,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Read {},
    Set { name: String, value: String },
}

/// A choice is saved exactly if it is the same in `chosen` and in `stored`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reply {
    /// Grows with every change, so the page can tell an old answer from a new one.
    revision: u64,
    chosen: Choices,
    stored: Choices,
    readable: bool,
}

#[tauri::command]
pub async fn start_settings_step(
    request: Request,
    window: tauri::WebviewWindow,
) -> Result<Reply, String> {
    // Ask now. The window can be gone by the time the file is written.
    if window.label() != "main" || !window.url().is_ok_and(|url| trusted_document(&url)) {
        return Err("Untrusted window".into());
    }
    let state = window.state::<crate::AppState>();
    let under_way = state
        .pilot
        .as_ref()
        .ok_or("Not Replay")?
        .start_settings
        .begin();
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _under_way = under_way;
        let state = app.state::<crate::AppState>();
        let pilot = state.pilot.as_ref().ok_or("Not Replay")?;
        Ok(pilot.start_settings.answer(&request, || {
            VerifiedBinding::verify_review(&window).is_some_and(|b| b.private_review_allowed())
        }))
    })
    .await
    .map_err(|_| "The settings are not available.".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    const YES: fn() -> bool = || true;
    fn loaded(dir: &Path) -> StartSettings {
        let settings = StartSettings::default();
        settings.load(dir);
        settings
    }
    fn ask(settings: &StartSettings) -> Reply {
        settings.answer(&Request::Read {}, || panic!("reading asks nothing"))
    }
    fn set(settings: &StartSettings, name: &str, value: &str) -> Reply {
        let (name, value) = (name.into(), value.into());
        settings.answer(&Request::Set { name, value }, YES)
    }
    fn file(dir: &Path, text: impl AsRef<[u8]>) {
        fs::write(dir.join(FILE), text).unwrap();
    }
    fn unsure() -> Choices {
        let mut choices = usual();
        choices.insert(LIMIT.0, LIMIT.1.into());
        choices
    }
    fn is_unreadable(dir: &Path, what: &str) {
        let reply = ask(&loaded(dir));
        assert!(!reply.readable, "{what}");
        assert_eq!(
            (&reply.chosen, &reply.stored),
            (&unsure(), &unsure()),
            "{what}"
        );
    }

    #[test]
    fn every_choice_is_still_set_after_a_restart() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("not-created-yet");
        let first = ask(&loaded(&dir));
        assert_eq!(
            (&first.chosen, &first.stored, first.readable),
            (&usual(), &usual(), true)
        );
        assert!(!dir.exists(), "reading creates nothing");
        for (name, values) in KNOWN {
            assert_eq!(ask(&loaded(&dir)).chosen[name], values[0], "{name}");
            for value in values.iter().rev() {
                let reply = set(&loaded(&dir), name, value);
                assert_eq!(
                    (&*reply.chosen[name], &*reply.stored[name]),
                    (*value, *value)
                );
                assert_eq!(ask(&loaded(&dir)).chosen[name], *value, "{name}");
            }
            set(&loaded(&dir), name, values[1]);
        }
        // One file holds them all, and nothing else is left in the folder.
        let last = ask(&loaded(&dir));
        assert!(KNOWN.iter().all(|(name, all)| last.chosen[name] == all[1]));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        assert!(fs::metadata(dir.join(FILE)).unwrap().len() < MAX_BYTES / 4);
    }

    #[test]
    fn learning_and_resetting_hints_preserves_older_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        file(
            path,
            r#"{"version":1,"settings":{"adjustOnTv":"off","delaySeconds":"7"}}"#,
        );
        assert_eq!(ask(&loaded(path)).chosen["learnedHints"], "0000000000000");
        for flags in ["1010010000000", "0000000000000"] {
            set(&loaded(path), "learnedHints", flags);
            let saved = content(path).unwrap().unwrap();
            assert_eq!(saved["adjustOnTv"], "off");
            assert_eq!(saved["delaySeconds"], "7");
            assert_eq!(ask(&loaded(path)).chosen["learnedHints"], flags);
        }
    }

    #[test]
    fn the_page_and_this_file_know_the_same_settings() {
        let shared: BTreeMap<String, Vec<String>> = serde_json::from_str(include_str!(
            "../../../scripts/fixtures/replay-settings.json"
        ))
        .unwrap();
        let here = KNOWN.iter().map(|(name, values)| {
            let values = values.iter().map(|v| v.to_string()).collect();
            (name.to_string(), values)
        });
        assert_eq!(shared, here.collect::<BTreeMap<_, Vec<_>>>());
    }

    #[test]
    fn the_page_cannot_store_anything_else() {
        let dir = tempfile::tempdir().unwrap();
        let settings = loaded(dir.path());
        for (name, value) in [
            ("liveCorner", "Stay_up"),
            ("liveCorner", ""),
            ("liveCorner", "../../x"),
            ("startView", "held_frame"),
            ("delaySeconds", "3.999"),
            ("delaySeconds", "45.001"),
            ("delaySeconds", "7."),
            ("delaySeconds", ".5"),
            ("delaySeconds", "7.1234"),
            ("delaySeconds", "+7"),
            ("delaySeconds", "7e0"),
            ("learnedHints", "000000000000"),
            ("learnedHints", "00000000000001"),
            ("learnedHints", "000000000000x"),
            ("deinterlaceCameras", "short"),
            ("deinterlaceCameras", "../../x"),
            (
                "deinterlaceCameras",
                "000000000000000000000000000000000000000000000000000000000000000A",
            ),
            (
                "deinterlaceCameras",
                "0000000000000000000000000000000000000000000000000000000000000001,",
            ),
            (
                "deinterlaceCameras",
                "0000000000000000000000000000000000000000000000000000000000000001,0000000000000000000000000000000000000000000000000000000000000001",
            ),
            ("title", "A name"),
            ("", ""),
        ] {
            assert_eq!(
                set(&settings, name, value).chosen,
                usual(),
                "{name}={value}"
            );
        }
        assert!(!dir.path().join(FILE).exists());
    }

    #[test]
    fn a_damaged_file_never_stops_the_start_and_keeps_the_limit_on_the_tv() {
        let good = r#"{"version":1,"settings":{"liveCorner":"stay_up","adjustOnTv":"on"}}"#;
        let dir = tempfile::tempdir().unwrap();
        file(dir.path(), good);
        let reply = ask(&loaded(dir.path()));
        assert_eq!(
            (&*reply.chosen["liveCorner"], &*reply.chosen["adjustOnTv"]),
            ("stay_up", "on")
        );
        for text in [
            "",
            "{}",
            "null",
            r#"[1,{"adjustOnTv":"on"}]"#,
            r#"{"version":1}"#,
            r#"{"version":1,"settings":[]}"#,
            r#"{"version":2,"settings":{"adjustOnTv":"on"}}"#,
            &good[..good.len() - 1],
            &format!("{good}{}", " ".repeat(5000)),
        ] {
            file(dir.path(), text);
            is_unreadable(dir.path(), text);
        }
        file(dir.path(), [0xff, 0xfe, 0]);
        is_unreadable(dir.path(), "not text");
        fs::remove_file(dir.path().join(FILE)).unwrap();
        fs::create_dir(dir.path().join(FILE)).unwrap();
        is_unreadable(dir.path(), "a folder");
    }

    #[cfg(unix)]
    #[test]
    fn only_nothing_at_all_is_a_first_start() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("data");
        fs::create_dir(&dir).unwrap();
        symlink(root.path().join("gone"), dir.join(FILE)).unwrap();
        is_unreadable(&dir, "a link to nothing");
        // The next choice replaces the link and leaves alone what it pointed to.
        assert!(set(&loaded(&dir), "delaySeconds", "45").readable);
        assert!(!root.path().join("gone").exists());
        assert_eq!(ask(&loaded(&dir)).chosen["adjustOnTv"], "off");
        fs::rename(dir.join(FILE), root.path().join("elsewhere")).unwrap();
        symlink(root.path().join("elsewhere"), dir.join(FILE)).unwrap();
        is_unreadable(&dir, "a link to a file");
        let away = root.path().join("away");
        symlink(root.path().join("gone"), &away).unwrap();
        is_unreadable(&away, "a folder behind a broken link");
        assert_eq!(ask(&loaded(&root.path().join("never"))).chosen, usual());
    }

    #[test]
    fn the_limit_on_the_tv_stays_after_the_damaged_file_was_replaced() {
        let dir = tempfile::tempdir().unwrap();
        file(dir.path(), "{");
        let settings = loaded(dir.path());
        assert!(set(&settings, "liveCorner", "stay_up").readable);
        assert_eq!(ask(&loaded(dir.path())).chosen["adjustOnTv"], "off");
        // Only a person lifts it again.
        set(&settings, "adjustOnTv", "on");
        assert_eq!(ask(&loaded(dir.path())).chosen["adjustOnTv"], "on");
    }

    #[test]
    fn a_screen_that_others_see_can_set_the_limit_but_not_lift_it() {
        let dir = tempfile::tempdir().unwrap();
        let settings = loaded(dir.path());
        let from_tv = |name: &str, value: &str| {
            let (name, value) = (name.into(), value.into());
            settings.answer(&Request::Set { name, value }, || false)
        };
        assert_eq!(from_tv("adjustOnTv", "off").stored["adjustOnTv"], "off");
        let refused = from_tv("adjustOnTv", "on");
        assert_eq!(
            (
                &*refused.chosen["adjustOnTv"],
                &*refused.stored["adjustOnTv"]
            ),
            ("off", "off")
        );
        assert_eq!(ask(&loaded(dir.path())).chosen["adjustOnTv"], "off");
        assert_eq!(from_tv("delaySeconds", "45").stored["delaySeconds"], "45");
    }

    #[test]
    fn a_file_of_the_old_start_screen_keeps_what_still_has_a_meaning() {
        let dir = tempfile::tempdir().unwrap();
        file(
            dir.path(),
            r#"{"version":1,"settings":{"adjustOnTv":"on","delaySeconds":"45","liveCorner":"stay_up",
            "previewBeforeStart":"desk","startMode":"manual","startView":"held_frame"}}"#,
        );
        let reply = ask(&loaded(dir.path()));
        let mut expected = usual();
        for (name, value) in [("delaySeconds", "45"), ("liveCorner", "stay_up")] {
            expected.insert(name, value.into());
        }
        assert_eq!((reply.chosen, reply.readable), (expected, true));
        // "Until the delayed video starts" is now the same as the few seconds that the switch names.
        file(
            dir.path(),
            r#"{"version":1,"settings":{"adjustOnTv":"on","liveCorner":"buffering_only"}}"#,
        );
        let reply = ask(&loaded(dir.path()));
        assert_eq!((reply.chosen, reply.readable), (usual(), true));
    }

    #[test]
    fn any_length_that_is_possible_is_kept_and_others_become_the_nearest_one() {
        let dir = tempfile::tempdir().unwrap();
        for value in ["4", "7.321", "12", "44.999", "45"] {
            set(&loaded(dir.path()), LAST_DELAY, value);
            assert_eq!(ask(&loaded(dir.path())).chosen[LAST_DELAY], value);
        }
        for (old, now) in [
            ("3", "4"),
            ("0", "4"),
            ("60", "45"),
            ("45.5", "45"),
            ("soon", "none"),
        ] {
            file(
                dir.path(),
                format!(r#"{{"version":1,"settings":{{"delaySeconds":"{old}"}}}}"#),
            );
            assert_eq!(ask(&loaded(dir.path())).chosen[LAST_DELAY], now, "{old}");
        }
    }

    #[test]
    fn unknown_entries_are_ignored_one_by_one() {
        let dir = tempfile::tempdir().unwrap();
        file(
            dir.path(),
            r#"{"version":1,"later":1,"settings":{"liveBeforeStart":"maybe","delaySeconds":"9",
            "liveCorner":3,"adjustOnTv":"maybe","clip":"A name"}}"#,
        );
        let reply = ask(&loaded(dir.path()));
        let mut expected = unsure();
        expected.insert(LAST_DELAY, "9".into());
        assert_eq!((reply.chosen, reply.readable), (expected, true));
    }

    #[test]
    fn a_choice_that_cannot_be_stored_counts_until_the_end_and_is_not_called_stored() {
        let root = tempfile::tempdir().unwrap();
        let blocked = root.path().join("a-file");
        fs::write(&blocked, "").unwrap(); // A file cannot hold the settings folder.
        let settings = loaded(&blocked);
        let reply = set(&settings, "liveCorner", "stay_up");
        assert_eq!(
            (&*reply.chosen["liveCorner"], &*reply.stored["liveCorner"]),
            ("stay_up", "hide_10s")
        );
        assert!(!reply.readable);
        fs::remove_file(&blocked).unwrap();
        let later = set(&settings, "delaySeconds", "45");
        assert_eq!(later.chosen, later.stored);
        assert!(later.revision > reply.revision);
        let next = ask(&loaded(&blocked)).chosen;
        assert_eq!(
            (&*next["liveCorner"], &*next["delaySeconds"]),
            ("stay_up", "45")
        );
    }

    #[test]
    fn what_a_crash_left_behind_goes_away() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(NEW_FILE), "{").unwrap();
        let settings = loaded(dir.path());
        assert!(!dir.path().join(NEW_FILE).exists());
        fs::write(dir.path().join(NEW_FILE), "{").unwrap();
        set(&settings, "delaySeconds", "45");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn closing_waits_for_a_change_that_has_arrived() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Arc::new(loaded(dir.path()));
        let (under_way, writer) = (settings.begin(), settings.clone());
        let write = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            set(&writer, "delaySeconds", "45");
            drop(under_way);
        });
        settings.finish();
        assert_eq!(ask(&loaded(dir.path())).chosen["delaySeconds"], "45");
        write.join().unwrap();
        // It never waits forever, and not at all without a change.
        let (stuck, began) = (settings.begin(), Instant::now());
        settings.finish();
        assert!(began.elapsed() < Duration::from_secs(4));
        drop(stuck);
        let began = Instant::now();
        settings.finish();
        assert!(began.elapsed() < Duration::from_secs(1));
    }

    /// As a virus scanner does right after a file was written.
    #[cfg(windows)]
    #[test]
    fn a_file_that_another_program_holds_for_a_moment_is_still_read_and_replaced() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        set(&loaded(dir.path()), "liveCorner", "stay_up");
        let hold = || {
            let held = fs::File::options()
                .read(true)
                .share_mode(0)
                .open(dir.path().join(FILE))
                .unwrap();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(150));
                drop(held);
            })
        };
        let scanner = hold();
        let settings = loaded(dir.path());
        assert_eq!(ask(&settings).chosen["liveCorner"], "stay_up");
        scanner.join().unwrap();
        let scanner = hold();
        assert_eq!(
            set(&settings, "delaySeconds", "45").stored["delaySeconds"],
            "45"
        );
        scanner.join().unwrap();
    }

    #[test]
    fn the_request_is_strict() {
        let parse = |json| serde_json::from_str::<Request>(json);
        assert_eq!(parse(r#"{"op":"read"}"#).unwrap(), Request::Read {});
        assert!(parse(r#"{"op":"set","name":"liveCorner","value":"stay_up"}"#).is_ok());
        for bad in [
            r#"{"op":"set","name":"liveCorner"}"#,
            r#"{"op":"set","name":"liveCorner","value":1}"#,
            r#"{"op":"set","name":"liveCorner","value":"stay_up","path":"x"}"#,
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
