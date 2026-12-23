//! Two-step consent and encrypted staging. Preparation and staging are offline.
//! Call from a background worker under the application's single-writer discipline,
//! never under a capture, playback or Save lock.

use super::adapter::{DeleteResult, LocalRfshareAdapter, TransferAdapter};
use super::config::{PersistedTransportConfig, RemoteShareTransportMode};
use super::identity::{
    random_hex_id, sync_dir, write_private_atomic, NodeIdentity, RecipientRegistry,
};
use super::journal::{
    ConsentBasis, PackAttachmentReceipt, ReleaseApprover, ReleaseConsentRecord,
    ReleaseRecipientEntry, ReleaseSealSummary, RemoteReleaseJournal, RemoteReleaseRecord,
    RemoteReleaseState, REMOTE_RELEASE_SCHEMA_VERSION,
};
use super::mailbox_adapter::{MAX_MAILBOX_CIPHERTEXT_BYTES, MAX_MAILBOX_MANIFEST_BYTES};
use super::seal::{
    seal_release, EncryptedClipMetadata, OpenedRelease, PackAttachmentPayload, RecipientGrantSpec,
    SealedCiphertext, CHUNK_PLAINTEXT_BYTES,
};
use super::RemoteShareError;
#[cfg(feature = "remote-updates")]
use super::{
    adapter::PutSealedReceipt, identity::RecipientDeviceKeypair,
    mailbox_adapter::HttpMailboxAdapter, seal::open_sealed_release,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const INTENT_TTL: Duration = Duration::from_secs(300);
const MAX_PENDING: usize = 32;
const MAX_STEM_BYTES: usize = 256;
const MAX_PACK_SUMMARY_BYTES: usize = 128 * 1024;

fn destination_sha256(config: &PersistedTransportConfig) -> Option<String> {
    if config.mode != RemoteShareTransportMode::HttpMailbox {
        return None;
    }
    let url = config.relay.mailbox_url.as_deref()?;
    let mut hash = Sha256::new();
    hash.update(b"retakeforge.remote_share.destination.v1\0");
    hash.update(url.as_bytes());
    Some(format!("{:x}", hash.finalize()))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShareClipSummary {
    pub take_id: String,
    pub object_sha256: String,
    pub trim_revision: u64,
    pub trim_start_ms: u64,
    pub trim_end_ms: u64,
    pub exported_duration_ms: u64,
    pub exported_bytes: u64,
    pub exported_sha256: String,
    pub stem: String,
    pub pack_attachment: Option<PackAttachmentPayload>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecipientGrantRequest {
    pub device_id: String,
    pub allow_download: Option<bool>,
    pub not_after_utc: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrepareRemoteReleaseRequest {
    pub clip: ShareClipSummary,
    pub approver: ReleaseApprover,
    pub consent_basis: ConsentBasis,
    pub subject_ids: Vec<String>,
    pub pack_consent_confirmed: bool,
    pub recipients: Vec<RecipientGrantRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RemoteReleasePreview {
    pub intent_id: String,
    pub release_id: String,
    pub consent_snapshot_sha256: String,
    pub adapter_id: String,
    pub transport_mode: RemoteShareTransportMode,
    pub revocation_epoch: u64,
    pub recipients: Vec<ReleaseRecipientEntry>,
    pub expires_at_utc: String,
}

struct PendingIntent {
    request: PrepareRemoteReleaseRequest,
    config: PersistedTransportConfig,
    preview: RemoteReleasePreview,
    deadline: Instant,
}

#[derive(Default)]
pub struct PendingRemoteShareStore {
    entries: HashMap<String, PendingIntent>,
}

fn check_expiry(value: &str) -> Result<(), RemoteShareError> {
    let expiry = DateTime::parse_from_rfc3339(value).map_err(|_| {
        RemoteShareError::InvalidInput("Recipient expiry must be an RFC 3339 timestamp.".into())
    })?;
    if expiry <= Utc::now() {
        return Err(RemoteShareError::Expired(value.into()));
    }
    Ok(())
}

fn resolve_recipients(
    requests: &[RecipientGrantRequest],
    registry: &RecipientRegistry,
) -> Result<Vec<ReleaseRecipientEntry>, RemoteShareError> {
    if requests.is_empty()
        || requests
            .windows(2)
            .any(|w| w[0].device_id == w[1].device_id)
    {
        return Err(RemoteShareError::InvalidInput(
            "Select at least one recipient and select each device only once.".into(),
        ));
    }
    requests
        .iter()
        .map(|grant| {
            let device = registry.get_active_device(&grant.device_id)?;
            check_expiry(&grant.not_after_utc)?;
            Ok(ReleaseRecipientEntry {
                recipient_id: device.recipient_id.clone(),
                device_id: device.device_id.clone(),
                device_key_fp: device.device_key_fp.clone(),
                view: true,
                download: grant
                    .allow_download
                    .unwrap_or(device.default_allow_download),
                not_after_utc: grant.not_after_utc.clone(),
            })
        })
        .collect()
}

// Fixed-order structs and arrays avoid map ordering and ambiguous string delimiters.
// Bind the complete pack payload as well as the pack-provided snapshot digest.
fn consent_snapshot(
    node_id: &str,
    request: &PrepareRemoteReleaseRequest,
    preview: &RemoteReleasePreview,
) -> Result<String, RemoteShareError> {
    let canonical = serde_json::to_vec(&(
        node_id,
        &preview.release_id,
        &request.clip,
        &request.approver,
        request.consent_basis,
        &request.subject_ids,
        request.pack_consent_confirmed,
        &preview.adapter_id,
        preview.revocation_epoch,
        &preview.recipients,
    ))
    .map_err(|e| RemoteShareError::InvalidInput(e.to_string()))?;
    let mut hash = Sha256::new();
    hash.update(b"retakeforge.remote_share.consent.v1\0");
    hash.update(canonical);
    Ok(format!("{:x}", hash.finalize()))
}

impl PendingRemoteShareStore {
    pub fn prepare(
        &mut self,
        data_dir: &Path,
        mut req: PrepareRemoteReleaseRequest,
    ) -> Result<RemoteReleasePreview, RemoteShareError> {
        let now = Instant::now();
        self.entries.retain(|_, entry| entry.deadline > now);
        if self.entries.len() >= MAX_PENDING {
            return Err(RemoteShareError::InvalidInput(
                "Too many pending releases.".into(),
            ));
        }
        let node = NodeIdentity::load_or_create(data_dir)?;
        let registry = RecipientRegistry::load(data_dir)?;
        let config = PersistedTransportConfig::load(data_dir)?.validate_and_normalize()?;
        let bytes = req.clip.exported_bytes;
        // Each v1 ciphertext frame adds a four-byte length and a 16-byte AEAD tag.
        let framed_bytes = bytes.saturating_add(bytes.div_ceil(CHUNK_PLAINTEXT_BYTES as u64) * 20);
        if bytes == 0
            || (matches!(
                config.mode,
                RemoteShareTransportMode::HttpMailbox | RemoteShareTransportMode::Iroh
            ) && framed_bytes > MAX_MAILBOX_CIPHERTEXT_BYTES as u64)
        {
            return Err(RemoteShareError::InvalidInput(
                "Clip is empty or exceeds the remote transfer size limit.".into(),
            ));
        }
        if req.clip.stem.is_empty() || req.clip.stem.len() > MAX_STEM_BYTES {
            return Err(RemoteShareError::InvalidInput(
                "Clip stem is empty or exceeds its size limit.".into(),
            ));
        }
        if let Some(pack) = &req.clip.pack_attachment {
            if !req.pack_consent_confirmed {
                return Err(RemoteShareError::Unauthorized(
                    "Pack attachment requires separate consent.".into(),
                ));
            }
            if pack.summary_json.len() > MAX_PACK_SUMMARY_BYTES {
                return Err(RemoteShareError::InvalidInput(
                    "Pack attachment summary exceeds its size limit.".into(),
                ));
            }
        }
        req.recipients
            .sort_unstable_by(|a, b| a.device_id.cmp(&b.device_id));
        let recipients = resolve_recipients(&req.recipients, &registry)?;
        let adapter_id = match config.mode {
            RemoteShareTransportMode::LocalOnly => "local_rfshare_bundle",
            RemoteShareTransportMode::HttpMailbox => "http_mailbox",
            RemoteShareTransportMode::Iroh => "iroh_direct",
        };
        let mut preview = RemoteReleasePreview {
            intent_id: random_hex_id(16)?,
            release_id: random_hex_id(16)?,
            consent_snapshot_sha256: String::new(),
            adapter_id: adapter_id.into(),
            transport_mode: config.mode,
            revocation_epoch: registry.revocation_epoch,
            recipients,
            expires_at_utc: (Utc::now() + INTENT_TTL).to_rfc3339(),
        };
        preview.consent_snapshot_sha256 = consent_snapshot(&node.node_id, &req, &preview)?;
        self.entries.insert(
            preview.intent_id.clone(),
            PendingIntent {
                request: req,
                config,
                preview: preview.clone(),
                deadline: now + INTENT_TTL,
            },
        );
        Ok(preview)
    }
}

pub(super) fn staged_root(library_root: &Path) -> PathBuf {
    library_root.join("remote_releases").join("staged")
}

fn seal_summary(sealed: &SealedCiphertext) -> ReleaseSealSummary {
    let body = &sealed.manifest().body;
    ReleaseSealSummary {
        suite: body.suite.clone(),
        object_name: body.object_name.clone(),
        ciphertext_sha256: body.ciphertext_sha256.clone(),
        ciphertext_bytes: body.ciphertext_bytes,
        wrap_ids: body.wraps.iter().map(|w| w.wrap_id.clone()).collect(),
    }
}

pub fn confirm_and_stage_release(
    store: &mut PendingRemoteShareStore,
    data_dir: &Path,
    library_root: &Path,
    intent_id: &str,
    confirmed_consent_snapshot_sha256: &str,
    media_bytes: &[u8],
) -> Result<(RemoteReleaseRecord, SealedCiphertext), RemoteShareError> {
    // Even failed confirmations consume the intent. Reject stale or substituted
    // consent before opening the journal (open may create its schema header).
    let PendingIntent {
        request,
        preview,
        config,
        deadline,
    } = store.entries.remove(intent_id).ok_or_else(|| {
        RemoteShareError::Unauthorized("Missing or consumed release intent.".into())
    })?;
    if Instant::now() >= deadline
        || preview.consent_snapshot_sha256 != confirmed_consent_snapshot_sha256
    {
        return Err(RemoteShareError::Unauthorized(
            "Release preview expired or did not match.".into(),
        ));
    }
    // Some platforms pause the monotonic clock during suspend. Honor the
    // displayed wall-clock expiry as well, even after waking the device.
    check_expiry(&preview.expires_at_utc)?;
    let clip = &request.clip;
    if media_bytes.len() as u64 != clip.exported_bytes
        || format!("{:x}", Sha256::digest(media_bytes)) != clip.exported_sha256
    {
        return Err(RemoteShareError::InvalidInput(
            "Clip differs from the reviewed export.".into(),
        ));
    }
    let node = NodeIdentity::load_or_create(data_dir)?;
    let registry = RecipientRegistry::load(data_dir)?;
    let current = PersistedTransportConfig::load(data_dir)?.validate_and_normalize()?;
    if current != config
        || resolve_recipients(&request.recipients, &registry)? != preview.recipients
        || registry.revocation_epoch != preview.revocation_epoch
        || consent_snapshot(&node.node_id, &request, &preview)? != confirmed_consent_snapshot_sha256
    {
        return Err(RemoteShareError::Unauthorized(
            "Release settings changed. Review the clip again.".into(),
        ));
    }
    let grants = preview
        .recipients
        .iter()
        .map(|entry| {
            Ok(RecipientGrantSpec {
                device: registry.get_active_device(&entry.device_id)?.clone(),
                allow_download: entry.download,
                not_after_utc: entry.not_after_utc.clone(),
            })
        })
        .collect::<Result<Vec<_>, RemoteShareError>>()?;
    let mut record = RemoteReleaseRecord {
        schema_version: REMOTE_RELEASE_SCHEMA_VERSION,
        release_id: preview.release_id,
        node_id: node.node_id.clone(),
        take_id: clip.take_id.clone(),
        object_sha256: clip.object_sha256.clone(),
        trim_revision: clip.trim_revision,
        trim_start_ms: clip.trim_start_ms,
        trim_end_ms: clip.trim_end_ms,
        exported_sha256: clip.exported_sha256.clone(),
        exported_bytes: clip.exported_bytes,
        exported_duration_ms: clip.exported_duration_ms,
        approver: request.approver,
        consent: ReleaseConsentRecord {
            basis: request.consent_basis,
            subject_ids: request.subject_ids,
            confirmed_at_utc: Utc::now().to_rfc3339(),
            reviewed_exported_sha256: clip.exported_sha256.clone(),
        },
        pack_attachment: clip
            .pack_attachment
            .as_ref()
            .map(|p| PackAttachmentReceipt {
                pack_id: p.pack_id.clone(),
                pack_revision: p.pack_revision,
                snapshot_sha256: p.snapshot_sha256.clone(),
                consent_confirmed: request.pack_consent_confirmed,
            }),
        recipients: preview.recipients,
        seal: None,
        adapter_id: preview.adapter_id,
        destination_sha256: destination_sha256(&config),
        revocation_epoch: registry.revocation_epoch,
        state: RemoteReleaseState::PendingIntent,
        revoked_at_utc: None,
        revocation_note: None,
    };
    let clip = request.clip;
    let metadata = EncryptedClipMetadata {
        release_id: record.release_id.clone(),
        take_id: clip.take_id,
        trim_revision: clip.trim_revision,
        trim_start_ms: clip.trim_start_ms,
        trim_end_ms: clip.trim_end_ms,
        exported_duration_ms: clip.exported_duration_ms,
        exported_sha256: clip.exported_sha256,
        exported_bytes: clip.exported_bytes,
        stem: clip.stem,
        pack_attachment: clip.pack_attachment,
    };
    let sealed = seal_release(
        &node,
        &metadata,
        media_bytes,
        &grants,
        registry.revocation_epoch,
    )?;
    let encoded_manifest = serde_json::to_vec(sealed.manifest())
        .map_err(|e| RemoteShareError::CorruptState(e.to_string()))?;
    if encoded_manifest.len() > MAX_MAILBOX_MANIFEST_BYTES {
        return Err(RemoteShareError::InvalidInput(
            "Sealed release manifest exceeds the transfer size limit.".into(),
        ));
    }
    record.seal = Some(seal_summary(&sealed));
    let journal = RemoteReleaseJournal::open(library_root)?;
    // Persist the seal identity before writing the staged bundle so a crash never orphans it.
    journal.save_record(&record)?;
    let local_adapter = LocalRfshareAdapter::new(staged_root(library_root));
    local_adapter.put_sealed(&sealed)?;
    let (next_state, publish_outcome) = match config.mode {
        RemoteShareTransportMode::LocalOnly => (
            RemoteReleaseState::ReceiptCommitted,
            Some("local_rfshare_bundle:committed"),
        ),
        RemoteShareTransportMode::Iroh | RemoteShareTransportMode::HttpMailbox => {
            (RemoteReleaseState::StagedEncrypted, None)
        }
    };
    record.state = next_state;
    if let Err(err) = journal.save_record(&record) {
        let _ = local_adapter.delete_sealed(sealed.object_name());
        return Err(err);
    }
    journal.append_audit(
        &node.node_id,
        "stage_release",
        &record.release_id,
        "staged_encrypted",
    )?;
    if let Some(outcome) = publish_outcome {
        journal.append_audit(
            &node.node_id,
            "publish_release",
            &record.release_id,
            outcome,
        )?;
    }
    Ok((record, sealed))
}

#[cfg(feature = "remote-share-iroh")]
pub fn mark_iroh_release_published(
    data_dir: &Path,
    library_root: &Path,
    release_id: &str,
) -> Result<RemoteReleaseRecord, RemoteShareError> {
    let node = NodeIdentity::load_or_create(data_dir)?;
    let journal = RemoteReleaseJournal::open(library_root)?;
    let updated = journal.update_record_atomic(release_id, |record| {
        if record.node_id != node.node_id
            || record.revoked_at_utc.is_some()
            || record.adapter_id != "iroh_direct"
            || record.seal.is_none()
            || record.state != RemoteReleaseState::StagedEncrypted
        {
            return Err(RemoteShareError::Unauthorized(
                "Release is not eligible for direct peer publication.".into(),
            ));
        }
        record.state = RemoteReleaseState::Published;
        Ok(())
    })?;
    journal.append_audit(
        &node.node_id,
        "publish_release",
        release_id,
        "iroh_direct:published",
    )?;
    Ok(updated)
}

fn load_cleanable_object_name(
    journal: &RemoteReleaseJournal,
    release_id: &str,
) -> Result<String, RemoteShareError> {
    let record = journal.load_record(release_id)?;
    if !matches!(
        record.state,
        RemoteReleaseState::Revoked | RemoteReleaseState::Expired
    ) {
        return Err(RemoteShareError::Unauthorized(
            "Only revoked or expired releases can have staged ciphertext cleaned up.".into(),
        ));
    }
    record
        .seal
        .map(|s| s.object_name)
        .ok_or_else(|| RemoteShareError::NotFound("Release has no staged ciphertext.".into()))
}

pub fn delete_local_staged_ciphertext(
    data_dir: &Path,
    library_root: &Path,
    release_id: &str,
) -> Result<DeleteResult, RemoteShareError> {
    let node = NodeIdentity::load_or_create(data_dir)?;
    let journal = RemoteReleaseJournal::open(library_root)?;
    let object_name = load_cleanable_object_name(&journal, release_id)?;
    let result = LocalRfshareAdapter::new(staged_root(library_root)).delete_sealed(&object_name)?;
    journal.append_audit(
        &node.node_id,
        "cleanup_release",
        release_id,
        "local_rfshare_bundle:cleaned",
    )?;
    Ok(result)
}

/// Every recipient in the signed bundle must still hold the grant it was sealed with.
#[cfg(feature = "remote-updates")]
fn check_current_grants(
    data_dir: &Path,
    record: &RemoteReleaseRecord,
    sealed: &SealedCiphertext,
) -> Result<(), RemoteShareError> {
    let registry = RecipientRegistry::load(data_dir)?;
    let wraps = &sealed.manifest().body.wraps;
    if record.revocation_epoch > registry.revocation_epoch
        || wraps.is_empty()
        || wraps.len() != record.recipients.len()
    {
        return Err(RemoteShareError::CorruptState(
            "Staged bundle differs from the release receipt.".into(),
        ));
    }
    for (entry, wrap) in record.recipients.iter().zip(wraps) {
        let device = registry.get_active_device(&entry.device_id)?;
        check_expiry(&entry.not_after_utc)?;
        if !entry.view
            || entry.device_id != wrap.device_id
            || entry.download != wrap.allow_download
            || entry.not_after_utc != wrap.not_after_utc
            || entry.device_key_fp != wrap.device_key_fp
            || entry.recipient_id != wrap.recipient_id
            || device.device_key_fp != entry.device_key_fp
            || device.recipient_id != entry.recipient_id
        {
            return Err(RemoteShareError::Unauthorized(
                "Recipient grant changed.".into(),
            ));
        }
    }
    Ok(())
}

/// Use an adapter built from the configured mailbox. A retry reads the original
/// signed bundle, never the Take or a newly generated encryption key.
#[cfg(feature = "remote-updates")]
pub async fn publish_to_mailbox(
    data_dir: &Path,
    library_root: &Path,
    release_id: &str,
    adapter: &HttpMailboxAdapter,
) -> Result<(RemoteReleaseRecord, PutSealedReceipt), RemoteShareError> {
    let node = NodeIdentity::load_or_create(data_dir)?;
    let journal = RemoteReleaseJournal::open(library_root)?;
    let record = journal.load_record(release_id)?;
    let config = PersistedTransportConfig::load(data_dir)?.validate_and_normalize()?;
    let expected_dest = destination_sha256(&config);
    if record.node_id != node.node_id
        || record.revoked_at_utc.is_some()
        || config.mode != RemoteShareTransportMode::HttpMailbox
        || record.adapter_id != adapter.adapter_id()
        || record.destination_sha256 != expected_dest
        || !matches!(
            record.state,
            RemoteReleaseState::StagedEncrypted
                | RemoteReleaseState::OutcomeUnknown
                | RemoteReleaseState::Uploading
        )
    {
        return Err(RemoteShareError::Unauthorized(
            "Release is not eligible for mailbox publication.".into(),
        ));
    }
    let summary = record
        .seal
        .as_ref()
        .ok_or_else(|| RemoteShareError::CorruptState("Missing release seal.".into()))?;
    let sealed = LocalRfshareAdapter::new(staged_root(library_root))
        .get_sealed(&summary.object_name, &node.node_id)?;
    let body = &sealed.manifest().body;
    if body.release_id != release_id
        || seal_summary(&sealed) != *summary
        || body.revocation_epoch != record.revocation_epoch
    {
        return Err(RemoteShareError::CorruptState(
            "Staged bundle differs from the release receipt.".into(),
        ));
    }
    check_current_grants(data_dir, &record, &sealed)?;
    let uploading = journal.update_record_atomic(release_id, |current| {
        if *current != record {
            return Err(RemoteShareError::Unauthorized(
                "Release changed before upload.".into(),
            ));
        }
        current.state = RemoteReleaseState::Uploading;
        Ok(())
    })?;
    let still_authorized = || {
        if journal.load_record(release_id)? != uploading {
            return Err(RemoteShareError::Unauthorized(
                "Release changed during upload.".into(),
            ));
        }
        check_current_grants(data_dir, &uploading, &sealed)
    };
    let mut result = adapter.put_sealed_if(&sealed, still_authorized).await;
    // Access can also be withdrawn while the manifest itself is in flight.
    let withdrawn = still_authorized().err();
    let was_withdrawn = withdrawn.is_some();
    if let Some(err) = withdrawn {
        // Best effort. A recipient may already have downloaded a committed copy.
        let _ = adapter.delete_sealed(sealed.object_name()).await;
        result = Err(err);
    }
    let (next_state, outcome) = if was_withdrawn {
        (
            RemoteReleaseState::OutcomeUnknown,
            "http_mailbox:access_withdrawn_during_upload",
        )
    } else if result.is_ok() {
        (
            RemoteReleaseState::ReceiptCommitted,
            "http_mailbox:committed",
        )
    } else {
        (
            RemoteReleaseState::OutcomeUnknown,
            "http_mailbox:outcome_unknown",
        )
    };
    let updated = match journal.update_record_atomic(release_id, |current| {
        if *current != uploading {
            return Err(RemoteShareError::Unauthorized(
                "Release changed during upload.".into(),
            ));
        }
        current.state = next_state;
        Ok(())
    }) {
        Ok(updated) => updated,
        Err(err) => {
            // Best-effort remote delete so ciphertext uploaded before revocation is not left behind.
            if !was_withdrawn {
                let _ = adapter.delete_sealed(sealed.object_name()).await;
            }
            let _ = journal.append_audit(
                &node.node_id,
                "publish_release",
                release_id,
                "http_mailbox:revoked_during_upload",
            );
            return Err(err);
        }
    };
    journal.append_audit(&node.node_id, "publish_release", release_id, outcome)?;
    result.map(|receipt| (updated, receipt))
}

#[cfg(feature = "remote-updates")]
pub async fn pull_and_open_mailbox_release(
    adapter: &HttpMailboxAdapter,
    object_name: &str,
    expected_node_id: &str,
    device_key: &RecipientDeviceKeypair,
    now: DateTime<Utc>,
) -> Result<OpenedRelease, RemoteShareError> {
    let sealed = adapter.get_sealed(object_name, expected_node_id).await?;
    open_sealed_release(&sealed, device_key, expected_node_id, now)
}

/// The stem and release ID come from the sender, so only plain ASCII letters, digits,
/// hyphens and underscores reach the filesystem.
fn received_clip_filename(stem: &str, release_id: &str) -> String {
    let stem: String = stem
        .chars()
        .take(64)
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() || c == '_' => c,
            _ => '-',
        })
        .collect();
    let stem = match stem.trim_matches('-') {
        "" => "clip",
        stem => stem,
    };
    let id: String = release_id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(12)
        .collect();
    format!("{stem}-{id}.mp4")
}

/// Save a verified clip in `<data_dir>/received_clips/` when its grant permits a copy.
/// An existing file is never replaced, and a failed write leaves no partial clip.
pub fn save_received_clip(
    data_dir: &Path,
    opened: &OpenedRelease,
) -> Result<PathBuf, RemoteShareError> {
    if !opened.allow_download {
        return Err(RemoteShareError::Unauthorized(
            "This release is view-only.".into(),
        ));
    }
    let io = |e: std::io::Error| RemoteShareError::Io(e.to_string());
    let dir = data_dir.join("received_clips");
    // Do not follow a link and tighten permissions on some unrelated folder.
    if std::fs::symlink_metadata(&dir).is_ok_and(|meta| !meta.is_dir()) {
        return Err(RemoteShareError::Io(
            "The received clips location is not a folder.".into(),
        ));
    }
    let filename = received_clip_filename(&opened.metadata.stem, &opened.metadata.release_id);
    let path = dir.join(&filename);
    let part_name = format!(".{filename}.{}.part", random_hex_id(8)?);
    let part = dir.join(&part_name);
    write_private_atomic(&dir, &part_name, &opened.media_bytes)?;

    // Publish atomically without replacing any existing file.
    if let Err(e) = std::fs::hard_link(&part, &path) {
        let _ = std::fs::remove_file(&part);
        return Err(match e.kind() {
            std::io::ErrorKind::AlreadyExists => RemoteShareError::AlreadyExists(
                "A received clip with this name is already saved. It was not changed.".into(),
            ),
            _ => io(e),
        });
    }
    let _ = std::fs::remove_file(&part);
    sync_dir(&dir)?;
    Ok(path)
}

#[cfg(feature = "remote-updates")]
pub async fn cleanup_revoked_mailbox_release(
    data_dir: &Path,
    library_root: &Path,
    release_id: &str,
    adapter: Option<&HttpMailboxAdapter>,
) -> Result<DeleteResult, RemoteShareError> {
    let node = NodeIdentity::load_or_create(data_dir)?;
    let journal = RemoteReleaseJournal::open(library_root)?;
    let object_name = load_cleanable_object_name(&journal, release_id)?;
    // Attempt both deletions even if one fails. Neither proves remote erasure.
    let local = LocalRfshareAdapter::new(staged_root(library_root)).delete_sealed(&object_name);
    let remote = match adapter {
        Some(adapter) => adapter.delete_sealed(&object_name).await,
        None => Ok(DeleteResult {
            deleted_guaranteed: false,
            summary: "Local staging cleared. The mailbox was not contacted and copies may remain."
                .into(),
        }),
    };
    local?;
    let outcome = if adapter.is_some() && remote.is_ok() {
        "http_mailbox:cleanup_requested"
    } else if adapter.is_some() {
        "http_mailbox:remote_cleanup_failed"
    } else {
        "http_mailbox:local_only_cleaned"
    };
    journal.append_audit(&node.node_id, "cleanup_release", release_id, outcome)?;
    remote
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote_share::{identity::RecipientDeviceKeypair, seal::open_sealed_release};
    use tempfile::TempDir;

    const MEDIA: &[u8] = b"private clip bytes";

    struct Fixture {
        data: TempDir,
        library: PathBuf,
        key: RecipientDeviceKeypair,
        req: PrepareRemoteReleaseRequest,
        store: PendingRemoteShareStore,
    }

    impl Fixture {
        fn new() -> Self {
            let data = TempDir::new().unwrap();
            let library = data.path().join("library");
            let key = RecipientDeviceKeypair::generate().unwrap();
            let mut registry = RecipientRegistry::default();
            let device = registry
                .enroll_device("person".into(), "phone".into(), key.public_key_b64(), true)
                .unwrap();
            registry.save(data.path()).unwrap();
            let req = PrepareRemoteReleaseRequest {
                clip: ShareClipSummary {
                    take_id: "take-1".into(),
                    object_sha256: "a".repeat(64),
                    trim_revision: 7,
                    trim_start_ms: 1000,
                    trim_end_ms: 4000,
                    exported_duration_ms: 3000,
                    exported_bytes: MEDIA.len() as u64,
                    exported_sha256: format!("{:x}", Sha256::digest(MEDIA)),
                    stem: "reviewed-clip".into(),
                    pack_attachment: Some(PackAttachmentPayload {
                        pack_id: "notes".into(),
                        pack_revision: 3,
                        snapshot_sha256: "b".repeat(64),
                        summary_json: r#"{"note":"private note"}"#.into(),
                    }),
                },
                approver: ReleaseApprover {
                    actor_id: "owner".into(),
                    device_id: "desk".into(),
                },
                consent_basis: ConsentBasis::SelfSubject,
                subject_ids: vec!["subject".into()],
                pack_consent_confirmed: true,
                recipients: vec![RecipientGrantRequest {
                    device_id: device.device_id,
                    allow_download: None,
                    not_after_utc: (Utc::now() + chrono::Duration::hours(1)).to_rfc3339(),
                }],
            };
            Self {
                data,
                library,
                key,
                req,
                store: PendingRemoteShareStore::default(),
            }
        }

        fn prepare(&mut self) -> RemoteReleasePreview {
            self.store
                .prepare(self.data.path(), self.req.clone())
                .unwrap()
        }

        fn confirm(
            &mut self,
            preview: &RemoteReleasePreview,
            bytes: &[u8],
        ) -> Result<(RemoteReleaseRecord, SealedCiphertext), RemoteShareError> {
            confirm_and_stage_release(
                &mut self.store,
                self.data.path(),
                &self.library,
                &preview.intent_id,
                &preview.consent_snapshot_sha256,
                bytes,
            )
        }

        fn revoke_device(&self) {
            let mut registry = RecipientRegistry::load(self.data.path()).unwrap();
            registry
                .revoke_device(&self.req.recipients[0].device_id)
                .unwrap();
            registry.save(self.data.path()).unwrap();
        }
    }

    #[test]
    fn local_confirmation_commits_only_the_encrypted_bundle() {
        let mut f = Fixture::new();
        let preview = f.prepare();
        assert_eq!(preview.adapter_id, "local_rfshare_bundle");
        assert!(preview.recipients[0].download);
        assert!(!f.library.exists());
        let (record, sealed) = f.confirm(&preview, MEDIA).unwrap();
        assert!(f.confirm(&preview, MEDIA).is_err());
        assert_eq!(record.state, RemoteReleaseState::ReceiptCommitted);
        let journal = RemoteReleaseJournal::open(&f.library).unwrap();
        assert_eq!(journal.load_record(&preview.release_id).unwrap(), record);
        assert_eq!(journal.verify_audit_chain().unwrap(), 2);
        let audit = journal.read_audit_log().unwrap();
        assert_eq!(audit[0].action, "stage_release");
        assert_eq!(audit[1].action, "publish_release");
        let local = LocalRfshareAdapter::new(staged_root(&f.library));
        let staged = local
            .get_sealed(sealed.object_name(), &record.node_id)
            .unwrap();
        assert_eq!(sealed.ciphertext_bytes(), staged.ciphertext_bytes());
        assert!(!staged
            .ciphertext_bytes()
            .windows(MEDIA.len())
            .any(|w| w == MEDIA));
        let opened = open_sealed_release(&staged, &f.key, &record.node_id, Utc::now()).unwrap();
        assert_eq!(opened.media_bytes, MEDIA);
        assert_eq!(opened.metadata.pack_attachment, f.req.clip.pack_attachment);
        assert!(opened.allow_download);
        // Active/committed release cannot have staged ciphertext deleted before revocation.
        assert!(matches!(
            delete_local_staged_ciphertext(f.data.path(), &f.library, &record.release_id),
            Err(RemoteShareError::Unauthorized(_))
        ));
        journal
            .revoke_release(
                &record.release_id,
                &record.node_id,
                record.revocation_epoch + 1,
                "stop",
            )
            .unwrap();
        assert!(
            delete_local_staged_ciphertext(f.data.path(), &f.library, &record.release_id)
                .unwrap()
                .deleted_guaranteed
        );
        assert!(local
            .get_sealed(sealed.object_name(), &record.node_id)
            .is_err());
        assert_eq!(
            journal.read_audit_log().unwrap().last().unwrap().action,
            "cleanup_release"
        );
    }

    #[test]
    fn tampered_consent_burns_intent_without_creating_library() {
        let mut f = Fixture::new();
        let preview = f.prepare();
        let mut tampered = preview.clone();
        tampered.consent_snapshot_sha256 = "0".repeat(64);
        assert!(f.confirm(&tampered, MEDIA).is_err());
        assert!(f.confirm(&preview, MEDIA).is_err());
        assert!(!f.library.exists());
    }

    #[test]
    fn media_drift_in_length_or_digest_is_rejected_before_journaling() {
        let mut f = Fixture::new();
        let mut changed = MEDIA.to_vec();
        changed[0] ^= 1;
        for bytes in [changed.as_slice(), &MEDIA[1..]] {
            let preview = f.prepare();
            assert!(f.confirm(&preview, bytes).is_err());
        }
        assert!(!f.library.exists());
    }

    #[test]
    fn revocation_between_steps_blocks_staging() {
        let mut f = Fixture::new();
        let preview = f.prepare();
        f.revoke_device();
        assert!(matches!(
            f.confirm(&preview, MEDIA),
            Err(RemoteShareError::Unauthorized(_))
        ));
        assert!(!f.library.exists());
    }

    #[test]
    fn changed_device_key_without_epoch_bump_requires_another_review() {
        let mut f = Fixture::new();
        let mut registry = RecipientRegistry::load(f.data.path()).unwrap();
        let other = RecipientDeviceKeypair::generate().unwrap();
        let device = registry
            .enroll_device(
                "second".into(),
                "tablet".into(),
                other.public_key_b64(),
                false,
            )
            .unwrap();
        registry.save(f.data.path()).unwrap();
        f.req.recipients.push(RecipientGrantRequest {
            device_id: device.device_id,
            allow_download: None,
            not_after_utc: (Utc::now() + chrono::Duration::hours(1)).to_rfc3339(),
        });
        let preview = f.prepare();
        assert!(preview.recipients[0].device_id < preview.recipients[1].device_id);
        let replacement = RecipientDeviceKeypair::generate().unwrap();
        registry.devices[1].device_key_fp = replacement.device_key_fp();
        registry.devices[1].x25519_public_key_b64 = replacement.public_key_b64();
        registry.save(f.data.path()).unwrap();
        assert!(matches!(
            f.confirm(&preview, MEDIA),
            Err(RemoteShareError::Unauthorized(_))
        ));
        assert!(!f.library.exists());
    }

    #[test]
    fn invalid_grants_and_unconfirmed_pack_never_create_intents() {
        let mut f = Fixture::new();
        let mut req = f.req.clone();
        req.pack_consent_confirmed = false;
        assert!(matches!(
            f.store.prepare(f.data.path(), req),
            Err(RemoteShareError::Unauthorized(_))
        ));
        let grant = f.req.recipients[0].clone();
        let mut expired = grant.clone();
        expired.not_after_utc = Utc::now().to_rfc3339();
        let mut invalid = grant.clone();
        invalid.not_after_utc = "tomorrow".into();
        let mut unknown = grant.clone();
        unknown.device_id = "unknown".into();
        for recipients in [
            vec![],
            vec![grant.clone(), grant],
            vec![expired],
            vec![invalid],
            vec![unknown],
        ] {
            let mut req = f.req.clone();
            req.recipients = recipients;
            assert!(f.store.prepare(f.data.path(), req).is_err());
        }
        assert!(f.store.entries.is_empty());
        assert!(!f.library.exists());
    }

    #[test]
    fn expired_intents_cannot_confirm_and_free_capacity() {
        let mut f = Fixture::new();
        let first = f.prepare();
        for _ in 1..MAX_PENDING {
            f.prepare();
        }
        assert!(f.store.prepare(f.data.path(), f.req.clone()).is_err());
        f.store.entries.get_mut(&first.intent_id).unwrap().deadline = Instant::now();
        let next = f.prepare();
        assert_eq!(f.store.entries.len(), MAX_PENDING);
        assert!(f.confirm(&first, MEDIA).is_err());
        f.store.entries.get_mut(&next.intent_id).unwrap().deadline = Instant::now();
        assert!(f.confirm(&next, MEDIA).is_err());
        assert!(!f.library.exists());
    }

    #[cfg(feature = "remote-updates")]
    mod mailbox {
        use super::*;
        use crate::remote_share::{adapter::RelayConfig, governor::BackgroundGovernor};
        use crate::updater::interlock::InterlockSnapshot;
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        use tokio::net::TcpListener;
        use tokio::sync::watch;

        // A one-object mailbox. Every request must use the original object name,
        // including the conditional retry and its exact payload readback.
        async fn serve(listener: TcpListener, name: String, mut interrupt: bool) {
            let mut files = HashMap::<String, Vec<u8>>::new();
            let expect_retry = interrupt;
            let mut retried = false;
            let mut awaiting_readback = false;
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    assert_ne!(reader.read_line(&mut headers).await.unwrap(), 0);
                }
                let mut parts = headers.split_whitespace();
                let method = parts.next().unwrap();
                let path = parts
                    .next()
                    .unwrap()
                    .strip_prefix(&format!("/v1/objects/{name}"))
                    .unwrap();
                let length = headers
                    .lines()
                    .find_map(|s| {
                        let (key, value) = s.split_once(':')?;
                        key.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                let mut body = vec![0; length];
                reader.read_exact(&mut body).await.unwrap();
                let (status, response): (&str, &[u8]) = match (method, path) {
                    ("PUT", "/manifest.json") if interrupt => {
                        assert!(files.contains_key("/payload.bin"));
                        interrupt = false;
                        ("503 Service Unavailable", &[])
                    }
                    ("PUT", "/payload.bin") if files.contains_key(path) => {
                        assert_eq!(files[path], body);
                        assert!(headers.to_ascii_lowercase().contains("if-none-match: *"));
                        retried = true;
                        awaiting_readback = true;
                        ("412 Precondition Failed", &[])
                    }
                    ("PUT", "/payload.bin" | "/manifest.json") => {
                        if path == "/manifest.json" {
                            assert_eq!(retried, expect_retry);
                            assert!(
                                !awaiting_readback,
                                "retry must read the payload before committing"
                            );
                        }
                        assert!(files.insert(path.into(), body).is_none());
                        ("201 Created", &[])
                    }
                    ("GET", _) => {
                        if path == "/payload.bin" {
                            awaiting_readback = false;
                        }
                        ("200 OK", &files[path])
                    }
                    ("DELETE", "") => ("204 No Content", &[]),
                    _ => panic!("Unexpected mailbox request: {method} {path}"),
                };
                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    response.len()
                );
                stream.write_all(header.as_bytes()).await.unwrap();
                stream.write_all(response).await.unwrap();
                if method == "DELETE" {
                    break;
                }
            }
        }

        async fn round_trip(interrupt: bool) {
            let mut f = Fixture::new();
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let config = PersistedTransportConfig {
                mode: RemoteShareTransportMode::HttpMailbox,
                relay: RelayConfig {
                    mailbox_url: Some(format!("http://{}", listener.local_addr().unwrap())),
                    ..Default::default()
                },
            };
            config.save(f.data.path()).unwrap();
            let (_practice, rx) = watch::channel(InterlockSnapshot::default());
            let adapter =
                HttpMailboxAdapter::new(&config.relay, None, BackgroundGovernor::new(), rx)
                    .unwrap();
            f.req.recipients[0].allow_download = Some(false);
            let preview = f.prepare();
            let (staged, sealed) = f.confirm(&preview, MEDIA).unwrap();
            assert_eq!(staged.state, RemoteReleaseState::StagedEncrypted);
            let journal = RemoteReleaseJournal::open(&f.library).unwrap();
            let id = &preview.release_id;
            let server = tokio::spawn(serve(listener, sealed.object_name().into(), interrupt));
            if interrupt {
                let err = publish_to_mailbox(f.data.path(), &f.library, id, &adapter)
                    .await
                    .unwrap_err();
                assert!(err.to_string().contains("503"));
                let unknown = journal.load_record(id).unwrap();
                assert_eq!(unknown.state, RemoteReleaseState::OutcomeUnknown);
                assert_eq!(unknown.seal, staged.seal);
                assert_eq!(
                    journal.read_audit_log().unwrap()[1].outcome,
                    "http_mailbox:outcome_unknown"
                );
            }
            let (record, receipt) = publish_to_mailbox(f.data.path(), &f.library, id, &adapter)
                .await
                .unwrap();
            assert_eq!(record.state, RemoteReleaseState::ReceiptCommitted);
            assert_eq!(record.release_id, *id);
            assert_eq!(record.seal, staged.seal);
            assert_eq!(journal.load_record(id).unwrap(), record);
            assert_eq!(receipt.object_name, sealed.object_name());
            assert_eq!(
                journal.verify_audit_chain().unwrap(),
                if interrupt { 3 } else { 2 }
            );
            assert_eq!(
                journal.read_audit_log().unwrap().last().unwrap().outcome,
                "http_mailbox:committed"
            );
            let opened = pull_and_open_mailbox_release(
                &adapter,
                &receipt.object_name,
                &record.node_id,
                &f.key,
                Utc::now(),
            )
            .await
            .unwrap();
            assert_eq!(opened.media_bytes, MEDIA);
            assert!(!opened.allow_download);
            let clip = f.req.clip;
            assert_eq!(
                opened.metadata,
                EncryptedClipMetadata {
                    release_id: id.clone(),
                    take_id: clip.take_id,
                    trim_revision: clip.trim_revision,
                    trim_start_ms: clip.trim_start_ms,
                    trim_end_ms: clip.trim_end_ms,
                    exported_duration_ms: clip.exported_duration_ms,
                    exported_sha256: clip.exported_sha256,
                    exported_bytes: clip.exported_bytes,
                    stem: clip.stem,
                    pack_attachment: clip.pack_attachment,
                }
            );
            // Active/committed release cannot be cleaned up before revocation.
            assert!(matches!(
                cleanup_revoked_mailbox_release(f.data.path(), &f.library, id, Some(&adapter))
                    .await,
                Err(RemoteShareError::Unauthorized(_))
            ));
            journal
                .revoke_release(id, &record.node_id, record.revocation_epoch + 1, "")
                .unwrap();
            assert!(publish_to_mailbox(f.data.path(), &f.library, id, &adapter)
                .await
                .is_err());
            let deleted =
                cleanup_revoked_mailbox_release(f.data.path(), &f.library, id, Some(&adapter))
                    .await
                    .unwrap();
            assert!(!deleted.deleted_guaranteed);
            assert!(!staged_root(&f.library).join(sealed.object_name()).exists());
            assert_eq!(
                journal.read_audit_log().unwrap().last().unwrap().outcome,
                "http_mailbox:cleanup_requested"
            );
            server.await.unwrap();
        }

        #[test]
        fn mailbox_preflight_counts_framing_bounds_metadata_and_rejects_destination_drift() {
            let mut f = Fixture::new();
            let mut config = PersistedTransportConfig {
                mode: RemoteShareTransportMode::HttpMailbox,
                relay: RelayConfig {
                    mailbox_url: Some("https://mailbox.example.com/one".into()),
                    ..Default::default()
                },
            };
            config.save(f.data.path()).unwrap();
            let mut oversized = f.req.clone();
            oversized.clip.exported_bytes = MAX_MAILBOX_CIPHERTEXT_BYTES as u64;
            assert!(f.store.prepare(f.data.path(), oversized).is_err());
            let mut huge_stem = f.req.clone();
            huge_stem.clip.stem = "x".repeat(MAX_STEM_BYTES + 1);
            assert!(f.store.prepare(f.data.path(), huge_stem).is_err());
            let mut huge_pack = f.req.clone();
            huge_pack
                .clip
                .pack_attachment
                .as_mut()
                .unwrap()
                .summary_json = "x".repeat(MAX_PACK_SUMMARY_BYTES + 1);
            assert!(f.store.prepare(f.data.path(), huge_pack).is_err());
            let preview = f.prepare();
            config.relay.mailbox_url = Some("https://mailbox.example.com/two".into());
            config.save(f.data.path()).unwrap();
            assert!(f.confirm(&preview, MEDIA).is_err());
            assert!(!f.library.exists());
        }

        #[tokio::test]
        async fn publish_rejects_mailbox_url_changed_after_staging() {
            let mut f = Fixture::new();
            let mut config = PersistedTransportConfig {
                mode: RemoteShareTransportMode::HttpMailbox,
                relay: RelayConfig {
                    mailbox_url: Some("https://mailbox.example.com/one".into()),
                    ..Default::default()
                },
            };
            config.save(f.data.path()).unwrap();
            let preview = f.prepare();
            let (staged, _) = f.confirm(&preview, MEDIA).unwrap();
            assert!(staged.destination_sha256.is_some());
            config.relay.mailbox_url = Some("https://mailbox.example.com/two".into());
            config.save(f.data.path()).unwrap();
            let (_practice, rx) = watch::channel(InterlockSnapshot::default());
            let adapter =
                HttpMailboxAdapter::new(&config.relay, None, BackgroundGovernor::new(), rx)
                    .unwrap();
            assert!(matches!(
                publish_to_mailbox(f.data.path(), &f.library, &staged.release_id, &adapter).await,
                Err(RemoteShareError::Unauthorized(_))
            ));
        }

        /// Revoke the only recipient when the mailbox receives `trigger`, then report
        /// every request the mailbox saw.
        async fn revoke_device_at(trigger: &'static str) -> Vec<String> {
            let mut f = Fixture::new();
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let config = PersistedTransportConfig {
                mode: RemoteShareTransportMode::HttpMailbox,
                relay: RelayConfig {
                    mailbox_url: Some(format!("http://{}", listener.local_addr().unwrap())),
                    ..Default::default()
                },
            };
            config.save(f.data.path()).unwrap();
            let (_practice, rx) = watch::channel(InterlockSnapshot::default());
            let adapter =
                HttpMailboxAdapter::new(&config.relay, None, BackgroundGovernor::new(), rx)
                    .unwrap();
            let preview = f.prepare();
            let (staged, _) = f.confirm(&preview, MEDIA).unwrap();
            let data = f.data.path().to_owned();
            let server = tokio::spawn(async move {
                let mut seen = Vec::new();
                let mut stored = HashMap::<String, Vec<u8>>::new();
                loop {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let mut reader = BufReader::new(&mut stream);
                    let (mut request, mut length) = (String::new(), 0);
                    reader.read_line(&mut request).await.unwrap();
                    loop {
                        let mut line = String::new();
                        reader.read_line(&mut line).await.unwrap();
                        if line == "\r\n" {
                            break;
                        }
                        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            length = v.trim().parse().unwrap();
                        }
                    }
                    let mut body = vec![0; length];
                    reader.read_exact(&mut body).await.unwrap();
                    let mut words = request.split_whitespace();
                    let method = words.next().unwrap();
                    let file = words.next().unwrap().rsplit('/').next().unwrap();
                    let label = match method {
                        "DELETE" => method.to_owned(),
                        _ => format!("{method} {file}"),
                    };
                    if label == trigger {
                        let mut registry = RecipientRegistry::load(&data).unwrap();
                        let id = registry.devices[0].device_id.clone();
                        registry.revoke_device(&id).unwrap();
                        registry.save(&data).unwrap();
                    }
                    let response = if method == "GET" {
                        stored[file].clone()
                    } else {
                        stored.insert(file.to_owned(), body);
                        Vec::new()
                    };
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        response.len()
                    );
                    stream.write_all(header.as_bytes()).await.unwrap();
                    stream.write_all(&response).await.unwrap();
                    seen.push(label);
                    if method == "DELETE" {
                        return seen;
                    }
                }
            });
            let publish =
                || publish_to_mailbox(f.data.path(), &f.library, &staged.release_id, &adapter);
            assert!(matches!(
                publish().await,
                Err(RemoteShareError::Unauthorized(_))
            ));
            let journal = RemoteReleaseJournal::open(&f.library).unwrap();
            assert_eq!(
                journal.load_record(&staged.release_id).unwrap().state,
                RemoteReleaseState::OutcomeUnknown
            );
            assert_eq!(
                journal.read_audit_log().unwrap().last().unwrap().outcome,
                "http_mailbox:access_withdrawn_during_upload"
            );
            let seen = tokio::time::timeout(Duration::from_secs(5), server)
                .await
                .expect("the uploaded copy was not deleted")
                .unwrap();
            // A retry is refused before it contacts the mailbox, which has stopped.
            assert!(matches!(
                publish().await,
                Err(RemoteShareError::Unauthorized(_))
            ));
            seen
        }

        #[tokio::test]
        async fn revoking_a_device_during_the_payload_upload_never_sends_its_keys() {
            assert_eq!(
                revoke_device_at("GET payload.bin").await,
                ["PUT payload.bin", "GET payload.bin", "DELETE"]
            );
        }

        #[tokio::test]
        async fn revoking_a_device_during_the_manifest_upload_deletes_the_copy() {
            assert_eq!(
                revoke_device_at("PUT manifest.json").await.last().unwrap(),
                "DELETE"
            );
        }

        #[tokio::test]
        async fn enrolled_device_opens_mailbox_clip_and_metadata() {
            round_trip(false).await;
        }

        #[tokio::test]
        async fn interrupted_manifest_upload_reuses_original_staged_payload() {
            round_trip(true).await;
        }
    }
}
