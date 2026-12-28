//! The setting "Show saved clips when a TV is the only screen". Off until a person turns it on.
use super::playhead::VerifiedBinding;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Mutex, OnceLock};
use tauri::Manager;

const FILE: &str = "replay-tv-clips.json";
const VERSION: u8 = 1;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    version: u8,
    show_when_tv_is_only_screen: bool,
}

/// Anything but a complete, readable "on" means off.
fn read(dir: &Path) -> bool {
    const MAX_BYTES: u64 = 4096;
    let Ok(file) = fs::File::open(dir.join(FILE)).inspect_err(|e| {
        if e.kind() != io::ErrorKind::NotFound {
            tracing::warn!(name: "rf.tv_read", code=?e.kind());
        }
    }) else {
        return false;
    };
    let mut json = String::new();
    if file.take(MAX_BYTES + 1).read_to_string(&mut json).is_err()
        || json.len() as u64 > MAX_BYTES
        || !json.trim_start().starts_with('{')
    {
        tracing::warn!(name: "rf.tv_read", code="invalid_content");
        return false;
    }
    serde_json::from_str::<Stored>(&json)
        .inspect_err(|_| tracing::warn!(name: "rf.tv_read", code="invalid_json"))
        .is_ok_and(|s| s.version == VERSION && s.show_when_tv_is_only_screen)
}

fn write(dir: &Path, allowed: bool) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(
        &mut tmp,
        &Stored {
            version: VERSION,
            show_when_tv_is_only_screen: allowed,
        },
    )?;
    tmp.as_file().sync_all()?;
    tmp.persist(dir.join(FILE)).map_err(|e| e.error)?;
    Ok(())
}

#[derive(Default)]
pub(crate) struct TvClips {
    allowed: AtomicBool,
    dir: OnceLock<PathBuf>,
    changing: Mutex<()>,
}

impl TvClips {
    pub(crate) fn load(&self, dir: &Path) {
        if self.dir.set(dir.to_path_buf()).is_ok() {
            self.allowed.store(read(dir), SeqCst);
        }
    }

    pub(crate) fn allowed(&self) -> bool {
        self.allowed.load(SeqCst)
    }

    /// Off counts at once, even if it cannot be stored. On counts only after it has been stored.
    /// Every read of a clip asks `allowed` again, so nothing has to be told about a change.
    pub(super) fn set(&self, allowed: bool) -> io::Result<()> {
        let _one = self.changing.lock().unwrap_or_else(|e| e.into_inner());
        if !allowed {
            self.allowed.store(false, SeqCst);
        }
        let dir = self.dir.get().ok_or(io::ErrorKind::NotFound)?;
        if let Err(error) = write(dir, allowed) {
            // A missing file means off as well.
            if allowed || fs::remove_file(dir.join(FILE)).is_err() {
                return Err(error);
            }
        }
        self.allowed.store(allowed, SeqCst);
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Read {},
    Set { allowed: bool },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reply {
    allowed: bool,
    /// False if the change could not be stored, or if this screen may not change it.
    saved: bool,
}

fn answer(setting: &TvClips, request: &Request, screen: &VerifiedBinding) -> Reply {
    let saved = match *request {
        Request::Read {} => true,
        // Nobody may open the clips from a screen that something else mirrors.
        Request::Set { allowed: true } if !screen.private_review_allowed() => false,
        Request::Set { allowed } => setting
            .set(allowed)
            .inspect_err(|e| tracing::warn!(name: "rf.tv_write", code=?e.kind()))
            .is_ok(),
    };
    Reply {
        allowed: setting.allowed(),
        saved,
    }
}

#[tauri::command]
pub async fn tv_clips_step(
    request: Request,
    window: tauri::WebviewWindow,
) -> Result<Reply, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = window.state::<crate::AppState>();
        let pilot = state.pilot.as_ref().ok_or("Not Replay")?;
        let binding = VerifiedBinding::verify_review(&window).ok_or("Untrusted window")?;
        Ok(answer(&pilot.tv_clips, &request, &binding))
    })
    .await
    .map_err(|_| "The setting could not be read.".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded(dir: &Path) -> TvClips {
        let setting = TvClips::default();
        setting.load(dir);
        setting
    }

    #[test]
    fn it_is_off_until_someone_turns_it_on_and_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("not-created-yet");
        let setting = loaded(&data);
        assert!(!setting.allowed());
        setting.set(true).unwrap();
        assert!(setting.allowed() && loaded(&data).allowed());
        setting.set(false).unwrap();
        assert!(!setting.allowed() && !loaded(&data).allowed());
    }

    #[test]
    fn an_older_or_damaged_file_means_off() {
        let dir = tempfile::tempdir().unwrap();
        let on = r#"{"version":1,"show_when_tv_is_only_screen":true}"#;
        fs::write(dir.path().join(FILE), on).unwrap();
        assert!(read(dir.path()));
        for text in [
            "",
            "{}",
            "[1,true]",
            "true",
            r#"{"version":1}"#,
            r#"{"version":0,"show_when_tv_is_only_screen":true}"#,
            r#"{"version":2,"show_when_tv_is_only_screen":true}"#,
            r#"{"version":1,"show_when_tv_is_only_screen":"true"}"#,
            &on[..on.len() - 1],
            &format!("{on}{}", " ".repeat(5000)),
        ] {
            fs::write(dir.path().join(FILE), text).unwrap();
            assert!(!read(dir.path()), "{text}");
        }
        fs::write(dir.path().join(FILE), [0xff, 0xfe, 0]).unwrap();
        assert!(!read(dir.path()));
        fs::remove_file(dir.path().join(FILE)).unwrap();
        fs::create_dir(dir.path().join(FILE)).unwrap();
        assert!(!read(dir.path()));
        // The other settings of an older version do not matter here.
        let old = tempfile::tempdir().unwrap();
        fs::write(old.path().join("settings.json"), "{}").unwrap();
        assert!(!loaded(old.path()).allowed());
    }

    #[test]
    fn a_failed_write_never_opens_the_clips() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a-file");
        fs::write(&file, "").unwrap();
        let setting = loaded(&file); // A file cannot hold the settings folder.
        assert!(setting.set(true).is_err());
        assert!(!setting.allowed());
        setting.allowed.store(true, SeqCst);
        assert!(setting.set(false).is_err());
        assert!(!setting.allowed());
        assert!(TvClips::default().set(true).is_err());
    }

    #[test]
    fn a_mirrored_screen_can_turn_it_off_but_not_on() {
        let dir = tempfile::tempdir().unwrap();
        let setting = loaded(dir.path());
        let tv = VerifiedBinding::lone_tv();
        let mirrored = VerifiedBinding::stage();
        let reply = |allowed, saved| Reply { allowed, saved };
        let on = Request::Set { allowed: true };
        assert_eq!(answer(&setting, &on, &mirrored), reply(false, false));
        assert_eq!(answer(&setting, &on, &tv), reply(true, true));
        assert_eq!(
            answer(
                &setting,
                &Request::Read {},
                &VerifiedBinding::desk_private()
            ),
            reply(true, true)
        );
        let off = Request::Set { allowed: false };
        assert_eq!(answer(&setting, &off, &mirrored), reply(false, true));
    }

    #[test]
    fn the_request_is_strict() {
        let parse = |json| serde_json::from_str::<Request>(json);
        assert_eq!(parse(r#"{"op":"read"}"#).unwrap(), Request::Read {});
        assert_eq!(
            parse(r#"{"op":"set","allowed":true}"#).unwrap(),
            Request::Set { allowed: true }
        );
        for bad in [
            r#"{"op":"set"}"#,
            r#"{"op":"set","allowed":"true"}"#,
            r#"{"op":"set","allowed":true,"path":"x"}"#,
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
