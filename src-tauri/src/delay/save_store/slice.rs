//! Cross-platform read-only codec-copy trimmed-Take byte reader.
use super::*;
use crate::stitcher::fmp4::slice_codec_copy_fmp4;
use std::borrow::Cow;

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrimmedTakeSlice {
    pub take_id: String,
    pub object_sha256: String,
    pub trim_revision: u64,
    pub trim_start_ms: u64,
    pub trim_end_ms: u64,
    pub exported_duration_ms: u64,
    pub exported_bytes: u64,
    pub exported_sha256: String,
    pub stem: String,
    pub bytes: Vec<u8>,
}

#[cfg(target_os = "linux")]
fn open_dir_nofollow(parent: &File, name: &std::ffi::OsStr) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(fd_path(parent).join(name))
}

#[cfg(target_os = "linux")]
fn open_root_nofollow(root: &Path) -> io::Result<File> {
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
        dir = open_dir_nofollow(&dir, name)?;
    }
    Ok(dir)
}

#[cfg(not(target_os = "linux"))]
fn ensure_real_dir(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return Err(invalid());
    }
    Ok(())
}

fn ensure_optional_real_dir(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.file_type().is_symlink() && meta.file_type().is_dir() => Ok(()),
        Ok(_) => Err(invalid()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Read-only handle exposing only trimmed-Take slicing so callers cannot reach
/// any writer, lock, receipt, metadata, or export path on `Store`.
#[allow(dead_code)]
pub(crate) struct ReadOnlyLibrary(Store);

impl ReadOnlyLibrary {
    #[allow(dead_code)]
    pub(crate) fn open(root: &Path) -> io::Result<Self> {
        Store::open_library_readonly(root).map(Self)
    }

    #[allow(dead_code)]
    pub(crate) fn read_trimmed_take_slice(
        &self,
        take_id: &str,
        expected_trim_revision: Option<u64>,
        max_bytes: usize,
    ) -> Result<TrimmedTakeSlice, ReviewStoreError> {
        self.0
            .read_trimmed_take_slice(take_id, expected_trim_revision, max_bytes)
    }
}

impl Store {
    fn open_library_readonly(root: &Path) -> io::Result<Self> {
        if !root.is_absolute()
            || root.parent().is_none()
            || root.components().any(|c| c == Component::ParentDir)
        {
            return Err(invalid());
        }

        #[cfg(target_os = "linux")]
        let (dirs, base, objects, takes, ops, trims, trims_pinned) = {
            let root_dir = open_root_nofollow(root)?;
            let base = fd_path(&root_dir);
            let marker: Marker = json(&base.join(MARKER))?;
            if !marker.valid() {
                return Err(invalid());
            }
            let mount_id = Self::mount(&root_dir)?;
            let mut dirs = vec![root_dir];
            let mut open_required = |name: &str| -> io::Result<PathBuf> {
                let dir = open_dir_nofollow(&dirs[0], name.as_ref())?;
                if Self::mount(&dir)? != mount_id {
                    return Err(invalid());
                }
                let path = fd_path(&dir);
                dirs.push(dir);
                Ok(path)
            };
            let objects = open_required("objects")?;
            let takes = open_required("takes")?;
            let ops = open_required("ops")?;
            let (trims, trims_pinned) = match open_dir_nofollow(&dirs[0], "trims".as_ref()) {
                Ok(dir) => {
                    if Self::mount(&dir)? != mount_id {
                        return Err(invalid());
                    }
                    let path = fd_path(&dir);
                    dirs.push(dir);
                    (path, true)
                }
                Err(e) if e.kind() == ErrorKind::NotFound => (base.join("trims"), false),
                Err(e) => return Err(e),
            };
            (dirs, base, objects, takes, ops, trims, trims_pinned)
        };

        #[cfg(not(target_os = "linux"))]
        let (dirs, base, objects, takes, ops, trims, trims_pinned) = {
            let base: PathBuf = root.components().collect();
            ensure_real_dir(&base)?;
            let marker: Marker = json(&base.join(MARKER))?;
            if !marker.valid() {
                return Err(invalid());
            }
            let objects = base.join("objects");
            let takes = base.join("takes");
            let ops = base.join("ops");
            let trims = base.join("trims");
            ensure_real_dir(&objects)?;
            ensure_real_dir(&takes)?;
            ensure_real_dir(&ops)?;
            ensure_optional_real_dir(&trims)?;
            (Vec::new(), base, objects, takes, ops, trims, false)
        };

        Ok(Self {
            _dirs: dirs,
            lock_file: None,
            locked: false,
            trims_pinned,
            tmp: base.join("tmp"),
            objects,
            takes,
            ops,
            trims,
            meta: base.join("meta"),
            releases: base.join("releases"),
            staging: base.join("staging"),
            export_path: Err(Disabled::LibraryUnconfigured),
            backing: Backing::Durable,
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
            published_count: AtomicU32::new(0),
            saved_count: AtomicU32::new(0),
            #[cfg(test)]
            review_hashes: AtomicU32::new(0),
            #[cfg(test)]
            fail_next_sync: Default::default(),
        })
    }

    fn verify_readonly_dirs(&self) -> io::Result<()> {
        #[cfg(not(target_os = "linux"))]
        {
            ensure_real_dir(&self.objects)?;
            ensure_real_dir(&self.takes)?;
            ensure_real_dir(&self.ops)?;
        }
        if !self.trims_pinned {
            ensure_optional_real_dir(&self.trims)?;
        }
        Ok(())
    }

    #[allow(dead_code)]
    pub(in crate::delay) fn read_trimmed_take_slice(
        &self,
        take_id: &str,
        expected_trim_revision: Option<u64>,
        max_bytes: usize,
    ) -> Result<TrimmedTakeSlice, ReviewStoreError> {
        if max_bytes == 0 {
            return Err(ReviewStoreError::InvalidRange);
        }

        let (object_sha256, source, take) = {
            let _trim = self
                .trim_writer
                .lock()
                .map_err(|_| ReviewStoreError::StorageError)?;
            self.verify_readonly_dirs()?;
            let m = self.committed(take_id)?;
            if m.bytes == 0 || m.bytes > MAX_OBJECT_BYTES {
                return Err(ReviewStoreError::StorageError);
            }
            let mut file = self.object(&m)?;
            let len = usize::try_from(m.bytes).map_err(|_| ReviewStoreError::StorageError)?;
            let mut source = vec![0u8; len];
            file.read_exact(&mut source)?;
            if file.metadata()?.len() != m.bytes
                || format!("{:x}", Sha256::digest(&source)) != m.object_sha256
            {
                return Err(ReviewStoreError::StorageError);
            }
            let gops: Boundaries = gops::intervals(&source, m.duration_ms)
                .ok_or(ReviewStoreError::StorageError)?
                .into();
            let object_sha256 = m.object_sha256.clone();
            let take = self
                .describe(m, Some(&gops), &Releases::default())
                .map_err(|_| ReviewStoreError::StorageError)?;
            (object_sha256, source, take)
        };

        if let Some(expected) = expected_trim_revision {
            if take.trim_revision != expected {
                return Err(ReviewStoreError::StaleRevision);
            }
        }

        let stem = release::stem(&take.created_at_utc, &take.take_id)
            .map_err(|_| ReviewStoreError::StorageError)?;

        let (exported_duration_ms, exported_sha256, owned) = {
            let sliced = slice_codec_copy_fmp4(
                &source,
                take.trim_start_ms,
                take.trim_end_ms,
                take.duration_ms,
            )
            .map_err(|_| ReviewStoreError::StorageError)?;
            if sliced.bytes.is_empty() {
                return Err(ReviewStoreError::StorageError);
            }
            if sliced.bytes.len() > max_bytes {
                return Err(ReviewStoreError::InvalidRange);
            }
            let owned = match sliced.bytes {
                Cow::Borrowed(_) => None,
                Cow::Owned(bytes) => Some(bytes),
            };
            (sliced.exported_duration_ms, sliced.exported_sha256, owned)
        };

        let bytes = owned.unwrap_or(source);
        let exported_bytes =
            u64::try_from(bytes.len()).map_err(|_| ReviewStoreError::StorageError)?;

        Ok(TrimmedTakeSlice {
            take_id: take.take_id,
            object_sha256,
            trim_revision: take.trim_revision,
            trim_start_ms: take.trim_start_ms,
            trim_end_ms: take.trim_end_ms,
            exported_duration_ms,
            exported_bytes,
            exported_sha256,
            stem,
            bytes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::SourceId;
    use crate::rtmp::dvr::{Clock, DvrFeed};
    use crate::stitcher::fmp4::{mux_paired_take_fmp4, paired_intervals};
    use serde_json::json;
    use tempfile::TempDir;

    struct ZeroClock;
    impl Clock for ZeroClock {
        fn now(&self) -> u64 {
            0
        }
    }

    fn flv_sample(prefix: &[u8]) -> &'static [u8] {
        let mut rest = &include_bytes!("../../../tests/fixtures/media-backend.flv")[13..];
        while rest.len() >= 15 {
            let len = u32::from_be_bytes([0, rest[1], rest[2], rest[3]]) as usize;
            let packet = &rest[11..11 + len];
            if packet.starts_with(prefix) {
                return packet;
            }
            rest = &rest[15 + len..];
        }
        panic!("fixture missing {prefix:?}");
    }

    fn build_paired_fmp4() -> (Vec<u8>, u64, u64, u64, String) {
        let mut data = &include_bytes!("../../../tests/fixtures/media-backend.flv")[13..];
        let mut video = Vec::new();
        while data.len() >= 15 && video.len() < 15 {
            let len = u32::from_be_bytes([0, data[1], data[2], data[3]]) as usize;
            if data[0] == 9 && data[12] == 1 {
                video.push(&data[11..11 + len]);
            }
            data = &data[15 + len..];
        }
        let feed = Arc::new(
            DvrFeed::new(
                SourceId::parse_hex(&"3".repeat(32)).unwrap(),
                Arc::new(ZeroClock),
            )
            .unwrap(),
        );
        let mut tx = feed.publish().unwrap();
        tx.packet(true, 0, flv_sample(&[0x17, 0])).unwrap();
        tx.packet(false, 0, flv_sample(&[0xaf, 0])).unwrap();
        let mut v = 0u64;
        let mut a = 0u64;
        let end = 6000u64;
        loop {
            let vt = (v * 1000 + 15) / 30;
            let at = (a * 64 + 1) / 3;
            if at <= vt + 23 && at <= end + 22 {
                tx.packet(false, at as u32, flv_sample(&[0xaf, 1])).unwrap();
                a += 1;
            } else if vt <= end {
                let idx = (v % 15) as usize;
                tx.packet(true, vt as u32, video[idx]).unwrap();
                v += 1;
            } else {
                break;
            }
        }
        let view = feed.try_save_view().unwrap();
        let init = view.init_shared().unwrap();
        let rows_all = view.snapshot().unwrap();
        let selected = &rows_all[1..rows_all.len() - 1];
        let mut paired = Vec::with_capacity(selected.len());
        for proof in selected {
            let payload = view.observe(proof, &init).unwrap();
            paired.push((proof.clone(), payload));
        }
        let mut out = Vec::new();
        let muxed = mux_paired_take_fmp4(&mut out, &init, &paired).unwrap();
        assert_eq!(out.len() as u64, muxed.bytes);
        (
            out,
            muxed.actual_start_ms,
            muxed.actual_end_ms,
            muxed.duration_ms,
            muxed.object_sha256,
        )
    }

    struct Fixture {
        _tmp: TempDir,
        root: PathBuf,
        take_id: String,
        op_id: String,
        object_sha256: String,
        object_bytes: Vec<u8>,
        duration_ms: u64,
    }

    impl Fixture {
        fn new(create_trims: bool) -> Self {
            let tmp = TempDir::new().unwrap();
            let root = tmp.path().join("library");
            fs::create_dir_all(root.join("objects")).unwrap();
            fs::create_dir_all(root.join("takes")).unwrap();
            fs::create_dir_all(root.join("ops")).unwrap();
            if create_trims {
                fs::create_dir_all(root.join("trims")).unwrap();
            }
            fs::write(
                root.join(MARKER),
                serde_json::to_vec(&json!({
                    "schema_version": 1,
                    "library_uuid": "11111111-2222-4333-8444-555555555555"
                }))
                .unwrap(),
            )
            .unwrap();

            let (object_bytes, actual_start_ms, actual_end_ms, duration_ms, object_sha256) =
                build_paired_fmp4();
            let take_id = "abcdef0123456789abcdef0123456789".to_owned();
            let op_id = format!("{take_id}0123456789abcdef0123456789abcdef");

            fs::write(
                root.join("objects").join(format!("{object_sha256}.mp4")),
                &object_bytes,
            )
            .unwrap();
            fs::write(
                root.join("takes").join(format!("{take_id}.json")),
                serde_json::to_vec(&json!({
                    "schema_version": 1,
                    "take_id": take_id,
                    "operation_id": op_id,
                    "station_id": "local-program",
                    "session_id": "2".repeat(32),
                    "source_id": "3".repeat(32),
                    "object_sha256": object_sha256,
                    "bytes": object_bytes.len().to_string(),
                    "requested_start_ms": actual_start_ms,
                    "requested_end_ms": actual_end_ms,
                    "actual_start_ms": actual_start_ms,
                    "actual_end_ms": actual_end_ms,
                    "duration_ms": duration_ms,
                    "audio_origin": "real_paired",
                    "privacy": "private",
                    "release_authorized": false,
                    "created_at_utc": "2026-12-21T16:30:45.123Z"
                }))
                .unwrap(),
            )
            .unwrap();
            fs::write(
                root.join("ops").join(format!("{op_id}.json")),
                serde_json::to_vec(&json!({
                    "schema_version": 1,
                    "take_id": take_id
                }))
                .unwrap(),
            )
            .unwrap();

            Self {
                _tmp: tmp,
                root,
                take_id,
                op_id,
                object_sha256,
                object_bytes,
                duration_ms,
            }
        }

        fn write_trim(&self, revision: u64, start_ms: u64, end_ms: u64) {
            fs::create_dir_all(self.root.join("trims")).unwrap();
            fs::write(
                self.root
                    .join("trims")
                    .join(format!("{}.json", self.take_id)),
                serde_json::to_vec(&json!({
                    "schema_version": 1,
                    "take_id": self.take_id,
                    "trim_revision": revision.to_string(),
                    "trim_start_ms": start_ms,
                    "trim_end_ms": end_ms
                }))
                .unwrap(),
            )
            .unwrap();
        }

        fn tracked_hashes(&self) -> [String; 3] {
            let paths = [
                self.root
                    .join("objects")
                    .join(format!("{}.mp4", self.object_sha256)),
                self.root
                    .join("takes")
                    .join(format!("{}.json", self.take_id)),
                self.root.join("ops").join(format!("{}.json", self.op_id)),
            ];
            paths.map(|p| format!("{:x}", Sha256::digest(fs::read(p).unwrap())))
        }
    }

    #[test]
    fn untrimmed_take_returns_exact_object_bytes_and_privacy_safe_stem() {
        let fx = Fixture::new(false);
        let before = fx.tracked_hashes();
        fs::create_dir_all(fx.root.join("meta")).unwrap();
        fs::write(
            fx.root.join("meta").join(format!("{}.json", fx.take_id)),
            serde_json::to_vec(&json!({
                "schema_version": 1,
                "take_id": fx.take_id,
                "meta_revision": "1",
                "updated_at_utc": "2026-12-21T16:31:00.000Z",
                "body": { "title": "Private Athlete Full Name" }
            }))
            .unwrap(),
        )
        .unwrap();

        let store = ReadOnlyLibrary::open(&fx.root).unwrap();
        let slice = store
            .read_trimmed_take_slice(&fx.take_id, Some(0), MAX_OBJECT_BYTES as usize)
            .unwrap();

        assert_eq!(slice.take_id, fx.take_id);
        assert_eq!(slice.object_sha256, fx.object_sha256);
        assert_eq!(slice.trim_revision, 0);
        assert_eq!(slice.trim_start_ms, 0);
        assert_eq!(slice.trim_end_ms, fx.duration_ms);
        assert_eq!(slice.exported_duration_ms, fx.duration_ms);
        assert_eq!(slice.exported_bytes, fx.object_bytes.len() as u64);
        assert_eq!(slice.exported_sha256, fx.object_sha256);
        assert_eq!(slice.stem, "retakeforge-20261221-163045-abcdef01");
        assert!(!slice.stem.contains("Private"));
        assert!(!slice.stem.contains("Athlete"));
        assert_eq!(slice.bytes, fx.object_bytes);
        assert_eq!(fx.tracked_hashes(), before);
        assert!(!fx.root.join("exports").exists());
        assert!(!fx.root.join("releases").exists());
        assert!(!fx.root.join("trims").exists());
    }

    #[test]
    fn trimmed_take_slices_codec_copy_without_mutating_stored_files() {
        let fx = Fixture::new(true);
        let intervals = paired_intervals(&fx.object_bytes, fx.duration_ms).unwrap();
        assert!(intervals.len() >= 4, "expected at least 4 GOPs");
        let start_ms = intervals[1].0;
        let end_ms = intervals[intervals.len() - 2].1;
        fx.write_trim(1, start_ms, end_ms);

        let before = fx.tracked_hashes();
        let trim_path = fx.root.join("trims").join(format!("{}.json", fx.take_id));
        let trim_before = fs::read(&trim_path).unwrap();

        let store = ReadOnlyLibrary::open(&fx.root).unwrap();
        let slice = store
            .read_trimmed_take_slice(&fx.take_id, Some(1), MAX_OBJECT_BYTES as usize)
            .unwrap();

        assert_eq!(slice.take_id, fx.take_id);
        assert_eq!(slice.object_sha256, fx.object_sha256);
        assert_eq!(slice.trim_revision, 1);
        assert_eq!(slice.trim_start_ms, start_ms);
        assert_eq!(slice.trim_end_ms, end_ms);
        assert_eq!(slice.exported_duration_ms, end_ms - start_ms);
        assert_eq!(slice.exported_bytes, slice.bytes.len() as u64);
        assert_eq!(
            slice.exported_sha256,
            format!("{:x}", Sha256::digest(&slice.bytes))
        );
        assert_ne!(slice.exported_sha256, fx.object_sha256);
        assert!(slice.bytes.len() < fx.object_bytes.len());
        assert_eq!(slice.stem, "retakeforge-20261221-163045-abcdef01");
        assert_eq!(&slice.bytes[4..8], b"ftyp");
        let expected_gops = intervals.len() - 2;
        let mut cursor = slice.bytes.as_slice();
        let mut moof_count = 0usize;
        while !cursor.is_empty() {
            let size = u32::from_be_bytes(cursor[..4].try_into().unwrap()) as usize;
            if &cursor[4..8] == b"moof" {
                moof_count += 1;
            }
            cursor = &cursor[size..];
        }
        assert_eq!(moof_count, expected_gops * 2);
        assert_eq!(fx.tracked_hashes(), before);
        assert_eq!(fs::read(&trim_path).unwrap(), trim_before);
        assert!(!fx.root.join("releases").exists());

        fx.write_trim(2, 0, fx.duration_ms);
        let reset = store
            .read_trimmed_take_slice(&fx.take_id, Some(2), MAX_OBJECT_BYTES as usize)
            .unwrap();
        assert_eq!(reset.trim_revision, 2);
        assert_eq!(reset.exported_sha256, fx.object_sha256);
        assert_eq!(reset.bytes, fx.object_bytes);
    }

    #[test]
    fn stale_expected_trim_revision_fails_closed() {
        let fx = Fixture::new(true);
        let store = ReadOnlyLibrary::open(&fx.root).unwrap();

        assert_eq!(
            store.read_trimmed_take_slice(&fx.take_id, Some(1), MAX_OBJECT_BYTES as usize),
            Err(ReviewStoreError::StaleRevision)
        );
        assert!(store
            .read_trimmed_take_slice(&fx.take_id, None, MAX_OBJECT_BYTES as usize)
            .is_ok());

        let intervals = paired_intervals(&fx.object_bytes, fx.duration_ms).unwrap();
        fx.write_trim(1, intervals[1].0, intervals[2].1);

        assert_eq!(
            store.read_trimmed_take_slice(&fx.take_id, Some(0), MAX_OBJECT_BYTES as usize),
            Err(ReviewStoreError::StaleRevision)
        );
        assert_eq!(
            store.read_trimmed_take_slice(&fx.take_id, Some(2), MAX_OBJECT_BYTES as usize),
            Err(ReviewStoreError::StaleRevision)
        );
        assert_eq!(
            store
                .read_trimmed_take_slice(&fx.take_id, None, MAX_OBJECT_BYTES as usize)
                .unwrap()
                .trim_revision,
            1
        );
    }

    #[test]
    fn max_bytes_ceiling_fails_closed_when_exceeded() {
        let fx = Fixture::new(true);
        let store = ReadOnlyLibrary::open(&fx.root).unwrap();

        assert_eq!(
            store.read_trimmed_take_slice(&fx.take_id, Some(0), 0),
            Err(ReviewStoreError::InvalidRange)
        );
        assert_eq!(
            store.read_trimmed_take_slice(&fx.take_id, Some(0), fx.object_bytes.len() - 1),
            Err(ReviewStoreError::InvalidRange)
        );
        assert!(store
            .read_trimmed_take_slice(&fx.take_id, Some(0), fx.object_bytes.len())
            .is_ok());

        let intervals = paired_intervals(&fx.object_bytes, fx.duration_ms).unwrap();
        fx.write_trim(1, intervals[1].0, intervals[2].1);
        let sliced = store
            .read_trimmed_take_slice(&fx.take_id, Some(1), fx.object_bytes.len() - 1)
            .unwrap();
        assert!(sliced.bytes.len() < fx.object_bytes.len());
        assert_eq!(
            store.read_trimmed_take_slice(&fx.take_id, Some(1), sliced.bytes.len() - 1),
            Err(ReviewStoreError::InvalidRange)
        );
        assert!(store
            .read_trimmed_take_slice(&fx.take_id, Some(1), sliced.bytes.len())
            .is_ok());
    }

    #[test]
    fn tampered_object_oversized_manifest_and_missing_take_fail_closed() {
        let fx = Fixture::new(true);
        let store = ReadOnlyLibrary::open(&fx.root).unwrap();

        assert_eq!(
            store.read_trimmed_take_slice(&"9".repeat(32), None, MAX_OBJECT_BYTES as usize),
            Err(ReviewStoreError::NotFound)
        );
        assert_eq!(
            store.0.prepare_trim(&fx.take_id, 0, Some((0, 1000))).err(),
            Some(ReviewStoreError::StorageError)
        );

        let obj_path = fx
            .root
            .join("objects")
            .join(format!("{}.mp4", fx.object_sha256));
        let mut tampered = fx.object_bytes.clone();
        tampered[20] ^= 0xff;
        fs::write(&obj_path, &tampered).unwrap();
        assert_eq!(
            store.read_trimmed_take_slice(&fx.take_id, Some(0), MAX_OBJECT_BYTES as usize),
            Err(ReviewStoreError::StorageError)
        );

        fs::write(&obj_path, &fx.object_bytes).unwrap();
        let manifest_path = fx.root.join("takes").join(format!("{}.json", fx.take_id));
        let original_manifest = fs::read(&manifest_path).unwrap();
        let mut oversized: serde_json::Value = serde_json::from_slice(&original_manifest).unwrap();
        oversized["bytes"] = json!((MAX_OBJECT_BYTES + 1).to_string());
        fs::write(&manifest_path, serde_json::to_vec(&oversized).unwrap()).unwrap();
        assert_eq!(
            store.read_trimmed_take_slice(&fx.take_id, Some(0), MAX_OBJECT_BYTES as usize),
            Err(ReviewStoreError::StorageError)
        );

        fs::write(&manifest_path, &original_manifest).unwrap();
        fx.write_trim(1, 123, 1500);
        assert_eq!(
            store.read_trimmed_take_slice(&fx.take_id, Some(1), MAX_OBJECT_BYTES as usize),
            Err(ReviewStoreError::StorageError)
        );
    }

    #[test]
    fn open_library_readonly_validates_marker_and_rejects_symlinks() {
        let fx = Fixture::new(true);
        assert!(ReadOnlyLibrary::open(Path::new("relative/library")).is_err());
        assert!(ReadOnlyLibrary::open(&fx.root.join("../library")).is_err());

        let bad_marker_tmp = TempDir::new().unwrap();
        let bad_root = bad_marker_tmp.path().join("lib");
        fs::create_dir_all(bad_root.join("objects")).unwrap();
        fs::create_dir_all(bad_root.join("takes")).unwrap();
        fs::create_dir_all(bad_root.join("ops")).unwrap();
        assert!(ReadOnlyLibrary::open(&bad_root).is_err());
        fs::write(
            bad_root.join(MARKER),
            br#"{"schema_version":2,"library_uuid":"11111111-2222-4333-8444-555555555555"}"#,
        )
        .unwrap();
        assert!(ReadOnlyLibrary::open(&bad_root).is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let link_root = fx._tmp.path().join("root-link");
            symlink(&fx.root, &link_root).unwrap();
            assert!(ReadOnlyLibrary::open(&link_root).is_err());

            let trims = fx.root.join("trims");
            fs::remove_dir(&trims).unwrap();
            symlink(fx.root.join("takes"), &trims).unwrap();
            assert!(ReadOnlyLibrary::open(&fx.root).is_err());
            fs::remove_file(&trims).unwrap();
            fs::create_dir(&trims).unwrap();

            let obj = fx
                .root
                .join("objects")
                .join(format!("{}.mp4", fx.object_sha256));
            let real_copy = fx._tmp.path().join("real.mp4");
            fs::rename(&obj, &real_copy).unwrap();
            symlink(&real_copy, &obj).unwrap();
            let store = ReadOnlyLibrary::open(&fx.root).unwrap();
            assert_eq!(
                store.read_trimmed_take_slice(&fx.take_id, Some(0), MAX_OBJECT_BYTES as usize),
                Err(ReviewStoreError::StorageError)
            );
        }
    }
}
