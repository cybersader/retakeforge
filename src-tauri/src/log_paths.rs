//! Where the log file and the log-filter file live.
//!
//! The previous rule used `current_dir().parent().join("logs")`, assuming the process always
//! started in `src-tauri/`. When launched from the repo root (`bun start` or packaged binaries),
//! that wrote logs to the parent of the repository, so the repo's `logs/` went stale and
//! `logs/log-filter` was ignored, suppressing targeted diagnostics at the default `info` level.
//!
//! Resolution is explicit, ordered, and has no cwd-parent guess:
//!
//! 1. `RETAKEFORGE_LOG_DIR`: operator override, used verbatim.
//! 2. cwd is `src-tauri/` (contains `Cargo.toml` and parent has a `src-tauri/` child) ->
//!    the repo root's `logs/`.
//! 3. cwd is a repo root (contains a `src-tauri/` child) -> its own `logs/`.
//! 4. Otherwise the app is installed/packaged: the platform per-user data directory for this
//!    app's identifier, `logs/`. Never writes beside the executable, which may sit in a
//!    read-only prefix.
//!
//! Both the log destination and the filter file resolve from the same root so a filter written
//! next to an existing log is always the one read.

use std::path::{Path, PathBuf};

/// Matches `tauri.conf.json`'s bundle identifier, which is what the app-data directory is named
/// after. Kept as a constant so the installed-launch rule and the app's own data directory agree.
pub const APP_IDENTIFIER: &str = "com.retakeforge.app";

/// Which rule produced the root. Logged at startup so a surprising destination is self-explaining.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogRootKind {
    /// `RETAKEFORGE_LOG_DIR`.
    Override,
    /// Launched from `src-tauri/`; logs go to the repo root.
    RepoFromSrcTauri,
    /// Launched from the repo root.
    RepoRoot,
    /// Installed / packaged launch: per-user application data.
    InstalledData,
    /// No repo marker and no usable data directory. The caller still gets a path it can create.
    Fallback,
}

impl LogRootKind {
    pub fn as_str(self) -> &'static str {
        match self {
            LogRootKind::Override => "RETAKEFORGE_LOG_DIR override",
            LogRootKind::RepoFromSrcTauri => "repo root (launched from src-tauri)",
            LogRootKind::RepoRoot => "repo root",
            LogRootKind::InstalledData => "installed app data directory",
            LogRootKind::Fallback => "fallback (working directory)",
        }
    }
}

/// The filesystem facts the resolver needs, injected so the rules are deterministically testable
/// without touching a real filesystem or a real environment.
pub trait LogEnv {
    /// Does `path` exist as a directory?
    fn is_dir(&self, path: &Path) -> bool;
    /// Does `path` exist as a file?
    fn is_file(&self, path: &Path) -> bool;
    fn var(&self, key: &str) -> Option<String>;
}

/// The real environment.
pub struct SystemLogEnv;

impl LogEnv for SystemLogEnv {
    fn is_dir(&self, path: &Path) -> bool {
        path.is_dir()
    }
    fn is_file(&self, path: &Path) -> bool {
        path.is_file()
    }
    fn var(&self, key: &str) -> Option<String> {
        std::env::var(key).ok().filter(|value| !value.is_empty())
    }
}

/// The per-user application data directory for this app, following each platform's convention.
/// `None` when the platform's variables are unset, in which case the caller falls back rather
/// than inventing a location.
pub(crate) fn platform_app_data(env: &impl LogEnv) -> Option<PathBuf> {
    if cfg!(target_os = "windows") {
        return env
            .var("APPDATA")
            .map(|base| Path::new(&base).join(APP_IDENTIFIER));
    }
    if cfg!(target_os = "macos") {
        return env.var("HOME").map(|base| {
            Path::new(&base)
                .join("Library")
                .join("Application Support")
                .join(APP_IDENTIFIER)
        });
    }
    if let Some(base) = env.var("XDG_DATA_HOME") {
        return Some(Path::new(&base).join(APP_IDENTIFIER));
    }
    env.var("HOME").map(|base| {
        Path::new(&base)
            .join(".local")
            .join("share")
            .join(APP_IDENTIFIER)
    })
}

/// Resolve the directory that holds `retakeforge.log.*` AND `log-filter`.
pub fn resolve_log_root(cwd: &Path, env: &impl LogEnv) -> (PathBuf, LogRootKind) {
    if let Some(explicit) = env.var("RETAKEFORGE_LOG_DIR") {
        return (PathBuf::from(explicit), LogRootKind::Override);
    }
    // Launched from `src-tauri/`: the crate directory itself is not a log location, but its parent
    // is a repo root only if it actually contains this `src-tauri`.
    if cwd.file_name().is_some_and(|name| name == "src-tauri")
        && env.is_file(&cwd.join("Cargo.toml"))
    {
        if let Some(parent) = cwd.parent() {
            if env.is_dir(&parent.join("src-tauri")) {
                return (parent.join("logs"), LogRootKind::RepoFromSrcTauri);
            }
        }
    }
    // Launched from the repo root.
    if env.is_dir(&cwd.join("src-tauri")) {
        return (cwd.join("logs"), LogRootKind::RepoRoot);
    }
    // Installed / packaged: per-user application data, never beside a possibly read-only binary.
    if let Some(data) = platform_app_data(env) {
        return (data.join("logs"), LogRootKind::InstalledData);
    }
    (cwd.join("logs"), LogRootKind::Fallback)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};

    #[derive(Default)]
    struct FakeEnv {
        dirs: HashSet<PathBuf>,
        files: HashSet<PathBuf>,
        vars: HashMap<String, String>,
    }

    impl FakeEnv {
        fn repo(root: &str) -> Self {
            let mut env = Self::default();
            env.dirs.insert(Path::new(root).join("src-tauri"));
            env.files
                .insert(Path::new(root).join("src-tauri").join("Cargo.toml"));
            env
        }
        fn with_var(mut self, key: &str, value: &str) -> Self {
            self.vars.insert(key.to_string(), value.to_string());
            self
        }
    }

    impl LogEnv for FakeEnv {
        fn is_dir(&self, path: &Path) -> bool {
            self.dirs.contains(path)
        }
        fn is_file(&self, path: &Path) -> bool {
            self.files.contains(path)
        }
        fn var(&self, key: &str) -> Option<String> {
            self.vars.get(key).cloned()
        }
    }

    #[test]
    fn repo_root_launch_logs_inside_the_repo() {
        // The reported defect: this used to resolve to the repo's PARENT.
        let env = FakeEnv::repo("/w/retake-studio");
        let (root, kind) = resolve_log_root(Path::new("/w/retake-studio"), &env);
        assert_eq!(root, Path::new("/w/retake-studio/logs"));
        assert_eq!(kind, LogRootKind::RepoRoot);
    }

    #[test]
    fn src_tauri_launch_logs_at_the_repo_root() {
        let env = FakeEnv::repo("/w/retake-studio");
        let (root, kind) = resolve_log_root(Path::new("/w/retake-studio/src-tauri"), &env);
        assert_eq!(root, Path::new("/w/retake-studio/logs"));
        assert_eq!(kind, LogRootKind::RepoFromSrcTauri);
    }

    #[test]
    fn installed_launch_uses_app_data_not_the_parent_of_the_working_directory() {
        // No repo marker anywhere: an installed binary started from an arbitrary directory.
        let env = FakeEnv::default().with_var("XDG_DATA_HOME", "/home/u/.local/share");
        let (root, kind) = resolve_log_root(Path::new("/home/u/Videos"), &env);
        assert_eq!(kind, LogRootKind::InstalledData);
        assert!(
            root.ends_with(Path::new(APP_IDENTIFIER).join("logs")),
            "{root:?}"
        );
        // Never the parent of the working directory, which is what the old rule produced.
        assert_ne!(root, Path::new("/home/logs"));
    }

    #[test]
    fn a_directory_merely_named_src_tauri_is_not_a_repo() {
        // `src-tauri` with no Cargo.toml and no sibling marker must not claim the parent.
        let env = FakeEnv::default().with_var("HOME", "/home/u");
        let (root, kind) = resolve_log_root(Path::new("/elsewhere/src-tauri"), &env);
        assert_eq!(kind, LogRootKind::InstalledData);
        assert_ne!(root, Path::new("/elsewhere/logs"));
    }

    #[test]
    fn an_explicit_override_wins_and_is_used_verbatim() {
        let env = FakeEnv::repo("/w/retake-studio").with_var("RETAKEFORGE_LOG_DIR", "/tmp/rf-logs");
        let (root, kind) = resolve_log_root(Path::new("/w/retake-studio"), &env);
        assert_eq!(root, Path::new("/tmp/rf-logs"));
        assert_eq!(kind, LogRootKind::Override);
    }

    #[test]
    fn with_no_repo_and_no_platform_variables_it_stays_under_the_working_directory() {
        let env = FakeEnv::default();
        let (root, kind) = resolve_log_root(Path::new("/srv/app"), &env);
        assert_eq!(root, Path::new("/srv/app/logs"));
        assert_eq!(kind, LogRootKind::Fallback);
    }

    #[test]
    fn the_filter_file_and_the_log_file_share_one_root() {
        // The filter is read from `<root>/log-filter`; the appender writes `<root>/retakeforge.log.*`.
        let env = FakeEnv::repo("/w/retake-studio");
        let (root, _) = resolve_log_root(Path::new("/w/retake-studio/src-tauri"), &env);
        assert_eq!(
            root.join("log-filter"),
            Path::new("/w/retake-studio/logs/log-filter")
        );
    }
}
