//! Private, single-writer library. Only an operation receipt acknowledges a Take.
//! Keep objects and manifests immutable, even when a later commit step fails.
use super::review_wire::{BrokenTakeDto, ClipProblem, ReviewTakeDto as ReviewTake, MIN_TRIM_MS};
use super::save::Pin;
use super::save_wire::{Code, Disabled, Intent, Reply};
use super::wire;
use crate::clip_library::ClipFolders;
use crate::rtmp::dvr::AudioOrigin;
use crate::stitcher::fmp4::{
    mux_paired_take_fmp4, MuxError, MAX_PAIRED_TAKE_BYTES as MAX_OBJECT_BYTES,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, ErrorKind, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
mod filename_key;
mod gops;
/// What the library needs from the operating system. Linux keeps its own code in this file and
/// only gives it the names that the other systems share.
#[cfg_attr(target_os = "macos", path = "save_store/host_macos.rs")]
#[cfg_attr(target_os = "windows", path = "save_store/host_windows.rs")]
#[cfg_attr(target_os = "linux", path = "save_store/host_linux.rs")]
mod host;
mod meta;
mod release;
mod slice;
pub(super) use meta::MetaStoreError;
use release::Releases;
#[cfg(all(test, target_os = "linux"))]
pub(in crate::delay) use release::{
    export_stem, sanitize_title_stem, short_export_folder, valid_export_filename,
};
#[cfg(target_os = "linux")]
pub(super) use release::{Destination, DestinationIdentity};
#[allow(unused_imports)]
pub(crate) use slice::{ReadOnlyLibrary, TrimmedTakeSlice};

const MARKER: &str = ".retakeforge-dvr-library.json";
const SAVE_TEMP_PREFIX: &str = ".save-";
const SAVE_TEMP_RAND_LEN: usize = 6;
/// Markers, manifests and receipts are far smaller. A larger file is not one of them.
const SAVE_TEMP_MAX_BYTES: u64 = 16 * 1024;
const SCHEMA: u32 = 1;

pub(super) fn is_save_temp(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .and_then(|s| s.strip_prefix(SAVE_TEMP_PREFIX))
        .is_some_and(|rest| {
            rest.len() == SAVE_TEMP_RAND_LEN && rest.bytes().all(|b| b.is_ascii_alphanumeric())
        })
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    schema_version: u32,
    library_uuid: String,
}

impl Marker {
    fn valid(&self) -> bool {
        self.schema_version == SCHEMA
            && self.library_uuid.len() == 36
            && self.library_uuid.bytes().enumerate().all(|(i, b)| match i {
                8 | 13 | 18 | 23 => b == b'-',
                14 => b == b'4',
                19 => matches!(b, b'8' | b'9' | b'a' | b'b'),
                _ => b.is_ascii_digit() || matches!(b, b'a'..=b'f'),
            })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
struct Receipt {
    schema_version: u32,
    take_id: String,
}
wire::object_only!(Receipt);

#[derive(Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
struct Manifest {
    schema_version: u32,
    take_id: String,
    #[serde(deserialize_with = "wire::digest")]
    operation_id: String,
    #[serde(deserialize_with = "wire::station")]
    station_id: String,
    #[serde(deserialize_with = "wire::session")]
    session_id: String,
    #[serde(deserialize_with = "wire::session")]
    source_id: String,
    #[serde(deserialize_with = "wire::digest")]
    object_sha256: String,
    #[serde(with = "wire::decimal")]
    bytes: u64,
    #[serde(deserialize_with = "wire::ms")]
    requested_start_ms: u64,
    #[serde(deserialize_with = "wire::ms")]
    requested_end_ms: u64,
    #[serde(deserialize_with = "wire::ms")]
    actual_start_ms: u64,
    #[serde(deserialize_with = "wire::ms")]
    actual_end_ms: u64,
    #[serde(deserialize_with = "wire::ms")]
    duration_ms: u64,
    audio_origin: AudioOrigin,
    privacy: String,
    release_authorized: bool,
    created_at_utc: String,
}
wire::object_only!(Manifest);

impl Manifest {
    fn valid_for(&self, take_id: &str) -> bool {
        self.schema_version == SCHEMA
            && self.take_id == take_id
            && self.operation_id.starts_with(take_id)
            && self.privacy == "private"
            && !self.release_authorized
            && self.actual_start_ms <= self.requested_start_ms
            && self.requested_start_ms < self.requested_end_ms
            && self.actual_end_ms >= self.requested_end_ms
            && self.actual_end_ms.checked_sub(self.actual_start_ms) == Some(self.duration_ms)
            && self.created_at_utc.ends_with('Z')
            && chrono::DateTime::parse_from_rfc3339(&self.created_at_utc).is_ok()
    }

    fn reply(self, reused: bool) -> Reply {
        Reply::Saved {
            operation_id: self.operation_id,
            take_id: self.take_id,
            object_sha256: self.object_sha256,
            requested_start_ms: self.requested_start_ms,
            requested_end_ms: self.requested_end_ms,
            actual_start_ms: self.actual_start_ms,
            actual_end_ms: self.actual_end_ms,
            duration_ms: self.duration_ms,
            bytes: self.bytes,
            audio_origin: self.audio_origin,
            reused,
        }
    }
}

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}

pub(in crate::delay) fn is_disk_full(err: &io::Error) -> bool {
    if err.kind() == ErrorKind::StorageFull {
        return true;
    }
    #[cfg(unix)]
    if err.raw_os_error() == Some(libc::ENOSPC) {
        return true;
    }
    #[cfg(windows)]
    if matches!(err.raw_os_error(), Some(39 | 112 | 1295)) {
        return true;
    }
    false
}

fn valid_name(name: &str, suffix: &str) -> bool {
    name.strip_suffix(suffix).is_some_and(|s| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    })
}

pub(super) fn regular(path: &Path) -> io::Result<File> {
    #[cfg(windows)]
    let file = host::open_regular(path)?;
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?
    };
    if !file.metadata()?.is_file() {
        return Err(invalid());
    }
    Ok(file)
}

fn json_capped<T: DeserializeOwned>(path: &Path, max: u64) -> io::Result<T> {
    let file = regular(path)?;
    if file.metadata()?.len() > max {
        return Err(invalid());
    }
    Ok(serde_json::from_reader(BufReader::new(file.take(max)))?)
}

fn json<T: DeserializeOwned>(path: &Path) -> io::Result<T> {
    json_capped(path, 16 * 1024)
}

// No-clobber publication prevents an object race or a truncated-ID collision
// from replacing another Save. The caller must sync the directory after publication.
pub(super) fn publish_json_unsynced(
    dir: &Path,
    name: &str,
    value: &impl Serialize,
) -> io::Result<()> {
    flush_new_name(&publish_json(dir, name, value)?)
}

/// Windows is asked to flush a file again under its final name. The handle from before the
/// rename still works, so no other program can get in the way.
fn flush_new_name(_file: &File) -> io::Result<()> {
    #[cfg(windows)]
    _file.sync_all()?;
    Ok(())
}

fn publish_json(dir: &Path, name: &str, value: &impl Serialize) -> io::Result<File> {
    let mut tmp = tempfile::Builder::new()
        .prefix(SAVE_TEMP_PREFIX)
        .rand_bytes(SAVE_TEMP_RAND_LEN)
        .tempfile_in(dir)?;
    let bytes = serde_json::to_vec(value).map_err(|_| invalid())?;
    io::Write::write_all(&mut tmp, &bytes)?;
    tmp.as_file().sync_all()?;
    crash_point();
    let path = dir.join(name);
    #[cfg(windows)]
    let file = {
        let mut tmp = Some(tmp);
        host::patiently(|| {
            // A failed attempt hands the staged file back for the next one.
            let staged = tmp.take().ok_or_else(invalid)?;
            staged.persist_noclobber(&path).map_err(|e| {
                tmp = Some(e.file);
                e.error
            })
        })?
    };
    #[cfg(not(windows))]
    let file = tmp.persist_noclobber(path).map_err(|e| e.error)?;
    crash_point();
    Ok(file)
}

/// Tries again for a moment if another program holds a file, which only happens on Windows.
#[cfg_attr(windows, allow(unused_mut))]
pub(super) fn patiently<T>(mut action: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    #[cfg(windows)]
    return host::patiently(action);
    #[cfg(not(windows))]
    action()
}

/// Swaps in a new version of an edit. The caller must sync the folder afterwards.
pub(super) fn replace(tmp: tempfile::NamedTempFile, path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    return host::replace(tmp, path);
    #[cfg(not(windows))]
    tmp.persist(path).map(drop).map_err(|e| e.error)
}

fn remove(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    return host::patiently(|| fs::remove_file(path));
    #[cfg(not(windows))]
    fs::remove_file(path)
}

/// Tests end the whole process at each of these in turn, as a crash or a power cut would.
#[cfg(not(test))]
fn crash_point() {}
#[cfg(test)]
pub(super) const CRASH_AT: &str = "RETAKEFORGE_TEST_CRASH_AT";
#[cfg(test)]
fn crash_point() {
    static PASSED: AtomicU32 = AtomicU32::new(0);
    let Ok(at) = std::env::var(CRASH_AT) else {
        return;
    };
    let now = PASSED.fetch_add(1, Relaxed) + 1;
    if at.parse() == Ok(now) {
        eprintln!("crash point {now}");
        std::process::abort();
    }
}

fn verify_object(path: &Path, expected: &str, bytes: u64) -> io::Result<()> {
    let file = regular(path)?;
    if bytes == 0 || bytes > MAX_OBJECT_BYTES || file.metadata()?.len() != bytes {
        return Err(invalid());
    }
    let mut hash = Sha256::new();
    if io::copy(&mut file.take(bytes + 1), &mut hash)? != bytes
        || format!("{:x}", hash.finalize()) != expected
    {
        return Err(invalid());
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Backing {
    Durable,
    #[cfg(test)]
    TemporaryFixture,
}

#[cfg(target_os = "linux")]
impl Backing {
    // Allow known persistent local Linux filesystems only for the destination.
    // Unknown magic (including new network adapters) must fail closed.
    fn local_export(kind: u32) -> bool {
        matches!(
            kind,
            0xef53 | 0x9123_683e | 0x5846_5342 // ext, btrfs, XFS
            | 0xf2f5_2010 | 0x2fc1_2fc1 | 0xca45_1a4e // F2FS, ZFS, bcachefs
        )
    }

    fn check(self, dir: &File, export: bool) -> io::Result<()> {
        use std::os::fd::AsRawFd;
        #[cfg(test)]
        if matches!(self, Self::TemporaryFixture) {
            return Ok(());
        }
        // Check the pinned directory, not a path that could have been replaced.
        let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
        // SAFETY: dir stays open and fstatfs initializes stat on success.
        let kind = unsafe {
            if libc::fstatfs(dir.as_raw_fd(), stat.as_mut_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            stat.assume_init().f_type
        };
        // linux/magic.h: the pinned libc crate does not expose RAMFS_MAGIC.
        const RAMFS_MAGIC: u32 = 0x8584_58f6;
        if kind as u32 == libc::TMPFS_MAGIC as u32
            || kind as u32 == RAMFS_MAGIC
            || (export && !Self::local_export(kind as u32))
        {
            return Err(invalid());
        }
        Ok(())
    }
    fn child(
        self,
        parent: &File,
        name: &std::ffi::OsStr,
        export: bool,
        create: bool,
    ) -> io::Result<File> {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        let path = fd_path(parent).join(name);
        let mut options = File::options();
        options
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY);
        match options.open(&path) {
            Err(e) if create && e.kind() == ErrorKind::NotFound => (),
            result => return result,
        }
        // The nearest existing ancestor determines the backing of a new root.
        self.check(parent, export)?;
        match fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => parent.sync_all()?,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
        options.open(path)
    }
    fn open_dir(self, root: &Path, export: bool, create: bool) -> io::Result<File> {
        use std::os::unix::fs::MetadataExt;
        if !root.is_absolute()
            || root.parent().is_none()
            || root.components().any(|c| c == Component::ParentDir)
        {
            return Err(invalid());
        }
        let mut dir = File::open("/")?;
        for c in root.components().skip(1) {
            let Component::Normal(name) = c else {
                return Err(invalid());
            };
            dir = self.child(&dir, name, export, create)?;
        }
        self.check(&dir, export)?;
        if export && dir.metadata()?.mode() & 0o777 != 0o700 {
            return Err(invalid());
        }
        Ok(dir)
    }
}

#[cfg(target_os = "linux")]
pub(super) fn fd_path(dir: &File) -> PathBuf {
    use std::os::fd::AsRawFd;
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn local_export_backing_requires_known_persistent_storage() {
    for kind in [0xef53, 0x9123_683e, 0x5846_5342] {
        assert!(Backing::local_export(kind));
    }
    for kind in [
        0x0102_1994,
        0x8584_58f6, // tmpfs, ramfs
        0x6969,
        0x517b,
        0xfe53_4d42,
        0xff53_4d42, // NFS, SMB, SMB2, CIFS
        0x6573_5546,
        0x0102_1997,
        0x5346_414f,
        0x00c3_6400, // FUSE, 9P, AFS, Ceph
        0,
        0xffff_ffff,
    ] {
        assert!(!Backing::local_export(kind));
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ReviewStoreError {
    NotFound,
    InvalidRange,
    StaleRevision,
    Revoked,
    DiskFull,
    StorageError,
}

impl std::fmt::Display for ReviewStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => f.write_str("take not found"),
            Self::InvalidRange => f.write_str("invalid trim range or clip exceeds size limit"),
            Self::StaleRevision => f.write_str("stale trim revision"),
            Self::Revoked => f.write_str("access revoked"),
            Self::DiskFull => f.write_str("drive is full"),
            Self::StorageError => f.write_str("storage verification failed"),
        }
    }
}

impl std::error::Error for ReviewStoreError {}

impl From<io::Error> for ReviewStoreError {
    fn from(error: io::Error) -> Self {
        if is_disk_full(&error) {
            return Self::DiskFull;
        }
        match error.kind() {
            ErrorKind::NotFound => Self::NotFound,
            _ => Self::StorageError,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
struct Trim {
    schema_version: u32,
    #[serde(deserialize_with = "wire::session")]
    take_id: String,
    #[serde(with = "wire::decimal")]
    trim_revision: u64,
    #[serde(deserialize_with = "wire::ms")]
    trim_start_ms: u64,
    #[serde(deserialize_with = "wire::ms")]
    trim_end_ms: u64,
}
wire::object_only!(Trim);

fn valid_trim(start: u64, end: u64, duration: u64) -> bool {
    end <= duration && end.saturating_sub(start) >= MIN_TRIM_MS
}

// Cache verification evidence, not media. In addition to mtime, ctime catches
// same-length in-place changes even when mtime is restored by a writer.
#[derive(Clone, PartialEq, Eq)]
struct ObjectKey {
    sha256: String,
    bytes: u64,
    duration: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
    #[cfg(windows)]
    identity: host::Identity,
}
impl ObjectKey {
    fn read(file: &File, m: &Manifest) -> io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata()?;
        if meta.len() != m.bytes {
            return Err(invalid());
        }
        Ok(Self {
            sha256: m.object_sha256.clone(),
            bytes: m.bytes,
            duration: m.duration_ms,
            modified: meta.modified()?,
            #[cfg(unix)]
            identity: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
            #[cfg(windows)]
            identity: host::object_identity(file)?,
        })
    }
}

type Boundaries = Arc<[(u64, u64)]>;

pub(super) struct PendingTrim<'a> {
    _writer: MutexGuard<'a, ()>,
    tmp: tempfile::NamedTempFile,
    path: PathBuf,
    take: ReviewTake,
}
impl PendingTrim<'_> {
    // Only the atomic replacement belongs inside the playback authority fence.
    pub fn publish(self) -> io::Result<ReviewTake> {
        replace(self.tmp, &self.path)?;
        Ok(self.take)
    }
}

pub(crate) struct Store {
    // Keep the exclusive lock and directories alive. All children are opened
    // through these descriptors, never by following a replaced library path.
    _dirs: Vec<File>,
    // Windows locks a file inside the folder. Elsewhere the first folder carries the lock.
    lock_file: Option<File>,
    locked: bool,
    trims_pinned: bool,
    tmp: PathBuf,
    objects: PathBuf,
    takes: PathBuf,
    ops: PathBuf,
    trims: PathBuf,
    meta: PathBuf,
    releases: PathBuf,
    staging: PathBuf,
    export_path: Result<PathBuf, Disabled>,
    backing: Backing,
    export_dir: Mutex<Option<Arc<File>>>,
    release_writer: Mutex<release::Journal>,
    #[cfg(test)]
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub force_private_staging: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    pub fail_next_unlink: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    pub fail_next_link: Mutex<Option<io::Error>>,
    #[cfg(test)]
    pub after_export_link: Mutex<Option<Box<dyn FnOnce() -> io::Result<()> + Send>>>,
    trim_writer: Mutex<()>,
    meta_writer: Mutex<()>,
    receipt_writer: Mutex<()>,
    verified: Mutex<std::collections::VecDeque<(ObjectKey, Boundaries)>>,
    published_count: AtomicU32,
    pub saved_count: AtomicU32,
    #[cfg(test)]
    pub review_hashes: AtomicU32,
    #[cfg(test)]
    pub fail_next_sync: std::sync::Mutex<Option<&'static str>>,
}

impl Drop for Store {
    fn drop(&mut self) {
        if self.locked {
            if let Some(lock) = self.lock_file.as_ref().or(self._dirs.first()) {
                let _ = lock.unlock();
            }
        }
    }
}

impl Store {
    /// `ClipFolders` has already refused temporary, relative and linked folders.
    pub fn configured(folders: ClipFolders) -> Result<Self, Disabled> {
        let root = folders.library?;
        Self::open(&root, folders.exports, Backing::Durable).map_err(|error| {
            tracing::warn!(name: "rf.library_open", code=?error.kind(), os=?error.raw_os_error());
            match error.kind() {
                ErrorKind::WouldBlock => Disabled::LibraryInUse,
                _ => Disabled::LibraryInvalid,
            }
        })
    }

    pub fn prepare(root: &Path) -> io::Result<()> {
        let dir = Backing::Durable.open_dir(root, false, true)?;
        // Sharing may create the folder before the first Save does.
        #[cfg(not(target_os = "linux"))]
        if fs::read_dir(host::dir_path(&dir)?)?.next().is_none() {
            host::make_private(&dir)?;
        }
        drop(dir);
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn open_fixture(root: &Path) -> io::Result<Self> {
        // The temporary folder itself is behind a link on macOS and has a short name on Windows.
        #[cfg(not(target_os = "linux"))]
        let root = &root
            .ancestors()
            .skip(1)
            .find_map(|parent| {
                let rest = root.strip_prefix(parent).ok()?;
                Some(parent.canonicalize().ok()?.join(rest))
            })
            .ok_or_else(invalid)?;
        Self::open(
            root,
            Err(Disabled::LibraryUnconfigured),
            Backing::TemporaryFixture,
        )
    }

    #[cfg(test)]
    pub(super) fn export_fixture(root: &Path, exports: &Path) -> io::Result<Self> {
        #[cfg(not(target_os = "linux"))]
        let canonical = |p: &Path| {
            p.ancestors()
                .skip(1)
                .find_map(|parent| {
                    let rest = p.strip_prefix(parent).ok()?;
                    Some(parent.canonicalize().ok()?.join(rest))
                })
                .ok_or_else(invalid)
        };
        #[cfg(not(target_os = "linux"))]
        let (root, exports) = (canonical(root)?, canonical(exports)?);
        #[cfg(target_os = "linux")]
        let (root, exports) = (root.to_owned(), exports.to_owned());
        Self::open(&root, Ok(exports), Backing::TemporaryFixture)
    }

    // Mount IDs distinguish bind mounts even when st_dev is identical.
    #[cfg(target_os = "linux")]
    fn mount(f: &File) -> io::Result<u64> {
        use std::os::fd::AsRawFd;
        fs::read_to_string(format!("/proc/self/fdinfo/{}", f.as_raw_fd()))?
            .lines()
            .find_map(|line| line.strip_prefix("mnt_id:")?.trim().parse().ok())
            .ok_or_else(invalid)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn pack_dir(&self, pack: Option<(&File, &str)>, create: bool) -> io::Result<File> {
        self.pack_subdir(pack, "takes", create)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn pack_exports(&self, root: &File, id: &str, create: bool) -> io::Result<File> {
        self.pack_subdir(Some((root, id)), "exports", create)
    }

    #[cfg(target_os = "linux")]
    fn pack_subdir(
        &self,
        pack: Option<(&File, &str)>,
        leaf: &str,
        create: bool,
    ) -> io::Result<File> {
        use std::os::unix::fs::MetadataExt;
        let root = &self._dirs[0];
        let mount = Self::mount(root)?;
        let child = |parent: &File, name: &str| {
            let dir = self.backing.child(parent, name.as_ref(), false, create)?;
            let meta = dir.metadata()?;
            if Self::mount(&dir)? != mount || meta.mode() & 0o777 != 0o700 {
                return Err(invalid());
            }
            // A renamed library directory is not a symlink, but the Save
            // writer still owns it through its original descriptor.
            for pinned in &self._dirs {
                if pinned.metadata()?.ino() == meta.ino() {
                    return Err(invalid());
                }
            }
            Ok(dir)
        };
        let Some((packs, id)) = pack else {
            return child(root, "packs");
        };
        if id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(invalid());
        }
        child(&child(packs, id)?, leaf)
    }

    fn open(root: &Path, exports: Result<PathBuf, Disabled>, backing: Backing) -> io::Result<Self> {
        use host::mount;
        let lock = backing.open_dir(root, false, true)?;
        let lock_file = host::lock(&lock)?;
        let base = host::dir_path(&lock)?;
        // Remote Clip Sharing keeps its records in this folder and may run before the first Save.
        let mut new = true;
        let mut has_save_temp = false;
        for entry in fs::read_dir(&base)? {
            let entry = entry?;
            let name = entry.file_name();
            if name == "remote_releases" {
                continue;
            }
            if entry.file_type()?.is_file()
                && host::leftover(&name)
                && entry.metadata()?.len() <= SAVE_TEMP_MAX_BYTES
            {
                has_save_temp |= is_save_temp(&name);
            } else {
                new = false;
            }
        }
        if has_save_temp && !host::is_private(&lock)? {
            new = false;
        }
        if !new {
            let marker: Marker = json(&base.join(MARKER))?;
            if !marker.valid() || !host::is_private(&lock)? {
                return Err(invalid());
            }
        } else {
            host::make_private(&lock)?;
            let mut uuid = [0u8; 16];
            getrandom::fill(&mut uuid).map_err(|_| invalid())?;
            uuid[6] = uuid[6] & 0x0f | 0x40;
            uuid[8] = uuid[8] & 0x3f | 0x80;
            let hex = format!("{:032x}", u128::from_be_bytes(uuid));
            let library_uuid = format!(
                "{}-{}-{}-{}-{}",
                &hex[..8],
                &hex[8..12],
                &hex[12..16],
                &hex[16..20],
                &hex[20..]
            );
            publish_json_unsynced(
                &base,
                MARKER,
                &Marker {
                    schema_version: SCHEMA,
                    library_uuid,
                },
            )?;
            host::sync_pin(&lock)?;
        }
        let mut dirs = vec![lock];
        let mount_id = mount(&dirs[0])?;
        let mut directory = |name: &str| -> io::Result<PathBuf> {
            let dir = backing.child(&dirs[0], name.as_ref(), false, true)?;
            if mount(&dir)? != mount_id || !host::is_private(&dir)? {
                return Err(invalid());
            }
            let path = host::dir_path(&dir)?;
            dirs.push(dir);
            Ok(path)
        };
        let objects = directory("objects")?;
        let takes = directory("takes")?;
        let ops = directory("ops")?;
        let trims = directory("trims")?;
        let meta = directory("meta")?;
        let releases = directory("releases")?;
        let staging = directory("staging")?;
        let tmp = directory("tmp")?;
        host::sync_pin(&dirs[0])?;
        // No destination I/O here: the optional mount is only needed for an
        // explicit export or an outstanding publication intent.
        let export_path = exports.and_then(|p| {
            if crate::clip_library::paths_overlap(&p, root) {
                return Err(Disabled::LibraryInvalid);
            }
            Ok(p)
        });
        for entry in fs::read_dir(&staging)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if entry.file_type()?.is_file()
                && name.starts_with(".export-")
                && name.ends_with(".part")
            {
                let same_mount = mount(&regular(&entry.path())?)? == mount_id;
                if same_mount {
                    remove(&entry.path())?;
                }
            }
        }
        for entry in fs::read_dir(&tmp)? {
            let entry = entry?;
            if entry.file_type()?.is_file()
                && valid_name(&entry.file_name().to_string_lossy(), ".mp4.part")
            {
                let file = regular(&entry.path())?;
                if mount(&file)? == mount_id {
                    fs::remove_file(entry.path())?;
                }
            }
        }
        for (dir, prefix) in [(&meta, ".meta-"), (&trims, ".trim-")] {
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                if entry.file_type()?.is_file()
                    && entry.file_name().to_string_lossy().starts_with(prefix)
                {
                    let file = regular(&entry.path())?;
                    if mount(&file)? == mount_id {
                        fs::remove_file(entry.path())?;
                    }
                }
            }
        }
        for dir in [&base, &takes, &ops, &releases] {
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                if !is_save_temp(&entry.file_name()) || !entry.file_type()?.is_file() {
                    continue;
                }
                // Nothing ever reads these files. One that cannot be checked or removed stays,
                // because it must not keep the saved clips from opening.
                let ours = regular(&entry.path()).and_then(|file| {
                    Ok(mount(&file)? == mount_id && file.metadata()?.len() <= SAVE_TEMP_MAX_BYTES)
                });
                if ours.unwrap_or(false) {
                    let _ = remove(&entry.path());
                }
            }
        }
        let mut count = 0u32;
        for item in fs::read_dir(&ops)? {
            let item = item?;
            if item.file_type()?.is_file()
                && valid_name(&item.file_name().to_string_lossy(), ".json")
            {
                count = count.checked_add(1).ok_or_else(invalid)?;
            }
        }
        host::sync_folder(&ops)?;
        let store = Self {
            _dirs: dirs,
            lock_file,
            locked: true,
            trims_pinned: true,
            tmp,
            objects,
            takes,
            ops,
            trims,
            meta,
            releases,
            staging,
            export_path,
            backing,
            export_dir: Mutex::default(),
            release_writer: Mutex::default(),
            #[cfg(test)]
            force_private_staging: Default::default(),
            #[cfg(test)]
            fail_next_unlink: Default::default(),
            #[cfg(test)]
            fail_next_link: Default::default(),
            #[cfg(test)]
            after_export_link: Default::default(),
            trim_writer: Mutex::new(()),
            meta_writer: Mutex::new(()),
            receipt_writer: Mutex::new(()),
            verified: Mutex::default(),
            published_count: AtomicU32::new(count),
            saved_count: AtomicU32::new(count),
            #[cfg(test)]
            review_hashes: AtomicU32::new(0),
            #[cfg(test)]
            fail_next_sync: Default::default(),
        };
        store.load_releases()?;
        Ok(store)
    }

    fn sync_dir(&self, dir: &Path) -> io::Result<()> {
        let phase = if dir == self.ops {
            "ops"
        } else if dir == self.releases {
            "releases"
        } else if dir == self.trims {
            "trims"
        } else if dir == self.meta {
            "meta"
        } else {
            "takes"
        };
        self.sync_phase(dir, phase)
    }

    fn sync_phase(&self, dir: &Path, _phase: &str) -> io::Result<()> {
        #[cfg(test)]
        {
            let mut fault = self.fail_next_sync.lock().unwrap();
            if *fault == Some(_phase) {
                *fault = None;
                return Err(io::Error::other("injected directory sync failure"));
            }
        }
        host::sync_folder(dir)?;
        self.still_in_place()
    }

    /// Linux reaches every folder through its handle and Windows does not let a held folder move.
    /// macOS has to look, so that no clip is acknowledged in a folder that was swapped away.
    fn still_in_place(&self) -> io::Result<()> {
        // The same order as in `open`. A read-only library holds no folders here.
        let paths = [
            &self.objects,
            &self.takes,
            &self.ops,
            &self.trims,
            &self.meta,
            &self.releases,
            &self.staging,
            &self.tmp,
        ];
        if self.locked {
            for (dir, path) in self._dirs.iter().skip(1).zip(paths) {
                host::at(dir, path)?;
            }
        }
        Ok(())
    }

    fn sync_receipts(&self) -> io::Result<()> {
        // Every receipt visible before this sync becomes durable together. A
        // status read can finish a failed sync without double-counting a retry.
        let published = self
            .published_count
            .load(std::sync::atomic::Ordering::Acquire);
        self.sync_dir(&self.ops)?;
        self.saved_count.fetch_max(published, Relaxed);
        Ok(())
    }

    #[cfg(test)]
    pub fn hold_receipt_publication(&self) -> MutexGuard<'_, ()> {
        self.receipt_writer.lock().unwrap()
    }

    fn receipt(&self, manifest: &Manifest) -> io::Result<()> {
        // No reader can see the rename before publication is counted and synced.
        let _writer = self.receipt_writer.lock().map_err(|_| invalid())?;
        let file = publish_json(
            &self.ops,
            &format!("{}.json", manifest.operation_id),
            &Receipt {
                schema_version: SCHEMA,
                take_id: manifest.take_id.clone(),
            },
        )?;
        self.published_count
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        flush_new_name(&file)?;
        self.sync_receipts()
    }

    pub fn lookup(&self, id: &str, retry: Option<&Intent>) -> io::Result<Option<Reply>> {
        // Deterministic identity also covers a crash between manifest and receipt.
        // Never reconstruct an intent from an orphan object or on a status read.
        let take_id = &id[..32];
        let committed = match json::<Receipt>(&self.ops.join(format!("{id}.json"))) {
            Ok(r) if r.schema_version == SCHEMA && r.take_id == take_id => true,
            Ok(_) => return Err(invalid()),
            Err(e) if e.kind() == ErrorKind::NotFound && retry.is_some() => false,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let m = match json::<Manifest>(&self.takes.join(format!("{take_id}.json"))) {
            Err(e) if !committed && e.kind() == ErrorKind::NotFound => return Ok(None),
            result => result?,
        };
        if !m.valid_for(take_id)
            || m.operation_id != id
            || retry.is_some_and(|r| {
                r.station_id != m.station_id
                    || r.session_id != m.session_id
                    || r.source_id != m.source_id
                    || r.start_ms != m.requested_start_ms
                    || r.end_ms != m.requested_end_ms
            })
        {
            return Err(invalid());
        }
        verify_object(
            &self.objects.join(format!("{}.mp4", m.object_sha256)),
            &m.object_sha256,
            m.bytes,
        )?;
        if !committed {
            self.sync_dir(&self.takes)?;
            self.receipt(&m)?;
        } else {
            self.sync_receipts()?;
        }
        Ok(Some(m.reply(true)))
    }

    #[cfg(target_os = "linux")]
    pub(super) fn has_committed_take(&self, take_id: &str) -> io::Result<bool> {
        match self.committed(take_id).and_then(|m| self.object(&m)) {
            Ok(_) => Ok(true),
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::NotFound | ErrorKind::InvalidData | ErrorKind::UnexpectedEof
                ) =>
            {
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }

    // Freeze edits through the summary publication point. Do not call the
    // gallery release_index here: that would reconcile unrelated media copies.
    #[cfg(target_os = "linux")]
    pub(super) fn summary_trims(&self) -> io::Result<MutexGuard<'_, ()>> {
        self.trim_writer.lock().map_err(|_| invalid())
    }

    #[cfg(target_os = "linux")]
    pub(super) fn summary_take(&self, id: &str) -> io::Result<Option<ReviewTake>> {
        match self.committed(id).and_then(|m| {
            self.object(&m)?;
            self.describe(m, None, &Releases::default())
        }) {
            Ok(take) => Ok(Some(take)),
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::NotFound | ErrorKind::InvalidData | ErrorKind::UnexpectedEof
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    // Review never retries a Save or repairs an orphan manifest. A receipt must
    // identify the same Take in both directions before the object is opened.
    fn committed(&self, take_id: &str) -> io::Result<Manifest> {
        wire::hex::<serde_json::Error>(take_id).map_err(|_| invalid())?;
        self.still_in_place()?;
        let m: Manifest = json(&self.takes.join(format!("{take_id}.json")))?;
        if !m.valid_for(take_id) {
            return Err(invalid());
        }
        let _publication = self.receipt_writer.lock().map_err(|_| invalid())?;
        let r: Receipt = json(&self.ops.join(format!("{}.json", m.operation_id)))?;
        if r.schema_version != SCHEMA || r.take_id != take_id {
            return Err(invalid());
        }
        // A publication may still be awaiting directory sync after a failed Save.
        if self.saved_count.load(Relaxed) != self.published_count.load(Relaxed) {
            self.sync_receipts()?;
        }
        Ok(m)
    }

    fn object(&self, m: &Manifest) -> io::Result<File> {
        let file = regular(&self.objects.join(format!("{}.mp4", m.object_sha256)))?;
        if m.bytes == 0 || m.bytes > MAX_OBJECT_BYTES || file.metadata()?.len() != m.bytes {
            return Err(invalid());
        }
        Ok(file)
    }

    fn verified_object(&self, m: &Manifest) -> io::Result<(File, ObjectKey, Boundaries)> {
        let mut file = self.object(m)?;
        let key = ObjectKey::read(&file, m)?;
        if let Some((_, gops)) = self
            .verified
            .lock()
            .map_err(|_| invalid())?
            .iter()
            .find(|(k, _)| k == &key)
        {
            return Ok((file, key, gops.clone()));
        }
        #[cfg(test)]
        self.review_hashes.fetch_add(1, Relaxed);
        let mut data = vec![0; m.bytes as usize];
        file.read_exact(&mut data)?;
        if format!("{:x}", Sha256::digest(&data)) != m.object_sha256
            || ObjectKey::read(&file, m)? != key
        {
            return Err(invalid());
        }
        let gops: Boundaries = gops::intervals(&data, m.duration_ms)
            .ok_or_else(invalid)?
            .into();
        let mut cache = self.verified.lock().map_err(|_| invalid())?;
        if cache.len() == 16 {
            cache.pop_front();
        }
        cache.push_back((key.clone(), gops.clone()));
        Ok((file, key, gops))
    }

    pub fn review_take(&self, take_id: &str) -> io::Result<(ReviewTake, String)> {
        let m = self.committed(take_id)?;
        let (_, key, gops) = self.verified_object(&m)?;
        let take = self.describe(m, Some(&gops), self.release_index()?.as_ref())?;
        Ok((take, key.sha256))
    }

    // Listing reads metadata only. Open and edit must also prove that persisted
    // cuts already match the immutable video's GOPs. Reset includes the AAC tail.
    fn describe(
        &self,
        m: Manifest,
        gops: Option<&Boundaries>,
        releases: &Releases,
    ) -> io::Result<ReviewTake> {
        let take_id = &m.take_id;
        // Never let a damaged edit masquerade as a missing Take or revision zero.
        let path = self.trims.join(format!("{take_id}.json"));
        let (start, end, revision) = match json::<Trim>(&path) {
            Err(e) if e.kind() == ErrorKind::NotFound => (0, m.duration_ms, 0),
            Err(e) => return Err(io::Error::other(e)),
            Ok(t) => {
                let reset = t.trim_start_ms == 0 && t.trim_end_ms == m.duration_ms;
                if t.schema_version != SCHEMA
                    || &t.take_id != take_id
                    || t.trim_revision == 0
                    || (!reset && !valid_trim(t.trim_start_ms, t.trim_end_ms, m.duration_ms))
                    || (!reset
                        && gops.is_some_and(|bounds| {
                            gops::snap(bounds, m.duration_ms, t.trim_start_ms, t.trim_end_ms)
                                != Some((t.trim_start_ms, t.trim_end_ms))
                        }))
                {
                    return Err(io::Error::other("invalid trim"));
                }
                (t.trim_start_ms, t.trim_end_ms, t.trim_revision)
            }
        };
        let release_count = releases.count(&m);
        Ok(ReviewTake {
            take_id: m.take_id,
            created_at_utc: m.created_at_utc,
            duration_ms: m.duration_ms,
            bytes: m.bytes,
            audio_origin: m.audio_origin,
            trim_start_ms: start,
            trim_end_ms: end,
            trimmed: start > 0 || end < m.duration_ms,
            trim_revision: revision,
            release_authorized: release_count > 0,
            release_count,
        })
    }

    pub fn list_takes(
        &self,
        current: impl Fn() -> bool,
    ) -> Result<Vec<ReviewTake>, ReviewStoreError> {
        self.list_takes_with_problems(current)
            .map(|(takes, _)| takes)
    }

    pub fn list_takes_with_problems(
        &self,
        current: impl Fn() -> bool,
    ) -> Result<(Vec<ReviewTake>, Vec<BrokenTakeDto>), ReviewStoreError> {
        self.still_in_place()?;
        if self.saved_count.load(Relaxed) != self.published_count.load(Relaxed) {
            self.sync_receipts()?;
        }
        let releases = self.release_index()?;
        let mut takes = Vec::new();
        let mut broken = Vec::new();
        let mut seen_ops = std::collections::HashSet::new();

        let classify_io = |e: &io::Error| match e.kind() {
            ErrorKind::NotFound => ClipProblem::Missing,
            ErrorKind::PermissionDenied => ClipProblem::Unreadable,
            _ => ClipProblem::Damaged,
        };

        for item in fs::read_dir(&self.takes)? {
            if !current() {
                return Err(ReviewStoreError::Revoked);
            }
            let item = item?;
            if !item.file_type()?.is_file() {
                continue;
            }
            let name = item.file_name();
            let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".json")) else {
                continue;
            };
            let manifest = match self.committed(id) {
                Ok(m) => m,
                Err(_) => continue,
            };
            seen_ops.insert(manifest.operation_id.clone());
            let created_at_utc = manifest.created_at_utc.clone();
            match self
                .object(&manifest)
                .and_then(|_| self.describe(manifest, None, &releases))
            {
                Ok(take) => takes.push(take),
                Err(e) => broken.push(BrokenTakeDto {
                    take_id: id.to_owned(),
                    created_at_utc: Some(created_at_utc),
                    problem: classify_io(&e),
                }),
            }
        }

        // Any committed receipt in ops/ whose manifest was missing, damaged or unreadable stays
        // visible as a broken clip card so the Start-screen count matches the cards shown.
        for item in fs::read_dir(&self.ops)? {
            if !current() {
                return Err(ReviewStoreError::Revoked);
            }
            let item = item?;
            if !item.file_type()?.is_file() {
                continue;
            }
            let name = item.file_name();
            let name_str = name.to_string_lossy();
            if !valid_name(&name_str, ".json") {
                continue;
            }
            let op_id = &name_str[..64];
            if seen_ops.contains(op_id) {
                continue;
            }
            let take_id = &op_id[..32];
            let problem = match json::<Receipt>(&item.path()) {
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => classify_io(&e),
                Ok(r) if r.schema_version != SCHEMA || r.take_id != take_id => ClipProblem::Damaged,
                Ok(_) => match json::<Manifest>(&self.takes.join(format!("{take_id}.json"))) {
                    Err(e) => classify_io(&e),
                    Ok(_) => ClipProblem::Damaged,
                },
            };
            broken.push(BrokenTakeDto {
                take_id: take_id.to_owned(),
                created_at_utc: None,
                problem,
            });
        }

        takes.sort_unstable_by(|a, b| {
            (&b.created_at_utc, &b.take_id).cmp(&(&a.created_at_utc, &a.take_id))
        });
        broken.sort_unstable_by(|a, b| {
            (&b.created_at_utc, &b.take_id).cmp(&(&a.created_at_utc, &a.take_id))
        });
        Ok((takes, broken))
    }

    pub fn prepare_trim(
        &self,
        take_id: &str,
        expected_revision: u64,
        range: Option<(u64, u64)>,
    ) -> Result<PendingTrim<'_>, ReviewStoreError> {
        use ReviewStoreError::*;
        if !self.locked {
            return Err(StorageError);
        }
        let _writer = self.trim_writer.lock().map_err(|_| StorageError)?;
        let m = self.committed(take_id)?;
        let (_, _, gops) = self.verified_object(&m)?;
        let mut take = self.describe(m, Some(&gops), self.release_index()?.as_ref())?;
        if take.trim_revision != expected_revision {
            return Err(StaleRevision);
        }
        let (start, end) = match range {
            Some((start, end)) => {
                gops::snap(&gops, take.duration_ms, start, end).ok_or(InvalidRange)?
            }
            None => (0, take.duration_ms),
        };
        take.trim_revision = expected_revision.checked_add(1).ok_or(StorageError)?;
        take.trim_start_ms = start;
        take.trim_end_ms = end;
        take.trimmed = start > 0 || end < take.duration_ms;
        let trim = Trim {
            schema_version: SCHEMA,
            take_id: take_id.to_owned(),
            trim_revision: take.trim_revision,
            trim_start_ms: start,
            trim_end_ms: end,
        };
        let mut tmp = tempfile::Builder::new()
            .prefix(".trim-")
            .tempfile_in(&self.trims)?;
        let bytes = serde_json::to_vec(&trim).map_err(|_| StorageError)?;
        io::Write::write_all(&mut tmp, &bytes)?;
        tmp.as_file().sync_all()?;
        Ok(PendingTrim {
            _writer,
            tmp,
            path: self.trims.join(format!("{take_id}.json")),
            take,
        })
    }

    pub fn sync_trims(&self) -> io::Result<()> {
        self.sync_dir(&self.trims)
    }

    pub(super) fn thumb_manifest_sha(&self, take_id: &str) -> io::Result<String> {
        Ok(self.committed(take_id)?.object_sha256)
    }

    pub(super) fn thumb_index(&self, take_id: &str) -> io::Result<(String, u64, Boundaries)> {
        let m = self.committed(take_id)?;
        let (_, key, gops) = self.verified_object(&m)?;
        Ok((key.sha256, m.duration_ms, gops))
    }

    // Use the verified descriptor for the range and recheck its identity after I/O.
    pub fn read_take_object_range(
        &self,
        take_id: &str,
        object_sha256: &str,
        range: Option<(u64, u64)>,
    ) -> io::Result<(u64, Vec<u8>)> {
        let m = self.committed(take_id)?;
        if m.object_sha256 != object_sha256 {
            return Err(invalid());
        }
        let (mut file, key, _) = self.verified_object(&m)?;
        let (start, end) = range.unwrap_or((0, m.bytes - 1));
        if start > end || end >= m.bytes {
            return Err(ErrorKind::InvalidInput.into());
        }
        file.seek(SeekFrom::Start(start))?;
        let mut buf = vec![0; (end - start + 1) as usize];
        file.read_exact(&mut buf)?;
        if ObjectKey::read(&file, &m)? != key {
            return Err(invalid());
        }
        Ok((m.bytes, buf))
    }

    pub fn commit(&self, request: Intent, pin: Pin) -> Result<Reply, Code> {
        if !self.locked {
            return Err(Code::StorageError);
        }
        self.still_in_place()?;
        let part = self.tmp.join(format!("{}.mp4.part", request.operation_id));
        // Only this job can own the name, so an older one is a failed attempt that something
        // else kept open. Without this, a retry would fail until Replay restarts.
        #[cfg(not(target_os = "linux"))]
        match remove(&part) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
            _ => (),
        }
        let mut options = OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.write(true).create_new(true).open(&part)?;
        let result = (|| {
            let media =
                mux_paired_take_fmp4(&mut file, &pin.init, &pin.rows).map_err(|e| match e {
                    MuxError::Audio => Code::AudioUnsupported,
                    MuxError::Timing => Code::TimingUnsupported,
                    MuxError::Storage(e) => e.into(),
                })?;
            file.sync_all()?;
            crash_point();
            let dest = self.objects.join(format!("{}.mp4", media.object_sha256));
            // A hard link publishes atomically without ever replacing a racing writer.
            match fs::hard_link(&part, &dest) {
                Ok(()) => (),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                    verify_object(&dest, &media.object_sha256, media.bytes)?
                }
                Err(e) => return Err(Code::from(e)),
            }
            crash_point();
            flush_new_name(&file)?;
            host::sync_folder(&self.objects)?;
            crash_point();
            Ok(media)
        })();
        drop(file);
        remove(&part)?;
        crash_point();
        let media = result?;
        let m = Manifest {
            schema_version: SCHEMA,
            take_id: request.operation_id[..32].to_owned(),
            operation_id: request.operation_id,
            station_id: request.station_id,
            session_id: request.session_id,
            source_id: request.source_id,
            object_sha256: media.object_sha256,
            bytes: media.bytes,
            requested_start_ms: request.start_ms,
            requested_end_ms: request.end_ms,
            actual_start_ms: media.actual_start_ms,
            actual_end_ms: media.actual_end_ms,
            duration_ms: media.duration_ms,
            audio_origin: pin.origin,
            privacy: "private".into(),
            release_authorized: false,
            created_at_utc: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        };
        publish_json_unsynced(&self.takes, &format!("{}.json", m.take_id), &m)?;
        self.sync_dir(&self.takes)?;
        crash_point();
        self.receipt(&m)?;
        crash_point();
        Ok(m.reply(false))
    }
}

// Save jobs can overlap. Keep the alias on this blocking worker only, never across an await.
thread_local! { static OPERATION: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) }; }
pub(super) fn with_operation<T>(save: Option<u64>, work: impl FnOnce() -> T) -> T {
    struct Reset(Option<u64>);
    impl Drop for Reset {
        fn drop(&mut self) {
            OPERATION.set(self.0);
        }
    }
    let _reset = Reset(OPERATION.replace(save));
    work()
}

impl From<io::Error> for Code {
    fn from(error: io::Error) -> Self {
        tracing::error!(name: "rf.save_io", save=OPERATION.get(), code=?error.kind(), os=?error.raw_os_error());
        if is_disk_full(&error) {
            Self::DiskFull
        } else {
            Self::StorageError
        }
    }
}
