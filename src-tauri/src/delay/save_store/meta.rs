use super::{is_disk_full, json_capped, Store, SCHEMA};
use crate::delay::meta_wire::{MetaBody, TakeMetaDto, MAX_META_BYTES};
use crate::delay::wire;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::PathBuf;
use std::sync::MutexGuard;

#[derive(Debug, PartialEq, Eq)]
pub(in crate::delay) enum MetaStoreError {
    NotFound,
    InvalidMeta,
    StaleRevision,
    Revoked,
    DiskFull,
    StorageError,
}

impl From<io::Error> for MetaStoreError {
    fn from(error: io::Error) -> Self {
        if is_disk_full(&error) {
            Self::DiskFull
        } else {
            Self::StorageError
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
struct Sidecar {
    schema_version: u32,
    #[serde(deserialize_with = "wire::session")]
    take_id: String,
    #[serde(with = "wire::decimal")]
    meta_revision: u64,
    updated_at_utc: String,
    body: MetaBody,
}
wire::object_only!(Sidecar);

impl Sidecar {
    fn into_dto(
        self,
        expected_take_id: &str,
        duration_ms: u64,
    ) -> Result<TakeMetaDto, MetaStoreError> {
        if self.schema_version != SCHEMA
            || self.take_id != expected_take_id
            || self.meta_revision == 0
            || !self.updated_at_utc.ends_with('Z')
            || chrono::DateTime::parse_from_rfc3339(&self.updated_at_utc).is_err()
        {
            return Err(MetaStoreError::StorageError);
        }
        let normalized = self
            .body
            .clone()
            .normalize(duration_ms)
            .map_err(|_| MetaStoreError::StorageError)?;
        if normalized != self.body {
            return Err(MetaStoreError::StorageError);
        }
        Ok(TakeMetaDto {
            take_id: self.take_id,
            meta_revision: self.meta_revision,
            updated_at_utc: self.updated_at_utc,
            body: self.body,
        })
    }
}

pub(in crate::delay) struct PendingMeta<'a> {
    _writer: MutexGuard<'a, ()>,
    tmp: tempfile::NamedTempFile,
    path: PathBuf,
    meta: TakeMetaDto,
}

impl PendingMeta<'_> {
    pub fn publish(self) -> io::Result<TakeMetaDto> {
        super::replace(self.tmp, &self.path)?;
        Ok(self.meta)
    }
}

enum SidecarRead {
    Missing,
    Valid(TakeMetaDto),
    Damaged,
}

fn is_damage_io_error(error: &io::Error) -> bool {
    if matches!(
        error.kind(),
        ErrorKind::InvalidData | ErrorKind::UnexpectedEof
    ) {
        return true;
    }
    #[cfg(unix)]
    if matches!(error.raw_os_error(), Some(libc::ELOOP) | Some(libc::ENXIO)) {
        return true;
    }
    false
}

impl Store {
    fn verified_duration(&self, take_id: &str) -> Result<u64, MetaStoreError> {
        let manifest = match self.committed(take_id) {
            Ok(m) => m,
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::NotFound | ErrorKind::InvalidData | ErrorKind::UnexpectedEof
                ) =>
            {
                return Err(MetaStoreError::NotFound);
            }
            Err(_) => return Err(MetaStoreError::StorageError),
        };
        match self.object(&manifest) {
            Ok(_) => Ok(manifest.duration_ms),
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::NotFound | ErrorKind::InvalidData | ErrorKind::UnexpectedEof
                ) =>
            {
                Err(MetaStoreError::NotFound)
            }
            Err(_) => Err(MetaStoreError::StorageError),
        }
    }

    fn probe_sidecar(
        &self,
        take_id: &str,
        duration_ms: u64,
    ) -> Result<SidecarRead, MetaStoreError> {
        let path = self.meta.join(format!("{take_id}.json"));
        match json_capped::<Sidecar>(&path, MAX_META_BYTES) {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(SidecarRead::Missing),
            Err(e) if is_damage_io_error(&e) => Ok(SidecarRead::Damaged),
            Err(_) => Err(MetaStoreError::StorageError),
            Ok(sidecar) => match sidecar.into_dto(take_id, duration_ms) {
                Ok(dto) => Ok(SidecarRead::Valid(dto)),
                Err(_) => Ok(SidecarRead::Damaged),
            },
        }
    }

    fn read_sidecar(
        &self,
        take_id: &str,
        duration_ms: u64,
    ) -> Result<Option<TakeMetaDto>, MetaStoreError> {
        match self.probe_sidecar(take_id, duration_ms)? {
            SidecarRead::Missing => Ok(None),
            SidecarRead::Valid(dto) => Ok(Some(dto)),
            SidecarRead::Damaged => Err(MetaStoreError::StorageError),
        }
    }

    fn stage_meta<'a>(
        &self,
        _writer: MutexGuard<'a, ()>,
        take_id: &str,
        next_revision: u64,
        normalized: MetaBody,
    ) -> Result<PendingMeta<'a>, MetaStoreError> {
        let updated_at_utc =
            chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let sidecar = Sidecar {
            schema_version: SCHEMA,
            take_id: take_id.to_owned(),
            meta_revision: next_revision,
            updated_at_utc: updated_at_utc.clone(),
            body: normalized.clone(),
        };
        let mut tmp = tempfile::Builder::new()
            .prefix(".meta-")
            .tempfile_in(&self.meta)?;
        let bytes = serde_json::to_vec(&sidecar).map_err(|_| MetaStoreError::StorageError)?;
        io::Write::write_all(&mut tmp, &bytes)?;
        tmp.as_file().sync_all()?;
        let meta = TakeMetaDto {
            take_id: take_id.to_owned(),
            meta_revision: next_revision,
            updated_at_utc,
            body: normalized,
        };
        Ok(PendingMeta {
            _writer,
            tmp,
            path: self.meta.join(format!("{take_id}.json")),
            meta,
        })
    }

    pub(in crate::delay) fn take_meta(
        &self,
        take_id: &str,
    ) -> Result<Option<TakeMetaDto>, MetaStoreError> {
        let duration_ms = self.verified_duration(take_id)?;
        self.read_sidecar(take_id, duration_ms)
    }

    pub(in crate::delay) fn list_meta(
        &self,
        current: impl Fn() -> bool,
    ) -> Result<(Vec<TakeMetaDto>, Vec<String>), MetaStoreError> {
        let mut metas = Vec::new();
        let mut unreadable = Vec::new();
        for item in fs::read_dir(&self.takes)? {
            if !current() {
                return Err(MetaStoreError::Revoked);
            }
            let item = item?;
            if !item.file_type()?.is_file() {
                continue;
            }
            let name = item.file_name();
            let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".json")) else {
                continue;
            };
            let manifest = match self.committed(id).and_then(|m| {
                self.object(&m)?;
                Ok(m)
            }) {
                Ok(m) => m,
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::NotFound
                            | ErrorKind::InvalidData
                            | ErrorKind::UnexpectedEof
                            | ErrorKind::PermissionDenied
                    ) =>
                {
                    continue;
                }
                Err(_) => return Err(MetaStoreError::StorageError),
            };
            match self.read_sidecar(id, manifest.duration_ms) {
                Ok(Some(dto)) => metas.push(dto),
                Ok(None) => {}
                Err(MetaStoreError::StorageError) => unreadable.push(id.to_owned()),
                Err(other) => return Err(other),
            }
        }
        metas.sort_unstable_by(|a, b| a.take_id.cmp(&b.take_id));
        unreadable.sort_unstable();
        Ok((metas, unreadable))
    }

    pub(in crate::delay) fn prepare_meta(
        &self,
        take_id: &str,
        expected_revision: u64,
        body: MetaBody,
    ) -> Result<PendingMeta<'_>, MetaStoreError> {
        let writer = self
            .meta_writer
            .lock()
            .map_err(|_| MetaStoreError::StorageError)?;
        let duration_ms = self.verified_duration(take_id)?;
        let normalized = body
            .normalize(duration_ms)
            .map_err(|_| MetaStoreError::InvalidMeta)?;
        let current_rev = match self.read_sidecar(take_id, duration_ms)? {
            Some(existing) => existing.meta_revision,
            None => 0,
        };
        if current_rev != expected_revision {
            return Err(MetaStoreError::StaleRevision);
        }
        let next_revision = expected_revision
            .checked_add(1)
            .ok_or(MetaStoreError::StorageError)?;
        self.stage_meta(writer, take_id, next_revision, normalized)
    }

    pub(in crate::delay) fn prepare_replace_damaged_meta(
        &self,
        take_id: &str,
        body: MetaBody,
    ) -> Result<PendingMeta<'_>, MetaStoreError> {
        let writer = self
            .meta_writer
            .lock()
            .map_err(|_| MetaStoreError::StorageError)?;
        let duration_ms = self.verified_duration(take_id)?;
        let normalized = body
            .normalize(duration_ms)
            .map_err(|_| MetaStoreError::InvalidMeta)?;
        match self.probe_sidecar(take_id, duration_ms)? {
            SidecarRead::Damaged => {}
            SidecarRead::Missing | SidecarRead::Valid(_) => {
                return Err(MetaStoreError::StaleRevision);
            }
        }
        let path = self.meta.join(format!("{take_id}.json"));
        let entry_meta = fs::symlink_metadata(&path).map_err(|_| MetaStoreError::StorageError)?;
        if entry_meta.file_type().is_dir() {
            return Err(MetaStoreError::StorageError);
        }
        self.stage_meta(writer, take_id, 1, normalized)
    }

    pub(in crate::delay) fn sync_meta(&self) -> io::Result<()> {
        self.sync_dir(&self.meta)
    }
}
