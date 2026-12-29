//! The folder in which an export keeps its intermediate files.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

const PREFIX: &str = "retakeforge-export-";
/// Locked while the export runs. The system lets go of the lock when the app ends in any way.
const LOCK: &str = "in-use";
pub(super) const FLV: &str = "video.flv";
pub(super) const CHAPTERS: &str = "chapters.txt";

pub(super) struct WorkingFolder {
    path: PathBuf,
    lock: Option<File>,
}

impl WorkingFolder {
    pub(super) fn new(parent: &Path) -> io::Result<Self> {
        fs::create_dir_all(parent)?;
        let folder = crate::media_backend::export_scratch_dir(PREFIX, Some(parent))?;
        let lock = File::create(folder.path().join(LOCK))?;
        // Some network drives know no locks. Then nothing ever removes a leftover from there.
        let _ = lock.try_lock();
        Ok(Self {
            path: folder.keep(),
            lock: Some(lock),
        })
    }

    pub(super) fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for WorkingFolder {
    fn drop(&mut self) {
        drop(self.lock.take());
        remove(&self.path);
    }
}

/// Removes the files that an export makes, one by one, and the folder if nothing else is in it.
fn remove(folder: &Path) {
    for name in [FLV, CHAPTERS, LOCK] {
        let _ = fs::remove_file(folder.join(name));
    }
    let _ = fs::remove_dir(folder);
}

/// Removes what exports left behind when the app was killed or the computer lost power. An export
/// that runs in another window keeps its files. Returns how many were removed.
pub fn remove_leftovers(parent: &Path) -> usize {
    let Ok(entries) = fs::read_dir(parent) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let ours = entry.file_name().to_string_lossy().starts_with(PREFIX)
            && entry.file_type().is_ok_and(|kind| kind.is_dir());
        if !ours {
            continue;
        }
        let folder = entry.path();
        // Without this file the folder holds nothing yet: it is made before all others.
        let Ok(lock) = File::options().write(true).open(folder.join(LOCK)) else {
            continue;
        };
        if lock.try_lock().is_ok() {
            drop(lock);
            remove(&folder);
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_leftovers_of_our_own_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("export");
        assert_eq!(remove_leftovers(&parent), 0);

        let running = WorkingFolder::new(&parent).unwrap();
        fs::write(running.join(FLV), b"in work").unwrap();
        // As after a kill: the files are there and nobody holds the lock.
        let mut killed = WorkingFolder::new(&parent).unwrap();
        fs::write(killed.join(FLV), b"left behind").unwrap();
        drop(killed.lock.take());
        let left = killed.path.clone();
        std::mem::forget(killed);
        // Somebody put a file of their own into another leftover.
        let mut mixed = WorkingFolder::new(&parent).unwrap();
        fs::write(mixed.join("notes.txt"), b"mine").unwrap();
        drop(mixed.lock.take());
        let kept = mixed.join("notes.txt");
        std::mem::forget(mixed);
        let other = parent.join("something-else");
        fs::create_dir(&other).unwrap();
        fs::write(other.join(FLV), b"not ours").unwrap();

        remove_leftovers(&parent);
        assert!(!left.exists());
        assert!(running.join(FLV).exists());
        assert!(kept.exists() && other.join(FLV).exists());

        let path = running.path.clone();
        drop(running);
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_with_our_name_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let theirs = dir.path().join("theirs");
        fs::create_dir(&theirs).unwrap();
        for name in [FLV, LOCK] {
            fs::write(theirs.join(name), b"x").unwrap();
        }
        let parent = dir.path().join("export");
        fs::create_dir(&parent).unwrap();
        std::os::unix::fs::symlink(&theirs, parent.join(format!("{PREFIX}link"))).unwrap();
        assert_eq!(remove_leftovers(&parent), 0);
        assert!(theirs.join(FLV).exists());
    }
}
