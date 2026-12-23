//! Crash-safe `remote_releases/` journal, `min_reader_schema` floor, and hash-chained audit log.
//!
//! Deliberately separate from local `releases/*.json` (which uses `deny_unknown_fields`).
//! Any active/pending record whose `node_id` does not match the current node transitions to
//! `SuspendedByRestore` on startup and never auto-resumes outbound sharing.

use super::identity::{write_private_json_atomic, NodeIdentity};
use super::RemoteShareError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const REMOTE_RELEASE_SCHEMA_VERSION: u32 = 2;
pub const MAX_SUPPORTED_READER_SCHEMA: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsentBasis {
    SelfSubject,
    Guardian,
    AdultSubject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteReleaseState {
    PendingIntent,
    StagedEncrypted,
    Uploading,
    AwaitingRelease,
    Publishing,
    Published,
    ReceiptCommitted,
    OutcomeUnknown,
    Revoked,
    Expired,
    SuspendedByRestore,
}

impl RemoteReleaseState {
    pub fn is_active_or_pending(self) -> bool {
        matches!(
            self,
            Self::PendingIntent
                | Self::StagedEncrypted
                | Self::Uploading
                | Self::AwaitingRelease
                | Self::Publishing
                | Self::Published
                | Self::ReceiptCommitted
                | Self::OutcomeUnknown
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReleaseApprover {
    pub actor_id: String,
    pub device_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReleaseConsentRecord {
    pub basis: ConsentBasis,
    pub subject_ids: Vec<String>,
    pub confirmed_at_utc: String,
    pub reviewed_exported_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackAttachmentReceipt {
    pub pack_id: String,
    pub pack_revision: u64,
    pub snapshot_sha256: String,
    pub consent_confirmed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReleaseRecipientEntry {
    pub recipient_id: String,
    pub device_id: String,
    pub device_key_fp: String,
    pub view: bool,
    pub download: bool,
    pub not_after_utc: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReleaseSealSummary {
    pub suite: String,
    pub object_name: String,
    pub ciphertext_sha256: String,
    pub ciphertext_bytes: u64,
    pub wrap_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RemoteReleaseRecord {
    pub schema_version: u32,
    pub release_id: String,
    pub node_id: String,
    pub take_id: String,
    pub object_sha256: String,
    pub trim_revision: u64,
    pub trim_start_ms: u64,
    pub trim_end_ms: u64,
    pub exported_sha256: String,
    pub exported_bytes: u64,
    pub exported_duration_ms: u64,
    pub approver: ReleaseApprover,
    pub consent: ReleaseConsentRecord,
    #[serde(default)]
    pub pack_attachment: Option<PackAttachmentReceipt>,
    pub recipients: Vec<ReleaseRecipientEntry>,
    #[serde(default)]
    pub seal: Option<ReleaseSealSummary>,
    pub adapter_id: String,
    #[serde(default)]
    pub destination_sha256: Option<String>,
    pub revocation_epoch: u64,
    pub state: RemoteReleaseState,
    #[serde(default)]
    pub revoked_at_utc: Option<String>,
    #[serde(default)]
    pub revocation_note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct JournalSchemaHeader {
    min_reader_schema: u32,
    updated_at_utc: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AuditLogEntry {
    pub seq: u64,
    pub at_utc: String,
    pub node_id: String,
    pub action: String,
    pub target_id: String,
    pub outcome: String,
    pub prev_sha256: String,
    pub entry_sha256: String,
}

fn compute_audit_hash(
    seq: u64,
    at_utc: &str,
    node_id: &str,
    action: &str,
    target_id: &str,
    outcome: &str,
    prev_sha256: &str,
) -> String {
    let mut h = Sha256::new();
    h.update(b"retakeforge.remote_share.audit.v1\0");
    h.update(seq.to_be_bytes());
    for part in [at_utc, node_id, action, target_id, outcome, prev_sha256] {
        h.update(part.as_bytes());
        h.push_byte_sep();
    }
    format!("{:x}", h.finalize())
}

trait HashSep {
    fn push_byte_sep(&mut self);
}
impl HashSep for Sha256 {
    fn push_byte_sep(&mut self) {
        self.update([0u8]);
    }
}

pub struct RemoteReleaseJournal {
    root: PathBuf,
}

impl RemoteReleaseJournal {
    /// Opens `<library_root>/remote_releases/`, enforcing `min_reader_schema` fail-closed.
    pub fn open(library_root: &Path) -> Result<Self, RemoteShareError> {
        let root = library_root.join("remote_releases");
        let schema_path = root.join("schema.json");
        if schema_path.exists() {
            let raw = fs::read_to_string(&schema_path)
                .map_err(|e| RemoteShareError::Io(e.to_string()))?;
            let header: JournalSchemaHeader = serde_json::from_str(&raw)
                .map_err(|e| RemoteShareError::CorruptState(e.to_string()))?;
            if header.min_reader_schema > MAX_SUPPORTED_READER_SCHEMA {
                return Err(RemoteShareError::UnsupportedSchema {
                    required: header.min_reader_schema,
                    supported: MAX_SUPPORTED_READER_SCHEMA,
                });
            }
        } else {
            let header = JournalSchemaHeader {
                min_reader_schema: REMOTE_RELEASE_SCHEMA_VERSION,
                updated_at_utc: chrono::Utc::now().to_rfc3339(),
            };
            write_private_json_atomic(&root, "schema.json", &header)?;
            fs::create_dir_all(root.join("records"))
                .map_err(|e| RemoteShareError::Io(e.to_string()))?;
        }
        Ok(Self { root })
    }

    pub fn records_dir(&self) -> PathBuf {
        self.root.join("records")
    }

    pub fn validate_release_id(release_id: &str) -> Result<(), RemoteShareError> {
        if release_id.is_empty()
            || !release_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(RemoteShareError::InvalidInput("Invalid release_id.".into()));
        }
        Ok(())
    }

    pub fn save_record(&self, record: &RemoteReleaseRecord) -> Result<(), RemoteShareError> {
        if record.schema_version != REMOTE_RELEASE_SCHEMA_VERSION {
            return Err(RemoteShareError::InvalidInput(format!(
                "Unexpected RemoteRelease schema_version {}",
                record.schema_version
            )));
        }
        if record.consent.reviewed_exported_sha256 != record.exported_sha256 {
            return Err(RemoteShareError::InvalidInput(
                "Consent hash must equal exported_sha256.".into(),
            ));
        }
        if let Some(pack) = &record.pack_attachment {
            if !pack.consent_confirmed {
                return Err(RemoteShareError::Unauthorized(
                    "Pack attachment requires explicit separate consent.".into(),
                ));
            }
        }
        Self::validate_release_id(&record.release_id)?;
        let dir = self.records_dir();
        write_private_json_atomic(&dir, &format!("{}.json", record.release_id), record)?;
        #[cfg(feature = "remote-share-iroh")]
        super::authority::invalidate(super::authority::Invalidation::Release(
            record.release_id.clone(),
        ));
        Ok(())
    }

    pub fn load_all(&self) -> Result<Vec<RemoteReleaseRecord>, RemoteShareError> {
        let dir = self.records_dir();
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for entry in fs::read_dir(&dir).map_err(|e| RemoteShareError::Io(e.to_string()))? {
            let entry = entry.map_err(|e| RemoteShareError::Io(e.to_string()))?;
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if name_str.starts_with('.') || !name_str.ends_with(".json") {
                continue;
            }
            let raw = fs::read_to_string(entry.path())
                .map_err(|e| RemoteShareError::Io(e.to_string()))?;
            let rec: RemoteReleaseRecord = serde_json::from_str(&raw)
                .map_err(|e| RemoteShareError::CorruptState(format!("{name_str}: {e}")))?;
            out.push(rec);
        }
        out.sort_by(|a, b| a.consent.confirmed_at_utc.cmp(&b.consent.confirmed_at_utc));
        Ok(out)
    }

    pub fn load_record(&self, release_id: &str) -> Result<RemoteReleaseRecord, RemoteShareError> {
        Self::validate_release_id(release_id)?;
        let path = self.records_dir().join(format!("{release_id}.json"));
        if !path.exists() {
            return Err(RemoteShareError::NotFound(format!(
                "Remote release {release_id} not found."
            )));
        }
        let raw = fs::read_to_string(&path).map_err(|e| RemoteShareError::Io(e.to_string()))?;
        let rec: RemoteReleaseRecord = serde_json::from_str(&raw)
            .map_err(|e| RemoteShareError::CorruptState(e.to_string()))?;
        if rec.release_id != release_id {
            return Err(RemoteShareError::CorruptState(
                "Stored release_id does not match record filename.".into(),
            ));
        }
        Ok(rec)
    }

    /// Replacement-node restore fence: any active/pending release from a different `node_id`
    /// is marked `SuspendedByRestore` so restored backups never auto-resume outbound sharing.
    pub fn suspend_foreign_node_releases(
        &self,
        current_node: &NodeIdentity,
    ) -> Result<usize, RemoteShareError> {
        let mut suspended = 0usize;
        for mut rec in self.load_all()? {
            if rec.node_id != current_node.node_id && rec.state.is_active_or_pending() {
                rec.state = RemoteReleaseState::SuspendedByRestore;
                self.save_record(&rec)?;
                self.append_audit(
                    &current_node.node_id,
                    "suspend_on_restore",
                    &rec.release_id,
                    "suspended_by_restore",
                )?;
                suspended += 1;
            }
        }
        Ok(suspended)
    }

    pub fn update_record_atomic<F>(
        &self,
        release_id: &str,
        update: F,
    ) -> Result<RemoteReleaseRecord, RemoteShareError>
    where
        F: FnOnce(&mut RemoteReleaseRecord) -> Result<(), RemoteShareError>,
    {
        static RECORD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = RECORD_LOCK
            .lock()
            .map_err(|_| RemoteShareError::Io("Release record lock poisoned.".into()))?;
        let mut rec = self.load_record(release_id)?;
        update(&mut rec)?;
        self.save_record(&rec)?;
        Ok(rec)
    }

    pub fn revoke_release(
        &self,
        release_id: &str,
        node_id: &str,
        new_revocation_epoch: u64,
        note: &str,
    ) -> Result<RemoteReleaseRecord, RemoteShareError> {
        let rec = self.update_record_atomic(release_id, |rec| {
            rec.state = RemoteReleaseState::Revoked;
            rec.revocation_epoch = new_revocation_epoch;
            rec.revoked_at_utc = Some(chrono::Utc::now().to_rfc3339());
            rec.revocation_note = Some(note.to_string());
            Ok(())
        })?;
        self.append_audit(node_id, "revoke_release", release_id, "access_stopped")?;
        Ok(rec)
    }

    pub fn append_audit(
        &self,
        node_id: &str,
        action: &str,
        target_id: &str,
        outcome: &str,
    ) -> Result<AuditLogEntry, RemoteShareError> {
        let audit_path = self.root.join("audit.ndjson");
        // The background authority and Desk IPC may hold distinct journal handles.
        static APPEND: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _writer = APPEND
            .lock()
            .map_err(|_| RemoteShareError::Io("Audit lock poisoned".into()))?;
        let existing = self.read_audit_log()?;
        let (seq, prev_sha256) = match existing.last() {
            Some(last) => (last.seq + 1, last.entry_sha256.clone()),
            None => (1, "0".repeat(64)),
        };
        let at_utc = chrono::Utc::now().to_rfc3339();
        let entry_sha256 = compute_audit_hash(
            seq,
            &at_utc,
            node_id,
            action,
            target_id,
            outcome,
            &prev_sha256,
        );
        let entry = AuditLogEntry {
            seq,
            at_utc,
            node_id: node_id.to_string(),
            action: action.to_string(),
            target_id: target_id.to_string(),
            outcome: outcome.to_string(),
            prev_sha256,
            entry_sha256,
        };
        let mut line =
            serde_json::to_string(&entry).map_err(|e| RemoteShareError::Io(e.to_string()))?;
        line.push('\n');
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&audit_path)
            .map_err(|e| RemoteShareError::Io(e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
        }
        f.write_all(line.as_bytes())
            .map_err(|e| RemoteShareError::Io(e.to_string()))?;
        f.sync_all()
            .map_err(|e| RemoteShareError::Io(e.to_string()))?;
        Ok(entry)
    }

    pub fn read_audit_log(&self) -> Result<Vec<AuditLogEntry>, RemoteShareError> {
        let audit_path = self.root.join("audit.ndjson");
        if !audit_path.exists() {
            return Ok(Vec::new());
        }
        let raw =
            fs::read_to_string(&audit_path).map_err(|e| RemoteShareError::Io(e.to_string()))?;
        let mut out = Vec::new();
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let entry: AuditLogEntry = serde_json::from_str(trimmed)
                .map_err(|e| RemoteShareError::CorruptState(format!("audit.ndjson: {e}")))?;
            out.push(entry);
        }
        Ok(out)
    }

    pub fn verify_audit_chain(&self) -> Result<usize, RemoteShareError> {
        let entries = self.read_audit_log()?;
        let mut expected_prev = "0".repeat(64);
        for (i, entry) in entries.iter().enumerate() {
            let expected_seq = (i as u64) + 1;
            if entry.seq != expected_seq || entry.prev_sha256 != expected_prev {
                return Err(RemoteShareError::CorruptState(format!(
                    "Audit chain broken at seq {}.",
                    entry.seq
                )));
            }
            let recomputed = compute_audit_hash(
                entry.seq,
                &entry.at_utc,
                &entry.node_id,
                &entry.action,
                &entry.target_id,
                &entry.outcome,
                &entry.prev_sha256,
            );
            if recomputed != entry.entry_sha256 {
                return Err(RemoteShareError::CorruptState(format!(
                    "Audit entry hash mismatch at seq {}.",
                    entry.seq
                )));
            }
            expected_prev = entry.entry_sha256.clone();
        }
        Ok(entries.len())
    }
}
