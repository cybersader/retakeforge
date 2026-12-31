//! What the clip library needs from macOS.
//!
//! macOS has no `/proc/self/fd`, so children are opened by path. Every folder is also held open,
//! and [`at`] proves that the path still leads to the held folder before a clip is acknowledged
//! or read. One gap remains: a program that already runs as the same user could swap a folder
//! between that check and the next call. Such a program can read and delete the clips anyway.
use super::{invalid, Backing};
use std::ffi::{c_int, c_uint, c_void, OsStr};
use std::fs::{self, DirBuilder, File, Permissions};
use std::io::{self, ErrorKind};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

/// `sys/mount.h`: the volume says it is removable. The pinned libc crate does not list it.
const MNT_REMOVABLE: u32 = 0x0000_0200;

fn open_folder(path: &Path) -> io::Result<File> {
    let dir = File::options()
        .read(true)
        // Refuses a link anywhere in the path (macOS 11 and later). Adding O_NOFOLLOW as well
        // is an error.
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY)
        .open(path)?;
    // Older systems ignore that flag, so look at every part as well.
    for part in path.ancestors() {
        if part.symlink_metadata()?.is_symlink() {
            return Err(invalid());
        }
    }
    at(&dir, path)?;
    Ok(dir)
}

impl Backing {
    fn check(self, dir: &File) -> io::Result<()> {
        #[cfg(test)]
        if matches!(self, Self::TemporaryFixture) {
            return Ok(());
        }
        let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
        // SAFETY: dir stays open and fstatfs initializes stat on success.
        let stat = unsafe {
            if libc::fstatfs(dir.as_raw_fd(), stat.as_mut_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            stat.assume_init()
        };
        let name: Vec<u8> = stat
            .f_fstypename
            .iter()
            .take_while(|c| **c != 0)
            .map(|c| *c as u8)
            .collect();
        let flags = stat.f_flags;
        // Only Apple's own local file systems have links, owners and a full flush. A volume that
        // ignores ownership would let every account read the clips.
        if !matches!(name.as_slice(), b"apfs" | b"hfs")
            || flags & libc::MNT_LOCAL as u32 == 0
            || flags & libc::MNT_IGNORE_OWNERSHIP as u32 != 0
            || flags & MNT_REMOVABLE != 0
        {
            return Err(invalid());
        }
        Ok(())
    }

    fn create(self, parent: &File, path: &Path) -> io::Result<()> {
        self.check(parent)?;
        match DirBuilder::new().mode(0o700).create(path) {
            Ok(()) => parent.sync_all(),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub(super) fn child(
        self,
        parent: &File,
        name: &OsStr,
        _export: bool,
        create: bool,
    ) -> io::Result<File> {
        let path = dir_path(parent)?.join(name);
        match open_folder(&path) {
            Err(e) if create && e.kind() == ErrorKind::NotFound => (),
            result => return result,
        }
        self.create(parent, &path)?;
        open_folder(&path)
    }

    fn walk(self, path: &Path, create: bool) -> io::Result<File> {
        match open_folder(path) {
            Err(e) if create && e.kind() == ErrorKind::NotFound => (),
            result => return result,
        }
        let parent = self.walk(path.parent().ok_or_else(invalid)?, create)?;
        self.create(&parent, path)?;
        open_folder(path)
    }

    pub(super) fn open_dir(self, root: &Path, export: bool, create: bool) -> io::Result<File> {
        if !root.is_absolute()
            || root.parent().is_none()
            || root.components().any(|c| c == Component::ParentDir)
        {
            return Err(invalid());
        }
        let dir = self.walk(root, create)?;
        self.check(&dir)?;
        if export && (dir.metadata()?.mode() & 0o777 != 0o700 || !is_private(&dir)?) {
            return Err(invalid());
        }
        Ok(dir)
    }
}

/// Where the held folder is now.
pub(super) fn dir_path(dir: &File) -> io::Result<PathBuf> {
    let mut buf = [0u8; libc::PATH_MAX as usize];
    // SAFETY: F_GETPATH writes a NUL-terminated path of at most PATH_MAX bytes.
    if unsafe { libc::fcntl(dir.as_raw_fd(), libc::F_GETPATH, buf.as_mut_ptr()) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let len = buf.iter().position(|b| *b == 0).ok_or_else(invalid)?;
    Ok(PathBuf::from(OsStr::from_bytes(&buf[..len])))
}

/// Fails if `path` no longer leads to the folder that is held open.
pub(super) fn at(dir: &File, path: &Path) -> io::Result<()> {
    let (held, found) = (dir.metadata()?, fs::symlink_metadata(path)?);
    if (held.dev(), held.ino()) != (found.dev(), found.ino()) {
        return Err(io::Error::other("a clip folder was moved or replaced"));
    }
    Ok(())
}

pub(super) fn mount(file: &File) -> io::Result<u64> {
    Ok(file.metadata()?.dev())
}

/// Returns the volume ID of the nearest existing parent without creating any folder.
pub(super) fn nearest_existing_mount(path: &Path) -> io::Result<u64> {
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return Err(invalid());
    }
    for ancestor in path.ancestors() {
        match open_folder(ancestor) {
            Ok(dir) => return mount(&dir),
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
    }
    Err(invalid())
}

// An access list can let others in even when the mode is 0700. libc does not declare these.
extern "C" {
    fn acl_get_fd_np(fd: c_int, kind: c_uint) -> *mut c_void;
    fn acl_get_entry(acl: *mut c_void, which: c_int, entry: *mut *mut c_void) -> c_int;
    fn acl_get_tag_type(entry: *mut c_void, tag: *mut c_int) -> c_int;
    fn acl_free(acl: *mut c_void) -> c_int;
}
const ACL_TYPE_EXTENDED: c_uint = 0x100;
const ACL_FIRST_ENTRY: c_int = 0;
const ACL_NEXT_ENTRY: c_int = -1;
const ACL_EXTENDED_DENY: c_int = 2;

fn shared_by_access_list(dir: &File) -> io::Result<bool> {
    // SAFETY: the list is only used until acl_free, and entries point into it. On macOS
    // acl_get_entry returns 0 for each entry and -1 after the last one.
    unsafe {
        let acl = acl_get_fd_np(dir.as_raw_fd(), ACL_TYPE_EXTENDED);
        if acl.is_null() {
            let error = io::Error::last_os_error();
            return match error.kind() {
                ErrorKind::NotFound => Ok(false),
                _ => Err(error),
            };
        }
        let (mut shared, mut which) = (false, ACL_FIRST_ENTRY);
        let mut entry = std::ptr::null_mut();
        while acl_get_entry(acl, which, &mut entry) == 0 {
            let mut tag = 0;
            // Anything except a plain refusal could grant access.
            shared |= acl_get_tag_type(entry, &mut tag) != 0 || tag != ACL_EXTENDED_DENY;
            which = ACL_NEXT_ENTRY;
        }
        acl_free(acl);
        Ok(shared)
    }
}

pub(super) fn is_private(dir: &File) -> io::Result<bool> {
    Ok(dir.metadata()?.mode() & 0o077 == 0 && !shared_by_access_list(dir)?)
}

pub(super) fn make_private(dir: &File) -> io::Result<()> {
    dir.set_permissions(Permissions::from_mode(0o700))?;
    // The folder may have inherited an access list from its parent.
    if !is_private(dir)? {
        return Err(invalid());
    }
    Ok(())
}

/// `sync_all` uses F_FULLFSYNC here, which also asks the drive to empty its own cache. Plain
/// fsync does not. It is an error, not a silent downgrade, if the drive cannot do it.
pub(super) fn sync_pin(dir: &File) -> io::Result<()> {
    dir.sync_all()
}

pub(super) fn sync_folder(dir: &Path) -> io::Result<()> {
    open_folder(dir)?.sync_all()
}

/// The lock is on the folder itself. The system drops it when the app ends for any reason.
pub(super) fn lock(root: &File) -> io::Result<Option<File>> {
    root.try_lock().map_err(io::Error::from)?;
    Ok(None)
}

/// Publishes a staged file into a pinned export folder without replacing an existing file
/// and without following links.
pub(super) fn link_export(
    source: &Path,
    dir: &File,
    pinned_path: &Path,
    configured_path: &Path,
    filename: &str,
) -> io::Result<()> {
    at(dir, pinned_path)?;
    at(dir, configured_path)?;
    let source = std::ffi::CString::new(source.as_os_str().as_bytes())?;
    let name = std::ffi::CString::new(filename)?;
    // SAFETY: source, dir and name stay alive across linkat, and flag 0 never follows links.
    let result = unsafe {
        libc::linkat(
            libc::AT_FDCWD,
            source.as_ptr(),
            dir.as_raw_fd(),
            name.as_ptr(),
            0,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// A crash while the library was being created may leave an unnamed marker behind.
pub(super) fn leftover(name: &OsStr) -> bool {
    super::is_save_temp(name)
}
