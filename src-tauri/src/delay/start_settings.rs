//! What a person chose in the settings and on the start screen. The page cannot keep it, because its
//! private window forgets everything when it closes. Only the names and values below are ever stored.
use super::playhead::trusted_document;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::Manager;

const FILE: &str = "replay-settings.json";
const VERSION: u8 = 1;
const MAX_BYTES: u64 = 4096;

/// The first value counts until a person chooses. The page has the same list.
const KNOWN: &[(&str, &[&str])] = &[
    ("startView", &["ring", "held_frame"]),
    ("startMode", &["auto", "manual", "early_play"]),
    ("liveCorner", &["hide_10s", "stay_up", "buffering_only"]),
    ("previewBeforeStart", &["off", "desk"]),
    ("adjustOnTv", &["on", "off"]),
    ("delaySeconds", &["12", "45"]),
];
/// Someone may have limited what people can do on the TV. If that cannot be read, the limit stays.
const WHEN_UNSURE: (&str, &str) = ("adjustOnTv", "off");

type Chosen = BTreeMap<&'static str, &'static str>;

#[derive(Serialize, Deserialize)]
struct Stored<T> {
    version: u8,
    settings: T,
}

fn known(name: &str, value: &str) -> Option<(&'static str, &'static str)> {
    let (name, values) = KNOWN.iter().find(|(known, _)| *known == name)?;
    Some((*name, *values.iter().find(|known| **known == value)?))
}

/// None if nobody has chosen anything yet.
fn stored(dir: &Path) -> io::Result<Option<Map<String, Value>>> {
    let path = dir.join(FILE);
    match fs::metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
        // Opening something like a pipe could wait forever.
        Ok(found) if !found.is_file() => return Err(io::ErrorKind::InvalidData.into()),
        Ok(_) => {}
    }
    let mut json = String::new();
    fs::File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_string(&mut json)?;
    // Serde also accepts positional arrays for structs.
    if json.len() as u64 > MAX_BYTES || !json.trim_start().starts_with('{') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let stored: Stored<Map<String, Value>> = serde_json::from_str(&json)?;
    if stored.version != VERSION {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(stored.settings))
}

/// The choices, and whether the file could be read.
fn read(dir: &Path) -> (Chosen, bool) {
    let (name, limit) = WHEN_UNSURE;
    match stored(dir) {
        Ok(None) => (Chosen::new(), true),
        Ok(Some(settings)) => {
            let mut chosen: Chosen = settings
                .iter()
                .filter_map(|(name, value)| known(name, value.as_str()?))
                .collect();
            if settings.contains_key(name) {
                chosen.entry(name).or_insert(limit);
            }
            (chosen, true)
        }
        Err(error) => {
            tracing::warn!("Could not read the stored settings: {error}");
            (Chosen::from([WHEN_UNSURE]), false)
        }
    }
}

fn write(dir: &Path, settings: &Chosen) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    let version = VERSION;
    serde_json::to_writer(&mut tmp, &Stored { version, settings })?;
    tmp.as_file().sync_all()?;
    tmp.persist(dir.join(FILE)).map_err(|e| e.error)?;
    // The new name has to survive a power cut as well.
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

#[derive(Default)]
struct Current {
    dir: Option<PathBuf>,
    chosen: Chosen,
    /// False while the file holds something that could not be read.
    readable: bool,
}

#[derive(Default)]
pub(crate) struct StartSettings(Mutex<Current>);

impl StartSettings {
    pub(crate) fn load(&self, dir: &Path) {
        let (chosen, readable) = read(dir);
        *self.current() = Current {
            dir: Some(dir.to_path_buf()),
            chosen,
            readable,
        };
    }

    fn current(&self) -> std::sync::MutexGuard<'_, Current> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A known choice counts until Replay closes, even if it cannot be stored. The next one that can
    /// be stored takes it along.
    fn set(&self, name: &str, value: &str) -> io::Result<()> {
        let (name, value) = known(name, value).ok_or(io::ErrorKind::InvalidInput)?;
        let mut current = self.current();
        current.chosen.insert(name, value);
        let dir = current.dir.as_ref().ok_or(io::ErrorKind::NotFound)?;
        write(dir, &current.chosen)?;
        current.readable = true;
        Ok(())
    }

    fn answer(&self, request: &Request) -> Reply {
        let ok = match request {
            Request::Read {} => self.current().readable,
            Request::Set { name, value } => self
                .set(name, value)
                .inspect_err(|e| tracing::warn!("Could not store a setting: {e}"))
                .is_ok(),
        };
        Reply {
            settings: self.current().chosen.clone(),
            ok,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Read {},
    Set { name: String, value: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reply {
    /// Only what a person chose. For everything else the page knows the usual value.
    settings: Chosen,
    /// False if the file could not be read, or if this change could not be stored.
    ok: bool,
}

#[tauri::command]
pub async fn start_settings_step(
    request: Request,
    window: tauri::WebviewWindow,
) -> Result<Reply, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if window.label() != "main" || !window.url().is_ok_and(|url| trusted_document(&url)) {
            return Err("Untrusted window");
        }
        let state = window.state::<crate::AppState>();
        let pilot = state.pilot.as_ref().ok_or("Not Replay")?;
        Ok(pilot.start_settings.answer(&request))
    })
    .await
    .map_err(|_| "The settings are not available.".to_string())?
    .map_err(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded(dir: &Path) -> StartSettings {
        let settings = StartSettings::default();
        settings.load(dir);
        settings
    }
    fn get(settings: &StartSettings, name: &str) -> Option<&'static str> {
        settings.current().chosen.get(name).copied()
    }
    fn file(dir: &Path, text: impl AsRef<[u8]>) {
        fs::write(dir.join(FILE), text).unwrap();
    }

    #[test]
    fn every_choice_is_still_set_after_a_restart() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("not-created-yet");
        assert!(loaded(&dir).current().chosen.is_empty());
        for (name, values) in KNOWN {
            for value in values.iter().rev() {
                loaded(&dir).set(name, value).unwrap();
                assert_eq!(get(&loaded(&dir), name), Some(*value), "{name}");
            }
            loaded(&dir).set(name, values[1]).unwrap();
        }
        // One file holds them all, and nothing else is left in the folder.
        let settings = loaded(&dir);
        for (name, values) in KNOWN {
            assert_eq!(get(&settings, name), Some(values[1]), "{name}");
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        assert!(fs::metadata(dir.join(FILE)).unwrap().len() < MAX_BYTES / 4);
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
            ("startView", "Ring"),
            ("startView", ""),
            ("startView", "../../x"),
            ("title", "A name"),
            ("", ""),
        ] {
            assert!(settings.set(name, value).is_err(), "{name}={value}");
        }
        assert!(settings.current().chosen.is_empty());
        assert!(!dir.path().join(FILE).exists());
    }

    #[test]
    fn a_damaged_file_never_stops_the_start_and_keeps_the_limit_on_the_tv() {
        let good = r#"{"version":1,"settings":{"startView":"held_frame","adjustOnTv":"on"}}"#;
        let check = |dir: &Path, what: &str| {
            let settings = loaded(dir);
            let reply = settings.answer(&Request::Read {});
            assert!(!reply.ok, "{what}");
            assert_eq!(reply.settings, Chosen::from([WHEN_UNSURE]), "{what}");
        };
        let dir = tempfile::tempdir().unwrap();
        file(dir.path(), good);
        assert_eq!(get(&loaded(dir.path()), "startView"), Some("held_frame"));
        assert_eq!(get(&loaded(dir.path()), "adjustOnTv"), Some("on"));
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
            check(dir.path(), text);
        }
        file(dir.path(), [0xff, 0xfe, 0]);
        check(dir.path(), "not text");
        fs::remove_file(dir.path().join(FILE)).unwrap();
        fs::create_dir(dir.path().join(FILE)).unwrap();
        check(dir.path(), "a folder");
    }

    #[test]
    fn the_limit_on_the_tv_stays_after_the_damaged_file_was_replaced() {
        let dir = tempfile::tempdir().unwrap();
        file(dir.path(), "{");
        let settings = loaded(dir.path());
        settings.set("startView", "held_frame").unwrap();
        assert!(settings.answer(&Request::Read {}).ok);
        assert_eq!(get(&loaded(dir.path()), "adjustOnTv"), Some("off"));
        // Only a person opens it again.
        settings.set("adjustOnTv", "on").unwrap();
        assert_eq!(get(&loaded(dir.path()), "adjustOnTv"), Some("on"));
    }

    #[test]
    fn unknown_entries_are_ignored_one_by_one() {
        let dir = tempfile::tempdir().unwrap();
        file(
            dir.path(),
            r#"{"version":1,"later":1,"settings":{"startView":"cinema","startMode":"manual",
            "liveCorner":3,"adjustOnTv":"maybe","clip":"A name"}}"#,
        );
        let reply = loaded(dir.path()).answer(&Request::Read {});
        assert_eq!(
            reply.settings,
            Chosen::from([("startMode", "manual"), WHEN_UNSURE])
        );
        assert!(reply.ok);
    }

    #[test]
    fn a_choice_that_cannot_be_stored_says_so_and_counts_until_the_end() {
        let root = tempfile::tempdir().unwrap();
        let blocked = root.path().join("a-file");
        fs::write(&blocked, "").unwrap(); // A file cannot hold the settings folder.
        let settings = loaded(&blocked);
        let set = |name: &str, value: &str| {
            settings.answer(&Request::Set {
                name: name.into(),
                value: value.into(),
            })
        };
        let reply = set("startView", "held_frame");
        assert!(!reply.ok);
        assert_eq!(reply.settings.get("startView"), Some(&"held_frame"));
        fs::remove_file(&blocked).unwrap();
        assert!(set("delaySeconds", "45").ok);
        assert_eq!(get(&loaded(&blocked), "startView"), Some("held_frame"));
        assert_eq!(get(&loaded(&blocked), "delaySeconds"), Some("45"));
    }

    #[test]
    fn the_request_is_strict() {
        let parse = |json| serde_json::from_str::<Request>(json);
        assert_eq!(parse(r#"{"op":"read"}"#).unwrap(), Request::Read {});
        assert!(parse(r#"{"op":"set","name":"startView","value":"ring"}"#).is_ok());
        for bad in [
            r#"{"op":"set","name":"startView"}"#,
            r#"{"op":"set","name":"startView","value":1}"#,
            r#"{"op":"set","name":"startView","value":"ring","path":"x"}"#,
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
