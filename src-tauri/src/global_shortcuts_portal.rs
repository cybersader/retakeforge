//! Wayland backend for [`super::set_global_shortcuts`]: `org.freedesktop.portal.GlobalShortcuts`.
//!
//! `global-hotkey` (what `tauri-plugin-global-shortcut` uses) grabs keys with `XGrabKey`,
//! so on Wayland its registrations succeed and then never fire. The portal is the only
//! sanctioned path, and it inverts who owns the key: we declare command *ids* plus a
//! preferred trigger, and the compositor binds, stores, renames and revokes the actual
//! keys. See `super` for the doc comment covering the whole ownership model; the pieces
//! that shape THIS file:
//!
//! - **One process-global session.** The portal keys its stored bindings by the D-Bus
//!   session, so we create exactly one (lazily, on the first portal call) and re-bind the
//!   whole set through it. State lives in a `static` here, not in Tauri's `.manage()`, so
//!   `main.rs` needs no new wiring.
//! - **Register the app id FIRST.** `org.freedesktop.host.portal.Registry.Register` fails
//!   with "Registered too late" once the connection has made any other portal call — and
//!   building the GlobalShortcuts proxy reads its `version` property, which counts. So
//!   each app-id candidate gets a FRESH connection and registration happens before the
//!   proxy exists.
//! - **A desktop entry is what makes an app id real.** Register refuses an id with no
//!   discoverable `<id>.desktop` file. With no id at all, KDE invents a random
//!   per-session component name: nothing persists and the approval dialog returns on
//!   every launch. We log that loudly rather than failing the bind.
//! - An empty set closes the session and both signal subscriptions. It never opens a
//!   new connection or prompts for permission.
//! - **The desktop can change keys behind our back.** `ShortcutsChanged` (the user edited
//!   them in System Settings) is re-derived against the last requested set and pushed to
//!   the frontend as `forge-global-shortcuts-changed`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};

use ashpd::desktop::global_shortcuts::{
    BindShortcutsOptions, ConfigureShortcutsOptions, GlobalShortcuts, NewShortcut, Shortcut,
};
use ashpd::desktop::{CreateSessionOptions, ResponseError, Session};
use ashpd::zbus;
use ashpd::{AppID, Error as PortalError};
use futures_util::StreamExt;
use tauri::{AppHandle, Emitter};
use tokio::sync::Mutex;

use super::{accelerator_to_xdg_trigger, GlobalBindResult, GlobalBinding, ShortcutDispatch};

/// `(command id, accelerator the frontend asked for)` — everything we need to re-derive a
/// `GlobalBindResult` when the desktop later tells us the keys changed.
type Requested = Vec<(String, String)>;

/// App id label used in logs when the portal auto-detected our identity (launched from a
/// desktop entry under systemd) rather than accepting one of our candidates.
const AUTO_DETECTED: &str = "<auto-detected>";
/// App id label used in logs when no candidate registered at all.
const UNREGISTERED: &str = "<unregistered>";

struct PortalBackend {
    shortcuts: GlobalShortcuts,
    session: Session<GlobalShortcuts>,
    /// Object path of `session`, used to filter signals (which arrive on the proxy, not
    /// per session). `Session::path()` is crate-private in ashpd, but `Session`
    /// serializes AS its object path, so serde hands it to us.
    session_path: String,
    /// Portal interface version. `ConfigureShortcuts` needs >= 2.
    version: u32,
    app_id: String,
    /// Shared with the `ShortcutsChanged` task so it can re-derive results without
    /// touching the async mutex this struct lives behind.
    requested: Arc<StdMutex<Requested>>,
    listeners: [tauri::async_runtime::JoinHandle<()>; 2],
}

impl Drop for PortalBackend {
    fn drop(&mut self) {
        for listener in &self.listeners {
            listener.abort();
        }
    }
}

static BACKEND: OnceLock<Mutex<Option<PortalBackend>>> = OnceLock::new();

fn backend_cell() -> &'static Mutex<Option<PortalBackend>> {
    BACKEND.get_or_init(|| Mutex::new(None))
}

/// Bind `bindings` as the complete current set of global shortcuts.
///
/// `Err` means the portal itself is unusable (no frontend, no session bus) and the caller
/// should fall back to the native path. A portal that answered and said "no" comes back as
/// `Ok` with per-binding failures, because that is a real answer the UI must show.
pub async fn apply(
    app: &AppHandle,
    bindings: &[GlobalBinding],
    dispatch: ShortcutDispatch,
) -> Result<Vec<GlobalBindResult>, String> {
    // A modifier-only accelerator ("Super") has no key; the desktop would assign an arbitrary
    // key to the slot instead. Refuse modifier-only combos up front on both portal and native.
    let mut refused: Vec<GlobalBindResult> = Vec::new();
    let clean: Vec<GlobalBinding> = bindings
        .iter()
        .filter(|b| {
            if super::has_non_modifier_key(&b.accelerator) {
                true
            } else {
                tracing::warn!(
                    target: "retakeforge::commands",
                    "Refusing modifier-only global bind: {} -> {}",
                    b.id,
                    b.accelerator
                );
                refused.push(GlobalBindResult {
                    id: b.id.clone(),
                    accelerator: b.accelerator.clone(),
                    ok: false,
                    error: Some(
                        "Modifier-only combo has no key to press; pick a real key".to_string(),
                    ),
                    backend: "portal",
                    trigger_description: None,
                    configurable: false,
                });
                false
            }
        })
        .cloned()
        .collect();
    let bindings: &[GlobalBinding] = &clean;
    let replay = matches!(dispatch, ShortcutDispatch::Replay(_));
    let mut guard = backend_cell().lock().await;
    if replay {
        // A Replay session owns its action map. Never reuse a listener with a stale map.
        if let Some(backend) = guard.take() {
            if let Ok(mut slot) = backend.requested.lock() {
                slot.clear();
            }
            backend.session.close().await.map_err(|e| e.to_string())?;
        }
        if bindings.is_empty() {
            return Ok(refused);
        }
    } else if bindings.is_empty() && guard.is_none() {
        return Ok(refused);
    }
    if guard.is_none() {
        *guard = Some(init(app, dispatch).await?);
    }

    let backend = match guard.as_mut() {
        Some(b) => b,
        // Unreachable: we just initialized it. Treat as "portal unusable" rather than panic.
        None => return Err("Global shortcuts portal state disappeared".to_string()),
    };

    let requested: Requested = bindings
        .iter()
        .map(|b| (b.id.clone(), b.accelerator.clone()))
        .collect();
    let new_shortcuts: Vec<NewShortcut> = bindings
        .iter()
        .map(|b| {
            let label = b.label.clone().unwrap_or_else(|| b.id.clone());
            let trigger = accelerator_to_xdg_trigger(&b.accelerator);
            NewShortcut::new(b.id.clone(), label).preferred_trigger(Some(trigger.as_str()))
        })
        .collect();

    if let Ok(mut slot) = backend.requested.lock() {
        *slot = requested.clone();
    }

    let version = backend.version;
    let app_id = backend.app_id.clone();
    let session_path = backend.session_path.clone();

    let outcome = backend
        .shortcuts
        .bind_shortcuts(
            &backend.session,
            &new_shortcuts,
            None,
            BindShortcutsOptions::default(),
        )
        .await
        // `Request::response()` takes the stored reply and must be called exactly once.
        .and_then(|request| request.response());

    let mut session_died = false;
    let mut results = match outcome {
        Ok(bound) => results_from(&requested, bound.shortcuts(), version),
        Err(PortalError::Response(ResponseError::Cancelled)) => {
            failed_results(&requested, version, "Approval dialog was cancelled")
        }
        Err(e) => {
            let text = e.to_string();
            session_died = looks_like_dead_session(&text, &session_path);
            failed_results(&requested, version, &text)
        }
    };

    if session_died {
        tracing::warn!(
            target: "retakeforge::commands",
            "GlobalShortcuts portal session looks dead; will re-create it on the next apply"
        );
        *guard = None;
    }

    let ok = results.iter().filter(|r| r.ok).count();
    tracing::info!(
        target: "retakeforge::commands",
        "Applied global shortcuts: {ok}/{} registered (backend=portal app_id={app_id})",
        results.len()
    );
    results.extend(refused);
    Ok(results)
}

/// Ask the desktop to show its shortcut-configuration UI for our session (portal v2).
pub async fn configure() -> Result<(), String> {
    tracing::info!(target: "retakeforge::commands", "configure_global_shortcuts invoked");
    let guard = backend_cell().lock().await;
    let backend = guard
        .as_ref()
        .ok_or_else(|| "No global shortcuts have been handed to your desktop yet".to_string())?;
    if backend.version < 2 {
        return Err(
            "Your desktop's shortcut portal does not support opening settings (needs version 2)"
                .to_string(),
        );
    }
    backend
        .shortcuts
        .configure_shortcuts(&backend.session, None, ConfigureShortcutsOptions::default())
        .await
        .map_err(|e| e.to_string())
}

/// Open the session bus, claim an app id, create the shortcuts session, and start the two
/// long-lived signal tasks.
async fn init(app: &AppHandle, dispatch: ShortcutDispatch) -> Result<PortalBackend, String> {
    let replay = matches!(dispatch, ShortcutDispatch::Replay(_));
    let (connection, app_id) = connect_and_register(replay).await?;

    let shortcuts = GlobalShortcuts::with_connection(connection)
        .await
        .map_err(|e| format!("GlobalShortcuts portal unavailable: {e}"))?;
    let version = shortcuts.version();

    let session = shortcuts
        .create_session(CreateSessionOptions::default())
        .await
        .map_err(|e| format!("Could not create a global shortcuts session: {e}"))?;
    let session_path = session_path_of(&session)
        .ok_or_else(|| "Could not read the global shortcuts session path".to_string())?;

    let requested: Arc<StdMutex<Requested>> = Arc::new(StdMutex::new(Requested::new()));

    // Signals land on the proxy, not on the session object, so both tasks filter by path.
    let activated = shortcuts
        .receive_activated()
        .await
        .map_err(|e| format!("Could not subscribe to shortcut activations: {e}"))?;
    let changed = shortcuts
        .receive_shortcuts_changed()
        .await
        .map_err(|e| format!("Could not subscribe to shortcut changes: {e}"))?;

    let activation_task = {
        let app = app.clone();
        let session_path = session_path.clone();
        let requested = Arc::clone(&requested);
        tauri::async_runtime::spawn(async move {
            let mut activated = Box::pin(activated);
            while let Some(event) = activated.next().await {
                if event.session_handle().as_str() != session_path {
                    continue;
                }
                let id = event.shortcut_id();
                if requested
                    .lock()
                    .is_ok_and(|slot| slot.iter().any(|(key, _)| key == id))
                {
                    dispatch.pressed(&app, id);
                }
            }
            tracing::warn!(
                target: "retakeforge::commands",
                "GlobalShortcuts portal Activated stream ended; global hotkeys are no longer live"
            );
        })
    };

    let changed_task = {
        let app = app.clone();
        let session_path = session_path.clone();
        let requested = Arc::clone(&requested);
        tauri::async_runtime::spawn(async move {
            let mut changed = Box::pin(changed);
            while let Some(event) = changed.next().await {
                if event.session_handle().as_str() != session_path {
                    continue;
                }
                let snapshot = match requested.lock() {
                    Ok(slot) => slot.clone(),
                    Err(_) => continue,
                };
                let results = results_from(&snapshot, event.shortcuts(), version);
                tracing::info!(
                    target: "retakeforge::commands",
                    "Desktop changed global shortcut keys: {} reported",
                    event.shortcuts().len()
                );
                let event = if replay {
                    "delay:physical_remote_bindings"
                } else {
                    "forge-global-shortcuts-changed"
                };
                if let Err(e) = app.emit(event, &results) {
                    tracing::error!("Failed to emit {event}: {e}");
                }
            }
            // Warn when the ShortcutsChanged stream ends so stopped desktop-side key tracking
            // is visible in logs, matching the Activated stream task.
            tracing::warn!(
                target: "retakeforge::commands",
                "GlobalShortcuts portal ShortcutsChanged stream ended; desktop-side key edits will no longer update the UI until the next apply"
            );
        })
    };

    tracing::info!(
        target: "retakeforge::commands",
        "GlobalShortcuts portal ready (version={version} app_id={app_id})"
    );

    Ok(PortalBackend {
        shortcuts,
        session,
        session_path,
        version,
        app_id,
        requested,
        listeners: [activation_task, changed_task],
    })
}

/// Try each app-id candidate on its own fresh connection and return the one that stuck.
///
/// A stable app id is what makes the desktop remember our keys across launches, so this
/// tries hard and then gives up loudly instead of failing the whole bind.
async fn connect_and_register(replay: bool) -> Result<(zbus::Connection, String), String> {
    let mut candidates: Vec<String> = Vec::new();
    // KDE replaces all saved IDs for a component. Do not submit the Replay set
    // under Studio's desktop ID and erase the user's Studio bindings.
    let variable = if replay {
        "RETAKEFORGE_REPLAY_PORTAL_APP_ID"
    } else {
        "RETAKEFORGE_PORTAL_APP_ID"
    };
    if let Ok(env_id) = std::env::var(variable) {
        let env_id = env_id.trim();
        if !env_id.is_empty() {
            candidates.push(env_id.to_string());
        }
    }
    if replay {
        candidates.push("com.retakeforge.replay".into());
        candidates.push("retakeforge-replay".into());
    } else {
        candidates.push("com.retakeforge.app".to_string());
        candidates.push("retakeforge".to_string());
        candidates.push("RetakeForge".to_string());
    }

    let mut fallback: Option<zbus::Connection> = None;
    let mut last_error = String::new();

    for candidate in &candidates {
        let connection = zbus::Connection::session()
            .await
            .map_err(|e| format!("Session D-Bus unavailable: {e}"))?;
        match register_app_id(&connection, candidate).await {
            Ok(()) => {
                tracing::info!(
                    target: "retakeforge::commands",
                    "Registered portal app id {candidate}"
                );
                return Ok((connection, candidate.clone()));
            }
            Err(text) => {
                // The portal already knows who we are (launched from a desktop entry under
                // systemd, so it read the app id off the unit name). A stable id exists.
                if text.contains("Registered too late") || text.contains("already associated") {
                    tracing::info!(
                        target: "retakeforge::commands",
                        "Portal already has an app id for this process ({text}); keeping it"
                    );
                    return Ok((connection, AUTO_DETECTED.to_string()));
                }
                tracing::debug!(
                    target: "retakeforge::commands",
                    "Portal app id {candidate} rejected: {text}"
                );
                last_error = text;
                fallback = Some(connection);
            }
        }
    }

    let connection = fallback.ok_or_else(|| "No portal app id candidates to try".to_string())?;
    tracing::warn!(
        target: "retakeforge::commands",
        "No desktop entry found for any app id candidate ({last_error}); shortcuts will need \
         re-approval every launch. Install a matching desktop entry for {candidates:?}."
    );
    Ok((connection, UNREGISTERED.to_string()))
}

/// `Registry.Register` for one candidate.
///
/// ashpd's `AppID` enforces GNOME reverse-DNS rules (two or more dot-separated segments),
/// while the portal accepts any id with a matching `.desktop` file, including single-word
/// desktop entries. Send candidates that `AppID` rejects as a raw D-Bus call instead of dropping them.
async fn register_app_id(connection: &zbus::Connection, candidate: &str) -> Result<(), String> {
    match AppID::try_from(candidate) {
        Ok(app_id) => ashpd::register_host_app_with_connection(connection.clone(), app_id)
            .await
            .map_err(|e| e.to_string()),
        Err(_) => register_raw_app_id(connection, candidate).await,
    }
}

async fn register_raw_app_id(connection: &zbus::Connection, app_id: &str) -> Result<(), String> {
    let options: HashMap<&str, zbus::zvariant::Value<'_>> = HashMap::new();
    connection
        .call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.host.portal.Registry"),
            "Register",
            &(app_id, options),
        )
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// `Session::path()` is crate-private in ashpd, but `Session`'s `Serialize` impl forwards
/// to its `ObjectPath`, which serializes as a plain string.
fn session_path_of(session: &Session<GlobalShortcuts>) -> Option<String> {
    match serde_json::to_value(session) {
        Ok(serde_json::Value::String(path)) => Some(path),
        _ => None,
    }
}

/// Merge what we asked for with what the desktop reported back.
fn results_from(
    requested: &Requested,
    shortcuts: &[Shortcut],
    version: u32,
) -> Vec<GlobalBindResult> {
    let configurable = version >= 2;
    requested
        .iter()
        .map(|(id, accelerator)| {
            let reported = shortcuts.iter().find(|s| s.id() == id);
            match reported {
                // An empty trigger description is how the desktop says "stored, but no key":
                // the user denied it, or cleared it in their shortcut settings.
                Some(s) if s.trigger_description().is_empty() => GlobalBindResult {
                    id: id.clone(),
                    accelerator: accelerator.clone(),
                    ok: false,
                    error: Some(
                        "Denied or unassigned in the desktop's shortcut settings".to_string(),
                    ),
                    backend: "portal",
                    trigger_description: Some(String::new()),
                    configurable,
                },
                Some(s) => GlobalBindResult {
                    id: id.clone(),
                    accelerator: accelerator.clone(),
                    ok: true,
                    error: None,
                    backend: "portal",
                    trigger_description: Some(s.trigger_description().to_string()),
                    configurable,
                },
                None => GlobalBindResult {
                    id: id.clone(),
                    accelerator: accelerator.clone(),
                    ok: false,
                    error: Some("Not granted by the desktop".to_string()),
                    backend: "portal",
                    trigger_description: None,
                    configurable,
                },
            }
        })
        .collect()
}

fn failed_results(requested: &Requested, version: u32, error: &str) -> Vec<GlobalBindResult> {
    requested
        .iter()
        .map(|(id, accelerator)| GlobalBindResult {
            id: id.clone(),
            accelerator: accelerator.clone(),
            ok: false,
            error: Some(error.to_string()),
            backend: "portal",
            trigger_description: None,
            configurable: version >= 2,
        })
        .collect()
}

/// A portal restart (or a compositor one) leaves our session handle pointing at nothing.
/// The bind then fails with a bus-level error naming the dead object, and the only repair
/// is a fresh session, so detect it and let the next apply rebuild.
fn looks_like_dead_session(error_text: &str, session_path: &str) -> bool {
    error_text.contains(session_path)
        || error_text.contains("UnknownObject")
        || error_text.contains("UnknownMethod")
        || error_text.contains("ServiceUnknown")
        || error_text.contains("NameHasNoOwner")
        || error_text.contains("NoReply")
        || error_text.contains("Disconnected")
}
