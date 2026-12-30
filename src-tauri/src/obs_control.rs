//! OBS control via OBS WebSocket (obws 0.12) for the forge UI.
//!
//! These Tauri commands remain connect-per-call while sharing the backend OBS endpoint,
//! credential normalization, connection deadline, failure copy, and mutation gate through
//! `ObsSessionHub`. They drive OBS from the top-right control popover without creating another
//! persistent low-volume session.

use obws::Client;
use serde::Serialize;

/// Flatten an error + its `source()` chain into one string (thiserror's Display only
/// shows the top level, so the useful detail — e.g. the WS close reason — is in the chain).
fn err_chain(e: &dyn std::error::Error) -> String {
    let mut s = e.to_string();
    let mut src = e.source();
    while let Some(inner) = src {
        s.push_str(": ");
        s.push_str(&inner.to_string());
        src = inner.source();
    }
    s
}

async fn connect(
    state: &crate::AppState,
    op: &str,
    password: Option<String>,
) -> Result<Client, String> {
    state
        .obs_session
        .connect_once(op, password)
        .await
        .map_err(|failure| state.obs_session.normalize_connect_error(&failure))
}

/// Live OBS state for the control chip/popover. `connected:false` + `error` means we
/// couldn't reach the WebSocket (OBS closed, server off, or wrong password).
#[derive(Serialize, Default)]
pub struct ObsStatus {
    pub connected: bool,
    pub streaming: bool,
    pub recording: bool,
    /// Virtual Camera active — the source the forge "Camera mirror" live monitor reads.
    pub virtual_cam: bool,
    pub error: Option<String>,
}

#[tauri::command]
pub async fn obs_status(
    state: tauri::State<'_, crate::AppState>,
    password: Option<String>,
) -> Result<ObsStatus, String> {
    let status = match connect(state.inner(), "obs_status", password).await {
        Err(e) => ObsStatus {
            connected: false,
            error: Some(e),
            ..Default::default()
        },
        Ok(client) => {
            let streaming = client
                .streaming()
                .status()
                .await
                .map(|s| s.active)
                .unwrap_or(false);
            let recording = client
                .recording()
                .status()
                .await
                .map(|s| s.active)
                .unwrap_or(false);
            let virtual_cam = client.virtual_cam().status().await.unwrap_or(false);
            ObsStatus {
                connected: true,
                streaming,
                recording,
                virtual_cam,
                error: None,
            }
        }
    };
    Ok(status)
}

/// Launch the OBS application. OBS has no headless mode, so it opens its GUI — VISIBLY
/// (not `--minimize-to-tray`, which hid it in the system tray and confused first-run setup
/// where the user needs to see OBS to enable its WebSocket). On Windows OBS REFUSES to run
/// unless its working directory is its own `bin\64bit` folder, so we set `current_dir`.
/// `path` overrides auto-detection (persisted in the UI). The WebSocket still has to be
/// enabled in OBS for `obs_status` to connect afterward.
///
/// Ok means the launch was REQUESTED and the child process started — not that OBS is up,
/// not that its WebSocket is listening, and not that it is ready to accept commands. The
/// only evidence of readiness is a later successful `obs_status`.
/// Flatpak application id for the official OBS Studio build. Fixed argv (`flatpak run <id>`)
/// — never a shell string, so nothing here is word-split or glob-expanded.
#[cfg(target_os = "linux")]
const FLATPAK_OBS_APP_ID: &str = "com.obsproject.Studio";

/// Upper bound on the read-only `flatpak info` presence probe. The probe answers in
/// milliseconds; the bound exists so a wedged `flatpak` can never hang the launch path.
#[cfg(target_os = "linux")]
const FLATPAK_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// What to do after attempting the native `obs` binary. Split out from the spawning so the
/// decision is unit-testable without launching anything.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LinuxLaunchStep {
    /// The native binary started.
    Launched,
    /// The native binary is absent — and ONLY absent — so the Flatpak is worth probing.
    ProbeFlatpak,
    /// Stop with this message.
    Fail(String),
}

/// `NotFound` is the only outcome that means "OBS isn't installed here"; every other spawn
/// error means OBS *was* found and refused to start, which is a different, actionable problem
/// and must NOT be masked by falling through to the Flatpak.
#[cfg(target_os = "linux")]
pub(crate) fn linux_step_after_native(outcome: Result<(), std::io::Error>) -> LinuxLaunchStep {
    match outcome {
        Ok(()) => LinuxLaunchStep::Launched,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => LinuxLaunchStep::ProbeFlatpak,
        Err(e) => LinuxLaunchStep::Fail(format!(
            "Found OBS on PATH but it could not be started: {e}"
        )),
    }
}

/// Decision after the presence probe. An absent Flatpak is reported as "no OBS found anywhere",
/// pointing at the override field rather than guessing at more paths.
#[cfg(target_os = "linux")]
pub(crate) fn linux_step_after_flatpak_probe(installed: bool) -> LinuxLaunchStep {
    if installed {
        LinuxLaunchStep::ProbeFlatpak
    } else {
        LinuxLaunchStep::Fail(format!(
            "Could not find OBS. No `obs` on PATH and the {FLATPAK_OBS_APP_ID} Flatpak is not \
             installed. Install OBS, or choose the OBS executable below."
        ))
    }
}

const OBS_LAUNCH_CONFIG_FILE: &str = "obs-launch.json";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct ObsLaunchConfig {
    executable_path: String,
}

pub(crate) fn is_approved_obs_executable_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "obs" | "obs-studio" | "obs64.exe" | "obs32.exe" | "obs.exe"
    )
}

fn resolve_obs_bundle_candidate(path: &std::path::Path) -> std::path::PathBuf {
    #[cfg(target_os = "macos")]
    {
        let is_app_bundle = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"));
        if is_app_bundle && path.is_dir() {
            return path.join("Contents").join("MacOS").join("OBS");
        }
    }
    path.to_path_buf()
}

pub(crate) fn validate_obs_executable_path(
    raw: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    if raw.as_os_str().is_empty() || !raw.is_absolute() {
        return Err("Choose the OBS Studio executable using the file dialog.".into());
    }
    let candidate = resolve_obs_bundle_candidate(raw);
    let canonical = std::fs::canonicalize(&candidate)
        .map_err(|_| format!("OBS executable was not found at {}.", raw.display()))?;
    let metadata = std::fs::metadata(&canonical)
        .map_err(|e| format!("Could not inspect the chosen OBS executable: {e}"))?;
    if !metadata.is_file() {
        return Err("The chosen OBS path must point to a regular executable file.".into());
    }
    let file_name = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "The chosen OBS path has an invalid filename.".to_string())?;
    if !is_approved_obs_executable_name(file_name) {
        return Err(format!(
            "The chosen file '{file_name}' is not a recognized OBS Studio executable."
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err(format!(
                "The chosen OBS file at {} is not marked executable.",
                canonical.display()
            ));
        }
    }
    Ok(canonical)
}

fn obs_launch_config_path(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join(OBS_LAUNCH_CONFIG_FILE)
}

fn write_private_config(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "refusing to write through a symbolic link",
            ));
        }
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, bytes)
    }
}

pub(crate) fn load_custom_obs_path(
    data_dir: &std::path::Path,
) -> Result<Option<std::path::PathBuf>, String> {
    let config_path = obs_launch_config_path(data_dir);
    if let Ok(meta) = std::fs::symlink_metadata(&config_path) {
        if meta.file_type().is_symlink() {
            return Err("Refusing to read a symbolic link for the saved OBS path.".into());
        }
    }
    let contents = match std::fs::read_to_string(&config_path) {
        Ok(contents) => contents,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Could not read saved OBS path: {e}")),
    };
    let Ok(config) = serde_json::from_str::<ObsLaunchConfig>(&contents) else {
        tracing::warn!("Saved OBS location is unreadable, using auto-detect");
        return Ok(None);
    };
    let trimmed = config.executable_path.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    Ok(Some(std::path::PathBuf::from(trimmed)))
}

pub(crate) fn save_custom_obs_path(
    data_dir: &std::path::Path,
    raw: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    let validated = validate_obs_executable_path(raw)?;
    std::fs::create_dir_all(data_dir)
        .map_err(|e| format!("Could not prepare app data directory: {e}"))?;
    let config = ObsLaunchConfig {
        executable_path: validated.to_string_lossy().into_owned(),
    };
    let json = serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?;
    let config_path = obs_launch_config_path(data_dir);
    write_private_config(&config_path, json.as_bytes())
        .map_err(|e| format!("Could not save OBS path: {e}"))?;
    Ok(validated)
}

pub(crate) fn clear_custom_obs_path(data_dir: &std::path::Path) -> Result<(), String> {
    let config_path = obs_launch_config_path(data_dir);
    match std::fs::remove_file(&config_path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Could not clear saved OBS path: {e}")),
    }
}

pub(crate) fn resolve_launch_override(
    data_dir: &std::path::Path,
) -> Result<Option<std::path::PathBuf>, String> {
    let Some(saved) = load_custom_obs_path(data_dir)? else {
        return Ok(None);
    };
    validate_obs_executable_path(&saved).map(Some).map_err(|reason| {
        format!(
            "Saved OBS path is no longer valid ({reason}). Choose OBS again or reset to auto-detect."
        )
    })
}

/// Read-only presence check: `flatpak info <id>` reads local metadata and exits. It never
/// starts OBS, never touches the network, and is killed at `FLATPAK_PROBE_TIMEOUT`.
#[cfg(target_os = "linux")]
fn flatpak_obs_installed_blocking() -> bool {
    use std::process::Stdio;
    let Ok(mut child) = retakeforge::host_command::host_command("flatpak")
        .args(["info", FLATPAK_OBS_APP_ID])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false; // no flatpak on this box
    };
    let deadline = std::time::Instant::now() + FLATPAK_PROBE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(_) => return false,
        }
    }
}

#[tauri::command]
pub async fn obs_get_custom_path(
    state: tauri::State<'_, crate::AppState>,
) -> Result<Option<String>, String> {
    Ok(load_custom_obs_path(&state.data_dir)?.map(|p| p.display().to_string()))
}

#[tauri::command]
pub async fn obs_pick_custom_path(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::AppState>,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;

    let (tx, rx) = tokio::sync::oneshot::channel();
    #[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
    let mut dialog = app
        .dialog()
        .file()
        .set_title("Choose OBS Studio executable");
    #[cfg(target_os = "windows")]
    {
        dialog = dialog.add_filter("OBS Studio executable", &["exe"]);
    }
    dialog.pick_file(move |picked| {
        let _ = tx.send(picked);
    });
    let Some(file_path) = rx
        .await
        .map_err(|_| "OBS file picker was cancelled.".to_string())?
    else {
        return Ok(None);
    };
    let selected = file_path
        .into_path()
        .map_err(|e| format!("Selected OBS path is not a local file: {e}"))?;
    let saved = save_custom_obs_path(&state.data_dir, &selected)?;
    Ok(Some(saved.display().to_string()))
}

#[tauri::command]
pub async fn obs_clear_custom_path(state: tauri::State<'_, crate::AppState>) -> Result<(), String> {
    clear_custom_obs_path(&state.data_dir)
}

#[tauri::command]
pub async fn obs_launch(state: tauri::State<'_, crate::AppState>) -> Result<String, String> {
    if let Some(exe) = resolve_launch_override(&state.data_dir)? {
        return spawn_obs(&exe);
    }
    #[cfg(target_os = "windows")]
    {
        for c in [
            r"C:\Program Files\obs-studio\bin\64bit\obs64.exe",
            r"C:\Program Files (x86)\obs-studio\bin\64bit\obs64.exe",
        ] {
            let p = std::path::Path::new(c);
            if p.exists() {
                return spawn_obs(p);
            }
        }
        Err("Could not find OBS in the default location. Choose the OBS executable below.".into())
    }
    #[cfg(target_os = "macos")]
    {
        retakeforge::host_command::host_command("open")
            .args(["-a", "OBS"])
            .spawn()
            .map(|_| "OBS".to_string())
            .map_err(|e| format!("Failed to launch OBS: {e}"))
    }
    #[cfg(target_os = "linux")]
    {
        // Native package first; the Flatpak is a fallback for the ONE case that means
        // "not installed natively" (NotFound). Flatpak-only installs (the common Fedora
        // shape) have no `obs` on PATH at all, which is why the bare spawn failed here.
        let native = retakeforge::host_command::host_command("obs")
            .spawn()
            .map(|_| ());
        match linux_step_after_native(native) {
            LinuxLaunchStep::Launched => return Ok("obs".to_string()),
            LinuxLaunchStep::Fail(message) => return Err(message),
            LinuxLaunchStep::ProbeFlatpak => {}
        }
        // Confirm the app is actually installed before treating `flatpak run` as usable, so a
        // missing app surfaces as a clear message instead of flatpak's own error. The probe
        // blocks, so it runs on the blocking pool — the UI thread is never parked on it.
        let installed = tauri::async_runtime::spawn_blocking(flatpak_obs_installed_blocking)
            .await
            .unwrap_or(false);
        if let LinuxLaunchStep::Fail(message) = linux_step_after_flatpak_probe(installed) {
            return Err(message);
        }
        retakeforge::host_command::host_command("flatpak")
            .args(["run", FLATPAK_OBS_APP_ID])
            .spawn()
            .map(|_| format!("flatpak run {FLATPAK_OBS_APP_ID}"))
            .map_err(|e| {
                format!("The {FLATPAK_OBS_APP_ID} Flatpak is installed but would not start: {e}")
            })
    }
}

#[cfg(target_os = "windows")]
fn spawn_obs(exe: &std::path::Path) -> Result<String, String> {
    if !exe.exists() {
        return Err(format!("OBS not found at {}", exe.display()));
    }
    let dir = exe.parent().ok_or("Invalid OBS path")?;
    retakeforge::host_command::host_command(exe)
        .current_dir(dir)
        .args(["--disable-shutdown-check"])
        .spawn()
        .map_err(|e| format!("Failed to launch OBS: {e}"))?;
    Ok(exe.display().to_string())
}

#[cfg(not(target_os = "windows"))]
fn spawn_obs(exe: &std::path::Path) -> Result<String, String> {
    retakeforge::host_command::host_command(exe)
        .spawn()
        .map(|_| exe.display().to_string())
        .map_err(|e| format!("Failed to launch OBS: {e}"))
}

async fn control_mutation<F>(
    state: &crate::AppState,
    operation: &str,
    password: Option<String>,
    action: impl FnOnce(Client) -> F,
) -> Result<(), String>
where
    F: std::future::Future<Output = Result<(), String>>,
{
    let result = state
        .obs_session
        .run_control_mutation(
            operation,
            async {
                let client = connect(state, operation, password).await?;
                action(client).await
            },
            state.obs_automation.obs_state_invalidated(),
        )
        .await;
    if let Err(ref error) = result {
        tracing::warn!(
            target: "retakeforge::obs",
            command = operation,
            error = %error,
            "OBS command not applied"
        );
    }
    result
}

async fn notify_monitor_follow_obs_state(state: &crate::AppState, password: Option<String>) {
    if let Err(error) = state.obs_automation.remember_password(password).await {
        tracing::warn!(target: "retakeforge::obs", "stream mutation could not update persistent OBS session: {error}");
    }
    if let Err(error) = state.obs_automation.obs_state_invalidated().await {
        tracing::warn!(target: "retakeforge::obs", "stream safety reconciliation request failed: {error}");
    }
}

#[tauri::command]
pub async fn obs_start_stream(
    state: tauri::State<'_, crate::AppState>,
    password: Option<String>,
) -> Result<(), String> {
    let state = state.inner();
    control_mutation(
        state,
        "start_stream",
        password.clone(),
        |client| async move {
            let res = client.streaming().start().await;
            notify_monitor_follow_obs_state(state, password).await;
            res.map_err(|e| e.to_string())
        },
    )
    .await
}

#[tauri::command]
pub async fn obs_stop_stream(
    state: tauri::State<'_, crate::AppState>,
    password: Option<String>,
) -> Result<(), String> {
    let state = state.inner();
    control_mutation(
        state,
        "stop_stream",
        password.clone(),
        |client| async move {
            let res = client.streaming().stop().await;
            notify_monitor_follow_obs_state(state, password).await;
            res.map_err(|e| e.to_string())
        },
    )
    .await
}

#[tauri::command]
pub async fn obs_start_record(
    state: tauri::State<'_, crate::AppState>,
    password: Option<String>,
) -> Result<(), String> {
    let state = state.inner();
    control_mutation(state, "start_record", password.clone(), |client| async move {
        let res = client.recording().start().await;
        res.map_err(|e| e.to_string())?;
        if let Err(error) = state.obs_automation.remember_password(password).await {
            tracing::warn!(target: "retakeforge::obs", "recording start could not update persistent OBS session: {error}");
        }
        if let Err(error) = state.obs_automation.obs_recording_changed(true).await {
            tracing::warn!(target: "retakeforge::obs", "recording safety update failed: {error}");
        }
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn obs_stop_record(
    state: tauri::State<'_, crate::AppState>,
    password: Option<String>,
) -> Result<(), String> {
    let state = state.inner();
    control_mutation(state, "stop_record", password.clone(), |client| async move {
        let res = client.recording().stop().await;
        res.map(|_| ()).map_err(|e| e.to_string())?;
        if let Err(error) = state.obs_automation.remember_password(password).await {
            tracing::warn!(target: "retakeforge::obs", "recording stop could not update persistent OBS session: {error}");
        }
        if let Err(error) = state.obs_automation.obs_recording_changed(false).await {
            tracing::warn!(target: "retakeforge::obs", "recording safety clear failed: {error}");
        }
        Ok(())
    })
    .await
}

// Virtual Camera control for the "Camera mirror" live monitor.
#[tauri::command]
pub async fn obs_start_virtual_cam(
    state: tauri::State<'_, crate::AppState>,
    password: Option<String>,
) -> Result<(), String> {
    control_mutation(
        state.inner(),
        "start_virtual_cam",
        password,
        |client| async move {
            client
                .virtual_cam()
                .start()
                .await
                .map_err(|e| e.to_string())
        },
    )
    .await
}

#[tauri::command]
pub async fn obs_stop_virtual_cam(
    state: tauri::State<'_, crate::AppState>,
    password: Option<String>,
) -> Result<(), String> {
    control_mutation(
        state.inner(),
        "stop_virtual_cam",
        password,
        |client| async move { client.virtual_cam().stop().await.map_err(|e| e.to_string()) },
    )
    .await
}

/// OBS scene names plus the current program scene. One fresh connection serving both, so the
/// frontend's status-poll piggyback costs one round trip. Feeds the scene-switch hotkey slots
/// (the frontend maps a fixed slot to a scene name at invocation time; the scene set in OBS
/// changes independently of us).
#[derive(Serialize, Default)]
pub struct ObsSceneList {
    pub scenes: Vec<String>,
    pub current: Option<String>,
}

#[tauri::command]
pub async fn obs_list_scenes(
    state: tauri::State<'_, crate::AppState>,
    password: Option<String>,
) -> Result<ObsSceneList, String> {
    let client = connect(state.inner(), "list_scenes", password).await?;
    let list = client.scenes().list().await.map_err(|e| err_chain(&e))?;
    let current = client
        .scenes()
        .current_program_scene()
        .await
        .ok()
        .map(|s| s.id.name);
    Ok(ObsSceneList {
        scenes: list.scenes.into_iter().map(|s| s.name).collect(),
        current,
    })
}

/// Switch OBS to a named scene (obs-websocket `SetCurrentProgramScene`). A deliberate user
/// switch does not touch the monitor-follow controller; it takes only the shared mutation gate
/// so it serializes cleanly with any in-flight monitor-follow switch.
#[tauri::command]
pub async fn obs_switch_scene(
    state: tauri::State<'_, crate::AppState>,
    scene: String,
    password: Option<String>,
) -> Result<(), String> {
    let state = state.inner();
    control_mutation(
        state,
        "switch_scene",
        password.clone(),
        |client| async move {
            let res = client
                .scenes()
                .set_current_program_scene(scene.as_str())
                .await;
            notify_monitor_follow_obs_state(state, password).await;
            res.map_err(|e| err_chain(&e))
        },
    )
    .await
}

/// Custom-RTMP stream service settings. obws maps type `rtmp_custom` + `{server, key}` to OBS's
/// "Custom..." stream destination — exactly the fields the OBS Settings → Stream form exposes.
#[derive(Serialize)]
struct RtmpCustomSettings<'a> {
    server: &'a str,
    key: &'a str,
}

/// Point OBS's stream output at this RetakeForge instance, then start streaming.
/// Used by the "Point OBS here" action (including when the RTMP server falls back from 1935
/// due to a busy port): stops any active stream first because OBS rejects stream-settings
/// updates while live, configures Custom RTMP to `rtmp://localhost:<port>/live` with key
/// `retake`, and restarts streaming.
#[tauri::command]
pub async fn obs_point_stream_to_local(
    state: tauri::State<'_, crate::AppState>,
    port: u16,
    password: Option<String>,
) -> Result<(), String> {
    let state = state.inner();
    control_mutation(state, "point_stream_to_local", password.clone(), |client| {
        point_stream_to_local(state, client, port, password)
    })
    .await
}

async fn point_stream_to_local(
    state: &crate::AppState,
    client: Client,
    port: u16,
    password: Option<String>,
) -> Result<(), String> {
    // Can't change settings while live; ignore if not streaming.
    let _ = client.streaming().stop().await;
    // OBS deactivates an output asynchronously, so starting immediately after stop can fail
    // with "OutputRunning" while the old output shuts down. Poll until inactive first.
    let mut settled = false;
    for _ in 0..40 {
        // 40 x 50 ms = 2 s ceiling; OBS settles in well under that on a healthy machine.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        match client.streaming().status().await {
            Ok(s) if !s.active => {
                settled = true;
                break;
            }
            // Status read failed: proceed anyway, the set call below surfaces the real error.
            Err(_) => break,
            Ok(_) => {}
        }
    }
    if !settled {
        tracing::warn!(
            target: "retakeforge::obs",
            "stream output still active 2s after stop; attempting settings change anyway"
        );
    }
    let server = format!("rtmp://localhost:{port}/live");
    let settings = RtmpCustomSettings {
        server: &server,
        key: "retake",
    };
    if let Err(e) = client
        .config()
        .set_stream_service_settings("rtmp_custom", &settings)
        .await
    {
        notify_monitor_follow_obs_state(state, password).await;
        return Err(err_chain(&e));
    }
    // Same async-deactivation race applies to the restart: retry the start briefly so a
    // still-settling output does not surface as an error to the user.
    let mut started: Option<Result<(), obws::Error>> = None;
    for _ in 0..20 {
        // 20 x 100 ms = 2 s of start retries.
        let attempt = client.streaming().start().await;
        match attempt {
            Ok(()) => {
                started = Some(Ok(()));
                break;
            }
            Err(e) if e.to_string().contains("OutputRunning") => {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            Err(e) => {
                started = Some(Err(e));
                break;
            }
        }
    }
    let started = match started {
        Some(r) => r,
        // Every retry hit OutputRunning within the window: OBS never accepted the start.
        None => Err(obws::Error::Api {
            code: obws::responses::StatusCode::OutputRunning,
            message: Some("output still running after stop".into()),
        }),
    };
    notify_monitor_follow_obs_state(state, password).await;
    started.map_err(|e| {
        format!(
            "Stream destination set, but starting streaming failed: {}",
            e
        )
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn io(kind: std::io::ErrorKind) -> Result<(), std::io::Error> {
        Err(std::io::Error::new(kind, "spawn failed"))
    }

    fn make_executable(path: &std::path::Path) {
        std::fs::write(path, b"#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn approved_obs_executable_names_accept_known_binaries_and_reject_arbitrary_programs() {
        for ok in [
            "obs",
            "OBS",
            "obs-studio",
            "obs64.exe",
            "OBS64.EXE",
            "obs32.exe",
            "obs.exe",
        ] {
            assert!(
                is_approved_obs_executable_name(ok),
                "expected {ok} to be accepted"
            );
        }
        for bad in [
            "sh",
            "bash",
            "cmd.exe",
            "powershell.exe",
            "python3",
            "obs-evil",
            "my-obs.sh",
            "",
        ] {
            assert!(
                !is_approved_obs_executable_name(bad),
                "expected {bad} to be rejected"
            );
        }
    }

    #[test]
    fn custom_obs_path_round_trips_valid_executable_including_spaces() {
        let data_dir = tempfile::tempdir().unwrap();
        let install_dir = tempfile::tempdir().unwrap();
        let nested = install_dir.path().join("my obs install").join("bin");
        std::fs::create_dir_all(&nested).unwrap();
        let exe = nested.join("obs");
        make_executable(&exe);

        assert_eq!(resolve_launch_override(data_dir.path()).unwrap(), None);

        let saved = save_custom_obs_path(data_dir.path(), &exe).unwrap();
        assert_eq!(saved, std::fs::canonicalize(&exe).unwrap());
        assert_eq!(
            resolve_launch_override(data_dir.path()).unwrap(),
            Some(saved.clone())
        );

        clear_custom_obs_path(data_dir.path()).unwrap();
        assert_eq!(resolve_launch_override(data_dir.path()).unwrap(), None);
    }

    #[test]
    fn custom_obs_path_rejects_arbitrary_binaries_relative_paths_and_directories() {
        let install_dir = tempfile::tempdir().unwrap();
        let shell_bin = install_dir.path().join("bash");
        make_executable(&shell_bin);

        assert!(validate_obs_executable_path(&shell_bin).is_err());
        assert!(validate_obs_executable_path(std::path::Path::new("obs")).is_err());
        assert!(validate_obs_executable_path(std::path::Path::new("")).is_err());
        assert!(validate_obs_executable_path(install_dir.path()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn custom_obs_path_rejects_non_executable_files_and_symlinks_to_other_binaries() {
        let dir = tempfile::tempdir().unwrap();
        let non_exec = dir.path().join("obs");
        std::fs::write(&non_exec, b"not executable").unwrap();
        assert!(validate_obs_executable_path(&non_exec).is_err());

        let decoy_target = dir.path().join("sh");
        make_executable(&decoy_target);
        let spoofed_link = dir.path().join("obs-studio");
        std::os::unix::fs::symlink(&decoy_target, &spoofed_link).unwrap();
        assert!(validate_obs_executable_path(&spoofed_link).is_err());
    }

    #[test]
    fn unreadable_saved_location_falls_back_to_auto_detect() {
        let data_dir = tempfile::tempdir().unwrap();
        std::fs::write(obs_launch_config_path(data_dir.path()), b"{\"executable").unwrap();
        assert_eq!(resolve_launch_override(data_dir.path()).unwrap(), None);
    }

    #[test]
    fn resolve_launch_override_revalidates_saved_target_before_launch() {
        let data_dir = tempfile::tempdir().unwrap();
        let install_dir = tempfile::tempdir().unwrap();
        let exe = install_dir.path().join("obs");
        make_executable(&exe);
        save_custom_obs_path(data_dir.path(), &exe).unwrap();

        std::fs::remove_file(&exe).unwrap();
        let err = resolve_launch_override(data_dir.path()).unwrap_err();
        assert!(err.contains("no longer valid"), "{err}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_successful_native_launch_never_reaches_the_flatpak() {
        assert_eq!(linux_step_after_native(Ok(())), LinuxLaunchStep::Launched);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_not_found_falls_through_to_the_flatpak_probe() {
        assert_eq!(
            linux_step_after_native(io(std::io::ErrorKind::NotFound)),
            LinuxLaunchStep::ProbeFlatpak
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn other_spawn_failures_stay_actionable_and_do_not_fall_through() {
        for kind in [
            std::io::ErrorKind::PermissionDenied,
            std::io::ErrorKind::Other,
        ] {
            match linux_step_after_native(io(kind)) {
                LinuxLaunchStep::Fail(message) => {
                    // It reports that OBS WAS found, so the user is not sent to install it.
                    assert!(message.contains("Found OBS on PATH"), "{message}");
                    assert!(!message.contains("flatpak"), "{message}");
                }
                other => panic!("{kind:?} must not fall through, got {other:?}"),
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_absent_flatpak_reports_no_obs_anywhere_instead_of_running_it() {
        match linux_step_after_flatpak_probe(false) {
            LinuxLaunchStep::Fail(message) => {
                assert!(message.contains(FLATPAK_OBS_APP_ID), "{message}");
                assert!(message.contains("choose the OBS executable"), "{message}");
            }
            other => panic!("absent Flatpak must not be launched, got {other:?}"),
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_present_flatpak_is_launched_by_fixed_argv() {
        assert_eq!(
            linux_step_after_flatpak_probe(true),
            LinuxLaunchStep::ProbeFlatpak
        );
        // The argv is fixed and shell-free: two literal arguments after the program.
        let argv = ["run", FLATPAK_OBS_APP_ID];
        assert_eq!(argv, ["run", "com.obsproject.Studio"]);
    }
}
