//! The one way RetakeForge starts another program, such as FFmpeg or OBS.
//!
//! Inside the AppImage, the start script points GTK, GStreamer and other libraries at the copies in the
//! file. Those settings are for RetakeForge only: OBS would load the wrong plugins with them, and a program
//! that keeps running would hold the mounted file open through its working folder. The start script,
//! `scripts/appimage/AppRun`, lists what it changed. This module gives each program the person's own values.
//!
//! The app can also set a variable for itself with [`set_for_app_only`]. Other programs never see it.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;

/// Names of the variables the start script changed, separated by spaces. Absent outside the AppImage.
const CHANGED: &str = "RETAKEFORGE_HOST_ENV";
/// Prefix for the person's own value of a changed variable. Absent when they had none.
const ORIGINAL: &str = "RETAKEFORGE_HOST_";
/// Set by the AppImage runtime. A program that is an AppImage itself would mistake them for its own.
const RUNTIME: [&str; 4] = ["APPDIR", "APPIMAGE", "ARGV0", "OWD"];

/// Variables the app set for itself. The person had no value for any of them.
static APP_ONLY: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// True inside the AppImage, which brings its own WebKit and GStreamer.
pub fn in_appimage() -> bool {
    std::env::var_os(CHANGED).is_some()
}

/// Sets a variable for this app and its WebKit helpers, but not for programs such as FFmpeg and OBS.
/// Does nothing when the person already set it.
///
/// # Safety
/// Call this before any other thread starts, because changing the environment is not thread-safe.
pub unsafe fn set_for_app_only(name: &'static str, value: &str) {
    if std::env::var_os(name).is_some() {
        return;
    }
    // SAFETY: the caller promises that no other thread is running.
    unsafe { std::env::set_var(name, value) };
    APP_ONLY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(name);
}

/// Like [`Command::new`], with the environment the program would have had without the AppImage and
/// without the variables the app set for itself.
pub fn host_command(program: impl AsRef<OsStr>) -> Command {
    let program = program.as_ref();
    #[cfg(target_os = "windows")]
    let (mut command, refreshed_path) = {
        if is_bare_command(program) {
            let merged = windows_live_path();
            if !merged.is_empty() {
                let resolved = resolve_windows_program(program, &merged);
                let cmd = match resolved {
                    Some(path) => Command::new(path),
                    None => Command::new(program),
                };
                (cmd, Some(merged))
            } else {
                (Command::new(program), None)
            }
        } else {
            (Command::new(program), None)
        }
    };
    #[cfg(not(target_os = "windows"))]
    let mut command = Command::new(program);
    #[cfg(target_os = "windows")]
    if let Some(path) = refreshed_path {
        command.env("PATH", path);
    }
    for name in APP_ONLY.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        command.env_remove(name);
    }
    restore(&mut command, |name| std::env::var_os(name));
    command
}

#[cfg(any(target_os = "windows", test))]
fn is_bare_command(program: &OsStr) -> bool {
    let text = program.to_string_lossy();
    !text.is_empty() && !text.contains(['/', '\\', ':'])
}

#[cfg(any(target_os = "windows", test))]
fn is_windows_abs_path(entry: &str) -> bool {
    let bytes = entry.as_bytes();
    (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/'))
        || (entry.starts_with("\\\\") && entry.len() > 2)
}

#[cfg(any(target_os = "windows", test))]
fn split_windows_path(raw: &str) -> Vec<&str> {
    raw.split(';')
        .map(|entry| entry.trim().trim_matches('"').trim())
        .filter(|entry| is_windows_abs_path(entry))
        .collect()
}

/// Combines live Machine and User Registry `PATH` with the current process `PATH` so a program
/// installed while RetakeForge is running (such as FFmpeg via winget) is found without restarting
/// or signing out. Machine comes before User (Windows standard), followed by any extra process
/// directories. Empty or relative entries are dropped so the working directory is never searched.
#[cfg(any(target_os = "windows", test))]
pub fn merge_windows_path(
    process: Option<&str>,
    machine: Option<&str>,
    user: Option<&str>,
) -> String {
    let mut seen = std::collections::HashSet::new();
    let mut merged = Vec::new();
    for source in [machine, user, process].into_iter().flatten() {
        for entry in split_windows_path(source) {
            let key = entry.trim_end_matches(['\\', '/']).to_ascii_lowercase();
            if seen.insert(key) {
                merged.push(entry);
            }
        }
    }
    merged.join(";")
}

#[cfg(target_os = "windows")]
fn windows_live_path() -> String {
    let machine = read_windows_registry_path(
        HKEY_LOCAL_MACHINE,
        "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment",
    );
    let user = read_windows_registry_path(HKEY_CURRENT_USER, "Environment");
    let process = std::env::var_os("PATH").map(|value| value.to_string_lossy().into_owned());
    merge_windows_path(process.as_deref(), machine.as_deref(), user.as_deref())
}

#[cfg(target_os = "windows")]
fn resolve_windows_program(program: &OsStr, merged_path: &str) -> Option<PathBuf> {
    let name = program.to_string_lossy();
    let filename = if name.to_ascii_lowercase().ends_with(".exe") {
        name.into_owned()
    } else {
        format!("{name}.exe")
    };
    for dir in split_windows_path(merged_path) {
        let candidate = std::path::Path::new(dir).join(&filename);
        if candidate.is_file()
            || std::fs::symlink_metadata(&candidate).is_ok_and(|meta| !meta.is_dir())
        {
            return Some(candidate);
        }
    }
    None
}

#[cfg(target_os = "windows")]
const HKEY_CURRENT_USER: *mut core::ffi::c_void =
    (-2147483647i32 as isize) as *mut core::ffi::c_void;
#[cfg(target_os = "windows")]
const HKEY_LOCAL_MACHINE: *mut core::ffi::c_void =
    (-2147483646i32 as isize) as *mut core::ffi::c_void;
#[cfg(target_os = "windows")]
const RRF_RT_REG_SZ: u32 = 0x0000_0002;
#[cfg(target_os = "windows")]
const RRF_RT_REG_EXPAND_SZ: u32 = 0x0000_0004;
#[cfg(target_os = "windows")]
const RRF_NOEXPAND: u32 = 0x1000_0000;
#[cfg(target_os = "windows")]
const ERROR_SUCCESS: u32 = 0;

#[cfg(target_os = "windows")]
fn read_windows_registry_path(root: *mut core::ffi::c_void, subkey: &str) -> Option<String> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(
            hkey: *mut core::ffi::c_void,
            lp_sub_key: *const u16,
            lp_value: *const u16,
            dw_flags: u32,
            pdw_type: *mut u32,
            pv_data: *mut core::ffi::c_void,
            pcb_data: *mut u32,
        ) -> u32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn ExpandEnvironmentStringsW(lp_src: *const u16, lp_dst: *mut u16, n_size: u32) -> u32;
    }

    let wide = |s: &str| -> Vec<u16> { OsStr::new(s).encode_wide().chain(Some(0)).collect() };
    let subkey_w = wide(subkey);
    let value_w = wide("Path");
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND;
    let mut byte_len: u32 = 0;
    // SAFETY: querying the required buffer size with null output pointer.
    let status = unsafe {
        RegGetValueW(
            root,
            subkey_w.as_ptr(),
            value_w.as_ptr(),
            flags,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut byte_len,
        )
    };
    if status != ERROR_SUCCESS || byte_len == 0 {
        return None;
    }
    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2) + 1];
    let mut actual = (buf.len() * 2) as u32;
    // SAFETY: `buf` is allocated with `actual` bytes for `RegGetValueW`.
    let status = unsafe {
        RegGetValueW(
            root,
            subkey_w.as_ptr(),
            value_w.as_ptr(),
            flags,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut actual,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    buf.truncate(nul);
    buf.push(0);

    // SAFETY: querying expanded string length with null destination buffer.
    let needed = unsafe { ExpandEnvironmentStringsW(buf.as_ptr(), std::ptr::null_mut(), 0) };
    if needed == 0 {
        return Some(
            OsString::from_wide(&buf[..buf.len().saturating_sub(1)])
                .to_string_lossy()
                .into_owned(),
        );
    }
    let mut expanded = vec![0u16; needed as usize + 1];
    // SAFETY: `expanded` has capacity `needed + 1` UTF-16 code units.
    let written = unsafe {
        ExpandEnvironmentStringsW(buf.as_ptr(), expanded.as_mut_ptr(), expanded.len() as u32)
    };
    if written == 0 || written as usize > expanded.len() {
        return Some(
            OsString::from_wide(&buf[..buf.len().saturating_sub(1)])
                .to_string_lossy()
                .into_owned(),
        );
    }
    let end = expanded
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(written.saturating_sub(1) as usize);
    Some(
        OsString::from_wide(&expanded[..end])
            .to_string_lossy()
            .into_owned(),
    )
}

fn restore(command: &mut Command, var: impl Fn(&str) -> Option<OsString>) {
    let Some(changed) = var(CHANGED) else {
        return;
    };
    for name in changed.to_string_lossy().split_whitespace() {
        let original = format!("{ORIGINAL}{name}");
        match var(&original) {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
        command.env_remove(original);
    }
    command.env_remove(CHANGED);
    for name in RUNTIME {
        command.env_remove(name);
    }
    let folder = ["OWD", "HOME"]
        .into_iter()
        .filter_map(&var)
        .map(PathBuf::from)
        .find(|path| path.is_absolute() && path.is_dir());
    command.current_dir(folder.unwrap_or_else(|| PathBuf::from("/")));
}

/// An app opened from the Finder does not get the folders of Homebrew, where FFmpeg usually is.
/// An empty or relative entry would mean the current folder, so only absolute ones stay.
#[cfg(any(target_os = "macos", all(test, unix)))]
pub fn with_homebrew(path: &OsStr) -> OsString {
    let homebrew = ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from);
    let mut folders: Vec<_> = std::env::split_paths(path)
        .filter(|folder| folder.is_absolute())
        .collect();
    for folder in homebrew {
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    std::env::join_paths(folders).unwrap_or_else(|_| path.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn the_search_path_never_contains_the_current_folder() {
        for (before, after) in [
            ("", "/opt/homebrew/bin:/usr/local/bin"),
            (
                ":/usr/bin::bin:./x:/bin:",
                "/usr/bin:/bin:/opt/homebrew/bin:/usr/local/bin",
            ),
            (
                "/usr/local/bin:/usr/bin",
                "/usr/local/bin:/usr/bin:/opt/homebrew/bin",
            ),
        ] {
            assert_eq!(with_homebrew(OsStr::new(before)), after, "{before:?}");
        }
    }
    use std::collections::HashMap;

    fn changes(vars: &[(&str, &str)]) -> (HashMap<String, Option<String>>, Option<PathBuf>) {
        let vars: HashMap<_, _> = vars.iter().copied().collect();
        let mut command = Command::new("true");
        restore(&mut command, |name| vars.get(name).map(OsString::from));
        let text = |value: &OsStr| value.to_string_lossy().into_owned();
        (
            command
                .get_envs()
                .map(|(name, value)| (text(name), value.map(text)))
                .collect(),
            command.get_current_dir().map(PathBuf::from),
        )
    }

    #[test]
    fn windows_path_merge_orders_machine_user_process_and_drops_relative_entries() {
        let merged = merge_windows_path(
            Some(r"C:\Windows\System32;.;relative\bin;C:\Custom\Bin"),
            Some(r#"C:\Windows\System32\;"C:\Program Files\Tools""#),
            Some(r";C:\Users\Coach\AppData\Local\Microsoft\WinGet\Links;c:\windows\system32"),
        );
        assert_eq!(
            merged,
            r"C:\Windows\System32\;C:\Program Files\Tools;C:\Users\Coach\AppData\Local\Microsoft\WinGet\Links;C:\Custom\Bin"
        );
        assert!(is_bare_command(OsStr::new("ffmpeg")));
        assert!(!is_bare_command(OsStr::new(r"C:\Tools\ffmpeg.exe")));
        assert!(!is_bare_command(OsStr::new("/usr/bin/ffmpeg")));
    }

    #[test]
    fn nothing_changes_outside_the_appimage() {
        let (env, folder) = changes(&[("GTK_PATH", "/mine"), ("OWD", "/"), ("HOME", "/")]);
        assert!(env.is_empty());
        assert_eq!(folder, None);
    }

    #[test]
    fn programs_get_the_persons_own_values_back() {
        let temp = std::env::temp_dir();
        let (env, folder) = changes(&[
            (CHANGED, "GTK_PATH XDG_DATA_DIRS GST_PLUGIN_PATH "),
            ("GTK_PATH", "/tmp/.mount_x/usr/lib/gtk-3.0"),
            ("XDG_DATA_DIRS", "/tmp/.mount_x/usr/share:/mine"),
            ("RETAKEFORGE_HOST_XDG_DATA_DIRS", "/mine"),
            ("RETAKEFORGE_HOST_GST_PLUGIN_PATH", ""),
            ("APPDIR", "/tmp/.mount_x"),
            ("OWD", "/tmp/.mount_x/does-not-exist"),
            ("HOME", temp.to_str().unwrap()),
        ]);
        assert_eq!(env["GTK_PATH"], None);
        assert_eq!(env["XDG_DATA_DIRS"], Some("/mine".into()));
        // An empty value the person set is not the same as no value.
        assert_eq!(env["GST_PLUGIN_PATH"], Some(String::new()));
        for name in ["APPDIR", "APPIMAGE", "ARGV0", "OWD", CHANGED] {
            assert_eq!(env[name], None, "{name}");
        }
        assert_eq!(env["RETAKEFORGE_HOST_XDG_DATA_DIRS"], None);
        assert_eq!(folder, Some(temp));
    }

    #[test]
    fn programs_do_not_get_what_the_app_set_for_itself() {
        const OURS: &str = "RETAKEFORGE_TEST_APP_ONLY";
        const THEIRS: &str = "RETAKEFORGE_TEST_THEIR_OWN";
        // SAFETY: nothing else reads or changes these two test names.
        unsafe {
            std::env::set_var(THEIRS, "mine");
            set_for_app_only(OURS, "1");
            set_for_app_only(THEIRS, "1");
        }
        assert_eq!(std::env::var(OURS).as_deref(), Ok("1"));
        assert_eq!(std::env::var(THEIRS).as_deref(), Ok("mine"));
        let command = host_command("true");
        let changed: Vec<_> = command.get_envs().collect();
        assert!(changed.contains(&(OsStr::new(OURS), None)));
        assert!(changed.iter().all(|(name, _)| *name != THEIRS));
    }

    /// Starting a program any other way would hand it the AppImage's GTK and GStreamer settings.
    #[test]
    fn every_program_is_started_through_this_module() {
        fn check(folder: &std::path::Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                if path.is_dir() {
                    // The command-line tools are not started by the AppImage.
                    if name != "bin" {
                        check(&path, found);
                    }
                    continue;
                }
                if !name.ends_with(".rs") || name.ends_with("tests.rs") || name == "host_command.rs"
                {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                let lines: Vec<_> = text.lines().collect();
                // Test modules start at the left margin and come after the product code.
                let tests = lines.windows(2).position(|pair| {
                    pair[0].starts_with("#[cfg(")
                        && pair[0].contains("test")
                        && pair[1].contains("mod ")
                });
                let product = &lines[..tests.unwrap_or(lines.len())];
                for (index, line) in product.iter().enumerate() {
                    if line.contains("Command::new(") && !line.trim_start().starts_with("//") {
                        found.push(format!("{}:{}", path.display(), index + 1));
                    }
                }
            }
        }
        let mut found = Vec::new();
        check(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut found,
        );
        assert!(found.is_empty(), "use host_command here: {found:#?}");
    }
}
