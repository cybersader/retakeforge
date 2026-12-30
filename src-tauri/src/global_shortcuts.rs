//! Dynamic OS-level global shortcut registration for the main UI.
//!
//! The legacy UI registers a fixed set of global shortcuts at startup (see `main.rs`).
//! The main UI drives registration from the frontend so any eligible command can be
//! promoted to a user-configurable global hotkey.
//!
//! The frontend sends the current `{command-id → accelerator}` map; we clear the prior
//! set (`unregister_all`, which also frees the legacy startup combos so the forge UI can
//! claim Ctrl+Shift+R / M etc.) and re-register, reporting per-binding success/failure.
//! `RegisterHotKey` (what the plugin uses on Windows) is EXCLUSIVE — a combo already
//! owned by another app fails with an OS error, and that registration failure is the
//! only way to detect a cross-app hotkey conflict without a low-level keyboard hook
//! (the "dark magic" we deliberately avoid: it's heavier and trips AV/anti-cheat).
//!
//! On press, each shortcut emits the `forge-command` event carrying the command id;
//! the frontend routes it back through the command registry and runs it. Trigger-only:
//! we never suppress the key (RegisterHotKey can't, and we don't need it to).
//!
//! # Two backends
//!
//! `tauri-plugin-global-shortcut` (global-hotkey 0.7) grabs keys with `XGrabKey` on
//! Linux, which is X11-only: under a Wayland compositor the registration "succeeds" and
//! then never fires. So on Wayland we route through
//! `org.freedesktop.portal.GlobalShortcuts` instead (see `global_shortcuts_portal.rs`).
//! Windows, macOS and X11 keep the native plugin path unchanged.
//!
//! The portal path is a genuinely different ownership model, and the wire contract
//! carries that difference to the UI (`backend`, `triggerDescription`, `configurable`):
//!
//! - **The desktop owns the keys, not us.** We declare command ids plus a *preferred*
//!   trigger; the compositor decides the actual key and can change it at any time
//!   (`ShortcutsChanged` → the `forge-global-shortcuts-changed` event).
//! - **The approval dialog appears only for ids the desktop has not stored yet.** KDE
//!   diffs the requested id set against what it already holds for our component, so a
//!   returning id binds silently and *ignores* our preferred trigger (it loads the key
//!   the user last chose). Ids we stop requesting are forgotten.
//! - **App-id registration needs a desktop entry.** The portal Registry refuses an app
//!   id with no discoverable `<id>.desktop` file. Without a stable app id KDE invents a
//!   random per-session component name, so nothing persists and the dialog reappears on
//!   every launch.
//! - `trigger_description` is the desktop's own human key text ("Ctrl+Shift+R"); empty
//!   means denied or unassigned. Portal version 2 adds `ConfigureShortcuts`, which is
//!   what `configure_global_shortcuts` opens.

use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tauri::{AppHandle, Emitter};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Shortcut, ShortcutState};

#[cfg(target_os = "linux")]
#[path = "global_shortcuts_portal.rs"]
mod portal;

#[derive(Debug, Clone, Deserialize)]
pub struct GlobalBinding {
    /// Command id from the frontend registry, e.g. "capture.retry".
    pub id: String,
    /// Tauri accelerator, e.g. "CommandOrControl+Shift+R", "F13", "Alt+F10".
    pub accelerator: String,
    /// Human command label, shown by the desktop's approval dialog and shortcut
    /// settings on the portal backend. Falls back to `id`. Unused by the native path.
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct GlobalBindResult {
    pub id: String,
    pub accelerator: String,
    pub ok: bool,
    /// Parse / OS error when `ok` is false — usually "combo already in use by another app"
    /// on the native path, or "denied in the desktop's shortcut settings" on the portal.
    pub error: Option<String>,
    /// Which registration path produced this result: `"native"` or `"portal"`.
    pub backend: &'static str,
    /// The desktop's own human key text on the portal backend; `None` on native, where
    /// the accelerator the frontend asked for IS the key.
    #[serde(rename = "triggerDescription")]
    pub trigger_description: Option<String>,
    /// True when the backend can open the desktop's shortcut settings for us
    /// (`configure_global_shortcuts`): portal version >= 2 only.
    pub configurable: bool,
}

/// Which registration path a `set_global_shortcuts` call should take.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backend {
    Native,
    Portal,
}

/// Portal on Wayland, native everywhere else. `RETAKEFORGE_GLOBAL_SHORTCUTS=native|portal`
/// forces one path, which is how the X11-vs-Wayland split gets exercised on one box.
#[cfg(target_os = "linux")]
fn choose_backend() -> Backend {
    if let Ok(forced) = std::env::var("RETAKEFORGE_GLOBAL_SHORTCUTS") {
        match forced.trim() {
            "native" => return Backend::Native,
            "portal" => return Backend::Portal,
            other if !other.is_empty() => {
                tracing::warn!(
                    target: "retakeforge::commands",
                    "Ignoring unknown RETAKEFORGE_GLOBAL_SHORTCUTS value {other:?}"
                );
            }
            _ => {}
        }
    }
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var("XDG_SESSION_TYPE")
            .map(|t| t.eq_ignore_ascii_case("wayland"))
            .unwrap_or(false);
    if wayland {
        Backend::Portal
    } else {
        Backend::Native
    }
}

/// (Re)register the forge global shortcuts. Idempotent: clears the previous set (and the
/// legacy startup set) first, then registers `bindings`, returning a result per binding
/// so the UI can flag conflicts and offer a rebind (graceful-fail).
///
/// On Wayland this instead re-binds the whole set through the GlobalShortcuts portal; if
/// the portal is unreachable we fall back to the native path for that call.
#[tauri::command]
pub async fn set_global_shortcuts(
    app: AppHandle,
    bindings: Vec<GlobalBinding>,
) -> Vec<GlobalBindResult> {
    apply_shortcuts(&app, bindings, ShortcutDispatch::Studio)
        .await
        .unwrap_or_default()
}

#[derive(Clone)]
pub(crate) enum ShortcutDispatch {
    Studio,
    Replay(Arc<dyn Fn(&AppHandle, &str) + Send + Sync>),
}

impl ShortcutDispatch {
    fn pressed(&self, app: &AppHandle, id: &str) {
        match self {
            Self::Studio => {
                tracing::info!(target: "retakeforge::commands", "Global shortcut fired -> {id}");
                // A busy page hears of it late, so the press carries its time.
                let at_ms = chrono::Utc::now().timestamp_millis();
                let press = serde_json::json!({ "id": id, "atMs": at_ms });
                if let Err(e) = app.emit("forge-command", press) {
                    tracing::error!("Failed to emit forge-command: {e}");
                }
            }
            Self::Replay(handler) => handler(app, id),
        }
    }
}

fn allow_portal_fallback(dispatch: &ShortcutDispatch) -> bool {
    !matches!(dispatch, ShortcutDispatch::Replay(_))
}

pub(crate) async fn apply_shortcuts(
    app: &AppHandle,
    bindings: Vec<GlobalBinding>,
    dispatch: ShortcutDispatch,
) -> Result<Vec<GlobalBindResult>, String> {
    #[cfg(target_os = "linux")]
    if choose_backend() == Backend::Portal {
        match portal::apply(app, &bindings, dispatch.clone()).await {
            Ok(results) => return Ok(results),
            // X11 grabs can report success without delivering any keys on Wayland.
            Err(e) if !allow_portal_fallback(&dispatch) => return Err(e),
            Err(e) => {
                tracing::warn!(
                    target: "retakeforge::commands",
                    "GlobalShortcuts portal unavailable ({e}); falling back to native registration"
                );
            }
        }
    }
    apply_native(app, bindings, dispatch)
}

/// Open the desktop's shortcut settings for our component. Portal backend only — on the
/// native path the accelerators are ours to set, so there is nothing to hand off to.
#[tauri::command]
pub async fn configure_global_shortcuts() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if choose_backend() == Backend::Portal {
        return portal::configure().await;
    }
    Err("Global shortcuts are managed natively on this platform".to_string())
}

/// The `tauri-plugin-global-shortcut` path: unchanged behavior, now just one of two backends.
fn apply_native(
    app: &AppHandle,
    bindings: Vec<GlobalBinding>,
    dispatch: ShortcutDispatch,
) -> Result<Vec<GlobalBindResult>, String> {
    let manager = app.global_shortcut();
    // Clear everything this app registered (legacy startup set + any prior forge set).
    if let Err(error) = manager.unregister_all() {
        if matches!(dispatch, ShortcutDispatch::Replay(_)) {
            return Err(error.to_string());
        }
    }

    let mut results = Vec::with_capacity(bindings.len());
    for b in bindings {
        // A modifier-only accelerator ("Super") has no key to press: on the native path it
        // would grab the bare modifier system-wide, and on the portal the desktop would assign
        // an arbitrary key to the slot. Refuse it with the same conflict result shape.
        if !has_non_modifier_key(&b.accelerator) {
            tracing::warn!(
                target: "retakeforge::commands",
                "Refusing modifier-only global bind: {} -> {}",
                b.id,
                b.accelerator
            );
            results.push(GlobalBindResult {
                id: b.id,
                accelerator: b.accelerator,
                ok: false,
                error: Some("Modifier-only combo has no key to press; pick a real key".to_string()),
                backend: "native",
                trigger_description: None,
                configurable: false,
            });
            continue;
        }
        let id = b.id.clone();
        let route = dispatch.clone();
        let handler =
            move |app_cb: &AppHandle,
                  _sc: &Shortcut,
                  event: tauri_plugin_global_shortcut::ShortcutEvent| {
                if event.state == ShortcutState::Pressed {
                    route.pressed(app_cb, &id);
                }
            };
        // The plugin string parser omits several dedicated media codes. Pass those
        // directly so backends that support them can bind them (notably macOS).
        let code = match (&dispatch, b.accelerator.as_str()) {
            (ShortcutDispatch::Replay(_), "MediaRewind") => Some(Code::MediaRewind),
            (ShortcutDispatch::Replay(_), "MediaFastForward") => Some(Code::MediaFastForward),
            (ShortcutDispatch::Replay(_), "MediaRecord") => Some(Code::MediaRecord),
            #[cfg(target_os = "linux")]
            (ShortcutDispatch::Replay(_), "MediaPlayPause") => Some(Code::MediaPlay),
            _ => None,
        };
        let res = match code {
            Some(code) => manager.on_shortcut(Shortcut::new(None, code), handler),
            None => manager.on_shortcut(b.accelerator.as_str(), handler),
        };
        match res {
            Ok(()) => results.push(GlobalBindResult {
                id: b.id,
                accelerator: b.accelerator,
                ok: true,
                error: None,
                backend: "native",
                trigger_description: None,
                configurable: false,
            }),
            Err(e) => results.push(GlobalBindResult {
                id: b.id,
                accelerator: b.accelerator,
                ok: false,
                error: Some(e.to_string()),
                backend: "native",
                trigger_description: None,
                configurable: false,
            }),
        }
    }

    let ok = results.iter().filter(|r| r.ok).count();
    tracing::info!(
        target: "retakeforge::commands",
        "Applied global shortcuts: {ok}/{} registered (backend=native)",
        results.len()
    );
    Ok(results)
}

/// Translate a Tauri accelerator into the XDG "shortcuts" trigger syntax the portal
/// expects: modifiers from {SHIFT, CAPS, CTRL, ALT, NUM, LOGO} joined with `+`, then an
/// xkb keysym name (`CTRL+SHIFT+r`, `ALT+F10`, `LOGO+space`).
///
/// Only a *preferred* trigger — the desktop seeds its approval dialog with it for a NEW
/// id and ignores it for one it already stores — so an imperfect keysym degrades to "the
/// dialog opens with a different default", never to a wrong bind.
///
/// Pure and cfg-free so the unit tests below run on every platform.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn accelerator_to_xdg_trigger(accelerator: &str) -> String {
    let tokens: Vec<&str> = accelerator
        .split('+')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect();
    let Some((key, modifiers)) = tokens.split_last() else {
        return String::new();
    };

    let mut out: Vec<String> = Vec::with_capacity(tokens.len());
    for m in modifiers {
        out.push(match m.to_ascii_lowercase().as_str() {
            "commandorcontrol" | "cmdorctrl" | "control" | "ctrl" => "CTRL".to_string(),
            "shift" => "SHIFT".to_string(),
            "alt" | "option" => "ALT".to_string(),
            "super" | "meta" | "command" | "cmd" => "LOGO".to_string(),
            // Unknown modifier: pass through rather than silently dropping a key part.
            _ => (*m).to_string(),
        });
    }
    out.push(xdg_keysym(key));
    out.join("+")
}

/// Best-effort Tauri key token → xkb keysym name.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn xdg_keysym(key: &str) -> String {
    let lower = key.to_ascii_lowercase();

    // Single ASCII letter → lowercase keysym; single digit → as-is.
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if c.is_ascii_alphabetic() {
            return c.to_ascii_lowercase().to_string();
        }
        if c.is_ascii_digit() {
            return c.to_string();
        }
    }

    // F1..F24 keep the uppercase F.
    if let Some(rest) = lower.strip_prefix('f') {
        if let Ok(n) = rest.parse::<u32>() {
            if (1..=24).contains(&n) {
                return format!("F{n}");
            }
        }
    }

    if let Some(rest) = lower.strip_prefix("numpad") {
        if rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit() {
            return format!("KP_{rest}");
        }
        let suffix = match rest {
            "add" => "Add",
            "decimal" => "Decimal",
            "divide" => "Divide",
            "enter" => "Enter",
            "equal" => "Equal",
            "multiply" => "Multiply",
            "subtract" => "Subtract",
            _ => return key.to_string(),
        };
        return format!("KP_{suffix}");
    }

    match lower.as_str() {
        "mediaplaypause" | "mediaplay" => "XF86AudioPlay".to_string(),
        "mediapause" => "XF86AudioPause".to_string(),
        "mediarewind" => "XF86AudioRewind".to_string(),
        "mediafastforward" => "XF86AudioForward".to_string(),
        "mediarecord" => "XF86AudioRecord".to_string(),
        "space" => "space".to_string(),
        "enter" | "return" => "Return".to_string(),
        "escape" => "Escape".to_string(),
        "tab" => "Tab".to_string(),
        "up" => "Up".to_string(),
        "down" => "Down".to_string(),
        "left" => "Left".to_string(),
        "right" => "Right".to_string(),
        _ => key.to_string(),
    }
}

/// True when the Tauri accelerator ends in a real (non-modifier) key, so a human can
/// actually press it. A modifier-only accelerator ("Super", "Ctrl+Shift") has no key:
/// registration must refuse it rather than grab a bare modifier or let the desktop pick
/// an arbitrary chord for the slot. Same token vocabulary as `accelerator_to_xdg_trigger`.
pub(crate) fn has_non_modifier_key(accelerator: &str) -> bool {
    const MODIFIERS: [&str; 10] = [
        "commandorcontrol",
        "cmdorctrl",
        "control",
        "ctrl",
        "shift",
        "alt",
        "option",
        "super",
        "meta",
        "command",
    ];
    let tokens: Vec<String> = accelerator
        .split('+')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| t.to_ascii_lowercase())
        .collect();
    // The key is conventionally the LAST token, but refuse when ANY token position yields
    // no key at all: every token a modifier means there is nothing to press.
    let key = match tokens.last() {
        Some(k) => k.clone(),
        None => return false,
    };
    !MODIFIERS.contains(&key.as_str())
}

#[cfg(test)]
mod tests {
    use super::accelerator_to_xdg_trigger as conv;
    use super::has_non_modifier_key;

    #[test]
    fn modifier_only_accelerators_are_refused() {
        assert!(!has_non_modifier_key("Super"));
        assert!(!has_non_modifier_key("super"));
        assert!(!has_non_modifier_key("Ctrl+Shift"));
        assert!(!has_non_modifier_key("CommandOrControl+Alt"));
        assert!(!has_non_modifier_key(""));
    }

    #[test]
    fn real_key_combos_are_accepted() {
        assert!(has_non_modifier_key("Super+Shift+F"));
        assert!(has_non_modifier_key("CommandOrControl+Shift+R"));
        assert!(has_non_modifier_key("F13"));
        assert!(has_non_modifier_key("Alt+F10"));
        assert!(has_non_modifier_key("Numpad0"));
    }

    #[test]
    fn converts_letter_with_ctrl_shift() {
        assert_eq!(conv("CommandOrControl+Shift+R"), "CTRL+SHIFT+r");
        assert_eq!(conv("CmdOrCtrl+Shift+R"), "CTRL+SHIFT+r");
        assert_eq!(conv("Ctrl+Shift+R"), "CTRL+SHIFT+r");
    }

    #[test]
    fn converts_function_key_with_alt() {
        assert_eq!(conv("Alt+F10"), "ALT+F10");
    }

    #[test]
    fn converts_super_space_to_logo_space() {
        assert_eq!(conv("Super+Space"), "LOGO+space");
    }

    #[test]
    fn converts_bare_function_key() {
        for key in ["F13", "F14", "F15", "F16"] {
            assert_eq!(conv(key), key);
        }
    }

    #[test]
    fn converts_remote_media_keys() {
        assert_eq!(conv("MediaPlayPause"), "XF86AudioPlay");
        assert_eq!(conv("MediaPlay"), "XF86AudioPlay");
        assert_eq!(conv("MediaPause"), "XF86AudioPause");
        assert_eq!(conv("MediaRewind"), "XF86AudioRewind");
        assert_eq!(conv("MediaFastForward"), "XF86AudioForward");
        assert_eq!(conv("MediaRecord"), "XF86AudioRecord");
    }

    #[test]
    fn converts_digit_with_ctrl_shift() {
        assert_eq!(conv("Ctrl+Shift+3"), "CTRL+SHIFT+3");
    }

    #[test]
    fn converts_supported_numpad_keys() {
        assert_eq!(conv("Numpad0"), "KP_0");
        assert_eq!(conv("Ctrl+Numpad9"), "CTRL+KP_9");
        assert_eq!(conv("NumpadAdd"), "KP_Add");
        assert_eq!(conv("NumpadDecimal"), "KP_Decimal");
        assert_eq!(conv("NumpadDivide"), "KP_Divide");
        assert_eq!(conv("NumpadEnter"), "KP_Enter");
        assert_eq!(conv("NumpadEqual"), "KP_Equal");
        assert_eq!(conv("NumpadMultiply"), "KP_Multiply");
        assert_eq!(conv("NumpadSubtract"), "KP_Subtract");
    }

    #[test]
    fn converts_named_keys_and_preserves_supported_punctuation() {
        assert_eq!(conv("Meta+Enter"), "LOGO+Return");
        assert_eq!(conv("Alt+Escape"), "ALT+Escape");
        assert_eq!(conv("Ctrl+Tab"), "CTRL+Tab");
        assert_eq!(conv("Ctrl+Left"), "CTRL+Left");
        assert_eq!(conv("Ctrl+PageDown"), "CTRL+PageDown");
        assert_eq!(conv("CommandOrControl+,"), "CTRL+,");
        assert_eq!(conv("Ctrl+."), "CTRL+.");
        assert_eq!(conv(""), "");
    }

    #[test]
    fn replay_refuses_wayland_portal_to_native_fallback() {
        use super::{allow_portal_fallback, ShortcutDispatch};
        use std::sync::Arc;

        assert!(allow_portal_fallback(&ShortcutDispatch::Studio));
        let replay = ShortcutDispatch::Replay(Arc::new(|_, _| {}));
        assert!(!allow_portal_fallback(&replay));
    }
}
