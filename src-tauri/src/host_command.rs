//! The one way RetakeForge starts another program, such as FFmpeg or OBS.
//!
//! Inside the AppImage, the start script points GTK, GStreamer and other libraries at the copies in the
//! file. Those settings are for RetakeForge only: OBS would load the wrong plugins with them, and a program
//! that keeps running would hold the mounted file open through its working folder. The start script,
//! `scripts/appimage/AppRun`, lists what it changed. This module gives each program the person's own values.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::process::Command;

/// Names of the variables the start script changed, separated by spaces. Absent outside the AppImage.
const CHANGED: &str = "RETAKEFORGE_HOST_ENV";
/// Prefix for the person's own value of a changed variable. Absent when they had none.
const ORIGINAL: &str = "RETAKEFORGE_HOST_";
/// Set by the AppImage runtime. A program that is an AppImage itself would mistake them for its own.
const RUNTIME: [&str; 4] = ["APPDIR", "APPIMAGE", "ARGV0", "OWD"];

/// Like [`Command::new`], with the environment the program would have had without the AppImage.
pub fn host_command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    restore(&mut command, |name| std::env::var_os(name));
    command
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

#[cfg(test)]
mod tests {
    use super::*;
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
