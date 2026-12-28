//! Hears from the system that the screens or the window changed, and closes the live picture at once.
//! The check before every answer (`Pilot::live_allowed`) stays as the second line.
use crate::AppState;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, WebviewWindow, WindowEvent};

/// The page empties its live player when it hears this. It holds no reason and no names.
const CHANGED: &str = "delay:screens_changed";

fn changed(app: &AppHandle, reason: &'static str) {
    if let Some(pilot) = app
        .try_state::<AppState>()
        .as_ref()
        .and_then(|state| state.pilot.as_ref())
    {
        pilot.screens_changed();
        let _ = app.emit_to("main", CHANGED, ());
        tracing::info!(name: "rf.screens_changed", reason);
    }
}

/// Where the window is and whether it can be seen. Moving it around on one screen changes nothing here.
#[derive(Debug, PartialEq)]
struct Place {
    shown: bool,
    /// Position, size and scale of the screen. Absent if the system does not know the screen.
    screen: Option<((i32, i32), (u32, u32), u64)>,
}
fn place(window: &WebviewWindow) -> Place {
    Place {
        shown: window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(true),
        screen: window.current_monitor().ok().flatten().map(|m| {
            (
                (m.position().x, m.position().y),
                (m.size().width, m.size().height),
                m.scale_factor().to_bits(),
            )
        }),
    }
}
fn moved(window: &WebviewWindow) {
    static LAST: Mutex<Option<Place>> = Mutex::new(None);
    let now = place(window);
    let before = LAST
        .lock()
        .ok()
        .and_then(|mut last| last.replace(now).map(|before| Some(before) != *last));
    if before == Some(true) {
        changed(window.app_handle(), "window");
    }
}

/// Runs on the thread of the window, like every event of it.
pub(crate) fn on_window(window: &tauri::Window, event: &WindowEvent) {
    if window.label() != "main" {
        return;
    }
    match event {
        WindowEvent::ScaleFactorChanged { .. } => changed(window.app_handle(), "scale"),
        WindowEvent::Moved(_) | WindowEvent::Resized(_) | WindowEvent::Focused(_) => {
            if let Some(window) = window.app_handle().get_webview_window("main") {
                moved(&window);
            }
        }
        _ => (),
    }
}

/// Call this on the thread of the window.
pub(crate) fn watch(window: &WebviewWindow) {
    moved(window);
    #[cfg(target_os = "linux")]
    if linux::watch(window).is_none() {
        tracing::warn!(name: "rf.screens_unwatched", reason = "signals");
    }
}

/// Changes when a cable is plugged in or an output is switched on or off. It costs a few small reads,
/// so every answer with live pictures can ask for it.
pub(super) fn ports() -> u64 {
    #[cfg(target_os = "linux")]
    return linux::ports(std::path::Path::new("/sys/class/drm"));
    #[cfg(not(target_os = "linux"))]
    0
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::hash::{DefaultHasher, Hash, Hasher};
    use webkit2gtk::glib::{
        gobject_ffi::GObject, object::ObjectType, prelude::*, translate::from_glib_none, Object,
    };

    pub(super) fn ports(root: &std::path::Path) -> u64 {
        let mut all: Vec<_> = std::fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains('-'))
            .map(|e| {
                let read = |name| std::fs::read(e.path().join(name)).unwrap_or_default();
                (e.file_name(), read("enabled"), read("status"))
            })
            .collect();
        all.sort();
        let mut hash = DefaultHasher::new();
        all.hash(&mut hash);
        hash.finish()
    }

    pub(super) fn watch(window: &WebviewWindow) -> Option<()> {
        use std::ffi::c_void;
        #[link(name = "gtk-3")]
        extern "C" {
            fn gtk_widget_get_display(widget: *mut c_void) -> *mut c_void;
            fn gtk_widget_get_screen(widget: *mut c_void) -> *mut c_void;
        }
        #[link(name = "gdk-3")]
        extern "C" {
            fn gdk_display_get_n_monitors(display: *mut c_void) -> i32;
            fn gdk_display_get_monitor(display: *mut c_void, index: i32) -> *mut c_void;
        }
        let gtk = window.gtk_window().ok()?;
        let widget: *mut c_void = gtk.as_ptr().cast();
        // SAFETY: this runs on the GTK thread. The window owns the display and the screen, the display
        // owns its monitors, and `from_glib_none` takes a reference of its own to each of them.
        let (display, screen, monitors) = unsafe {
            let object =
                |p: *mut c_void| (!p.is_null()).then(|| from_glib_none(p.cast::<GObject>()));
            let raw = gtk_widget_get_display(widget);
            let display: Object = object(raw)?;
            let screen: Object = object(gtk_widget_get_screen(widget))?;
            let monitors: Vec<Object> = (0..gdk_display_get_n_monitors(raw))
                .filter_map(|i| object(gdk_display_get_monitor(raw, i)))
                .collect();
            (display, screen, monitors)
        };
        fn on(object: &Object, app: &AppHandle, signal: &str, reason: &'static str) {
            let app = app.clone();
            object.connect_local(signal, false, move |_| {
                changed(&app, reason);
                None
            });
        }
        /// A screen that starts to show the same picture as another one keeps its object and moves.
        fn monitor(object: &Object, app: &AppHandle) {
            on(object, app, "notify::geometry", "moved");
            on(object, app, "notify::scale-factor", "scale");
        }
        let app = window.app_handle();
        for one in &monitors {
            monitor(one, app);
        }
        let added = app.clone();
        display.connect_local("monitor-added", false, move |values| {
            if let Some(new) = values.get(1).and_then(|v| v.get::<Object>().ok()) {
                monitor(&new, &added);
            }
            changed(&added, "added");
            None
        });
        on(&display, app, "monitor-removed", "removed");
        on(&screen, app, "monitors-changed", "screens");
        on(&screen, app, "size-changed", "screens");
        let main = window.clone();
        // Minimising and hiding do not always move or resize a window.
        gtk.upcast_ref::<Object>()
            .connect_local("window-state-event", true, move |_| {
                moved(&main);
                Some(false.to_value())
            });
        for signal in ["hide", "show"] {
            let main = window.clone();
            gtk.upcast_ref::<Object>()
                .connect_local(signal, true, move |_| {
                    moved(&main);
                    None
                });
        }
        Some(())
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn a_plugged_cable_and_a_switched_output_are_noticed() {
            let root = tempfile::tempdir().unwrap();
            let port = root.path().join("card1-HDMI-A-1");
            std::fs::create_dir(&port).unwrap();
            let set = |enabled: &str, status: &str| {
                std::fs::write(port.join("enabled"), enabled).unwrap();
                std::fs::write(port.join("status"), status).unwrap();
                super::ports(root.path())
            };
            let empty = set("disabled\n", "disconnected\n");
            let plugged = set("disabled\n", "connected\n");
            let on = set("enabled\n", "connected\n");
            assert!(empty != plugged && plugged != on);
            assert_eq!(on, super::ports(root.path()));
        }
    }
}
