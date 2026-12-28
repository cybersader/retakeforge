//! Private, opt-in metadata. Pack code receives JSON, never a path, media or a grant.
use super::pack_wire::{Code, PackInfoDto, Reply, Request, SummaryFormat};
use super::playhead::{Pilot, VerifiedBinding};
use super::{review, review_wire, save_wire::Disabled};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::Manager;
use tokio::sync::Semaphore;

#[derive(serde::Serialize)]
struct SummaryRow {
    take_id: String,
    created_at_utc: String,
    duration_ms: u64,
    trimmed: bool,
    trim_start_ms: u64,
    trim_end_ms: u64,
    annotation_revision: u64,
    annotation_updated_at_utc: String,
    data: Value,
}

type Renderer = fn(Vec<SummaryRow>, SummaryFormat, &str) -> serde_json::Result<Vec<u8>>;

struct Pack {
    id: &'static str,
    name: &'static str,
    summary: &'static str,
    normalize: fn(Value) -> Result<Value, String>,
    valid: fn(&Value) -> bool,
    summary_stem: &'static str,
    render: Renderer,
}

// The only dependency on concrete implementations is registration.
const REGISTRY: &[Pack] = {
    use retakeforge::diving::pack;
    &[Pack {
        id: pack::PACK_ID,
        name: pack::PACK_NAME,
        summary: pack::PACK_SUMMARY,
        normalize: pack::normalize_annotation,
        valid: pack::valid_annotation,
        summary_stem: pack::SUMMARY_STEM,
        render: |rows, format, utc| {
            let entries = rows
                .into_iter()
                .map(|row| {
                    Ok(pack::SummaryTakeEntry {
                        take_id: row.take_id,
                        created_at_utc: row.created_at_utc,
                        duration_ms: row.duration_ms,
                        trimmed: row.trimmed,
                        trim_start_ms: row.trim_start_ms,
                        trim_end_ms: row.trim_end_ms,
                        annotation_revision: row.annotation_revision,
                        annotation_updated_at_utc: row.annotation_updated_at_utc,
                        data: serde_json::from_value(row.data)?,
                    })
                })
                .collect::<serde_json::Result<Vec<_>>>()?;
            match format {
                SummaryFormat::Json => pack::summary_json(entries, utc),
                SummaryFormat::Csv => pack::summary_csv(entries),
            }
        },
    }]
};

impl Pack {
    fn info(&self, enabled: bool) -> PackInfoDto {
        PackInfoDto {
            pack_id: self.id.into(),
            name: self.name.into(),
            summary: self.summary.into(),
            enabled,
        }
    }
}

fn describe(enabled: &[String], library_ready: bool) -> Reply {
    Reply::Packs {
        packs: REGISTRY
            .iter()
            .map(|pack| pack.info(enabled.iter().any(|id| id == pack.id)))
            .collect(),
        library_ready,
    }
}

impl From<review_wire::Code> for Code {
    fn from(code: review_wire::Code) -> Self {
        match code {
            review_wire::Code::MirroredDisplay => Self::MirroredDisplay,
            review_wire::Code::TvOnlyScreen => Self::TvOnlyScreen,
            review_wire::Code::PlaybackActive => Self::PlaybackActive,
            review_wire::Code::Busy => Self::Busy,
            _ => Self::Denied,
        }
    }
}

// Per application, not a process-global token cache. Admission invalidates
// requests before the blocking pool can reorder them. Never hold this mutex
// across a probe, scan, render, or sync.
#[derive(Default)]
struct SummaryAccess {
    serial: u64,
    finalizing: bool,
    #[cfg(target_os = "linux")]
    pending: Option<storage::Pending>,
}

type Summaries = Mutex<SummaryAccess>;

struct Admission {
    ticket: review::Dispatch,
    serial: u64,
    already_written: bool,
}

// A generation witness holds no shared worker or heartbeat capacity. The
// opaque Review dispatch is checked by the same lock as Start and detach.
fn witness(pilot: &Pilot) -> Result<review::Dispatch, Code> {
    pilot
        .review
        .admit_observer(&Arc::new(Semaphore::new(1)))
        .map_err(Code::from)
}

fn begin(pilot: &Pilot, summaries: &Summaries, request: &Request) -> Result<Admission, Reply> {
    let cancel = matches!(request, Request::CancelSummaryExport { .. });
    let (serial, already_written) = {
        let mut access = summaries.lock().unwrap_or_else(|e| e.into_inner());
        if cancel
            || matches!(
                request,
                Request::PrepareSummaryExport { .. }
                    | Request::SetAnnotation { .. }
                    | Request::ClearAnnotation { .. }
                    | Request::SetEnabled { enabled: false, .. }
            )
        {
            access.serial = access.serial.wrapping_add(1);
            #[cfg(target_os = "linux")]
            {
                access.pending = None;
            }
        }
        (access.serial, access.finalizing)
    };
    let ticket = if cancel {
        witness(pilot).map_err(|code| code.refusal(false))?
    } else {
        admit(Some(pilot))?
    };
    Ok(Admission {
        ticket,
        serial,
        already_written,
    })
}

struct Fence<'a> {
    pilot: &'a Pilot,
    admission: Admission,
    summaries: &'a Summaries,
    caller: &'a dyn Fn() -> Option<VerifiedBinding>,
}

impl Fence<'_> {
    // Keep probes and disk work outside these locks except atomic publication.
    fn check<T>(&self, action: impl FnOnce() -> T) -> Result<T, Code> {
        self.pilot
            .with_private_output((self.caller)(), &self.admission.ticket, action)
            .map_err(Code::from)
    }

    fn run(&self, request: Request) -> Result<Reply, Code> {
        self.check(|| ())?;
        if let Request::CancelSummaryExport { pack_id } = request {
            // Revocation already happened inline, even on a privacy refusal.
            if !REGISTRY.iter().any(|pack| pack.id == pack_id) {
                return Err(Code::UnknownPack);
            }
            if self.admission.already_written {
                return Err(Code::StaleExport);
            }
            return Ok(Reply::SummaryExportCancelled { pack_id });
        }
        let reply = match self.pilot.saves.library() {
            Some(Err(reason)) => Reply::Disabled { reason: *reason },
            None if matches!(request, Request::Describe {}) => describe(&[], false),
            None => return Err(Code::NotReady),
            #[cfg(target_os = "linux")]
            Some(Ok(store)) => storage::execute(self, store, request)?,
            // Pack files still rely on Linux-only calls. "Denied" would also close Private Review.
            #[cfg(not(target_os = "linux"))]
            Some(Ok(_)) => Reply::Disabled {
                reason: Disabled::PlatformUnsupported,
            },
        };
        // The export paths perform their last probe at token issuance or
        // while the post-link commit guard is live.
        if matches!(
            reply,
            Reply::SummaryExported { .. } | Reply::SummaryExportPrepared { .. }
        ) {
            return Ok(reply);
        }
        self.check(|| reply)
    }
}

fn admit(pilot: Option<&Pilot>) -> Result<review::Dispatch, Reply> {
    let pilot = pilot.ok_or(Reply::Disabled {
        reason: Disabled::NotPilot,
    })?;
    // The directory lock serializes all pack operations, including scans.
    pilot
        .review
        .admit_observer(&pilot.pack_permit)
        .map_err(|code| Code::from(code).refusal(false))
}

#[tauri::command]
pub async fn pack_step(request: Request, window: tauri::WebviewWindow) -> Reply {
    let state = window.state::<crate::AppState>();
    let Some(pilot) = &state.pilot else {
        return Reply::Disabled {
            reason: Disabled::NotPilot,
        };
    };
    // manage is insert-only, including simultaneous first calls.
    window.manage(Summaries::default());
    let summaries = window.state::<Summaries>();
    let admission = match begin(pilot, &summaries, &request) {
        Ok(admission) => admission,
        Err(reply) => return reply,
    };
    // begin() revokes inline. Even a cancellation must probe the display
    // off the async executor, without queuing behind the pack permit.
    tauri::async_runtime::spawn_blocking(move || {
        let state = window.state::<crate::AppState>();
        let Some(pilot) = &state.pilot else {
            return Reply::Disabled {
                reason: Disabled::NotPilot,
            };
        };
        let describe = matches!(request, Request::Describe {});
        Fence {
            pilot,
            admission,
            summaries: &window.state::<Summaries>(),
            caller: &|| VerifiedBinding::verify_review(&window),
        }
        .run(request)
        .unwrap_or_else(|code| code.refusal(describe))
    })
    .await
    .unwrap_or_else(|_| Code::StorageError.refusal(false))
}

#[cfg(target_os = "linux")]
mod storage {
    use super::*;
    use crate::buffer::SourceId;
    use crate::delay::{
        pack_wire::PackAnnotationDto,
        save_store::{
            fd_path, publish_json_unsynced, regular, Destination, DestinationIdentity, Store,
        },
        wire,
    };
    use serde::{de::DeserializeOwned, Deserialize, Serialize};
    use sha2::{Digest, Sha256};
    use std::collections::HashSet;
    use std::fs::{self, File};
    use std::io::{self, ErrorKind, Read};
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;
    use tempfile::NamedTempFile;

    const SCHEMA: u32 = 1;
    const SETTINGS: &str = "enabled.json";
    const MAX_BYTES: u64 = 16 * 1024;

    // A concurrent child launch can briefly inherit the open file description
    // before exec. Release explicitly rather than waiting for its last close.
    struct PackLock<'a>(&'a File);
    impl Drop for PackLock<'_> {
        fn drop(&mut self) {
            let _ = self.0.unlock();
        }
    }

    #[test]
    fn inherited_descriptor_does_not_hold_the_next_request_busy() {
        let tmp = tempfile::tempdir().unwrap();
        let root = File::open(tmp.path()).unwrap();
        root.try_lock().unwrap();
        let lock = PackLock(&root);
        let _inherited = root.try_clone().unwrap();
        drop(lock);
        drop(root);
        File::open(tmp.path()).unwrap().try_lock().unwrap();
    }

    #[derive(Serialize, Deserialize)]
    #[serde(remote = "Self", deny_unknown_fields)]
    struct Settings {
        schema_version: u32,
        enabled: Vec<String>,
    }
    wire::object_only!(Settings);

    #[derive(Serialize, Deserialize)]
    #[serde(remote = "Self", deny_unknown_fields)]
    struct Sidecar {
        schema_version: u32,
        pack_id: String,
        #[serde(deserialize_with = "wire::session")]
        take_id: String,
        #[serde(with = "wire::decimal")]
        revision: u64,
        updated_at_utc: String,
        // A tombstone must contain an explicit null, not an omitted field.
        #[serde(deserialize_with = "Deserialize::deserialize")]
        data: Option<serde_json::Map<String, Value>>,
    }
    wire::object_only!(Sidecar);

    impl Sidecar {
        fn into_annotation(self) -> Option<PackAnnotationDto> {
            Some(PackAnnotationDto {
                pack_id: self.pack_id,
                take_id: self.take_id,
                revision: self.revision,
                updated_at_utc: self.updated_at_utc,
                data: self.data?,
            })
        }
    }

    impl From<io::Error> for Code {
        fn from(_: io::Error) -> Self {
            Self::StorageError
        }
    }

    fn optional<T>(result: io::Result<T>) -> io::Result<Option<T>> {
        match result {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            result => result.map(Some),
        }
    }

    fn read<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
        let Some(file) = optional(regular(path))? else {
            return Ok(None);
        };
        let meta = file.metadata()?;
        if meta.mode() & 0o777 != 0o600 || meta.nlink() != 1 || meta.len() > MAX_BYTES {
            return Err(ErrorKind::InvalidData.into());
        }
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(Some(serde_json::from_slice(&bytes)?))
    }

    fn publish(
        fence: &Fence<'_>,
        dir: &File,
        name: &str,
        value: &impl Serialize,
    ) -> Result<(), Code> {
        let path = fd_path(dir);
        let mut tmp = NamedTempFile::new_in(&path)?;
        serde_json::to_writer(&mut tmp, value).map_err(|_| Code::StorageError)?;
        if tmp.as_file().metadata()?.len() > MAX_BYTES {
            return Err(Code::StorageError);
        }
        tmp.as_file().sync_all()?;
        let dest = path.join(name);
        fence
            .check(|| tmp.persist(dest))?
            .map_err(|_| Code::StorageError)?;
        dir.sync_all()?;
        Ok(())
    }

    fn annotation(dir: &File, pack: &Pack, id: &str) -> io::Result<Option<Sidecar>> {
        let path = fd_path(dir).join(format!("{id}.json"));
        let Some(a) = read::<Sidecar>(&path).map_err(|e| {
            // O_NOFOLLOW rejected a symlink, not an inaccessible regular record.
            if e.raw_os_error() == Some(libc::ELOOP) {
                ErrorKind::InvalidData.into()
            } else {
                e
            }
        })?
        else {
            return Ok(None);
        };
        if a.schema_version != SCHEMA
            || a.pack_id != pack.id
            || a.take_id != id
            || a.revision == 0
            || !a.updated_at_utc.ends_with('Z')
            || chrono::DateTime::parse_from_rfc3339(&a.updated_at_utc).is_err()
            || a.data
                .as_ref()
                .is_some_and(|data| !(pack.valid)(&Value::Object(data.clone())))
        {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(Some(a))
    }

    fn active_annotations(
        store: &Store,
        root: &File,
        pack: &Pack,
    ) -> Result<Vec<PackAnnotationDto>, Code> {
        let mut annotations = Vec::new();
        if let Some(dir) = optional(store.pack_dir(Some((root, pack.id)), false))? {
            for entry in fs::read_dir(fd_path(&dir))? {
                let name = entry?.file_name();
                let Some(id) = name.to_str().and_then(|n| n.strip_suffix(".json")) else {
                    continue;
                };
                if wire::hex::<serde_json::Error>(id).is_err() {
                    continue;
                }
                let record = match annotation(&dir, pack, id) {
                    Ok(record) => record,
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::InvalidData | ErrorKind::UnexpectedEof | ErrorKind::NotFound
                        ) =>
                    {
                        continue
                    }
                    Err(e) => return Err(e.into()),
                };
                if let Some(a) = record.and_then(Sidecar::into_annotation) {
                    annotations.push(a);
                }
            }
        }
        annotations.sort_unstable_by(|a, b| a.take_id.cmp(&b.take_id));
        Ok(annotations)
    }

    fn list(store: &Store, root: &File, pack: &Pack) -> Result<Reply, Code> {
        let mut annotations = Vec::new();
        for row in active_annotations(store, root, pack)? {
            if store.has_committed_take(&row.take_id)? {
                annotations.push(row);
            }
        }
        Ok(Reply::Annotations {
            pack_id: pack.id.into(),
            annotations,
        })
    }

    pub(super) struct Pending {
        token: String,
        pack_id: &'static str,
        format: SummaryFormat,
        snapshot_sha256: String,
        clip_count: u32,
        generation: review::Dispatch,
        expires: Instant,
        prepared_at_utc: String,
        destination: Destination,
    }

    fn snapshot(
        store: &Store,
        root: &File,
        pack: &Pack,
        format: SummaryFormat,
    ) -> Result<(Vec<SummaryRow>, String), Code> {
        // The annotation index is sorted by Take ID, independent of readdir
        // order. Hash the lossless data, not the spreadsheet-safe projection.
        let mut rows = Vec::new();
        for a in active_annotations(store, root, pack)? {
            let Some(t) = store.summary_take(&a.take_id)? else {
                continue;
            };
            let mut data = Value::Object(a.data);
            data.sort_all_objects();
            rows.push(SummaryRow {
                take_id: t.take_id,
                created_at_utc: t.created_at_utc,
                duration_ms: t.duration_ms,
                trimmed: t.trimmed,
                trim_start_ms: t.trim_start_ms,
                trim_end_ms: t.trim_end_ms,
                annotation_revision: a.revision,
                annotation_updated_at_utc: a.updated_at_utc,
                data,
            });
        }
        let mut hash = Sha256::new();
        serde_json::to_writer(&mut hash, &(format, &rows)).map_err(|_| Code::StorageError)?;
        Ok((rows, format!("{:x}", hash.finalize())))
    }

    fn utc() -> String {
        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    }

    fn base(pack: &Pack, prepared: &str) -> Result<String, Code> {
        let date =
            chrono::DateTime::parse_from_rfc3339(prepared).map_err(|_| Code::StorageError)?;
        Ok(format!(
            "{}-{}",
            pack.summary_stem,
            date.format("%Y%m%d-%H%M%S")
        ))
    }

    fn filename(stem: &str, format: SummaryFormat, n: u32) -> String {
        let ext = match format {
            SummaryFormat::Json => "json",
            SummaryFormat::Csv => "csv",
        };
        if n == 1 {
            format!("{stem}.{ext}")
        } else {
            format!("{stem}-{n}.{ext}")
        }
    }

    fn prepare(
        fence: &Fence<'_>,
        store: &Store,
        root: &File,
        pack: &Pack,
        format: SummaryFormat,
    ) -> Result<Reply, Code> {
        // Recovery is lazy and never creates the optional destination.
        if let Some(journal) = optional(store.pack_exports(root, pack.id, false))? {
            recover(store, pack, &journal)?;
        }
        let (rows, snapshot_sha256) = {
            let _trims = store.summary_trims()?;
            snapshot(store, root, pack, format)?
        };
        if rows.is_empty() {
            return Err(Code::NothingToExport);
        }
        let clip_count = u32::try_from(rows.len()).map_err(|_| Code::StorageError)?;
        if let Some(message) = store.export_problem() {
            return Ok(Reply::Rejected {
                code: Code::ExportUnavailable,
                message,
            });
        }
        let destination = store
            .destination(true)
            .map_err(|_| Code::ExportUnavailable)?;
        let prepared_at_utc = utc();
        (pack.render)(rows, format, &prepared_at_utc).map_err(|_| Code::StorageError)?;
        let suggested_filename = filename(&base(pack, &prepared_at_utc)?, format, 1);
        let token = SourceId::mint().map_err(|_| Code::Denied)?.to_hex();
        let generation = witness(fence.pilot)?;
        fence.check(|| {
            let mut state = fence.summaries.lock().map_err(|_| Code::Denied)?;
            if state.serial != fence.admission.serial {
                return Err(Code::StaleExport);
            }
            state.pending = Some(Pending {
                token: token.clone(),
                pack_id: pack.id,
                format,
                snapshot_sha256,
                clip_count,
                generation,
                expires: Instant::now() + Duration::from_secs(60),
                prepared_at_utc,
                destination,
            });
            Ok(Reply::SummaryExportPrepared {
                pack_id: pack.id.into(),
                export_token: token,
                format,
                clip_count,
                suggested_filename,
                export_location: "Local exports folder".into(),
            })
        })?
    }

    // Both names contain the same immutable evidence. No note contents or
    // consent token are persisted. The inode also distinguishes an unrelated
    // byte-identical file that won an EEXIST race before a crash.
    #[derive(Serialize, Deserialize, PartialEq, Eq)]
    #[serde(remote = "Self", deny_unknown_fields)]
    struct Receipt {
        schema_version: u32,
        #[serde(deserialize_with = "wire::session")]
        export_id: String,
        pack_id: String,
        format: SummaryFormat,
        clip_count: u32,
        prepared_at_utc: String,
        confirmed_at_utc: String,
        consent_confirmed: bool,
        #[serde(deserialize_with = "wire::digest")]
        snapshot_sha256: String,
        destination: DestinationIdentity,
        staged_ino: u64,
        filename: String,
        suffix: u32,
        #[serde(deserialize_with = "wire::digest")]
        exported_sha256: String,
        #[serde(with = "wire::decimal")]
        exported_bytes: u64,
    }
    wire::object_only!(Receipt);

    fn record(journal: &File, name: &str, receipt: &Receipt) -> Result<(), Code> {
        publish_json_unsynced(&fd_path(journal), name, receipt)?;
        journal.sync_all()?;
        Ok(())
    }

    fn retire(journal: &File, name: &str) -> Result<(), Code> {
        fs::remove_file(fd_path(journal).join(name))?;
        journal.sync_all()?;
        Ok(())
    }

    fn matches_copy(file: &File, r: &Receipt) -> io::Result<bool> {
        let meta = file.metadata()?;
        if meta.ino() != r.staged_ino || meta.len() != r.exported_bytes {
            return Ok(false);
        }
        let mut hash = Sha256::new();
        let len = io::copy(
            &mut file.take(r.exported_bytes.saturating_add(1)),
            &mut hash,
        )?;
        Ok(len == r.exported_bytes && format!("{:x}", hash.finalize()) == r.exported_sha256)
    }

    fn recover(store: &Store, pack: &Pack, journal: &File) -> Result<HashSet<String>, Code> {
        let mut reserved = HashSet::new();
        for item in fs::read_dir(fd_path(journal))? {
            let item = item?;
            let name = item.file_name();
            let Some(name) = name.to_str() else { continue };
            let Some(id) = name.strip_suffix(".pending.json") else {
                continue;
            };
            let r = read::<Receipt>(&item.path())?.ok_or(Code::StorageError)?;
            // Reconstruct the only legal leaf before any destination lookup.
            if r.schema_version != SCHEMA
                || r.export_id != id
                || r.pack_id != pack.id
                || !r.consent_confirmed
                || r.clip_count == 0
                || r.exported_bytes == 0
                || r.suffix == 0
                || !r.prepared_at_utc.ends_with('Z')
                || !r.confirmed_at_utc.ends_with('Z')
                || chrono::DateTime::parse_from_rfc3339(&r.confirmed_at_utc).is_err()
                || r.filename != filename(&base(pack, &r.prepared_at_utc)?, r.format, r.suffix)
            {
                return Err(Code::StorageError);
            }
            let done = format!("{id}.json");
            if let Some(existing) = read::<Receipt>(&fd_path(journal).join(&done))? {
                if r != existing {
                    return Err(Code::StorageError);
                }
                // A committed copy can be moved at any time.
                journal.sync_all()?;
                retire(journal, name)?;
                continue;
            }
            // Do not let first-use provisioning recreate a missing mount
            // while an unresolved intent still refers to it.
            let dir = store
                .destination(false)
                .map_err(|_| Code::ExportUnavailable)?;
            if dir.identity == r.destination {
                match optional(regular(&dir.path.join(&r.filename))) {
                    Ok(None) => {
                        retire(journal, name)?;
                        continue;
                    }
                    Ok(Some(file)) if matches_copy(&file, &r)? => {
                        dir.file.sync_all()?;
                        record(journal, &done, &r)?;
                        retire(journal, name)?;
                        continue;
                    }
                    _ => (),
                }
            }
            // Unknown mount, replaced folder or altered copy: keep the intent
            // and don't let a retry supply evidence for the original link.
            reserved.insert(r.filename);
        }
        Ok(reserved)
    }

    #[cfg(test)]
    pub(super) fn expire(summaries: &Summaries) {
        summaries.lock().unwrap().pending.as_mut().unwrap().expires = Instant::now();
    }

    struct Finalizing<'a>(&'a Summaries);
    impl Drop for Finalizing<'_> {
        fn drop(&mut self) {
            self.0.lock().unwrap_or_else(|e| e.into_inner()).finalizing = false;
        }
    }

    fn consume(
        fence: &Fence<'_>,
        pack: &Pack,
        token: &str,
        consent: bool,
    ) -> Result<Pending, Code> {
        let pending = {
            let mut state = fence.summaries.lock().map_err(|_| Code::Denied)?;
            let p = state.pending.as_ref().ok_or(Code::StaleExport)?;
            if p.token != token || p.pack_id != pack.id || state.serial != fence.admission.serial {
                return Err(Code::StaleExport);
            }
            state.pending.take().ok_or(Code::StaleExport)?
        };
        if !consent {
            return Err(Code::ConsentRequired);
        }
        if pending.expires <= Instant::now() {
            return Err(Code::StaleExport);
        }
        fence
            .pilot
            .with_private_output((fence.caller)(), &pending.generation, || ())
            .map_err(|code| match code {
                review_wire::Code::Denied => Code::StaleExport,
                other => Code::from(other),
            })?;
        Ok(pending)
    }

    fn confirm(
        fence: &Fence<'_>,
        store: &Store,
        root: &File,
        pack: &Pack,
        token: String,
        consent: bool,
    ) -> Result<Reply, Code> {
        let pending = consume(fence, pack, &token, consent)?;
        let dir = &pending.destination;
        if store
            .destination(true)
            .map_err(|_| Code::ExportUnavailable)?
            .identity
            != dir.identity
        {
            return Err(Code::ExportUnavailable);
        }
        let journal = store.pack_exports(root, pack.id, true)?;
        let reserved = recover(store, pack, &journal)?;
        let trims = store.summary_trims()?;
        let (rows, snapshot_sha256) = snapshot(store, root, pack, pending.format)?;
        if snapshot_sha256 != pending.snapshot_sha256 || rows.len() != pending.clip_count as usize {
            return Err(Code::StaleExport);
        }
        let confirmed_at_utc = utc();
        let bytes = (pack.render)(rows, pending.format, &confirmed_at_utc)
            .map_err(|_| Code::StorageError)?;
        let (stage, staged_ino) = store
            .stage_bytes(dir, &bytes)
            .map_err(|_| Code::ExportUnavailable)?;
        let stem = base(pack, &pending.prepared_at_utc)?;
        let export_id = SourceId::mint().map_err(|_| Code::Denied)?.to_hex();
        let intent = format!("{export_id}.pending.json");
        let done = format!("{export_id}.json");
        let mut receipt = Receipt {
            schema_version: SCHEMA,
            export_id,
            pack_id: pack.id.into(),
            format: pending.format,
            clip_count: pending.clip_count,
            prepared_at_utc: pending.prepared_at_utc,
            consent_confirmed: true,
            confirmed_at_utc,
            snapshot_sha256,
            destination: dir.identity.clone(),
            staged_ino,
            filename: String::new(),
            suffix: 0,
            exported_sha256: format!("{:x}", Sha256::digest(&bytes)),
            exported_bytes: bytes.len() as u64,
        };
        let _finalizing = loop {
            if Instant::now() >= pending.expires
                || fence.summaries.lock().map_err(|_| Code::Denied)?.serial
                    != fence.admission.serial
            {
                return Err(Code::StaleExport);
            }
            receipt.suffix = receipt
                .suffix
                .checked_add(1)
                .ok_or(Code::ExportUnavailable)?;
            receipt.filename = filename(&stem, receipt.format, receipt.suffix);
            if reserved.contains(&receipt.filename)
                || optional(fs::symlink_metadata(dir.path.join(&receipt.filename)))
                    .map_err(|_| Code::ExportUnavailable)?
                    .is_some()
            {
                continue;
            }
            record(&journal, &intent, &receipt)?;
            // The only publication point: cancel serial, expiry, playback,
            // native display and the original generation all fence linkat.
            let binding = (fence.caller)();
            // Reopen after the display probe, outside capture/privacy locks,
            // on every link attempt. Never publish through a moved handle.
            if !store
                .destination(true)
                .is_ok_and(|current| current.identity == dir.identity)
            {
                retire(&journal, &intent)?;
                return Err(Code::ExportUnavailable);
            }
            let linked = fence
                .pilot
                .with_private_output(binding, &pending.generation, || {
                    let mut state = fence.summaries.lock().map_err(|_| Code::Denied)?;
                    if state.serial != fence.admission.serial || Instant::now() >= pending.expires {
                        return Err(Code::StaleExport);
                    }
                    let link = || stage.link(dir, &receipt.filename);
                    #[cfg(test)]
                    let link = || match store.fail_next_link.lock().unwrap().take() {
                        Some(e) => Err(e),
                        None => link(),
                    };
                    match link() {
                        Ok(()) => {
                            state.finalizing = true;
                            Ok(Some(Finalizing(fence.summaries)))
                        }
                        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(None),
                        Err(_) => Err(Code::ExportUnavailable),
                    }
                })
                .map_err(Code::from)
                .and_then(|v| v);
            match linked {
                Ok(Some(guard)) => break guard,
                other => {
                    retire(&journal, &intent)?;
                    other?;
                }
            }
        };
        drop(trims);
        drop(stage);
        // After link, all failures retain enough evidence for lazy recovery.
        #[cfg(test)]
        {
            let hook = store.after_export_link.lock().unwrap().take();
            if let Some(hook) = hook {
                hook()?;
            }
        }
        dir.file.sync_all().map_err(|_| Code::ExportUnavailable)?;
        record(&journal, &done, &receipt)?;
        retire(&journal, &intent)?;
        fence.check(|| Reply::SummaryExported {
            pack_id: receipt.pack_id,
            export_id: receipt.export_id,
            format: receipt.format,
            filename: receipt.filename,
            clip_count: receipt.clip_count,
            exported_bytes: receipt.exported_bytes,
        })
    }

    pub(super) fn execute(
        fence: &Fence<'_>,
        store: &Store,
        request: Request,
    ) -> Result<Reply, Code> {
        let id = match &request {
            Request::Describe {} => None,
            Request::SetEnabled { pack_id, .. }
            | Request::ListAnnotations { pack_id }
            | Request::SetAnnotation { pack_id, .. }
            | Request::ClearAnnotation { pack_id, .. }
            | Request::PrepareSummaryExport { pack_id, .. }
            | Request::ConfirmSummaryExport { pack_id, .. }
            | Request::CancelSummaryExport { pack_id } => Some(pack_id),
        };
        let pack = id
            .map(|id| {
                REGISTRY
                    .iter()
                    .find(|p| p.id == id)
                    .ok_or(Code::UnknownPack)
            })
            .transpose()?;
        let create = matches!(request, Request::SetEnabled { .. });
        let Some(root) = optional(store.pack_dir(None, create))? else {
            return if pack.is_none() {
                Ok(describe(&[], true))
            } else {
                Err(Code::PackDisabled)
            };
        };
        // A fresh directory descriptor per request serializes settings and CAS
        // through directory sync, without holding any capture or Save lock.
        root.try_lock().map_err(|e| match e {
            fs::TryLockError::WouldBlock => Code::Busy,
            fs::TryLockError::Error(_) => Code::StorageError,
        })?;
        let _lock = PackLock(&root);
        let mut settings = read::<Settings>(&fd_path(&root).join(SETTINGS))?.unwrap_or(Settings {
            schema_version: SCHEMA,
            enabled: Vec::new(),
        });
        if settings.schema_version != SCHEMA {
            return Err(Code::StorageError);
        }
        let Some(pack) = pack else {
            return Ok(describe(&settings.enabled, true));
        };
        if let Request::SetEnabled { enabled, .. } = request {
            settings.enabled.retain(|id| id != pack.id);
            if enabled {
                settings.enabled.push(pack.id.into());
            }
            publish(fence, &root, SETTINGS, &settings)?;
            return Ok(Reply::PackUpdated {
                pack: pack.info(enabled),
            });
        }
        if !settings.enabled.iter().any(|id| id == pack.id) {
            if matches!(request, Request::ConfirmSummaryExport { .. }) {
                return Err(Code::StaleExport);
            }
            return Err(Code::PackDisabled);
        }
        let (take_id, expected, payload) = match request {
            Request::ListAnnotations { .. } => return list(store, &root, pack),
            Request::PrepareSummaryExport { format, .. } => {
                return prepare(fence, store, &root, pack, format)
            }
            Request::ConfirmSummaryExport {
                export_token,
                consent_confirmed,
                ..
            } => return confirm(fence, store, &root, pack, export_token, consent_confirmed),
            Request::SetAnnotation {
                take_id,
                expected_revision,
                payload,
                ..
            } => (take_id, expected_revision, Some(payload)),
            Request::ClearAnnotation {
                take_id,
                expected_revision,
                ..
            } => (take_id, expected_revision, None),
            _ => return Err(Code::Denied),
        };
        if !store.has_committed_take(&take_id)? {
            return Err(Code::NotFound);
        }
        let data = payload
            .map(|raw| (pack.normalize)(Value::Object(raw)).map_err(|_| Code::InvalidPayload))
            .transpose()?;
        let dir = optional(store.pack_dir(Some((&root, pack.id)), data.is_some()))?;
        let current = match &dir {
            Some(dir) => annotation(dir, pack, &take_id)?,
            None => None,
        };
        // The wire represents absence as revision zero, but a cleared record
        // retains the last generation so a stale editor can never match again.
        let revision = current.as_ref().map_or(0, |a| a.revision);
        let active = current.as_ref().is_some_and(|a| a.data.is_some());
        if expected != (if active { revision } else { 0 }) {
            return Err(Code::StaleRevision);
        }
        if !active && data.is_none() {
            return Ok(Reply::AnnotationCleared {
                pack_id: pack.id.into(),
                take_id,
            });
        }
        let name = format!("{take_id}.json");
        let sidecar = Sidecar {
            schema_version: SCHEMA,
            pack_id: pack.id.into(),
            take_id: take_id.clone(),
            revision: revision.checked_add(1).ok_or(Code::StorageError)?,
            updated_at_utc: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            data: match data {
                Some(Value::Object(data)) => Some(data),
                Some(_) => return Err(Code::InvalidPayload),
                None => None,
            },
        };
        publish(fence, &dir.ok_or(Code::StorageError)?, &name, &sidecar)?;
        Ok(match sidecar.into_annotation() {
            Some(annotation) => Reply::AnnotationSaved { annotation },
            None => Reply::AnnotationCleared {
                pack_id: pack.id.into(),
                take_id,
            },
        })
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::buffer::SourceId;
    use crate::delay::{review_wire::BlockCode, save, save_store::Store, wire};
    use crate::transcription::extraction::CaptureHoldRegistry;
    use serde_json::json;
    use std::{
        cell::Cell,
        collections::BTreeMap,
        fs,
        os::unix::fs::{symlink, MetadataExt},
        path::{Path, PathBuf},
        sync::Arc,
        time::Instant,
    };
    use tempfile::TempDir;

    struct Harness {
        pilot: Pilot,
        summaries: Summaries,
    }
    impl std::ops::Deref for Harness {
        type Target = Pilot;
        fn deref(&self) -> &Pilot {
            &self.pilot
        }
    }

    fn pilot(path: Option<&Path>) -> Harness {
        let id = |s: &str| SourceId::parse_hex(&s.repeat(32)).unwrap();
        let mut pilot = Pilot::new(id("1"), id("2"), id("3"), Arc::new(Instant::now())).unwrap();
        if let Some(root) = path {
            pilot.saves = save::Service::for_test(Store::open_fixture(root).unwrap());
        }
        Harness {
            pilot,
            summaries: Summaries::default(),
        }
    }

    fn golden() -> Value {
        serde_json::from_str(include_str!("../../../scripts/fixtures/delay-packs.json")).unwrap()
    }
    fn request(i: usize) -> Request {
        serde_json::from_value(golden()["requests"][i].clone()).unwrap()
    }
    fn step_with(
        pilot: &Harness,
        request: Request,
        caller: impl Fn() -> Option<VerifiedBinding>,
    ) -> Reply {
        let describe = matches!(request, Request::Describe {});
        Fence {
            pilot,
            caller: &caller,
            admission: match begin(pilot, &pilot.summaries, &request) {
                Ok(a) => a,
                Err(reply) => return reply,
            },
            summaries: &pilot.summaries,
        }
        .run(request)
        .unwrap_or_else(|code| code.refusal(describe))
    }
    fn step(pilot: &Harness, request: Request) -> Reply {
        step_with(pilot, request, || Some(VerifiedBinding::desk_private()))
    }
    fn disabled() -> Request {
        Request::SetEnabled {
            pack_id: REGISTRY[0].id.into(),
            enabled: false,
        }
    }
    fn clear(expected_revision: u64) -> Request {
        Request::ClearAnnotation {
            pack_id: REGISTRY[0].id.into(),
            take_id: "4".repeat(32),
            expected_revision,
        }
    }
    fn annotations(pilot: &Harness) -> Vec<super::super::pack_wire::PackAnnotationDto> {
        let reply = step(pilot, request(2));
        let Reply::Annotations { annotations, .. } = reply else {
            panic!("{reply:?}")
        };
        annotations
    }
    fn directory(root: &Path) -> PathBuf {
        root.join("packs").join(REGISTRY[0].id).join("takes")
    }

    // Commit the checked-in synthetic FLV through the real Save writer. Keep
    // stable fixture identities so the wire examples can run unchanged.
    fn fixture() -> (TempDir, Harness) {
        use crate::delay::save_wire::{Intent, SourceMode};
        let tmp = TempDir::new().unwrap();
        let p = pilot(Some(tmp.path()));
        let mut tx = p.feed.publish().unwrap();
        let mut rest = &include_bytes!("../../tests/fixtures/media-backend.flv")[13..];
        let (mut video, mut audio) = (Vec::new(), Vec::new());
        while rest.len() >= 15 {
            let len = u32::from_be_bytes([0, rest[1], rest[2], rest[3]]) as usize;
            let packet = &rest[11..11 + len];
            match (rest[0], rest[12]) {
                (8 | 9, 0) => tx.packet(rest[0] == 9, 0, packet).unwrap(),
                (9, 1) => video.push(packet),
                (8, 1) => audio.push(packet),
                _ => (),
            }
            rest = &rest[15 + len..];
        }
        // The FLV is 25 fps. Use the pilot's 30 fps / 48 kHz fixture clock,
        // interleaving the boundary AAC witness just ahead of each IDR.
        // One last IDR seals the second GOP for a real trim between steps.
        video.push(video[0]);
        let mut a = 0;
        for (i, frame) in video.into_iter().enumerate() {
            let ms = (i * 1000 + 15) / 30;
            while (a * 64 + 1) / 3 <= ms + 23 {
                tx.packet(false, ((a * 64 + 1) / 3) as u32, audio[a])
                    .unwrap();
                a += 1;
            }
            tx.packet(true, ms as u32, frame).unwrap();
        }
        let (rows, init, origin) = {
            let view = p.feed.view().unwrap();
            let init = view.init_shared().unwrap();
            let rows: Vec<_> = view
                .snapshot()
                .unwrap()
                .into_iter()
                .map(|row| {
                    let payload = view.observe(&row, &init).unwrap();
                    (row, payload)
                })
                .collect();
            (rows, init, view.audio_origin())
        };
        for digit in ["4", "5"] {
            let intent = Intent {
                operation_id: digit.repeat(64),
                nonce: digit.repeat(32),
                station_id: "local-program".into(),
                session_id: "2".repeat(32),
                source_id: "3".repeat(32),
                run: None,
                start_ms: rows[0].0.video_ms[0],
                end_ms: rows.last().unwrap().0.next_video_ms,
                source_mode: SourceMode::LiveDelay,
                revision: 1,
                plan_id: "1".repeat(32),
            };
            let pin = save::Pin {
                rows: rows.clone(),
                init: init.clone(),
                origin,
            };
            p.saves
                .library()
                .unwrap()
                .as_ref()
                .unwrap()
                .commit(intent, pin)
                .unwrap();
        }
        (tmp, p)
    }
    fn core(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut snapshot = BTreeMap::new();
        for name in ["objects", "takes", "ops", "trims", "releases"] {
            for item in fs::read_dir(root.join(name)).unwrap() {
                let path = item.unwrap().path();
                snapshot.insert(path.clone(), fs::read(path).unwrap());
            }
        }
        snapshot
    }

    fn reopen(root: &Path, out: &Path) -> Harness {
        let mut p = pilot(None);
        p.pilot.saves = save::Service::for_test(Store::export_fixture(root, out).unwrap());
        p
    }

    fn summary_fixture() -> (TempDir, TempDir, Harness) {
        use std::os::unix::fs::PermissionsExt;
        let (tmp, p) = fixture();
        drop(p);
        let out = TempDir::new().unwrap();
        fs::set_permissions(out.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let p = reopen(tmp.path(), out.path());
        step(&p, request(1));
        assert!(matches!(
            step(&p, request(3)),
            Reply::AnnotationSaved { .. }
        ));
        (tmp, out, p)
    }

    fn journal(root: &Path) -> PathBuf {
        directory(root).parent().unwrap().join("exports")
    }

    fn prepare(p: &Harness, index: usize) -> (String, String) {
        let reply = step(p, request(index));
        let Reply::SummaryExportPrepared {
            export_token,
            suggested_filename,
            export_location,
            ..
        } = reply
        else {
            panic!("{reply:?}")
        };
        assert!(wire::hex::<serde_json::Error>(&export_token).is_ok());
        assert_eq!(export_location, "Local exports folder");
        assert!(suggested_filename.starts_with("retakeforge-diving-notes-"));
        (export_token, suggested_filename)
    }

    fn confirm(token: &str, consent_confirmed: bool) -> Request {
        Request::ConfirmSummaryExport {
            pack_id: REGISTRY[0].id.into(),
            export_token: token.into(),
            consent_confirmed,
        }
    }

    fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        fs::read_dir(dir)
            .unwrap()
            .map(|e| {
                let path = e.unwrap().path();
                (path.clone(), fs::read(path).unwrap())
            })
            .collect()
    }

    #[test]
    fn explicit_single_use_consent_exports_only_notes_without_clobbering_or_touching_core() {
        use sha2::{Digest, Sha256};
        let (tmp, out, p) = summary_fixture();
        let root = tmp.path();
        step(&p, request(5));
        let before = core(root);
        let notes = files(&directory(root));
        let enabled = fs::read(root.join("packs/enabled.json")).unwrap();
        let (token, _) = prepare(&p, 6);
        assert_eq!(
            step(&p, confirm(&token, false)),
            Code::ConsentRequired.refusal(false)
        );
        assert_eq!(
            step(&p, confirm(&token, true)),
            Code::StaleExport.refusal(false)
        );
        assert!(files(out.path()).is_empty());
        assert!(!journal(root).exists());
        for (index, ext) in [(6, ".json"), (9, ".csv")] {
            let (token, name) = prepare(&p, index);
            let old = out.path().join(&name);
            fs::write(&old, b"existing").unwrap();
            let reply = step(&p, confirm(&token, true));
            let Reply::SummaryExported {
                export_id,
                filename,
                clip_count,
                exported_bytes,
                ..
            } = reply
            else {
                panic!("{reply:?}")
            };
            assert_eq!(clip_count, 2);
            assert_eq!(filename, name.replace(ext, &format!("-2{ext}")));
            assert_eq!(fs::read(old).unwrap(), b"existing");
            let path = out.path().join(&filename);
            let bytes = fs::read(&path).unwrap();
            assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
            assert_eq!(exported_bytes, bytes.len() as u64);
            let text = std::str::from_utf8(&bytes).unwrap();
            assert!(text.contains("Hold entry") && text.contains("3m hurdle"));
            for private in [
                root.to_str().unwrap(),
                out.path().to_str().unwrap(),
                &token,
                "object_sha256",
                "media_token",
            ] {
                assert!(!text.contains(private));
            }
            if index == 6 {
                let json: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(json["entries"][0]["dive_code"], "105B");
                assert_eq!(json["entries"][1]["code_scheme"], "custom");
            } else {
                assert_eq!(text.lines().count(), 3);
            }
            let audit = fs::read(journal(root).join(format!("{export_id}.json"))).unwrap();
            let receipt: Value = serde_json::from_slice(&audit).unwrap();
            assert_eq!(receipt["consent_confirmed"], true);
            assert_eq!(receipt["filename"], filename);
            assert_eq!(receipt["exported_bytes"], exported_bytes.to_string());
            assert_eq!(
                receipt["exported_sha256"],
                format!("{:x}", Sha256::digest(&bytes))
            );
            assert!(!String::from_utf8(audit).unwrap().contains(&token));
            assert_eq!(
                step(&p, confirm(&token, true)),
                Code::StaleExport.refusal(false)
            );
        }
        assert_eq!(files(&journal(root)).len(), 2);
        assert_eq!(files(&directory(root)), notes);
        assert_eq!(fs::read(root.join("packs/enabled.json")).unwrap(), enabled);
        assert_eq!(core(root), before);
    }

    #[test]
    fn trimming_between_steps_requires_fresh_consent_for_the_new_metadata() {
        let (tmp, out, p) = summary_fixture();
        let (token, _) = prepare(&p, 6);
        let store = p.saves.library().unwrap().as_ref().unwrap();
        let take = store
            .prepare_trim(&"4".repeat(32), 0, Some((0, 500)))
            .unwrap()
            .publish()
            .unwrap();
        store.sync_trims().unwrap();
        assert!(take.trimmed);
        let before = core(tmp.path());
        assert_eq!(
            step(&p, confirm(&token, true)),
            Code::StaleExport.refusal(false)
        );
        assert!(files(out.path()).is_empty());
        let (token, name) = prepare(&p, 6);
        assert!(matches!(
            step(&p, confirm(&token, true)),
            Reply::SummaryExported { .. }
        ));
        let doc: Value = serde_json::from_slice(&fs::read(out.path().join(name)).unwrap()).unwrap();
        let row = &doc["entries"][0];
        assert_eq!(row["trimmed"], true);
        assert_eq!(row["duration_ms"], take.duration_ms);
        assert_eq!(row["trim_end_ms"], 500);
        assert_eq!(core(tmp.path()), before);
    }

    #[test]
    fn snapshot_change_expiry_revocation_and_mutations_invalidate_consent() {
        let (tmp, out, p) = summary_fixture();
        let stale = Code::StaleExport.refusal(false);
        let (old, _) = prepare(&p, 6);
        let (new, _) = prepare(&p, 9);
        assert_eq!(step(&p, confirm(&old, true)), stale);
        assert_eq!(
            step(&p, confirm(&new, false)),
            Code::ConsentRequired.refusal(false)
        );
        let (token, _) = prepare(&p, 6);
        p.review.revoke();
        assert_eq!(step(&p, confirm(&token, true)), stale);
        let (token, _) = prepare(&p, 6);
        storage::expire(&p.summaries);
        assert_eq!(step(&p, confirm(&token, true)), stale);
        let (token, _) = prepare(&p, 6);
        // Same revision and count, different content, without IPC invalidation.
        let path = directory(tmp.path()).join(format!("{}.json", "4".repeat(32)));
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, text.replace("Hold entry", "New entry")).unwrap();
        assert_eq!(step(&p, confirm(&token, true)), stale);
        let (token, _) = prepare(&p, 6);
        step(&p, edit(1));
        assert_eq!(step(&p, confirm(&token, true)), stale);
        let (token, _) = prepare(&p, 6);
        step(&p, disabled());
        step(&p, request(1));
        assert_eq!(step(&p, confirm(&token, true)), stale);
        let (token, _) = prepare(&p, 6);
        step(&p, clear(2));
        assert_eq!(step(&p, confirm(&token, true)), stale);
        assert_eq!(step(&p, request(6)), Code::NothingToExport.refusal(false));
        assert!(files(out.path()).is_empty());
        step(&p, request(3));
        let (token, _) = prepare(&p, 6);
        let obj = fs::read_dir(tmp.path().join("objects"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        fs::write(obj, b"truncated").unwrap();
        assert_eq!(step(&p, confirm(&token, true)), stale);
        assert_eq!(step(&p, request(6)), Code::NothingToExport.refusal(false));
    }

    #[test]
    fn cancel_bypasses_workers_and_linearizes_at_the_invisible_link() {
        use std::sync::atomic::Ordering::Relaxed;
        let (tmp, out, p) = summary_fixture();
        let cancelled = Reply::SummaryExportCancelled {
            pack_id: REGISTRY[0].id.into(),
        };
        let store = p.saves.library().unwrap().as_ref().unwrap();
        // Simulate cancellation while a prepare is waiting for the blocking pool.
        let admission = begin(&p, &p.summaries, &request(6)).unwrap();
        // The cancellation probe has not started on the blocking pool yet.
        let cancel = begin(&p, &p.summaries, &request(8)).unwrap();
        let mut fence = Fence {
            pilot: &p,
            summaries: &p.summaries,
            admission,
            caller: &|| Some(VerifiedBinding::desk_private()),
        };
        assert_eq!(fence.run(request(6)), Err(Code::StaleExport));
        fence.admission = cancel;
        assert_eq!(fence.run(request(8)), Ok(cancelled.clone()));
        drop(fence);
        for fallback in [false, true] {
            store.force_private_staging.store(fallback, Relaxed);
            let (token, _) = prepare(&p, 9);
            let hit = Cell::new(false);
            let reply = step_with(&p, confirm(&token, true), || {
                if journal(tmp.path()).exists()
                    && !files(&journal(tmp.path())).is_empty()
                    && !hit.replace(true)
                {
                    assert!(files(out.path()).is_empty());
                    assert_eq!(step(&p, request(8)), cancelled);
                }
                Some(VerifiedBinding::desk_private())
            });
            assert!(hit.get());
            assert_eq!(reply, Code::StaleExport.refusal(false));
            assert!(files(out.path()).is_empty());
            assert!(files(&journal(tmp.path())).is_empty());
        }
        let (token, _) = prepare(&p, 9);
        let late = Cell::new(false);
        let reply = step_with(&p, confirm(&token, true), || {
            if !files(out.path()).is_empty() {
                late.set(true);
                assert_eq!(step(&p, request(8)), Code::StaleExport.refusal(false));
            }
            Some(VerifiedBinding::desk_private())
        });
        assert!(late.get());
        assert!(matches!(reply, Reply::SummaryExported { .. }));
        assert_eq!(files(out.path()).len(), 1);
        assert!(!p.summaries.lock().unwrap().finalizing);
    }

    #[test]
    fn mirror_revokes_pending_and_inflight_copies_even_when_review_workers_are_full() {
        let (tmp, out, p) = summary_fixture();
        for i in [6, 7, 8, 9] {
            assert_eq!(
                step_with(&p, request(i), || Some(VerifiedBinding::stage())),
                Code::MirroredDisplay.refusal(false)
            );
        }
        let (token, _) = prepare(&p, 6);
        let _first = p.review.admit(&review_wire::Request::List {}).unwrap();
        let _second = p.review.admit(&review_wire::Request::List {}).unwrap();
        let reply = step_with(&p, confirm(&token, true), || {
            if journal(tmp.path()).exists() && !files(&journal(tmp.path())).is_empty() {
                assert!(matches!(
                    p.review_step(review_wire::Request::Describe {}, || Some(
                        VerifiedBinding::stage()
                    )),
                    review_wire::Reply::Blocked {
                        code: BlockCode::MirroredDisplay,
                        ..
                    }
                ));
            }
            Some(VerifiedBinding::desk_private())
        });
        assert_eq!(reply, Code::Denied.refusal(false));
        assert!(files(out.path()).is_empty());
        let (token, _) = prepare(&p, 6);
        assert_eq!(
            step_with(&p, request(8), || None),
            Code::Denied.refusal(false)
        );
        assert_eq!(
            step(&p, confirm(&token, true)),
            Code::StaleExport.refusal(false)
        );
    }

    #[test]
    fn first_notes_export_provisions_private_directory_without_media_export() {
        let (tmp, parent, p) = summary_fixture();
        drop(p);
        // Inject the configured export path without mutating process-wide env.
        let out = parent.path().join("exports");
        let p = reopen(tmp.path(), &out);
        assert!(!out.exists());
        let (token, name) = prepare(&p, 6);
        assert_eq!(out.metadata().unwrap().mode() & 0o777, 0o700);
        assert!(files(&out).is_empty());
        assert!(matches!(
            step(&p, confirm(&token, true)),
            Reply::SummaryExported { .. }
        ));
        assert!(out.join(name).is_file());
    }

    #[test]
    fn destination_replaced_or_made_public_after_staging_aborts_before_link() {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        for replace in [true, false] {
            let (tmp, out, p) = summary_fixture();
            let (token, _) = prepare(&p, 6);
            let other = TempDir::new().unwrap();
            let moved = other.path().join("moved");
            let hit = Cell::new(false);
            let reply = step_with(&p, confirm(&token, true), || {
                let dir = journal(tmp.path());
                if dir.exists() && !files(&dir).is_empty() && !hit.replace(true) {
                    if replace {
                        fs::rename(out.path(), &moved).unwrap();
                        fs::DirBuilder::new()
                            .mode(0o700)
                            .create(out.path())
                            .unwrap();
                    } else {
                        fs::set_permissions(out.path(), fs::Permissions::from_mode(0o755)).unwrap();
                    }
                }
                Some(VerifiedBinding::desk_private())
            });
            assert!(hit.get());
            assert_eq!(reply, Code::ExportUnavailable.refusal(false));
            assert!(files(out.path()).is_empty());
            if replace {
                assert!(files(&moved).is_empty());
            }
            assert!(files(&journal(tmp.path())).is_empty());
        }
    }

    #[test]
    fn missing_or_replaced_destination_and_cross_device_fallback_fail_closed() {
        let (tmp, out, p) = summary_fixture();
        let (token, _) = prepare(&p, 6);
        let store = p.saves.library().unwrap().as_ref().unwrap();
        store
            .force_private_staging
            .store(true, std::sync::atomic::Ordering::Relaxed);
        *store.fail_next_link.lock().unwrap() =
            Some(std::io::Error::from_raw_os_error(libc::EXDEV));
        assert_eq!(
            step(&p, confirm(&token, true)),
            Code::ExportUnavailable.refusal(false)
        );
        assert!(files(out.path()).is_empty());
        assert!(files(&journal(tmp.path())).is_empty());
        let (token, _) = prepare(&p, 6);
        let other = TempDir::new().unwrap();
        let moved = other.path().join("moved");
        fs::rename(out.path(), &moved).unwrap();
        assert_eq!(step(&p, request(6)), Code::ExportUnavailable.refusal(false));
        assert!(!out.path().exists());
        assert_eq!(
            step(&p, confirm(&token, true)),
            Code::StaleExport.refusal(false)
        );
        symlink(&moved, out.path()).unwrap();
        assert_eq!(step(&p, request(6)), Code::ExportUnavailable.refusal(false));
        fs::remove_file(out.path()).unwrap();
        fs::rename(&moved, out.path()).unwrap();
        let (token, _) = prepare(&p, 6);
        fs::rename(out.path(), &moved).unwrap();
        fs::create_dir(out.path()).unwrap();
        assert_eq!(
            step(&p, confirm(&token, true)),
            Code::ExportUnavailable.refusal(false)
        );
        assert!(files(&moved).is_empty());
        assert!(files(out.path()).is_empty());
    }

    #[test]
    fn recovery_requires_original_destination_and_retires_matching_receipt_first() {
        let (tmp, out, p) = summary_fixture();
        let (token, name) = prepare(&p, 9);
        let dir = journal(tmp.path());
        let store = p.saves.library().unwrap().as_ref().unwrap();
        *store.after_export_link.lock().unwrap() =
            Some(Box::new(|| Err(std::io::Error::other("crash after link"))));
        assert_eq!(
            step(&p, confirm(&token, true)),
            Code::StorageError.refusal(false)
        );
        assert!(!p.summaries.lock().unwrap().finalizing);
        let pending = files(&dir);
        assert_eq!(pending.len(), 1);
        let (intent, bytes) = pending.iter().next().unwrap();
        assert!(intent.to_str().unwrap().ends_with(".pending.json"));
        assert!(out.path().join(&name).exists());
        drop(p);
        let other = TempDir::new().unwrap();
        let moved = other.path().join("original");
        fs::rename(out.path(), &moved).unwrap();
        let absent = reopen(tmp.path(), out.path());
        assert_eq!(
            step(&absent, request(9)),
            Code::ExportUnavailable.refusal(false)
        );
        assert!(!out.path().exists());
        assert_eq!(files(&dir), pending);
        drop(absent);
        fs::create_dir(out.path()).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(out.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let p = reopen(tmp.path(), out.path());
        prepare(&p, 9);
        assert_eq!(files(&dir), pending);
        fs::remove_dir(out.path()).unwrap();
        fs::rename(&moved, out.path()).unwrap();
        // Recovery checks the original identity independently. A new export
        // cannot switch away from the replacement pinned by this session.
        assert_eq!(step(&p, request(9)), Code::ExportUnavailable.refusal(false));
        assert!(!intent.exists());
        drop(p);
        let p = reopen(tmp.path(), out.path());
        assert_eq!(files(&dir).values().next(), Some(bytes));
        // Receipt committed but unlink interrupted and user moved the copy.
        fs::copy(files(&dir).keys().next().unwrap(), intent).unwrap();
        fs::remove_file(out.path().join(&name)).unwrap();
        prepare(&p, 9);
        assert!(!intent.exists());
        assert_eq!(files(&dir).len(), 1);
        assert!(files(out.path()).is_empty());
    }

    #[test]
    fn unwinding_after_link_releases_finalization_marker_and_preserves_intent() {
        let (tmp, out, p) = summary_fixture();
        let (token, _) = prepare(&p, 6);
        let store = p.saves.library().unwrap().as_ref().unwrap();
        *store.after_export_link.lock().unwrap() = Some(Box::new(|| panic!("simulated unwind")));
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| step(
                &p,
                confirm(&token, true)
            )))
            .is_err()
        );
        assert!(!p.summaries.lock().unwrap().finalizing);
        assert_eq!(files(out.path()).len(), 1);
        prepare(&p, 6);
        assert!(!files(&journal(tmp.path()))
            .keys()
            .next()
            .unwrap()
            .to_str()
            .unwrap()
            .ends_with(".pending.json"));
    }

    #[test]
    fn opt_in_reopen_edit_and_clear_preserve_core() {
        let (tmp, p) = fixture();
        let root = tmp.path();
        let before = core(root);
        let golden = golden();
        assert_eq!(
            serde_json::to_value(step(&p, request(0))).unwrap(),
            golden["replies"][5]
        );
        for i in 2..=4 {
            assert_eq!(step(&p, request(i)), Code::PackDisabled.refusal(false));
        }
        assert!(!root.join("packs").exists());
        assert_eq!(
            serde_json::to_value(step(&p, request(1))).unwrap(),
            golden["replies"][6]
        );
        assert_eq!(step(&p, clear(1)), Code::StaleRevision.refusal(false));
        assert!(matches!(
            step(&p, clear(0)),
            Reply::AnnotationCleared { .. }
        ));
        assert!(annotations(&p).is_empty());
        for i in [5, 3] {
            assert!(matches!(
                step(&p, request(i)),
                Reply::AnnotationSaved { .. }
            ));
        }
        assert_eq!(step(&p, request(3)), Code::StaleRevision.refusal(false));
        let dir = directory(root);
        let file = dir.join(format!("{}.json", "4".repeat(32)));
        for path in [
            &dir,
            dir.parent().unwrap(),
            dir.parent().unwrap().parent().unwrap(),
        ] {
            assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o700);
        }
        for path in [&file, &root.join("packs/enabled.json")] {
            assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
        }
        let saved: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(saved["schema_version"], 1);
        assert_eq!(saved["revision"], "1");
        assert!(matches!(step(&p, disabled()), Reply::PackUpdated { .. }));
        drop(p);
        let p = pilot(Some(root));
        assert_eq!(step(&p, request(2)), Code::PackDisabled.refusal(false));
        step(&p, request(1));
        let rows = annotations(&p);
        assert_eq!(rows.len(), 2);
        for (i, row) in rows.iter().enumerate() {
            let mut got = serde_json::to_value(row).unwrap();
            got["updated_at_utc"] =
                golden["replies"][7]["annotations"][i]["updated_at_utc"].clone();
            assert_eq!(got, golden["replies"][7]["annotations"][i]);
        }
        assert!(
            matches!(step(&p, edit(1)), Reply::AnnotationSaved { annotation } if annotation.revision == 2)
        );
        assert_eq!(step(&p, clear(1)), Code::StaleRevision.refusal(false));
        assert!(matches!(
            step(&p, clear(2)),
            Reply::AnnotationCleared { .. }
        ));
        assert_eq!(annotations(&p).len(), 1);
        assert_eq!(step(&p, clear(2)), Code::StaleRevision.refusal(false));
        assert!(matches!(
            step(&p, clear(0)),
            Reply::AnnotationCleared { .. }
        ));
        assert_eq!(core(root), before);
    }

    fn edit(expected: u64) -> Request {
        let mut req = request(3);
        if let Request::SetAnnotation {
            expected_revision, ..
        } = &mut req
        {
            *expected_revision = expected;
        }
        req
    }

    #[test]
    fn cleared_generations_prevent_stale_updates_after_recreation() {
        let (tmp, p) = fixture();
        step(&p, request(1));
        assert!(
            matches!(step(&p, edit(0)), Reply::AnnotationSaved { annotation } if annotation.revision == 1)
        );
        assert!(matches!(
            step(&p, clear(1)),
            Reply::AnnotationCleared { .. }
        ));
        let path = directory(tmp.path()).join(format!("{}.json", "4".repeat(32)));
        let bytes = fs::read(&path).unwrap();
        let tombstone: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(tombstone["revision"], "2");
        assert_eq!(tombstone.get("data"), Some(&Value::Null));
        assert!(annotations(&p).is_empty());
        assert!(matches!(
            step(&p, clear(0)),
            Reply::AnnotationCleared { .. }
        ));
        assert_eq!(fs::read(path).unwrap(), bytes);
        for req in [edit(1), clear(1), edit(2), clear(2)] {
            assert_eq!(step(&p, req), Code::StaleRevision.refusal(false));
        }
        drop(p);
        let p = pilot(Some(tmp.path()));
        assert!(
            matches!(step(&p, edit(0)), Reply::AnnotationSaved { annotation } if annotation.revision == 3)
        );
        for req in [edit(1), clear(1)] {
            assert_eq!(step(&p, req), Code::StaleRevision.refusal(false));
        }
        assert_eq!(annotations(&p)[0].revision, 3);
    }

    #[test]
    fn listing_reports_operational_sidecar_errors() {
        let (tmp, p) = fixture();
        step(&p, request(1));
        step(&p, edit(0));
        // Use the pinned directory path so a long TMPDIR cannot exceed SUN_LEN.
        let dir = fs::File::open(directory(tmp.path())).unwrap();
        let path = crate::delay::save_store::fd_path(&dir).join(format!("{}.json", "4".repeat(32)));
        // Opening a Unix socket as a file fails even for privileged test runners.
        fs::remove_file(&path).unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(path).unwrap();
        assert_eq!(step(&p, request(2)), Code::StorageError.refusal(false));
    }

    #[test]
    fn missing_or_truncated_objects_are_not_annotation_targets() {
        let (tmp, p) = fixture();
        step(&p, request(1));
        step(&p, edit(0));
        assert_eq!(annotations(&p).len(), 1);
        let object = fs::read_dir(tmp.path().join("objects"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        fs::write(&object, b"short").unwrap();
        for missing in [false, true] {
            if missing {
                fs::remove_file(&object).unwrap();
            }
            assert!(annotations(&p).is_empty());
            for req in [edit(1), clear(1)] {
                assert_eq!(step(&p, req), Code::NotFound.refusal(false));
            }
        }
    }

    #[test]
    fn unknown_pack_invalid_data_missing_receipt_and_corruption_fail_closed() {
        let (tmp, p) = fixture();
        let root = tmp.path();
        assert_eq!(
            step(
                &p,
                Request::SetEnabled {
                    pack_id: "../takes".into(),
                    enabled: true
                }
            ),
            Code::UnknownPack.refusal(false)
        );
        step(&p, request(1));
        let mut invalid = request(3);
        if let Request::SetAnnotation { payload, .. } = &mut invalid {
            payload.clear();
        }
        assert_eq!(step(&p, invalid), Code::InvalidPayload.refusal(false));
        for i in [3, 5] {
            step(&p, request(i));
        }
        let dir = directory(root);
        let path = dir.join(format!("{}.json", "4".repeat(32)));
        let mut bad: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        for key in [
            "schema_version",
            "pack_id",
            "take_id",
            "updated_at_utc",
            "revision",
            "data",
            "extra",
        ] {
            let mut changed = bad.clone();
            changed[key] = json!("bad");
            fs::write(&path, changed.to_string()).unwrap();
            assert_eq!(annotations(&p).len(), 1, "{key}");
        }
        bad["data"]["extra"] = json!(true);
        fs::write(&path, bad.to_string()).unwrap();
        assert_eq!(annotations(&p).len(), 1);
        fs::write(&path, "{").unwrap();
        assert_eq!(annotations(&p).len(), 1);
        assert_eq!(step(&p, clear(1)), Code::StorageError.refusal(false));
        let missing = "6".repeat(32);
        let mut orphan: Value = serde_json::from_slice(
            &fs::read(dir.join(format!("{}.json", "5".repeat(32)))).unwrap(),
        )
        .unwrap();
        orphan["take_id"] = json!(missing);
        fs::write(&path, orphan.to_string()).unwrap();
        fs::rename(&path, dir.join(format!("{missing}.json"))).unwrap();
        assert_eq!(annotations(&p).len(), 1);
        for mut req in [request(5), clear(0)] {
            match &mut req {
                Request::SetAnnotation { take_id, .. }
                | Request::ClearAnnotation { take_id, .. } => *take_id = missing.clone(),
                _ => unreachable!(),
            }
            assert_eq!(step(&p, req), Code::NotFound.refusal(false));
        }
        fs::write(root.join("packs/enabled.json"), "{}").unwrap();
        assert_eq!(step(&p, request(0)), Code::StorageError.refusal(false));
    }

    #[test]
    fn privacy_heartbeat_detects_mirroring_with_review_and_pack_workers_full() {
        use review_wire::{Reply as ReviewReply, Request as ReviewRequest};

        let p = pilot(None);
        let _workers = [
            p.review.admit(&ReviewRequest::List {}).unwrap(),
            p.review.admit(&ReviewRequest::List {}).unwrap(),
        ];
        let pack = admit(Some(&p)).unwrap();
        assert!(matches!(
            p.review.admit(&ReviewRequest::List {}),
            Err(review_wire::Code::Busy)
        ));
        assert!(matches!(admit(Some(&p)), Err(reply) if reply == Code::Busy.refusal(false)));
        assert!(matches!(
            p.review_step(
                ReviewRequest::Describe {},
                || Some(VerifiedBinding::stage())
            ),
            ReviewReply::Blocked {
                code: BlockCode::MirroredDisplay,
                ..
            }
        ));
        // Even if the display becomes private again, the old scan must not publish.
        assert_eq!(
            p.with_private_output(Some(VerifiedBinding::desk_private()), &pack, || ()),
            Err(review_wire::Code::Denied)
        );
    }

    #[test]
    fn private_evidence_and_revocation_fence_every_operation() {
        let (tmp, p) = fixture();
        for i in 0..=4 {
            assert_eq!(
                step_with(&p, request(i), || Some(VerifiedBinding::stage())),
                Code::MirroredDisplay.refusal(i == 0)
            );
            assert_eq!(
                step_with(&p, request(i), || None),
                Code::Denied.refusal(i == 0)
            );
        }
        let lose_output = |req| {
            let first = Cell::new(true);
            step_with(&p, req, || {
                Some(if first.replace(false) {
                    VerifiedBinding::desk_private()
                } else {
                    VerifiedBinding::main()
                })
            })
        };
        assert_eq!(
            lose_output(request(1)),
            Code::MirroredDisplay.refusal(false)
        );
        assert!(!tmp.path().join("packs/enabled.json").exists());
        step(&p, request(1));
        assert_eq!(
            lose_output(request(3)),
            Code::MirroredDisplay.refusal(false)
        );
        assert_eq!(fs::read_dir(directory(tmp.path())).unwrap().count(), 0);
        step(&p, request(3));
        for i in [2, 4] {
            assert_eq!(
                lose_output(request(i)),
                Code::MirroredDisplay.refusal(false)
            );
        }
        assert_eq!(annotations(&p).len(), 1);
        let admission = begin(&p, &p.summaries, &clear(1)).unwrap();
        p.review.revoke();
        let stale = Fence {
            pilot: &p,
            admission,
            summaries: &p.summaries,
            caller: &|| Some(VerifiedBinding::desk_private()),
        };
        assert_eq!(stale.run(clear(1)), Err(Code::Denied));
        drop(stale);
        let target = p.registry.lock().unwrap().target.clone();
        p.step(
            wire::Request::Start {
                from: None,
                anchor: Default::default(),
                target,
                mode: wire::Mode::Probe,
                delay_ms: 1000,
            },
            || Some(VerifiedBinding::main()),
            &CaptureHoldRegistry::new(),
            || {},
        );
        assert!(p.held());
        for i in 0..=9 {
            assert_eq!(step(&p, request(i)), Code::PlaybackActive.refusal(i == 0));
        }
        assert!(p.held());
    }

    #[test]
    fn refuses_symlink_paths_and_contended_writers() {
        let (tmp, p) = fixture();
        let root = tmp.path();
        let other = TempDir::new().unwrap();
        symlink(other.path(), root.join("packs")).unwrap();
        assert_eq!(step(&p, request(1)), Code::StorageError.refusal(false));
        fs::remove_file(root.join("packs")).unwrap();
        step(&p, request(1));
        let lock = fs::File::open(root.join("packs")).unwrap();
        lock.try_lock().unwrap();
        assert_eq!(step(&p, request(3)), Code::Busy.refusal(false));
        lock.unlock().unwrap();
        let sub = root.join("packs").join(REGISTRY[0].id);
        symlink(other.path(), &sub).unwrap();
        assert_eq!(step(&p, request(3)), Code::StorageError.refusal(false));
        fs::remove_file(sub).unwrap();
        step(&p, request(3));
        let link = directory(root).join(format!("{}.json", "5".repeat(32)));
        symlink(root.join("packs/enabled.json"), link).unwrap();
        assert_eq!(step(&p, request(5)), Code::StorageError.refusal(false));
        assert_eq!(annotations(&p).len(), 1);
        assert_eq!(fs::read_dir(other.path()).unwrap().count(), 0);
    }

    #[test]
    fn startup_creator_and_strict_room_are_never_authority() {
        assert!(matches!(
            admit(None),
            Err(Reply::Disabled {
                reason: Disabled::NotPilot
            })
        ));
        assert_eq!(
            include_str!("../main.rs")
                .matches("delay::packs::pack_step,")
                .count(),
            2
        );
        let p = pilot(None);
        if std::env::var("RETAKEFORGE_DVR_REQUIRE_MIRROR").as_deref() == Ok("1") {
            assert!(matches!(
                step(&p, request(0)),
                Reply::Blocked {
                    code: BlockCode::MirroredDisplay,
                    ..
                }
            ));
            for i in [2, 6, 7, 8, 9] {
                assert_eq!(step(&p, request(i)), Code::MirroredDisplay.refusal(false));
            }
            return;
        }
        assert_eq!(step(&p, request(0)), describe(&[], false));
        assert_eq!(step(&p, request(1)), Code::NotReady.refusal(false));
    }
}
