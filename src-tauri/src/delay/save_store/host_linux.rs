//! The shared names for what Linux already did. See `Backing` and `fd_path` for the reasons.
use super::{fd_path, Store};
use std::ffi::OsStr;
use std::fs::{File, Permissions};
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub(super) fn dir_path(dir: &File) -> io::Result<PathBuf> {
    Ok(fd_path(dir))
}

/// Paths go through the open handle, so they cannot lead anywhere else.
pub(super) fn at(_dir: &File, _path: &Path) -> io::Result<()> {
    Ok(())
}

pub(super) fn mount(file: &File) -> io::Result<u64> {
    Store::mount(file)
}

pub(super) fn is_private(dir: &File) -> io::Result<bool> {
    Ok(dir.metadata()?.mode() & 0o077 == 0)
}

pub(super) fn make_private(dir: &File) -> io::Result<()> {
    dir.set_permissions(Permissions::from_mode(0o700))
}

pub(super) fn sync_pin(dir: &File) -> io::Result<()> {
    dir.sync_all()
}

pub(super) fn sync_folder(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

pub(super) fn lock(root: &File) -> io::Result<Option<File>> {
    root.try_lock().map_err(io::Error::from)?;
    Ok(None)
}

pub(super) fn leftover(name: &OsStr) -> bool {
    super::is_save_temp(name)
}
