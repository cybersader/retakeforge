use super::{physical_remote_wire::*, playhead::VerifiedBinding};
use crate::global_shortcuts::{self, GlobalBinding, ShortcutDispatch};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use tokio::sync::Mutex;

// One pilot per process. Serialize replacement and shutdown, including a pending
// portal approval, without holding any capture or playback state.
static APPLY: Mutex<()> = Mutex::const_new(());
static CLOSED: AtomicBool = AtomicBool::new(false);
static SEQUENCE: AtomicU64 = AtomicU64::new(0);
static START: OnceLock<Instant> = OnceLock::new();

const PREFERENCE_FILE: &str = "replay-physical-remote.json";
const PREFERENCE_VERSION: u8 = 1;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredPreference {
    version: u8,
    global_remote_enabled: bool,
}

fn read_preference(dir: &Path) -> bool {
    const MAX_BYTES: u64 = 4096;
    let Ok(file) = fs::File::open(dir.join(PREFERENCE_FILE)).inspect_err(|e| {
        if e.kind() != io::ErrorKind::NotFound {
            tracing::warn!(name: "rf.shortcut_read", code=?e.kind());
        }
    }) else {
        return false;
    };
    let mut json = String::new();
    // Serde also accepts positional arrays for structs. Only a versioned object opts in.
    if file.take(MAX_BYTES + 1).read_to_string(&mut json).is_err()
        || json.len() as u64 > MAX_BYTES
        || !json.trim_start().starts_with('{')
    {
        tracing::warn!(name: "rf.shortcut_read", code="invalid_content");
        return false;
    }
    serde_json::from_str::<StoredPreference>(&json)
        .inspect_err(|_| tracing::warn!(name: "rf.shortcut_read", code="invalid_json"))
        .is_ok_and(|p| p.version == PREFERENCE_VERSION && p.global_remote_enabled)
}

fn save_preference(dir: &Path, request: &PhysicalRemoteGlobalRequest) -> io::Result<()> {
    if !request.persist.unwrap_or(true) {
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(
        &mut tmp,
        &StoredPreference {
            version: PREFERENCE_VERSION,
            global_remote_enabled: request.enabled,
        },
    )?;
    tmp.as_file().sync_all()?;
    tmp.persist(dir.join(PREFERENCE_FILE))
        .map_err(|e| e.error)?;
    Ok(())
}

fn build_action_map(
    bindings: Vec<PhysicalRemoteGlobalBinding>,
) -> Result<(Vec<GlobalBinding>, HashMap<String, PhysicalRemoteAction>), String> {
    let mut actions = HashMap::new();
    let mut keys = Vec::new();
    for binding in bindings {
        if !is_allowed_global_remote_accelerator(&binding.accelerator) {
            return Err("Use a dedicated media key or F13 to F24".into());
        }
        let id = format!("replay.{}", binding.accelerator);
        if actions.insert(id.clone(), binding.action).is_some() {
            return Err("Each remote key can control only one action".into());
        }
        keys.push(GlobalBinding {
            id,
            accelerator: binding.accelerator,
            label: binding.label,
        });
    }
    Ok((keys, actions))
}

fn resolve_action(
    actions: &HashMap<String, PhysicalRemoteAction>,
    id: &str,
) -> Option<PhysicalRemoteAction> {
    actions.get(id).copied()
}

fn prepare(
    bindings: Vec<PhysicalRemoteGlobalBinding>,
) -> Result<(Vec<GlobalBinding>, ShortcutDispatch), String> {
    let (keys, actions) = build_action_map(bindings)?;
    let dispatch = ShortcutDispatch::Replay(Arc::new(move |app, id| {
        if CLOSED.load(Ordering::Acquire) {
            return;
        }
        let Some(action) = resolve_action(&actions, id) else {
            return;
        };
        let event = PhysicalRemoteEvent {
            seq: SEQUENCE.fetch_add(1, Ordering::Relaxed) + 1,
            source: PhysicalRemoteSource::GlobalShortcut,
            action,
            repeat: false,
            monotonic_ms: START.get_or_init(Instant::now).elapsed().as_millis() as u64,
        };
        if let Err(error) = app.emit_to("main", "delay:physical_remote", event) {
            tracing::warn!("Could not deliver Room TV shortcut: {error}");
        }
    }));
    Ok((keys, dispatch))
}

async fn apply(
    app: &AppHandle,
    bindings: Vec<PhysicalRemoteGlobalBinding>,
    preference: Option<&PhysicalRemoteGlobalRequest>,
) -> Result<PhysicalRemoteGlobalReply, String> {
    let (keys, dispatch) = prepare(bindings)?;
    // Save validated intent independently of desktop approval or individual key grants.
    if let Some(request) = preference {
        let saved = app
            .path()
            .app_config_dir()
            .map_err(io::Error::other)
            .and_then(|dir| save_preference(&dir, request));
        if let Err(error) = saved {
            tracing::warn!(name: "rf.shortcut_write", code=?error.kind());
        }
    }
    let results = global_shortcuts::apply_shortcuts(app, keys, dispatch).await?;
    Ok(PhysicalRemoteGlobalReply {
        enabled: results.iter().any(|r| r.ok),
        backend: results.first().map_or("none", |r| r.backend).into(),
        configurable: results.iter().any(|r| r.configurable),
        results,
    })
}

#[tauri::command]
pub async fn physical_remote_get_global_preference(
    window: WebviewWindow,
    app: AppHandle,
) -> Result<PhysicalRemoteGlobalPreference, String> {
    let _guard = APPLY.lock().await;
    if CLOSED.load(Ordering::Acquire) || VerifiedBinding::verify(&window).is_none() {
        return Err("Untrusted pilot window".into());
    }
    Ok(PhysicalRemoteGlobalPreference {
        enabled: app
            .path()
            .app_config_dir()
            .is_ok_and(|dir| read_preference(&dir)),
    })
}

#[tauri::command]
pub async fn physical_remote_set_global_bindings(
    mut request: PhysicalRemoteGlobalRequest,
    window: WebviewWindow,
    app: AppHandle,
) -> Result<PhysicalRemoteGlobalReply, String> {
    let _guard = APPLY.lock().await;
    if CLOSED.load(Ordering::Acquire) || VerifiedBinding::verify(&window).is_none() {
        return Err("Untrusted pilot window".into());
    }
    let bindings = if request.enabled {
        request
            .bindings
            .take()
            .unwrap_or_else(default_global_remote_bindings)
    } else {
        Vec::new()
    };
    apply(&app, bindings, Some(&request)).await
}

#[tauri::command]
pub async fn physical_remote_configure_global_shortcuts(
    window: WebviewWindow,
) -> Result<(), String> {
    if CLOSED.load(Ordering::Acquire) || VerifiedBinding::verify(&window).is_none() {
        return Err("Untrusted pilot window".into());
    }
    global_shortcuts::configure_global_shortcuts().await
}

pub fn shutdown(app: AppHandle) {
    CLOSED.store(true, Ordering::Release);
    tauri::async_runtime::spawn(async move {
        let _guard = APPLY.lock().await;
        if let Err(error) = apply(&app, Vec::new(), None).await {
            tracing::warn!("Could not release Room TV shortcuts: {error}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_unreadable_preference_is_off() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!read_preference(dir.path()));
        fs::create_dir(dir.path().join(PREFERENCE_FILE)).unwrap();
        assert!(!read_preference(dir.path()));
    }

    #[test]
    fn malformed_or_unsupported_preference_is_off() {
        let dir = tempfile::tempdir().unwrap();
        for json in [
            "not json",
            "[1,true]",
            r#"{"global_remote_enabled":true}"#,
            r#"{"version":2,"global_remote_enabled":true}"#,
            r#"{"version":1,"global_remote_enabled":"true"}"#,
            r#"{"version":1,"global_remote_enabled":true,"extra":true}"#,
            r#"{"version":1,"global_remote_enabled":true,"global_remote_enabled":true}"#,
        ] {
            fs::write(dir.path().join(PREFERENCE_FILE), json).unwrap();
            assert!(!read_preference(dir.path()), "{json}");
        }
    }

    #[test]
    fn explicit_choices_create_and_replace_preference() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("config");
        for enabled in [true, false] {
            let request = serde_json::from_value(serde_json::json!({"enabled":enabled})).unwrap();
            save_preference(&dir, &request).unwrap();
            assert_eq!(read_preference(&dir), enabled);
            let json = fs::read(dir.join(PREFERENCE_FILE)).unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&json).unwrap(),
                serde_json::json!({"version":1,"global_remote_enabled":enabled})
            );
        }
    }

    #[test]
    fn restore_and_release_leave_preference_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PREFERENCE_FILE);
        let original = r#"{ "version": 1, "global_remote_enabled": true }"#;
        fs::write(&path, original).unwrap();
        for enabled in [true, false] {
            let request = serde_json::from_value(serde_json::json!({
                "enabled":enabled, "persist":false
            }))
            .unwrap();
            save_preference(dir.path(), &request).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), original);
        }
    }

    #[test]
    fn rejects_unsafe_or_duplicate_keys_before_registration() {
        let mut bindings = default_global_remote_bindings();
        bindings[0].accelerator = "ArrowLeft".into();
        assert!(prepare(bindings).is_err());
        let mut bindings = default_global_remote_bindings();
        bindings[0].accelerator = "F13".into();
        assert!(prepare(bindings).is_err());
        let (keys, dispatch) = prepare(default_global_remote_bindings()).unwrap();
        assert_eq!(keys.len(), 8);
        assert!(matches!(dispatch, ShortcutDispatch::Replay(_)));
    }

    #[test]
    fn resolve_action_ignores_unknown_and_studio_command_ids() {
        let (_, actions) = build_action_map(default_global_remote_bindings()).unwrap();
        assert_eq!(
            resolve_action(&actions, "replay.F13"),
            Some(PhysicalRemoteAction::Save {})
        );
        assert_eq!(
            resolve_action(&actions, "replay.MediaPlayPause"),
            Some(PhysicalRemoteAction::TogglePause {})
        );
        assert_eq!(resolve_action(&actions, "capture.retry"), None);
        assert_eq!(resolve_action(&actions, "replay.ArrowLeft"), None);
        assert_eq!(resolve_action(&actions, ""), None);
    }
}
