//! What the clip library needs from Windows.
//!
//! Folders are held open without delete sharing. While a handle is open, Windows refuses to rename
//! or delete that folder or any folder above it, so a path keeps leading to the same place.
//!
//! Durability: Microsoft documents that `FlushFileBuffers` writes a file's data and its metadata
//! and then empties the drive's cache. It does not describe a power cut in the middle of a rename.
//! So a file is flushed before it gets its final name, flushed again under that name, and then the
//! folder is flushed as well.
use super::{invalid, Backing};
use std::ffi::{c_void, OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr::{null, null_mut};
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    LocalFree, ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    EqualSid, GetAce, GetSecurityDescriptorDacl, GetTokenInformation, IsWellKnownSid, TokenUser,
    WinBuiltinAdministratorsSid, WinCreatorOwnerRightsSid, WinCreatorOwnerSid, WinLocalSystemSid,
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, FileBasicInfo, FileIdInfo, GetDriveTypeW, GetFileInformationByHandleEx,
    GetFinalPathNameByHandleW, GetVolumeInformationByHandleW, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO,
    FILE_SHARE_READ, FILE_SHARE_WRITE,
};
use windows_sys::Win32::System::SystemServices::{
    ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE, FILE_PERSISTENT_ACLS, FILE_SUPPORTS_HARD_LINKS,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::System::WindowsProgramming::DRIVE_FIXED;

const LOCK: &str = ".retakeforge-dvr-library.lock";

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

/// Antivirus, search indexing or a player can hold a file for a moment.
fn held_elsewhere(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error().map(|code| code as u32),
        Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION | ERROR_ACCESS_DENIED)
    )
}

fn retry<T>(waits: &[u64], mut action: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for wait in waits {
        match action() {
            Err(e) if held_elsewhere(&e) => std::thread::sleep(Duration::from_millis(*wait)),
            result => return result,
        }
    }
    action()
}

/// Waits about 0.6 seconds in total before reporting the failure.
pub(super) fn patiently<T>(action: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    retry(&[10, 20, 40, 80, 160, 320], action)
}

/// `\\?\C:\...` lifts the 260 character limit and turns off name rewriting, so names that Windows
/// would rewrite are refused first. Network paths have no drive letter and are refused too.
fn exact(path: &Path) -> io::Result<PathBuf> {
    let mut parts = path.components();
    let drive = match parts.next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => drive as char,
            _ => return Err(invalid()),
        },
        _ => return Err(invalid()),
    };
    if parts.next() != Some(Component::RootDir) {
        return Err(invalid());
    }
    let mut full = PathBuf::from(format!(r"\\?\{drive}:\"));
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(invalid());
        };
        let text = name.to_str().ok_or_else(invalid)?;
        if text.ends_with(['.', ' ']) || text.contains([':', '*', '?', '"', '<', '>', '|', '/']) {
            return Err(invalid());
        }
        full.push(name);
    }
    full.parent().ok_or_else(invalid)?;
    Ok(full)
}

fn open_folder(path: &Path) -> io::Result<File> {
    let dir = patiently(|| {
        File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    })?;
    let meta = dir.metadata()?;
    // Junctions, links, mounted volumes and cloud placeholders are all reparse points.
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(invalid());
    }
    Ok(dir)
}

impl Backing {
    fn check(self, dir: &File) -> io::Result<()> {
        #[cfg(test)]
        if matches!(self, Self::TemporaryFixture) {
            return Ok(());
        }
        let path = dir_path(dir)?;
        let Some(Component::Prefix(prefix)) = path.components().next() else {
            return Err(invalid());
        };
        let Prefix::VerbatimDisk(drive) = prefix.kind() else {
            return Err(invalid());
        };
        let root = wide(OsStr::new(&format!(r"{}:\", drive as char)));
        let mut flags = 0;
        // SAFETY: root is NUL-terminated, dir stays open, and unused outputs may be null.
        let (kind, known) = unsafe {
            (
                GetDriveTypeW(root.as_ptr()),
                GetVolumeInformationByHandleW(
                    dir.as_raw_handle(),
                    null_mut(),
                    0,
                    null_mut(),
                    null_mut(),
                    &mut flags,
                    null_mut(),
                    0,
                ),
            )
        };
        if known == 0 {
            return Err(io::Error::last_os_error());
        }
        // This refuses network drives, memory sticks and RAM disks that say what they are, and
        // file systems such as exFAT that cannot keep other accounts out. A USB hard drive
        // usually calls itself fixed, so it is allowed.
        let needed = FILE_PERSISTENT_ACLS | FILE_SUPPORTS_HARD_LINKS;
        if kind != DRIVE_FIXED || flags & needed != needed {
            return Err(invalid());
        }
        Ok(())
    }

    fn create(self, parent: &File, path: &Path, private: bool) -> io::Result<()> {
        self.check(parent)?;
        let made = if private {
            create_private_dir(path)
        } else {
            fs::create_dir(path)
        };
        match made {
            Ok(()) => {
                sync_folder(path)?;
                // An ordinary account may add a folder to C:\ but not open C:\ for a flush. The
                // new folder's own flush above already covers its creation.
                let _ = sync_folder(&dir_path(parent)?);
                Ok(())
            }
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
        self.create(parent, &path, false)?;
        open_folder(&path)
    }

    fn walk(self, path: &Path, create: bool, private_leaf: bool) -> io::Result<File> {
        match open_folder(path) {
            Err(e) if create && e.kind() == ErrorKind::NotFound => (),
            result => return result,
        }
        let parent = self.walk(path.parent().ok_or_else(invalid)?, create, false)?;
        self.create(&parent, path, private_leaf)?;
        open_folder(path)
    }

    pub(super) fn open_dir(self, root: &Path, export: bool, create: bool) -> io::Result<File> {
        let path = exact(root)?;
        let dir = self.walk(&path, create, export)?;
        // The held folder freezes its real parents, so a link found now was there all along, and
        // a path that leads back to the same folder cannot be redirected later.
        for part in path.ancestors() {
            if fs::symlink_metadata(part)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(invalid());
            }
        }
        if identity(&dir)? != identity(&open_folder(&path)?)? {
            return Err(invalid());
        }
        self.check(&dir)?;
        if export && !is_private(&dir)? {
            return Err(invalid());
        }
        Ok(dir)
    }
}

pub(super) fn dir_path(dir: &File) -> io::Result<PathBuf> {
    let mut buf = vec![0u16; 1024];
    loop {
        // SAFETY: the buffer length is passed along and dir stays open. Flags 0 asks for a
        // normalized `\\?\` path with a drive letter.
        let len = unsafe {
            GetFinalPathNameByHandleW(dir.as_raw_handle(), buf.as_mut_ptr(), buf.len() as u32, 0)
        } as usize;
        match len {
            0 => return Err(io::Error::last_os_error()),
            len if len < buf.len() => return Ok(OsString::from_wide(&buf[..len]).into()),
            len => buf.resize(len + 1, 0),
        }
    }
}

/// The handle itself stops the folder from moving, so there is nothing left to compare.
pub(super) fn at(_dir: &File, _path: &Path) -> io::Result<()> {
    Ok(())
}

fn info<T: Default>(file: &File, class: i32) -> io::Result<T> {
    let mut value = T::default();
    // SAFETY: callers pair each class with its documented plain-data structure.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            class,
            (&mut value as *mut T).cast(),
            std::mem::size_of::<T>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(value)
}

pub(super) fn identity(file: &File) -> io::Result<(u64, [u8; 16])> {
    let id: FILE_ID_INFO = info(file, FileIdInfo)?;
    Ok((id.VolumeSerialNumber, id.FileId.Identifier))
}

/// Which file this is, and when anything about it last changed. Programs that restore the
/// ordinary modified time do not restore the change time.
pub(super) type Identity = (u64, [u8; 16], i64);
pub(super) fn object_identity(file: &File) -> io::Result<Identity> {
    let (volume, id) = identity(file)?;
    let basic: FILE_BASIC_INFO = info(file, FileBasicInfo)?;
    Ok((volume, id, basic.ChangeTime))
}

pub(super) fn mount(file: &File) -> io::Result<u64> {
    Ok(identity(file)?.0)
}

/// Returns the volume serial of the nearest existing parent without creating any folder.
pub(super) fn nearest_existing_mount(path: &Path) -> io::Result<u64> {
    let full = exact(path)?;
    for ancestor in full.ancestors() {
        match open_folder(ancestor) {
            Ok(dir) => return mount(&dir),
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
    }
    Err(invalid())
}

/// Memory that Windows allocated for us with LocalAlloc.
struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: the pointer came from a function that says to release it with LocalFree.
        unsafe { LocalFree(self.0) };
    }
}

/// A TOKEN_USER followed by the account ID it points to. u64 keeps it aligned.
struct Account(Vec<u64>);
impl Account {
    fn current() -> io::Result<Self> {
        let mut token = null_mut();
        // SAFETY: the token is closed by OwnedHandle, and the buffer length is passed along.
        unsafe {
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            let _close = OwnedHandle::from_raw_handle(token);
            // A TOKEN_USER is 16 bytes and an account ID at most 68.
            let mut buf = vec![0u64; 32];
            let mut used = 0;
            let size = (buf.len() * 8) as u32;
            if GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), size, &mut used) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(buf))
        }
    }

    fn sid(&self) -> PSID {
        // SAFETY: GetTokenInformation filled the buffer with a TOKEN_USER.
        unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }

    /// The user, plus Windows and its administrators, who can always take access anyway.
    fn trusts(&self, sid: PSID) -> bool {
        // SAFETY: both point to valid account IDs owned by the caller.
        unsafe {
            EqualSid(sid, self.sid()) != 0
                || [
                    WinLocalSystemSid,
                    WinBuiltinAdministratorsSid,
                    WinCreatorOwnerSid,
                    WinCreatorOwnerRightsSid,
                ]
                .into_iter()
                .any(|known| IsWellKnownSid(sid, known) != 0)
        }
    }
}

/// No other ordinary account may own the folder or be let in by its access list.
pub(super) fn is_private(dir: &File) -> io::Result<bool> {
    let account = Account::current()?;
    let (mut owner, mut dacl): (PSID, *mut ACL) = (null_mut(), null_mut());
    let mut descriptor = null_mut();
    // SAFETY: owner and dacl point into descriptor, which lives until the end of this function.
    // GetAce checks the index, and each entry is read only as the type its header names.
    unsafe {
        let status = GetSecurityInfo(
            dir.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut descriptor,
        );
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let _free = Local(descriptor);
        // No list at all means that everybody has full access.
        if dacl.is_null() || owner.is_null() || !account.trusts(owner) {
            return Ok(false);
        }
        for index in 0..u32::from((*dacl).AceCount) {
            let mut entry = null_mut();
            if GetAce(dacl, index, &mut entry) == 0 {
                return Err(io::Error::last_os_error());
            }
            match u32::from((*entry.cast::<ACE_HEADER>()).AceType) {
                ACCESS_DENIED_ACE_TYPE => (),
                ACCESS_ALLOWED_ACE_TYPE => {
                    let allowed = entry.cast::<ACCESS_ALLOWED_ACE>();
                    if !account.trusts((&raw mut (*allowed).SidStart).cast()) {
                        return Ok(false);
                    }
                }
                // Conditional and other rare entries might grant access. Do not guess.
                _ => return Ok(false),
            }
        }
    }
    Ok(true)
}

fn with_private_descriptor<T>(use_sd: impl FnOnce(*mut c_void) -> io::Result<T>) -> io::Result<T> {
    let account = Account::current()?;
    // SAFETY: every pointer comes from the call before it and is released by Local afterwards.
    unsafe {
        let mut text = null_mut();
        if ConvertSidToStringSidW(account.sid(), &mut text) == 0 {
            return Err(io::Error::last_os_error());
        }
        let _text = Local(text.cast());
        let len = (0..).take_while(|i| *text.add(*i) != 0).count();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        let rules = format!("D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)");
        let rules = wide(OsStr::new(&rules));
        let mut descriptor = null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            rules.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let _free = Local(descriptor);
        use_sd(descriptor)
    }
}

/// Creates a new folder that starts out private to this account and Windows itself.
fn create_private_dir(path: &Path) -> io::Result<()> {
    let wide_path = wide(path.as_os_str());
    with_private_descriptor(|descriptor| {
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        // SAFETY: wide_path is NUL-terminated and sa points to a valid descriptor for this call.
        if unsafe { CreateDirectoryW(wide_path.as_ptr(), &sa) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    })
}

/// Lets in only this account and Windows itself, now and for everything created inside. It also
/// stops the folder from inheriting a wider list from its parent.
pub(super) fn make_private(dir: &File) -> io::Result<()> {
    let path = wide(dir_path(dir)?.as_os_str());
    with_private_descriptor(|descriptor| {
        // SAFETY: descriptor is valid for this closure and path is NUL-terminated.
        unsafe {
            let (mut present, mut dacl, mut defaulted) = (0, null_mut(), 0);
            if GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted) == 0 {
                return Err(io::Error::last_os_error());
            }
            if present == 0 || dacl.is_null() {
                return Err(invalid());
            }
            let status = SetNamedSecurityInfoW(
                path.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                dacl,
                null(),
            );
            if status != 0 {
                return Err(io::Error::from_raw_os_error(status as i32));
            }
            Ok(())
        }
    })?;
    if !is_private(dir)? {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn sync_pin(dir: &File) -> io::Result<()> {
    sync_folder(&dir_path(dir)?)
}

/// FlushFileBuffers needs write access, which the long-lived handles do not ask for.
pub(super) fn sync_folder(dir: &Path) -> io::Result<()> {
    patiently(|| {
        File::options()
            .write(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(dir)
    })?
    .sync_all()
}

/// Windows cannot lock a folder, so a small file inside it carries the lock. The system releases
/// it when the app ends for any reason. Nothing is written into somebody else's folder.
pub(super) fn lock(root: &File) -> io::Result<Option<File>> {
    let base = dir_path(root)?;
    let mut ours = true;
    for entry in fs::read_dir(&base)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == super::MARKER {
            ours = true;
            break;
        }
        // Replay makes the folder private before it writes anything else into it.
        ours &= name == "remote_releases"
            || (entry.file_type()?.is_file()
                && leftover(&name)
                && (name == LOCK || is_private(root)?));
    }
    if !ours {
        return Err(invalid());
    }
    let file = patiently(|| {
        File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(base.join(LOCK))
    })?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(invalid());
    }
    file.try_lock().map_err(io::Error::from)?;
    Ok(Some(file))
}

pub(super) fn leftover(name: &OsStr) -> bool {
    name == LOCK || super::is_save_temp(name)
}

pub(super) fn open_regular(path: &Path) -> io::Result<File> {
    let file = patiently(|| {
        File::options()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    })?;
    if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(invalid());
    }
    Ok(file)
}

/// Publishes a staged file into the export folder without replacing an existing file.
/// Gives up quickly on sharing conflicts because this runs inside the review access lock.
pub(super) fn link_export(from: &Path, to: &Path) -> io::Result<()> {
    retry(&[5, 10, 20], || fs::hard_link(from, to))
}

/// Swaps in a new version of an edit. This runs while playback waits, so it gives up quickly.
/// `fs::rename` can replace a file that this app is still reading. `MoveFileExW` cannot.
pub(super) fn replace(tmp: tempfile::NamedTempFile, path: &Path) -> io::Result<()> {
    // `keep` also clears the "temporary" attribute, which tells Windows to avoid writing.
    let (file, from) = tmp.keep().map_err(|e| e.error)?;
    drop(file);
    retry(&[5, 10, 20], || fs::rename(&from, path)).inspect_err(|_| {
        let _ = fs::remove_file(&from);
    })
}
