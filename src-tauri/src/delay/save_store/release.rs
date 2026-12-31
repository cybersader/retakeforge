//! A release receipt records one confirmed copy, never authority for the next.
pub(crate) use super::filename_key::filename_collision_key;
use super::*;
use crate::buffer::SourceId;
use crate::delay::review_wire::{Code as Reject, Reply as ReviewReply};
use crate::stitcher::fmp4::slice_codec_copy_fmp4;
use std::collections::{HashMap, HashSet};
use std::io::Write;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
struct Release {
    schema_version: u32,
    #[serde(deserialize_with = "wire::session")]
    release_id: String,
    #[serde(deserialize_with = "wire::session")]
    take_id: String,
    #[serde(deserialize_with = "wire::digest")]
    object_sha256: String,
    #[serde(with = "wire::decimal")]
    trim_revision: u64,
    #[serde(deserialize_with = "wire::ms")]
    trim_start_ms: u64,
    #[serde(deserialize_with = "wire::ms")]
    trim_end_ms: u64,
    #[serde(deserialize_with = "wire::ms")]
    exported_duration_ms: u64,
    #[serde(with = "wire::decimal")]
    exported_bytes: u64,
    #[serde(deserialize_with = "wire::digest")]
    exported_sha256: String,
    filename: String,
    consent_confirmed: bool,
    confirmed_at_utc: String,
}
wire::object_only!(Release);

pub(super) fn stem(created: &str, id: &str) -> io::Result<String> {
    let utc = chrono::DateTime::parse_from_rfc3339(created).map_err(|_| invalid())?;
    Ok(format!(
        "retakeforge-{}-{}",
        utc.format("%Y%m%d-%H%M%S"),
        id.get(..8).ok_or_else(invalid)?
    ))
}

const MAX_TITLE_STEM_SCALARS: usize = 80;
const MAX_TITLE_STEM_BYTES: usize = 120;

fn is_windows_reserved_name(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or(name).trim();
    let upper = base.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "CONIN$"
            | "CONOUT$"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "COM\u{00B9}"
            | "COM\u{00B2}"
            | "COM\u{00B3}"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
            | "LPT\u{00B9}"
            | "LPT\u{00B2}"
            | "LPT\u{00B3}"
    )
}

fn is_bidi_or_invisible(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

pub(crate) fn sanitize_title_stem(title: &str) -> Option<String> {
    let mut cleaned = String::new();
    let mut prev_space = false;
    let mut prev_dash = false;
    for ch in title.trim().chars() {
        if is_bidi_or_invisible(ch) {
            continue;
        }
        if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            if !cleaned.is_empty() && !prev_dash {
                while cleaned.ends_with(' ') {
                    cleaned.pop();
                }
                if !cleaned.is_empty() && !cleaned.ends_with('-') {
                    cleaned.push('-');
                    prev_dash = true;
                    prev_space = false;
                }
            }
            continue;
        }
        if ch.is_whitespace() {
            if !cleaned.is_empty() && !prev_space && !prev_dash {
                cleaned.push(' ');
                prev_space = true;
            }
            continue;
        }
        if ch == '-' {
            if !cleaned.is_empty() && !prev_dash {
                while cleaned.ends_with(' ') {
                    cleaned.pop();
                }
                if !cleaned.is_empty() && !cleaned.ends_with('-') {
                    cleaned.push('-');
                    prev_dash = true;
                    prev_space = false;
                }
            }
            continue;
        }
        if ch == '.' {
            if cleaned.ends_with('.') {
                continue;
            }
            cleaned.push('.');
            prev_space = false;
            prev_dash = false;
            continue;
        }
        cleaned.push(ch);
        prev_space = false;
        prev_dash = false;
    }
    let trimmed = cleaned.trim_matches(|c: char| c == ' ' || c == '.' || c == '-');
    if trimmed.is_empty() {
        return None;
    }
    let mut capped = String::new();
    let mut scalars = 0usize;
    for ch in trimmed.chars() {
        if scalars >= MAX_TITLE_STEM_SCALARS || capped.len() + ch.len_utf8() > MAX_TITLE_STEM_BYTES
        {
            break;
        }
        capped.push(ch);
        scalars += 1;
    }
    let final_stem = capped
        .trim_matches(|c: char| c == ' ' || c == '.' || c == '-')
        .to_owned();
    if final_stem.is_empty() {
        return None;
    }
    if is_windows_reserved_name(&final_stem) {
        Some(match final_stem.split_once('.') {
            Some((head, rest)) => format!("{}-clip.{rest}", head.trim_end()),
            None => format!("{final_stem}-clip"),
        })
    } else {
        Some(final_stem)
    }
}

pub(crate) fn export_stem(title: Option<&str>, created: &str, id: &str) -> io::Result<String> {
    if let Some(safe) = title.and_then(sanitize_title_stem) {
        return Ok(safe);
    }
    stem(created, id)
}

#[cfg(windows)]
fn strip_prefix_case_insensitive(path: &Path, base: &Path) -> Option<PathBuf> {
    let mut p_iter = path.components();
    for base_comp in base.components() {
        let path_comp = p_iter.next()?;
        if !path_comp
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&base_comp.as_os_str().to_string_lossy())
        {
            return None;
        }
    }
    Some(p_iter.as_path().to_owned())
}

pub(crate) fn short_export_folder(path: &Path) -> String {
    #[cfg(windows)]
    {
        let display = crate::clip_library::plain(path.to_owned());
        if let Some(local) = std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
        {
            let mut bases = vec![crate::clip_library::plain(local.clone())];
            if let Ok(canon) = local.canonicalize() {
                bases.push(crate::clip_library::plain(canon));
            }
            for base in bases {
                if let Some(rel) = strip_prefix_case_insensitive(&display, &base) {
                    if rel.as_os_str().is_empty() {
                        return "%LOCALAPPDATA%".to_owned();
                    }
                    return format!(
                        "%LOCALAPPDATA%\\{}",
                        rel.to_string_lossy().replace('/', "\\")
                    );
                }
            }
        }
        let text = display.to_string_lossy().replace('/', "\\");
        return if text.is_empty() {
            "Local exports folder".to_owned()
        } else {
            text
        };
    }
    #[cfg(not(windows))]
    {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from);
        if let Some(home) = home.filter(|h| !h.as_os_str().is_empty()) {
            if let Ok(rel) = path.strip_prefix(&home) {
                if rel.as_os_str().is_empty() {
                    return "~".to_owned();
                }
                return format!("~/{}", rel.to_string_lossy().replace('\\', "/"));
            }
        }
        let parts: Vec<String> = path
            .components()
            .filter_map(|c| match c {
                Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect();
        if parts.is_empty() {
            return "Local exports folder".to_owned();
        }
        let keep = parts.len().saturating_sub(2);
        parts[keep..].join("/")
    }
}

pub(crate) fn valid_export_filename(name: &str) -> bool {
    let Some(base) = name.strip_suffix(".mp4") else {
        return false;
    };
    !base.is_empty()
        && !base.starts_with('.')
        && name.len() <= 200
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
        && !name.contains("..")
        && !name
            .chars()
            .any(|c| c.is_control() || is_bidi_or_invisible(c))
}

fn existing_collision_keys(dir: &Path) -> io::Result<HashSet<String>> {
    let mut keys = HashSet::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        keys.insert(filename_collision_key(&entry.file_name().to_string_lossy()));
    }
    Ok(keys)
}

impl Release {
    fn valid_for(&self, m: &Manifest, _stem: &str) -> bool {
        let full = self.trim_start_ms == 0 && self.trim_end_ms == m.duration_ms;
        self.schema_version == SCHEMA
            && self.consent_confirmed
            && self.object_sha256 == m.object_sha256
            && self.take_id == m.take_id
            && self.confirmed_at_utc.ends_with('Z')
            && chrono::DateTime::parse_from_rfc3339(&self.confirmed_at_utc).is_ok()
            && (1..=MAX_OBJECT_BYTES).contains(&self.exported_bytes)
            && self.trim_end_ms.checked_sub(self.trim_start_ms) == Some(self.exported_duration_ms)
            && if full {
                self.exported_sha256 == m.object_sha256 && self.exported_bytes == m.bytes
            } else {
                self.trim_revision > 0
                    && valid_trim(self.trim_start_ms, self.trim_end_ms, m.duration_ms)
            }
            && valid_export_filename(&self.filename)
    }
}

// The sole writer owns this cache for the lifetime of the library lock.
// A replaced manifest cannot inherit the original object's consent history.
#[derive(Clone, Default)]
pub(super) struct Releases(HashMap<String, (String, u32)>);
impl Releases {
    pub(super) fn count(&self, m: &Manifest) -> u32 {
        self.0
            .get(&m.take_id)
            .filter(|(hash, _)| hash == &m.object_sha256)
            .map_or(0, |(_, n)| *n)
    }

    fn record(&mut self, r: &Release) -> io::Result<u32> {
        let (hash, count) = self.0.entry(r.take_id.clone()).or_default();
        if hash != &r.object_sha256 {
            *hash = r.object_sha256.clone();
            *count = 0;
        }
        *count = count.checked_add(1).ok_or_else(invalid)?;
        Ok(*count)
    }
}

#[cfg(unix)]
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::delay) struct DestinationIdentity {
    export_dir_path: PathBuf,
    dev: u64,
    ino: u64,
}

#[cfg(windows)]
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::delay) struct DestinationIdentity {
    export_dir_path: PathBuf,
    volume_serial: u64,
    file_id: [u8; 16],
}

#[derive(Serialize, Deserialize)]
struct ReleaseIntent {
    created_at_utc: String,
    // Legacy intents without identity cannot prove absence or publication.
    destination: Option<DestinationIdentity>,
    #[serde(flatten)]
    receipt: Release,
}

#[derive(Default)]
pub(super) struct Journal {
    counts: Arc<Releases>,
    pending: Vec<ReleaseIntent>,
    // A failed abort is not a candidate for promotion in this process.
    reserved_filenames: HashSet<String>,
}

impl Journal {
    fn has_collision(&self, key: &str) -> bool {
        self.reserved_filenames
            .iter()
            .any(|name| filename_collision_key(name) == key)
            || self
                .pending
                .iter()
                .any(|i| filename_collision_key(&i.receipt.filename) == key)
    }
}

impl Store {
    fn valid_receipt(&self, r: &Release, id: &str) -> bool {
        r.release_id == id
            && self.committed(&r.take_id).is_ok_and(|m| {
                stem(&m.created_at_utc, &m.take_id).is_ok_and(|base| r.valid_for(&m, &base))
            })
    }

    pub(super) fn load_releases(&self) -> io::Result<()> {
        let mut journal = self.release_writer.lock().map_err(|_| invalid())?;
        host::sync_folder(&self.releases)?;
        for entry in fs::read_dir(&self.releases)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let name = entry.file_name();
            let Some(stem) = name.to_str().and_then(|s| s.strip_suffix(".json")) else {
                continue;
            };
            if let Some(id) = stem.strip_suffix(".pending") {
                let Ok(intent) = json::<ReleaseIntent>(&entry.path()) else {
                    continue;
                };
                let r = &intent.receipt;
                if !self.valid_receipt(r, id) || intent.created_at_utc != r.confirmed_at_utc {
                    journal.reserved_filenames.insert(r.filename.clone());
                    continue;
                }
                // A crash after receipt sync but before unlink leaves both names.
                if json::<Release>(&self.releases.join(format!("{id}.json")))
                    .is_ok_and(|done| done == *r)
                {
                    self.retire_intent(&mut journal.reserved_filenames, r);
                } else {
                    journal.pending.push(intent);
                }
            } else if let Ok(r) = json::<Release>(&entry.path()) {
                if self.valid_receipt(&r, stem) {
                    Arc::make_mut(&mut journal.counts).record(&r)?;
                }
            }
        }
        self.reconcile(&mut journal);
        Ok(())
    }

    fn clear_intent(&self, id: &str) -> io::Result<()> {
        #[cfg(test)]
        if self.fail_next_unlink.swap(false, Relaxed) {
            return Err(io::Error::other("injected intent unlink failure"));
        }
        remove(&self.releases.join(format!("{id}.pending.json")))?;
        host::sync_folder(&self.releases)
    }

    fn retire_intent(&self, reserved: &mut HashSet<String>, r: &Release) -> bool {
        if self.clear_intent(&r.release_id).is_err() {
            reserved.insert(r.filename.clone());
            return false;
        }
        true
    }

    fn commit_receipt(&self, counts: &mut Arc<Releases>, r: &Release) -> io::Result<u32> {
        let name = format!("{}.json", r.release_id);
        match publish_json_unsynced(&self.releases, &name, r) {
            Ok(()) => (),
            Err(e)
                if e.kind() == ErrorKind::AlreadyExists
                    && json::<Release>(&self.releases.join(&name))? == *r =>
            {
                ()
            }
            Err(e) => return Err(e),
        }
        self.sync_receipt(counts, r)
    }

    fn sync_receipt(&self, counts: &mut Arc<Releases>, r: &Release) -> io::Result<u32> {
        self.sync_dir(&self.releases)?;
        Arc::make_mut(counts).record(r)
    }

    fn reconcile(&self, journal: &mut Journal) {
        journal.pending.retain(|intent| {
            let r = &intent.receipt;
            // A receipt rename may have succeeded just before a failed sync.
            // A released copy can be moved at any time, even before this retry.
            match json::<Release>(&self.releases.join(format!("{}.json", r.release_id))) {
                Ok(done) if done == *r && self.valid_receipt(&done, &r.release_id) => {
                    if self.sync_receipt(&mut journal.counts, r).is_err() {
                        return true;
                    }
                    self.retire_intent(&mut journal.reserved_filenames, r);
                    return false;
                }
                Err(e) if e.kind() == ErrorKind::NotFound => (),
                _ => return true,
            }
            // Never create the path or consult a cached descriptor here. Only
            // absence in the original directory proves a link did not survive.
            let Some(original) = &intent.destination else {
                return true;
            };
            if self.export_path.as_ref() != Ok(&original.export_dir_path) {
                return true;
            }
            let Ok(dir) = self.destination(false) else {
                return true;
            };
            if dir.identity != *original {
                return true;
            }
            match verify_object(
                &dir.path.join(&r.filename),
                &r.exported_sha256,
                r.exported_bytes,
            ) {
                Ok(()) => {
                    if host::sync_pin(&dir.file)
                        .and_then(|_| self.commit_receipt(&mut journal.counts, r))
                        .is_err()
                    {
                        return true;
                    }
                    self.retire_intent(&mut journal.reserved_filenames, r);
                    false
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    self.clear_intent(&r.release_id).is_err()
                }
                Err(_) => true,
            }
        });
    }

    #[cfg(any(target_os = "macos", windows))]
    fn export_on_different_drive(&self, path: &Path) -> bool {
        let Some(lib_mount) = self._dirs.first().and_then(|d| host::mount(d).ok()) else {
            return false;
        };
        matches!(host::nearest_existing_mount(path), Ok(exp_mount) if exp_mount != lib_mount)
    }

    /// Why no export folder is available, for a message the user can act on.
    pub(in crate::delay) fn export_problem(&self) -> Option<String> {
        let path = match &self.export_path {
            Ok(path) => path,
            Err(reason) => return Some(crate::clip_library::explain(*reason, "export")),
        };
        #[cfg(any(target_os = "macos", windows))]
        if self.export_on_different_drive(path) {
            return Some(
                "The export folder is on another drive than your saved clips. Set \
                 RETAKEFORGE_DVR_EXPORT_DIR to a folder on the same drive, then start Replay again."
                    .into(),
            );
        }
        let _ = path;
        None
    }

    pub(super) fn release_index(&self) -> io::Result<Arc<Releases>> {
        let mut journal = self.release_writer.lock().map_err(|_| invalid())?;
        self.reconcile(&mut journal);
        Ok(journal.counts.clone())
    }

    #[cfg(target_os = "linux")]
    pub(in crate::delay) fn destination(&self, create: bool) -> Result<Destination, Reject> {
        use std::os::unix::fs::MetadataExt;
        let err = Reject::ExportUnavailable;
        let mut pin = self.export_dir.lock().map_err(|_| err)?;
        let path = self.export_path.as_deref().map_err(|_| err)?;
        // Only provision on first use. A cached descriptor still works after
        // rename, so walk the configured path again without creating it.
        let dir = self
            .backing
            .open_dir(path, true, create && pin.is_none())
            .map_err(|_| err)?;
        let meta = dir.metadata().map_err(|_| err)?;
        if self._dirs.iter().any(|d| {
            d.metadata()
                .map_or(true, |m| (m.dev(), m.ino()) == (meta.dev(), meta.ino()))
        }) {
            return Err(err);
        }
        let file = Arc::new(dir);
        if create {
            let pinned = pin.get_or_insert_with(|| file.clone());
            let original = pinned.metadata().map_err(|_| err)?;
            if (original.dev(), original.ino()) != (meta.dev(), meta.ino()) {
                return Err(err);
            }
        }
        if meta.nlink() == 0 || meta.mode() & 0o777 != 0o700 {
            return Err(err);
        }
        Ok(Destination {
            identity: DestinationIdentity {
                export_dir_path: path.to_owned(),
                dev: meta.dev(),
                ino: meta.ino(),
            },
            path: fd_path(&file),
            file,
        })
    }

    #[cfg(target_os = "macos")]
    pub(in crate::delay) fn destination(&self, create: bool) -> Result<Destination, Reject> {
        use std::os::unix::fs::MetadataExt;
        let err = Reject::ExportUnavailable;
        self.still_in_place().map_err(|_| err)?;
        let mut pin = self.export_dir.lock().map_err(|_| err)?;
        let path = self.export_path.as_deref().map_err(|_| err)?;
        if self.export_on_different_drive(path) {
            return Err(err);
        }
        let dir = self
            .backing
            .open_dir(path, true, create && pin.is_none())
            .map_err(|_| err)?;
        let meta = dir.metadata().map_err(|_| err)?;
        if host::mount(&dir).ok() != self._dirs.first().and_then(|d| host::mount(d).ok()) {
            return Err(err);
        }
        if self._dirs.iter().any(|d| {
            d.metadata()
                .map_or(true, |m| (m.dev(), m.ino()) == (meta.dev(), meta.ino()))
        }) {
            return Err(err);
        }
        let file = Arc::new(dir);
        if create {
            let pinned = pin.get_or_insert_with(|| file.clone());
            let original = pinned.metadata().map_err(|_| err)?;
            if (original.dev(), original.ino()) != (meta.dev(), meta.ino()) {
                return Err(err);
            }
        }
        if meta.nlink() == 0
            || meta.mode() & 0o777 != 0o700
            || !host::is_private(&file).unwrap_or(false)
        {
            return Err(err);
        }
        let pinned_path = host::dir_path(&file).map_err(|_| err)?;
        Ok(Destination {
            identity: DestinationIdentity {
                export_dir_path: path.to_owned(),
                dev: meta.dev(),
                ino: meta.ino(),
            },
            path: pinned_path,
            file,
        })
    }

    #[cfg(windows)]
    pub(in crate::delay) fn destination(&self, create: bool) -> Result<Destination, Reject> {
        let err = Reject::ExportUnavailable;
        let mut pin = self.export_dir.lock().map_err(|_| err)?;
        let path = self.export_path.as_deref().map_err(|_| err)?;
        if self.export_on_different_drive(path) {
            return Err(err);
        }
        let dir = self
            .backing
            .open_dir(path, true, create && pin.is_none())
            .map_err(|_| err)?;
        let id = host::identity(&dir).map_err(|_| err)?;
        if self._dirs.first().and_then(|d| host::mount(d).ok()) != Some(id.0) {
            return Err(err);
        }
        if self
            ._dirs
            .iter()
            .any(|d| host::identity(d).map_or(true, |m| m == id))
        {
            return Err(err);
        }
        let file = Arc::new(dir);
        if create {
            let pinned = pin.get_or_insert_with(|| file.clone());
            let original = host::identity(pinned).map_err(|_| err)?;
            if original != id {
                return Err(err);
            }
        }
        if !host::is_private(&file).unwrap_or(false) {
            return Err(err);
        }
        let pinned_path = host::dir_path(&file).map_err(|_| err)?;
        Ok(Destination {
            identity: DestinationIdentity {
                export_dir_path: path.to_owned(),
                volume_serial: id.0,
                file_id: id.1,
            },
            path: pinned_path,
            file,
        })
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    fn destination(&self, _create: bool) -> Result<Destination, Reject> {
        Err(Reject::ExportUnavailable)
    }

    fn export_title(&self, id: &str) -> Option<String> {
        self.take_meta(id).ok().flatten().map(|m| m.body.title)
    }

    pub(in crate::delay) fn export_details(
        &self,
        id: &str,
        revision: u64,
    ) -> Result<(ReviewTake, String, String, String, String), Reject> {
        let dir = self.destination(true)?;
        let (take, hash) = self.review_take(id).map_err(ReviewStoreError::from)?;
        if take.trim_revision != revision {
            return Err(Reject::StaleRevision);
        }
        let title = self.export_title(id);
        let base = export_stem(title.as_deref(), &take.created_at_utc, id)
            .map_err(|_| Reject::StorageError)?;
        let journal = self
            .release_writer
            .lock()
            .map_err(|_| Reject::StorageError)?;
        let existing_keys =
            existing_collision_keys(&dir.path).map_err(|_| Reject::ExportUnavailable)?;
        let mut suffix: u32 = 1;
        let filename = loop {
            let candidate = if suffix == 1 {
                format!("{base}.mp4")
            } else {
                format!("{base}-{suffix}.mp4")
            };
            let key = filename_collision_key(&candidate);
            if journal.has_collision(&key) || existing_keys.contains(&key) {
                suffix = suffix.checked_add(1).ok_or(Reject::ExportUnavailable)?;
                continue;
            }
            match fs::symlink_metadata(dir.path.join(&candidate)) {
                Ok(_) => {
                    suffix = suffix.checked_add(1).ok_or(Reject::ExportUnavailable)?;
                }
                Err(e) if e.kind() == ErrorKind::NotFound => break candidate,
                Err(_) => return Err(Reject::ExportUnavailable),
            }
        };
        let location = short_export_folder(&dir.identity.export_dir_path);
        Ok((take, filename, base, location, hash))
    }

    /// Verifies that the export folder pinned by a completed export is still at `expected`
    /// and returns the ordinary OS path to pass to the file manager.
    pub(in crate::delay) fn verify_pinned_export_folder(
        &self,
        expected: &Path,
    ) -> Result<PathBuf, Reject> {
        let dir = self.destination(false)?;
        let actual = crate::clip_library::plain(dir.identity.export_dir_path);
        if actual != expected {
            return Err(Reject::ExportUnavailable);
        }
        let pin = self
            .export_dir
            .lock()
            .map_err(|_| Reject::ExportUnavailable)?;
        let Some(pinned) = pin.as_ref() else {
            return Err(Reject::ExportUnavailable);
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let orig = pinned.metadata().map_err(|_| Reject::ExportUnavailable)?;
            if (orig.dev(), orig.ino()) != (dir.identity.dev, dir.identity.ino) {
                return Err(Reject::ExportUnavailable);
            }
        }
        #[cfg(windows)]
        {
            let orig = host::identity(pinned).map_err(|_| Reject::ExportUnavailable)?;
            if orig != (dir.identity.volume_serial, dir.identity.file_id) {
                return Err(Reject::ExportUnavailable);
            }
        }
        Ok(actual)
    }

    pub(in crate::delay) fn stage_export(
        &self,
        approved: &ReviewTake,
        approved_hash: &str,
        approved_stem: &str,
    ) -> Result<PendingExport<'_>, Reject> {
        let dir = self.destination(true)?;
        // Serialize against edits, not capture or Stage. Read and hash the exact
        // bytes we will slice, even if Review already populated its cache.
        let trim = self.trim_writer.lock().map_err(|_| Reject::StorageError)?;
        let m = self
            .committed(&approved.take_id)
            .map_err(ReviewStoreError::from)?;
        if m.object_sha256 != approved_hash {
            return Err(Reject::StaleRelease);
        }
        let mut file = self.object(&m).map_err(|_| Reject::StaleRelease)?;
        let mut source = vec![0; m.bytes as usize];
        file.read_exact(&mut source)
            .map_err(|_| Reject::StorageError)?;
        if format!("{:x}", Sha256::digest(&source)) != approved_hash {
            return Err(Reject::StaleRelease);
        }
        let hash = m.object_sha256.clone();
        let index = self.release_index().map_err(|_| Reject::StorageError)?;
        let take = self
            .describe(m, None, &index)
            .map_err(|_| Reject::StorageError)?;
        if &take != approved {
            return Err(Reject::StaleRelease);
        }
        let sliced = slice_codec_copy_fmp4(
            &source,
            take.trim_start_ms,
            take.trim_end_ms,
            take.duration_ms,
        )
        .map_err(|_| Reject::StorageError)?;
        let mut tmp = self.stage_file(&dir).map_err(|e| {
            if is_disk_full(&e) {
                Reject::DiskFull
            } else {
                Reject::ExportUnavailable
            }
        })?;
        let staged = tmp.file();
        staged
            .write_all(&sliced.bytes)
            .and_then(|_| staged.sync_all())
            .map_err(|e| {
                if is_disk_full(&e) {
                    Reject::DiskFull
                } else {
                    Reject::ExportUnavailable
                }
            })?;
        crash_point();
        let base = approved_stem.to_owned();
        if base.is_empty() || !valid_export_filename(&format!("{base}.mp4")) {
            return Err(Reject::StorageError);
        }
        let receipt = Release {
            schema_version: SCHEMA,
            release_id: SourceId::mint().map_err(|_| Reject::StorageError)?.to_hex(),
            take_id: take.take_id.clone(),
            object_sha256: hash,
            trim_revision: take.trim_revision,
            trim_start_ms: take.trim_start_ms,
            trim_end_ms: take.trim_end_ms,
            exported_duration_ms: sliced.exported_duration_ms,
            exported_bytes: sliced.bytes.len() as u64,
            exported_sha256: sliced.exported_sha256,
            filename: format!("{base}.mp4"),
            consent_confirmed: true,
            confirmed_at_utc: chrono::Utc::now()
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        };
        Ok(PendingExport {
            store: self,
            _trim: trim,
            journal: self
                .release_writer
                .lock()
                .map_err(|_| Reject::StorageError)?,
            tmp,
            dir,
            base,
            suffix: 1,
            receipt,
            take,
        })
    }
}

pub(in crate::delay) struct Destination {
    pub(in crate::delay) identity: DestinationIdentity,
    pub(in crate::delay) path: PathBuf,
    pub(in crate::delay) file: Arc<File>,
}

#[cfg(not(target_os = "linux"))]
pub(in crate::delay) struct StagedFile {
    file: Option<File>,
    path: PathBuf,
}

#[cfg(not(target_os = "linux"))]
impl StagedFile {
    fn create_in(dir: &Path) -> io::Result<Self> {
        let mut rand = [0u8; 16];
        getrandom::fill(&mut rand).map_err(|_| invalid())?;
        let hex = format!("{:032x}", u128::from_be_bytes(rand));
        let path = dir.join(format!(".export-{hex}.part"));
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path)?;
        Ok(Self {
            file: Some(file),
            path,
        })
    }
}

#[cfg(not(target_os = "linux"))]
impl Drop for StagedFile {
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = remove(&self.path);
    }
}

pub(in crate::delay) enum Stage {
    #[cfg(target_os = "linux")]
    Unnamed(File),
    #[cfg(target_os = "linux")]
    Private(tempfile::NamedTempFile),
    #[cfg(not(target_os = "linux"))]
    Staged(StagedFile),
}

impl Stage {
    fn file(&mut self) -> &mut File {
        match self {
            #[cfg(target_os = "linux")]
            Self::Unnamed(file) => file,
            #[cfg(target_os = "linux")]
            Self::Private(tmp) => tmp.as_file_mut(),
            #[cfg(not(target_os = "linux"))]
            Self::Staged(tmp) => tmp
                .file
                .as_mut()
                .expect("staged file stays open until drop"),
        }
    }

    pub(in crate::delay) fn link(&self, dir: &Destination, filename: &str) -> io::Result<()> {
        match self {
            #[cfg(target_os = "linux")]
            Self::Unnamed(file) => {
                use std::ffi::CString;
                use std::os::fd::AsRawFd;
                let source = CString::new(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
                let name = CString::new(filename)?;
                // SAFETY: both descriptors and NUL-terminated names live across
                // linkat. Only the process-owned source descriptor is followed.
                let result = unsafe {
                    libc::linkat(
                        libc::AT_FDCWD,
                        source.as_ptr(),
                        dir.file.as_raw_fd(),
                        name.as_ptr(),
                        libc::AT_SYMLINK_FOLLOW,
                    )
                };
                if result != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            }
            #[cfg(target_os = "linux")]
            Self::Private(tmp) => fs::hard_link(tmp.path(), dir.path.join(filename)),
            #[cfg(target_os = "macos")]
            Self::Staged(tmp) => host::link_export(
                &tmp.path,
                &dir.file,
                &dir.path,
                &dir.identity.export_dir_path,
                filename,
            ),
            #[cfg(windows)]
            Self::Staged(tmp) => host::link_export(&tmp.path, &dir.path.join(filename)),
            #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
            Self::Staged(tmp) => fs::hard_link(&tmp.path, dir.path.join(filename)),
        }
    }
}

impl Store {
    #[cfg(target_os = "linux")]
    pub(in crate::delay) fn stage_bytes(
        &self,
        dir: &Destination,
        bytes: &[u8],
    ) -> io::Result<(Stage, u64)> {
        use std::os::unix::fs::MetadataExt;
        let mut staged = self.stage_file(dir)?;
        let file = staged.file();
        file.write_all(bytes)?;
        file.sync_all()?;
        let inode = file.metadata()?.ino();
        Ok((staged, inode))
    }

    fn stage_file(&self, dir: &Destination) -> io::Result<Stage> {
        #[cfg(target_os = "linux")]
        {
            #[cfg(test)]
            let fallback = self.force_private_staging.load(Relaxed);
            #[cfg(not(test))]
            let fallback = false;
            if !fallback {
                use std::os::unix::fs::OpenOptionsExt;
                match OpenOptions::new()
                    .read(true)
                    .write(true)
                    .mode(0o600)
                    .custom_flags(libc::O_TMPFILE)
                    .open(&dir.path)
                {
                    Ok(file) => return Ok(Stage::Unnamed(file)),
                    Err(e)
                        if matches!(
                            e.raw_os_error(),
                            Some(libc::EOPNOTSUPP | libc::EISDIR | libc::EINVAL)
                        ) =>
                    {
                        ()
                    }
                    Err(e) => return Err(e),
                }
            }
            Ok(Stage::Private(
                tempfile::Builder::new()
                    .prefix(".export-")
                    .suffix(".part")
                    .tempfile_in(&self.staging)?,
            ))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = dir;
            Ok(Stage::Staged(StagedFile::create_in(&self.staging)?))
        }
    }
}

pub(in crate::delay) struct PendingExport<'a> {
    store: &'a Store,
    _trim: MutexGuard<'a, ()>,
    journal: MutexGuard<'a, Journal>,
    tmp: Stage,
    dir: Destination,
    base: String,
    suffix: u32,
    receipt: Release,
    take: ReviewTake,
}

impl PendingExport<'_> {
    pub(in crate::delay) fn advance(&mut self) -> Result<(), Reject> {
        self.suffix = self
            .suffix
            .checked_add(1)
            .ok_or(Reject::ExportUnavailable)?;
        self.receipt.filename = format!("{}-{}.mp4", self.base, self.suffix);
        Ok(())
    }

    // Never journal a known collision: a crash must not turn an earlier
    // byte-identical export into a second receipt. linkat / hard_link still checks races.
    pub(in crate::delay) fn prepare_link(&mut self) -> Result<(), Reject> {
        let existing_keys =
            existing_collision_keys(&self.dir.path).map_err(|_| Reject::ExportUnavailable)?;
        loop {
            let key = filename_collision_key(&self.receipt.filename);
            if self.journal.has_collision(&key) || existing_keys.contains(&key) {
                self.advance()?;
                continue;
            }
            match fs::symlink_metadata(self.dir.path.join(&self.receipt.filename)) {
                Ok(_) => self.advance()?,
                Err(e) if e.kind() == ErrorKind::NotFound => break,
                Err(_) => return Err(Reject::ExportUnavailable),
            }
        }
        let intent = self.intent();
        publish_json_unsynced(
            &self.store.releases,
            &format!("{}.pending.json", self.receipt.release_id),
            &intent,
        )
        .map_err(|e| {
            if is_disk_full(&e) {
                Reject::DiskFull
            } else {
                Reject::StorageError
            }
        })?;
        if let Err(e) = self.store.sync_phase(&self.store.releases, "intent") {
            // Never let an aborted attempt match a later copy with the same name.
            let _ = self.abort_link();
            return Err(if is_disk_full(&e) {
                Reject::DiskFull
            } else {
                Reject::StorageError
            });
        }
        crash_point();
        Ok(())
    }

    fn intent(&self) -> ReleaseIntent {
        ReleaseIntent {
            created_at_utc: self.receipt.confirmed_at_utc.clone(),
            destination: Some(self.dir.identity.clone()),
            receipt: self.receipt.clone(),
        }
    }

    pub(in crate::delay) fn abort_link(&mut self) -> Result<(), Reject> {
        if !self
            .store
            .retire_intent(&mut self.journal.reserved_filenames, &self.receipt)
        {
            return Err(Reject::StorageError);
        }
        Ok(())
    }

    // Only the irreversible operation runs under playback and access locks.
    pub(in crate::delay) fn link(&mut self) -> Result<bool, Reject> {
        let link = || self.tmp.link(&self.dir, &self.receipt.filename);
        #[cfg(test)]
        let link = || match self.store.fail_next_link.lock().unwrap().take() {
            Some(error) => Err(error),
            None => link(),
        };
        match link() {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(false),
            Err(e) if is_disk_full(&e) => Err(Reject::DiskFull),
            // EXDEV is not recoverable: copying after the fence would expose
            // media without a single authorized, atomic publication point.
            Err(_) => Err(Reject::ExportUnavailable),
        }
    }

    pub(in crate::delay) fn finish(mut self) -> Result<(ReviewReply, PathBuf), Reject> {
        // Once linked, even a directory-sync or receipt failure must leave
        // recovery evidence for the next gallery read and for a cold restart.
        let intent = self.intent();
        self.journal.pending.push(intent);
        let r = self.receipt;
        crash_point();
        #[cfg(test)]
        if let Some(hook) = self.store.after_export_link.lock().unwrap().take() {
            hook().map_err(|_| Reject::ExportUncertain)?;
        }
        flush_new_name(self.tmp.file()).map_err(|_| Reject::ExportUncertain)?;
        host::sync_pin(&self.dir.file).map_err(|_| Reject::ExportUncertain)?;
        crash_point();
        self.take.release_count = self
            .store
            .commit_receipt(&mut self.journal.counts, &r)
            .map_err(|_| Reject::ExportUncertain)?;
        crash_point();
        self.journal.pending.pop();
        self.store
            .retire_intent(&mut self.journal.reserved_filenames, &r);
        self.take.release_authorized = true;
        let folder = crate::clip_library::plain(self.dir.identity.export_dir_path);
        Ok((
            ReviewReply::Exported {
                release_id: r.release_id,
                take: self.take,
                filename: r.filename,
                exported_bytes: r.exported_bytes,
                exported_duration_ms: r.exported_duration_ms,
                trim_start_ms: r.trim_start_ms,
                trim_end_ms: r.trim_end_ms,
                confirmed_at_utc: r.confirmed_at_utc,
            },
            folder,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn property_any_title_produces_valid_export_filename_with_all_suffixes() {
        let created = "2026-12-29T02:56:22.000Z";
        let id = "a".repeat(32);

        let edge_titles = vec![
            "".to_owned(),
            ".".to_owned(),
            "..".to_owned(),
            "...".to_owned(),
            "Series 2..3".to_owned(),
            "wait...x".to_owned(),
            "a.\u{200B}.b".to_owned(),
            "a..\u{202E}..b".to_owned(),
            ".hidden..name.".to_owned(),
            "///...---".to_owned(),
            "CON".to_owned(),
            "CON .txt".to_owned(),
            "CON\u{200B}".to_owned(),
            "LPT9\u{FEFF}..mp4".to_owned(),
            "dive\u{202E}4pm.exe".to_owned(),
            "غوص\u{200E} 103B".to_owned(),
            "שלום\u{200F} עולם".to_owned(),
            "A".repeat(300),
            ".".repeat(250) + "x",
            "🏊‍♂️".repeat(60),
            format!("{}..{}", "é".repeat(58), "b"),
            format!("a\0b\r\nc\td/e\\f:g*h?i\"j<k>l|m"),
        ];

        for title in &edge_titles {
            let stem = export_stem(Some(title), created, &id).unwrap();
            let plain = format!("{stem}.mp4");
            assert!(
                valid_export_filename(&plain)
                    && !is_windows_reserved_name(&plain)
                    && plain.len() <= 200,
                "invalid plain name {plain:?} from {title:?}"
            );
            for n in 2u32..=9999 {
                let numbered = format!("{stem}-{n}.mp4");
                assert!(
                    valid_export_filename(&numbered)
                        && !is_windows_reserved_name(&numbered)
                        && numbered.len() <= 200,
                    "invalid numbered name {numbered:?} from {title:?}"
                );
            }
        }

        // Deterministic PRNG over hostile, punctuation, control, bidi, RTL, CJK, and emoji alphabets.
        let alphabet: &[char] = &[
            'a', 'Z', '0', '.', '-', ' ', '/', '\\', ':', '*', '?', '"', '<', '>', '|', '\0', '\n',
            '\r', '\t', '\u{0007}', '\u{001F}', '\u{007F}', '\u{061C}', '\u{200B}', '\u{200C}',
            '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}',
            '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{FEFF}',
            'é', '\u{0301}', 'غ', 'و', 'ص', 'ש', 'ל', 'ו', 'ם', 'が', '가', '🏊',
        ];
        let mut seed: u64 = 0x5EED_CAFE_1234_5678;
        let mut next_u64 = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..2000 {
            let len = (next_u64() % 180) as usize;
            let mut title = String::with_capacity(len * 2);
            for _ in 0..len {
                let idx = (next_u64() as usize) % alphabet.len();
                title.push(alphabet[idx]);
            }
            let stem = export_stem(Some(&title), created, &id).unwrap();
            let plain = format!("{stem}.mp4");
            assert!(
                valid_export_filename(&plain)
                    && !is_windows_reserved_name(&plain)
                    && plain.len() <= 200,
                "invalid plain name {plain:?} from random title {title:?}"
            );
            for n in [2u32, 9, 10, 99, 100, 999, 1000, 9999] {
                let numbered = format!("{stem}-{n}.mp4");
                assert!(
                    valid_export_filename(&numbered)
                        && !is_windows_reserved_name(&numbered)
                        && numbered.len() <= 200,
                    "invalid numbered name {numbered:?} from random title {title:?}"
                );
            }
        }
    }

    #[test]
    fn bidi_and_invisible_characters_are_stripped_from_filename_while_keeping_arabic_and_hebrew() {
        let mut stripped_only = String::new();
        for ch in ('\u{200B}'..='\u{200F}')
            .chain('\u{202A}'..='\u{202E}')
            .chain('\u{2066}'..='\u{2069}')
            .chain(['\u{FEFF}', '\u{061C}', '\u{2060}'])
        {
            stripped_only.push(ch);
            assert!(
                !valid_export_filename(&format!("clip{ch}.mp4")),
                "valid_export_filename must reject U+{:04X}",
                ch as u32
            );
        }
        assert_eq!(sanitize_title_stem(&stripped_only), None);
        assert_eq!(
            sanitize_title_stem("dive\u{202E}4pm.exe").as_deref(),
            Some("dive4pm.exe")
        );
        assert_eq!(
            sanitize_title_stem("\u{FEFF}Series 2..3\u{200B}").as_deref(),
            Some("Series 2.3")
        );
        assert_eq!(sanitize_title_stem("wait...x").as_deref(), Some("wait.x"));
        // Arabic and Hebrew letters remain intact; only bidi/invisible marks are dropped.
        assert_eq!(
            sanitize_title_stem("غوص\u{200E} 103B\u{202B}").as_deref(),
            Some("غوص 103B")
        );
        assert_eq!(
            sanitize_title_stem("שלום\u{200F} עולם\u{2066}").as_deref(),
            Some("שלום עולם")
        );
    }

    #[test]
    fn collision_key_folds_case_and_accent_storage_and_publish_never_replaces() {
        assert_eq!(
            filename_collision_key("Dive.mp4"),
            filename_collision_key("dive.mp4")
        );
        assert_eq!(
            filename_collision_key("CAF\u{00C9}.mp4"),
            filename_collision_key("cafe\u{0301}.mp4")
        );
        assert_eq!(
            filename_collision_key("Caf\u{00E9}.mp4"),
            filename_collision_key("Cafe\u{0301}.mp4")
        );
        assert_eq!(
            filename_collision_key("v\u{1EC7}.mp4"),
            filename_collision_key("ve\u{0302}\u{0323}.mp4")
        );
        assert_eq!(
            filename_collision_key("v\u{1EC7}.mp4"),
            filename_collision_key("ve\u{0323}\u{0302}.mp4")
        );
        assert_eq!(
            filename_collision_key("が.mp4"),
            filename_collision_key("か\u{3099}.mp4")
        );
        assert_eq!(
            filename_collision_key("가.mp4"),
            filename_collision_key("\u{1100}\u{1161}.mp4")
        );

        // Publish step is strictly no-replace on every OS.
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let exports = root.join("exports");
        fs::create_dir(&exports).unwrap();
        let original = b"original-export-bytes";
        fs::write(exports.join("Dive.mp4"), original).unwrap();

        #[cfg(unix)]
        let dir = {
            use std::os::unix::fs::MetadataExt;
            let anchor = File::open(&exports).unwrap();
            let meta = anchor.metadata().unwrap();
            Destination {
                identity: DestinationIdentity {
                    export_dir_path: exports.clone(),
                    dev: meta.dev(),
                    ino: meta.ino(),
                },
                path: exports.clone(),
                file: Arc::new(anchor),
            }
        };
        #[cfg(windows)]
        let dir = {
            let anchor = File::create(root.join(".anchor")).unwrap();
            Destination {
                identity: DestinationIdentity {
                    export_dir_path: exports.clone(),
                    volume_serial: 0,
                    file_id: [0; 16],
                },
                path: exports.clone(),
                file: Arc::new(anchor),
            }
        };
        #[cfg(target_os = "linux")]
        let stage = {
            let mut staged = tempfile::NamedTempFile::new_in(&root).unwrap();
            staged.write_all(b"replacement-bytes").unwrap();
            Stage::Private(staged)
        };
        #[cfg(not(target_os = "linux"))]
        let stage = {
            let mut staged = StagedFile::create_in(&root).unwrap();
            staged
                .file
                .as_mut()
                .unwrap()
                .write_all(b"replacement-bytes")
                .unwrap();
            Stage::Staged(staged)
        };

        // Exact collision must fail with AlreadyExists and leave Dive.mp4 untouched.
        let err = stage.link(&dir, "Dive.mp4").unwrap_err();
        assert_eq!(err.kind(), ErrorKind::AlreadyExists);
        assert_eq!(fs::read(exports.join("Dive.mp4")).unwrap(), original);

        // On Windows and case-insensitive macOS volumes, linking "dive.mp4" must also fail
        // atomically at the publish step without touching "Dive.mp4".
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            let ci_err = stage.link(&dir, "dive.mp4").unwrap_err();
            assert_eq!(ci_err.kind(), ErrorKind::AlreadyExists);
            assert_eq!(fs::read(exports.join("Dive.mp4")).unwrap(), original);
        }

        // On macOS APFS/HFS+, linking the NFD form when NFC already exists also fails atomically.
        #[cfg(target_os = "macos")]
        {
            let nfc = b"original-nfc-bytes";
            fs::write(exports.join("Caf\u{00E9}.mp4"), nfc).unwrap();
            let nfd_err = stage.link(&dir, "Cafe\u{0301}.mp4").unwrap_err();
            assert_eq!(nfd_err.kind(), ErrorKind::AlreadyExists);
            assert_eq!(fs::read(exports.join("Caf\u{00E9}.mp4")).unwrap(), nfc);
        }

        // On Windows, linking onto a file held exclusively by another program still returns AlreadyExists.
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let held_bytes = b"held-exclusively";
            let held_path = exports.join("Held.mp4");
            fs::write(&held_path, held_bytes).unwrap();
            let _held = fs::File::options()
                .read(true)
                .share_mode(0)
                .open(&held_path)
                .unwrap();
            let held_err = stage.link(&dir, "held.mp4").unwrap_err();
            assert_eq!(held_err.kind(), ErrorKind::AlreadyExists);
            drop(_held);
            assert_eq!(fs::read(&held_path).unwrap(), held_bytes);
        }

        // Non-colliding numbered name publishes cleanly without touching Dive.mp4.
        stage.link(&dir, "dive-2.mp4").unwrap();
        assert_eq!(fs::read(exports.join("Dive.mp4")).unwrap(), original);
        assert_eq!(
            fs::read(exports.join("dive-2.mp4")).unwrap(),
            b"replacement-bytes"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_short_export_folder_is_pasteable() {
        let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
        let default_exports = local.join("retakeforge").join("exports");
        assert_eq!(
            short_export_folder(&default_exports),
            r"%LOCALAPPDATA%\retakeforge\exports"
        );
        assert_eq!(
            short_export_folder(Path::new(r"\\?\D:\Exports")),
            r"D:\Exports"
        );
        assert_eq!(
            short_export_folder(Path::new(r"D:\Coach\Exports")),
            r"D:\Coach\Exports"
        );
        assert!(!short_export_folder(&default_exports).starts_with("~/"));
    }
}
