//! Decides where saved clips and exported copies live.
//!
//! Save, Private Review and Remote Clip Sharing all ask here, in both launchers, so none of
//! them can look in a folder the others do not use. The order is the environment variable if
//! it is set, then `<user data folder>/retakeforge/<name>`.
//!
//! A clip must outlive the session that saved it, so a folder that may be thrown away is
//! refused. HOME alone cannot tell a normal account from a throwaway one, because every normal
//! install keeps its clips under HOME. Two facts can:
//! - the folder is inside a temporary folder (`TMPDIR`, `/tmp` or `/var/tmp`), or
//! - the launcher that created a throwaway profile named it in `RETAKEFORGE_DISPOSABLE_PROFILE`.
//!
//! A clip also stays on this computer until somebody shares it. On Windows and macOS, folders that
//! OneDrive, iCloud and similar services copy to the internet are refused, because saving a clip
//! is not permission to upload it, and those services may remove the local copy to save space.
//! For the same reason Windows clips go to the local data folder, not the roaming one.
//!
//! `scripts/pilot-hdmi-launch.sh` does both. It points HOME and TMPDIR at the same new folder
//! and names that folder, so either check still protects clips if the other one changes.
use crate::delay::save_wire::Disabled;
use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};

const LIBRARY_ENV: &str = "RETAKEFORGE_DVR_LIBRARY_DIR";
const EXPORTS_ENV: &str = "RETAKEFORGE_DVR_EXPORT_DIR";
const DISPOSABLE_ENV: &str = "RETAKEFORGE_DISPOSABLE_PROFILE";

/// What this computer and its environment say, read once at startup.
pub(crate) struct Places {
    library: Option<OsString>,
    exports: Option<OsString>,
    data: Option<PathBuf>,
    home: Option<PathBuf>,
    disposable: Vec<PathBuf>,
    synced: Vec<PathBuf>,
}

/// Folders that a common service may upload. A service that uses another folder is not noticed.
fn synced_folders(home: Option<&Path>) -> Vec<PathBuf> {
    let (vars, names): (&[&str], &[&str]) = if cfg!(target_os = "windows") {
        (
            // A company can copy the roaming data folder to its server.
            &[
                "OneDrive",
                "OneDriveConsumer",
                "OneDriveCommercial",
                "APPDATA",
            ],
            &["OneDrive", "iCloudDrive", "Dropbox", "Google Drive"],
        )
    } else if cfg!(target_os = "macos") {
        // iCloud can also copy Desktop and Documents, and nothing in the path shows it.
        (
            &[],
            &[
                "Library/Mobile Documents",
                "Library/CloudStorage",
                "Desktop",
                "Documents",
                "Dropbox",
            ],
        )
    } else {
        (&[], &[])
    };
    let from_vars = vars.iter().filter_map(std::env::var_os).map(PathBuf::from);
    let from_home = home
        .into_iter()
        .flat_map(|home| names.iter().map(|name| home.join(name)));
    from_vars.chain(from_home).collect()
}

impl Places {
    fn read(data: Option<PathBuf>, home: Option<PathBuf>) -> Self {
        let mut disposable = vec![std::env::temp_dir()];
        #[cfg(unix)]
        disposable.extend(["/tmp".into(), "/var/tmp".into()]);
        #[cfg(target_os = "macos")]
        disposable.push("/var/folders".into());
        #[cfg(windows)]
        disposable.extend(std::env::var_os("SystemRoot").map(|p| PathBuf::from(p).join("Temp")));
        disposable.extend(std::env::var_os(DISPOSABLE_ENV).map(PathBuf::from));
        Self {
            library: std::env::var_os(LIBRARY_ENV),
            exports: std::env::var_os(EXPORTS_ENV),
            synced: synced_folders(home.as_deref()),
            data,
            home,
            disposable,
        }
    }

    fn folder(&self, chosen: &Option<OsString>, name: &str) -> Result<PathBuf, Disabled> {
        let folder = match chosen.as_ref().filter(|p| !p.is_empty()) {
            Some(chosen) => PathBuf::from(chosen),
            None => self.data_folder()?.join("retakeforge").join(name),
        };
        self.check(&folder)?;
        Ok(folder)
    }

    fn data_folder(&self) -> Result<PathBuf, Disabled> {
        let usable =
            |p: &&PathBuf| p.is_absolute() && !p.components().any(|c| c == Component::ParentDir);
        let data = match self.data.as_ref().filter(usable) {
            Some(data) => data.clone(),
            // The pilot script ignores an XDG_DATA_HOME it cannot trust in the same way.
            None if cfg!(target_os = "linux") => self
                .home
                .as_ref()
                .filter(usable)
                .ok_or(Disabled::LibraryUnconfigured)?
                .join(".local/share"),
            None => return Err(Disabled::LibraryUnconfigured),
        };
        Ok(real_path(data))
    }

    fn check(&self, folder: &Path) -> Result<(), Disabled> {
        if !folder.is_absolute()
            || folder.parent().is_none()
            || folder.components().any(|c| c == Component::ParentDir)
        {
            return Err(Disabled::LibraryInvalid);
        }
        #[cfg(target_os = "linux")]
        let inside = |p: &PathBuf| {
            !p.as_os_str().is_empty()
                && (folder.starts_with(p) || p.canonicalize().is_ok_and(|p| folder.starts_with(p)))
        };
        #[cfg(not(target_os = "linux"))]
        let inside = |p: &PathBuf| !p.as_os_str().is_empty() && within(folder, p);
        #[cfg(not(target_os = "linux"))]
        {
            let lex = |p: &PathBuf| !p.as_os_str().is_empty() && within_written(folder, p);
            if self.disposable.iter().any(lex) {
                return Err(Disabled::LibraryTemporary);
            }
            if self.synced.iter().any(lex) {
                return Err(Disabled::LibrarySynced);
            }
        }
        if self.disposable.iter().any(inside) {
            return Err(Disabled::LibraryTemporary);
        }
        // This gives a clear reason. The library still opens every part without following links.
        let link = |p: &Path| p.symlink_metadata().is_ok_and(|m| m.is_symlink());
        if folder.ancestors().any(link) {
            return Err(Disabled::LibraryLinked);
        }
        if self.synced.iter().any(inside) {
            return Err(Disabled::LibrarySynced);
        }
        Ok(())
    }
}

/// Lexical case-insensitive containment check that performs no filesystem calls.
#[cfg(not(target_os = "linux"))]
fn within_written(folder: &Path, place: &Path) -> bool {
    let norm = |p: &Path| PathBuf::from(plain(p.to_owned()).to_string_lossy().to_lowercase());
    norm(folder).starts_with(norm(place))
}

/// These systems usually ignore upper and lower case, and Windows also has short names such as
/// `RUNNER~1`, so compare the real paths as well as the written ones.
#[cfg(not(target_os = "linux"))]
fn within(folder: &Path, place: &Path) -> bool {
    if within_written(folder, place) {
        return true;
    }
    let forms = |p: &Path| {
        [p.to_owned(), real_path(p.to_owned())]
            .map(|p| PathBuf::from(plain(p).to_string_lossy().to_lowercase()))
    };
    let places = forms(place);
    forms(folder)
        .iter()
        .any(|f| places.iter().any(|p| f.starts_with(p)))
}

/// True when either folder contains the other (or both name the same folder).
pub(crate) fn paths_overlap(a: &Path, b: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        a.starts_with(b) || b.starts_with(a)
    }
    #[cfg(not(target_os = "linux"))]
    {
        within(a, b) || within(b, a)
    }
}

/// Windows answers with `\\?\C:\...`. Give people and comparisons the ordinary form.
pub(crate) fn plain(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if let Some(short) = path.to_str().and_then(|p| p.strip_prefix(r"\\?\")) {
        if short.as_bytes().get(1) == Some(&b':') {
            return short.into();
        }
    }
    path
}

/// Some systems link /home or the data folder itself. Follow those links once, so that only
/// the folders RetakeForge creates have to be free of links.
fn real_path(path: PathBuf) -> PathBuf {
    for parent in path.ancestors() {
        if let (Ok(real), Ok(rest)) = (parent.canonicalize(), path.strip_prefix(parent)) {
            return plain(real).join(rest);
        }
    }
    path
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClipFolders {
    pub library: Result<PathBuf, Disabled>,
    pub exports: Result<PathBuf, Disabled>,
}

impl ClipFolders {
    pub fn for_app<R: tauri::Runtime>(paths: &tauri::path::PathResolver<R>) -> Self {
        let data = if cfg!(windows) {
            paths.local_data_dir()
        } else {
            paths.data_dir()
        };
        let folders = Self::resolve(&Places::read(data.ok(), paths.home_dir().ok()));
        for (name, folder) in [("clip", &folders.library), ("export", &folders.exports)] {
            match folder {
                Ok(_) => tracing::info!(folder = name, "The {name} folder is ready"),
                Err(reason) => {
                    tracing::warn!(name: "rf.folder_unavailable", folder=name, code=?reason)
                }
            }
        }
        folders
    }

    fn resolve(places: &Places) -> Self {
        Self {
            library: places.folder(&places.library, "dvr-library"),
            exports: places.folder(&places.exports, "exports"),
        }
    }

    /// What a normal start would choose if this were the user's data folder.
    #[cfg(test)]
    pub fn in_data_folder(data: &Path) -> Self {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
        let mut places = Places::read(Some(data.to_owned()), home.map(PathBuf::from));
        (places.library, places.exports) = (None, None);
        Self::resolve(&places)
    }

    /// What a normal start would choose when `RETAKEFORGE_DVR_EXPORT_DIR` points to `export`.
    #[cfg(test)]
    pub fn with_export_override(data: &Path, export: &Path) -> Self {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
        let mut places = Places::read(Some(data.to_owned()), home.map(PathBuf::from));
        places.library = None;
        places.exports = Some(export.as_os_str().to_owned());
        Self::resolve(&places)
    }

    /// Sharing can reach the folder before the first Save does, so it must be just as private.
    pub fn shared_library(&self) -> Result<PathBuf, String> {
        self.shared_library_with(crate::delay::prepare_library)
    }

    fn shared_library_with(
        &self,
        prepare: impl FnOnce(&Path) -> io::Result<()>,
    ) -> Result<PathBuf, String> {
        self.library
            .clone()
            .and_then(|root| {
                prepare(&root).map_err(|_| Disabled::LibraryInvalid)?;
                Ok(root)
            })
            .map_err(|reason| format!("Clips cannot be shared. {}", explain(reason, "clip")))
    }

    /// For an app state with no clip folders of its own.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn none() -> Self {
        Self {
            library: Err(Disabled::LibraryUnconfigured),
            exports: Err(Disabled::LibraryUnconfigured),
        }
    }
}

/// Says why a folder cannot be used, without printing a private path on a shared screen.
pub(crate) fn explain(reason: Disabled, name: &str) -> String {
    match reason {
        Disabled::LibraryUnconfigured => {
            format!("Your user data folder was not found, so there is no {name} folder.")
        }
        Disabled::LibraryTemporary => {
            format!("The {name} folder is inside a temporary folder that may be erased.")
        }
        Disabled::LibraryLinked => {
            format!("The path to the {name} folder contains a link. Choose the real folder.")
        }
        Disabled::LibrarySynced => format!(
            "The {name} folder is inside a folder that OneDrive, iCloud or a similar service may \
             upload. Choose a folder that stays on this computer."
        ),
        Disabled::LibraryInUse => {
            format!("Another copy of RetakeForge Replay is using the {name} folder.")
        }
        Disabled::PlatformUnsupported if name == "export" => {
            "Exporting a copy does not work on this system. The clip stays saved in Replay.".into()
        }
        Disabled::PlatformUnsupported => "Saving clips does not work on this system.".into(),
        Disabled::LibraryInvalid | Disabled::NotPilot => format!(
            "The {name} folder could not be opened. It must be a full path to a folder that only \
             your account can open, on a permanent drive."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Test folders are temporary, so each test says which folders count as disposable.
    fn places(home: &Path) -> Places {
        Places {
            library: None,
            exports: None,
            data: Some(home.join("data")),
            home: Some(home.to_owned()),
            disposable: vec![],
            synced: vec![],
        }
    }

    fn tmp() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let real = plain(dir.path().canonicalize().unwrap());
        (dir, real)
    }

    #[test]
    fn a_normal_start_keeps_clips_in_the_user_data_folder() {
        let (_dir, home) = tmp();
        let folders = ClipFolders::resolve(&places(&home));
        // HOME is not disposable by itself: this is every ordinary install.
        assert_eq!(
            folders.library,
            Ok(home.join("data/retakeforge/dvr-library"))
        );
        assert_eq!(folders.exports, Ok(home.join("data/retakeforge/exports")));
        assert!(!home.join("data").exists(), "resolving creates nothing");

        let empty = Places {
            library: Some("".into()),
            exports: Some("".into()),
            ..places(&home)
        };
        assert_eq!(ClipFolders::resolve(&empty), folders);

        let chosen = Places {
            library: Some(home.join("clips").into()),
            exports: Some(home.join("copies").into()),
            ..places(&home)
        };
        let folders = ClipFolders::resolve(&chosen);
        assert_eq!(folders.library, Ok(home.join("clips")));
        assert_eq!(folders.exports, Ok(home.join("copies")));
    }

    #[test]
    fn a_missing_data_folder_is_reported() {
        let none = Places {
            data: None,
            home: None,
            ..places(Path::new("/"))
        };
        assert_eq!(ClipFolders::resolve(&none), ClipFolders::none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_untrusted_data_folder_falls_back_like_the_pilot_script() {
        let (_dir, home) = tmp();
        for data in ["relative".into(), home.join("data/../clips")] {
            let folders = ClipFolders::resolve(&Places {
                data: Some(data),
                ..places(&home)
            });
            assert_eq!(
                folders.library,
                Ok(home.join(".local/share/retakeforge/dvr-library"))
            );
        }
        let script = include_str!("../../scripts/pilot-hdmi-launch.sh");
        for shared in [
            "persistent_data=$HOME/.local/share",
            "$persistent_data/retakeforge/dvr-library}",
            "$persistent_data/retakeforge/exports}",
        ] {
            assert!(script.contains(shared), "{shared}");
        }
    }

    #[test]
    fn the_throwaway_pilot_profile_never_receives_clips() {
        let (_dir, pilot) = tmp();
        // The script names the profile and also makes it TMPDIR. Either one is enough.
        for disposable in [vec![pilot.clone()], vec![pilot.parent().unwrap().into()]] {
            let folders = ClipFolders::resolve(&Places {
                disposable: disposable.clone(),
                ..places(&pilot)
            });
            assert_eq!(folders.library, Err(Disabled::LibraryTemporary));
            assert_eq!(folders.exports, Err(Disabled::LibraryTemporary));
            let chosen = ClipFolders::resolve(&Places {
                library: Some(pilot.join("clips").into()),
                disposable,
                ..places(&pilot)
            });
            assert_eq!(chosen.library, Err(Disabled::LibraryTemporary));
        }
        let script = include_str!("../../scripts/pilot-hdmi-launch.sh");
        assert!(script.contains(&format!("export {DISPOSABLE_ENV}=\"$pilot\"")));
        assert!(script.contains("export HOME=\"$pilot\" TMPDIR=\"$pilot\""));
    }

    #[test]
    fn temporary_relative_parent_and_root_folders_are_refused() {
        let (_dir, home) = tmp();
        let live = |library: PathBuf| {
            let mut places = Places::read(None, None);
            places.library = Some(library.into());
            places.exports = None;
            ClipFolders::resolve(&places).library
        };
        assert_eq!(
            live(std::env::temp_dir().join("clips")),
            Err(Disabled::LibraryTemporary)
        );
        assert_eq!(live(home.join("clips")), Err(Disabled::LibraryTemporary));
        #[cfg(unix)]
        for path in ["/tmp/clips", "/var/tmp/clips"] {
            assert_eq!(live(path.into()), Err(Disabled::LibraryTemporary));
        }
        for path in ["/", "relative", "./clips", "/srv/../clips"] {
            assert_eq!(live(path.into()), Err(Disabled::LibraryInvalid), "{path}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn links_inside_the_clip_path_are_refused() {
        use std::os::unix::fs::symlink;
        let (_dir, home) = tmp();
        let elsewhere = home.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        fs::create_dir(home.join("data")).unwrap();
        symlink(&elsewhere, home.join("data/retakeforge")).unwrap();
        assert_eq!(
            ClipFolders::resolve(&places(&home)).library,
            Err(Disabled::LibraryLinked)
        );
        let chosen = Places {
            library: Some(home.join("data/retakeforge/clips").into()),
            ..places(&home)
        };
        assert_eq!(
            ClipFolders::resolve(&chosen).library,
            Err(Disabled::LibraryLinked)
        );

        // A system that links /home or the data folder still has one real clip folder.
        symlink(&elsewhere, home.join("linked data")).unwrap();
        let linked = Places {
            data: Some(home.join("linked data")),
            ..places(&home)
        };
        assert_eq!(
            ClipFolders::resolve(&linked).library,
            Ok(elsewhere.join("retakeforge/dvr-library"))
        );
        let trap = Places {
            disposable: vec![elsewhere],
            ..linked
        };
        assert_eq!(
            ClipFolders::resolve(&trap).library,
            Err(Disabled::LibraryTemporary)
        );
    }

    #[test]
    fn folders_that_a_cloud_service_uploads_are_refused() {
        let (_dir, home) = tmp();
        let cloud = home.join("OneDrive - Club");
        fs::create_dir(&cloud).unwrap();
        let refused = |library: PathBuf| {
            ClipFolders::resolve(&Places {
                library: Some(library.into()),
                synced: vec![cloud.clone()],
                ..places(&home)
            })
            .library
        };
        assert_eq!(refused(cloud.join("clips")), Err(Disabled::LibrarySynced));
        let beside = home.join("OneDrive - Club clips");
        assert_eq!(refused(beside.clone()), Ok(beside));
        // Linux has no such list, and its behavior has not changed.
        let listed = synced_folders(Some(&home));
        assert_eq!(listed.is_empty(), cfg!(target_os = "linux"));
        #[cfg(not(target_os = "linux"))]
        {
            let other_case = home.join("ONEDRIVE - club/clips");
            assert_eq!(refused(other_case), Err(Disabled::LibrarySynced));
        }
        #[cfg(target_os = "macos")]
        for name in [
            "Library/Mobile Documents",
            "Library/CloudStorage",
            "Documents",
        ] {
            assert!(listed.contains(&home.join(name)), "{name}");
        }
        #[cfg(windows)]
        for place in [
            home.join("OneDrive"),
            std::env::var_os("APPDATA").unwrap().into(),
        ] {
            assert!(listed.contains(&place), "{}", place.display());
        }
    }

    #[test]
    fn both_launchers_and_sharing_use_the_same_folder() {
        let (_dir, home) = tmp();
        let folders = ClipFolders::resolve(&places(&home));
        let expected = home.join("data/retakeforge/dvr-library");
        let studio = crate::AppState::with_clip_folders(home.join("app"), folders.clone());
        assert_eq!(studio.clip_folders, folders);
        let shared = studio.clip_folders.shared_library_with(|root| {
            assert_eq!(root, expected);
            Ok(())
        });
        assert_eq!(shared, Ok(expected));

        // Each launcher has its own setup. Neither may choose a folder of its own.
        let main = include_str!("main.rs");
        assert_eq!(main.matches("ClipFolders::for_app(app.path())").count(), 2);
        for source in [
            main,
            include_str!("remote_share_ipc.rs"),
            include_str!("delay/save.rs"),
            include_str!("delay/save_store.rs"),
        ] {
            assert!(!source.contains(LIBRARY_ENV) && !source.contains(EXPORTS_ENV));
        }
    }

    #[test]
    fn sharing_says_why_the_folder_is_unavailable() {
        let folders = ClipFolders {
            library: Err(Disabled::LibraryTemporary),
            ..ClipFolders::none()
        };
        let message = folders
            .shared_library_with(|_| panic!("must not create a refused folder"))
            .unwrap_err();
        assert!(message.contains("temporary folder"), "{message}");
        assert!(!explain(Disabled::PlatformUnsupported, "export").contains("only on Linux"));
    }

    #[test]
    fn overlapping_clip_and_export_folders_are_detected() {
        let (_dir, home) = tmp();
        let lib = home.join("dvr-library");
        assert!(paths_overlap(&lib, &lib));
        assert!(paths_overlap(&lib.join("exports"), &lib));
        assert!(paths_overlap(&lib, &lib.join("exports")));
        assert!(!paths_overlap(&home.join("exports"), &lib));
        #[cfg(not(target_os = "linux"))]
        assert!(paths_overlap(&home.join("DVR-LIBRARY/exports"), &lib));
    }
}
