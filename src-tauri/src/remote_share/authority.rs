//! Node-side disclosure policy. A transport peer key alone is not an enrollment.
//! Enrollments record X25519 keys, not signing keys: authenticate the peer's fresh
//! Ed25519 signature with a proof of possession of that exact X25519 key.

use super::adapter::{LocalRfshareAdapter, TransferAdapter};
use super::identity::{
    parse_x25519_public_key, verify_node_signature, EnrolledRecipientDevice, NodeIdentity,
    RecipientDeviceKeypair, RecipientRegistry,
};
use super::journal::{
    ReleaseRecipientEntry, ReleaseSealSummary, RemoteReleaseJournal, RemoteReleaseRecord,
    RemoteReleaseState, REMOTE_RELEASE_SCHEMA_VERSION,
};
use super::seal::{SealedCiphertext, SignedSealedManifest, SEAL_FORMAT_VERSION, SEAL_SUITE_ID};
use super::RemoteShareError;
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use iroh::{EndpointId, SecretKey, Signature};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

pub(super) fn denied() -> RemoteShareError {
    RemoteShareError::Unauthorized("Access denied".into())
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    View,
    Download,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PullRequest {
    pub release_id: String,
    /// The sender's enrollment ID, or the recipient's own `device_key_fp`.
    pub device_id: String,
    pub revocation_epoch: u64,
    pub action: Action,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Challenge {
    ephemeral: String,
    verifying_key: String,
    signature: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Proof {
    pub request: PullRequest,
    signature: Vec<u8>,
    tag: [u8; 32],
}

// Both signatures cover the TLS exporter. Neither endpoint can forward a
// challenge/response onto another connection, even with the same peer keys.
fn challenge_bytes(binding: &[u8; 32], ephemeral: &str) -> Vec<u8> {
    [
        b"rfshare.challenge.v1\0".as_slice(),
        binding,
        ephemeral.as_bytes(),
    ]
    .concat()
}

fn transcript(
    binding: &[u8; 32],
    challenge: &Challenge,
    request: &PullRequest,
) -> Result<Vec<u8>, RemoteShareError> {
    let mut bytes = b"rfshare.pull.v1\0".to_vec();
    bytes.extend_from_slice(binding);
    serde_json::to_writer(&mut bytes, &(challenge, request)).map_err(|_| denied())?;
    Ok(bytes)
}

fn device_mac(
    shared: &[u8; 32],
    message: &[u8],
    signature: &[u8],
) -> Result<Hmac<Sha256>, RemoteShareError> {
    let mut key = zeroize::Zeroizing::new([0; 32]);
    hkdf::Hkdf::<Sha256>::new(None, shared)
        .expand(b"rfshare.device-proof.v1", &mut *key)
        .map_err(|_| denied())?;
    let mut mac = Hmac::<Sha256>::new_from_slice(&*key).map_err(|_| denied())?;
    mac.update(message);
    mac.update(signature);
    Ok(mac)
}

impl Challenge {
    pub(super) fn answer(
        &self,
        binding: &[u8; 32],
        expected_node_id: &str,
        peer: &SecretKey,
        device: &RecipientDeviceKeypair,
        request: PullRequest,
    ) -> Result<Proof, RemoteShareError> {
        verify_node_signature(
            &self.verifying_key,
            expected_node_id,
            &challenge_bytes(binding, &self.ephemeral),
            &self.signature,
        )
        .map_err(|_| denied())?;
        let message = transcript(binding, self, &request)?;
        let signature = peer.sign(&message).to_bytes().to_vec();
        let shared = device.diffie_hellman(&parse_x25519_public_key(&self.ephemeral)?.0)?;
        let tag = device_mac(&shared, &message, &signature)?
            .finalize()
            .into_bytes()
            .into();
        Ok(Proof {
            request,
            signature,
            tag,
        })
    }
}

pub(super) struct Pending {
    pub challenge: Challenge,
    binding: [u8; 32],
    peer: EndpointId,
    ephemeral: RecipientDeviceKeypair,
    issued: Instant,
}

// IPC opens fresh registry/journal instances. Notify across those instances;
// subscribe BEFORE reading either file so revocation cannot race admission.
#[derive(Clone)]
pub(super) enum Invalidation {
    Release(String),
    Registry(std::sync::Arc<[String]>),
}
static CHANGES: LazyLock<broadcast::Sender<Invalidation>> =
    LazyLock::new(|| broadcast::channel(32).0);

pub(super) fn invalidate(change: Invalidation) {
    let _ = CHANGES.send(change);
}

pub(super) struct Grant {
    changes: broadcast::Receiver<Invalidation>,
    request: PullRequest,
    expires: DateTime<Utc>,
    deadline: Instant,
}

impl Grant {
    pub(super) async fn cancelled(&mut self) {
        loop {
            let Some(remaining) = self.deadline.checked_duration_since(Instant::now()) else {
                return;
            };
            if Utc::now() >= self.expires {
                return;
            }
            tokio::select! {
                // Recheck wall time too, for clock corrections and suspend/resume.
                _ = tokio::time::sleep(remaining.min(Duration::from_secs(1))) => (),
                event = self.changes.recv() => match event {
                    Ok(Invalidation::Release(id)) if id != self.request.release_id => (),
                    Ok(Invalidation::Registry(revoked)) if !revoked.contains(&self.request.device_id) => (),
                    _ => return, // includes receiver lag: never miss a cancellation
                }
            }
        }
    }
}

struct AuthenticatedPull {
    changes: broadcast::Receiver<Invalidation>,
    request: PullRequest,
    registry_revocation_epoch: u64,
    device: EnrolledRecipientDevice,
    device_key_fp: String,
    issued: Instant,
}

struct AuthorizedRecord {
    journal: RemoteReleaseJournal,
    record: RemoteReleaseRecord,
    summary: ReleaseSealSummary,
    entry: ReleaseRecipientEntry,
    expires: DateTime<Utc>,
}

#[derive(Clone)]
pub struct ReleaseAuthority {
    node: NodeIdentity,
    data_dir: PathBuf,
    library_root: PathBuf,
    anchored_utc: DateTime<Utc>,
    started: Instant,
}

impl ReleaseAuthority {
    /// Anchor once to trusted node time, never a timestamp from the requester.
    pub fn new(
        node: NodeIdentity,
        data_dir: PathBuf,
        library_root: PathBuf,
        anchored_utc: DateTime<Utc>,
    ) -> Self {
        Self {
            node,
            data_dir,
            library_root,
            anchored_utc,
            started: Instant::now(),
        }
    }

    pub(super) fn challenge(
        &self,
        binding: [u8; 32],
        peer: EndpointId,
    ) -> Result<Pending, RemoteShareError> {
        let ephemeral = RecipientDeviceKeypair::generate()?;
        let public = ephemeral.public_key_b64();
        let challenge = Challenge {
            signature: self.node.sign_bytes(&challenge_bytes(&binding, &public)),
            verifying_key: self.node.verifying_key_b64.clone(),
            ephemeral: public,
        };
        Ok(Pending {
            challenge,
            binding,
            peer,
            ephemeral,
            issued: Instant::now(),
        })
    }

    fn authenticate_peer(
        &self,
        pending: Pending,
        proof: Proof,
    ) -> Result<AuthenticatedPull, RemoteShareError> {
        let changes = CHANGES.subscribe();
        if pending.issued.elapsed() >= Duration::from_secs(10) {
            return Err(denied());
        }
        let mut request = proof.request;
        let message = transcript(&pending.binding, &pending.challenge, &request)?;
        let signature = Signature::from_bytes(
            proof
                .signature
                .as_slice()
                .try_into()
                .map_err(|_| denied())?,
        );
        pending
            .peer
            .verify(&message, &signature)
            .map_err(|_| denied())?;
        let registry = RecipientRegistry::load(&self.data_dir)?;
        let device = registry
            .find_active_device_for_pull(&request.device_id)
            .ok_or_else(denied)?
            .clone();
        let (key, fp) = parse_x25519_public_key(&device.x25519_public_key_b64)?;
        if fp != device.device_key_fp {
            return Err(denied());
        }
        let shared = pending.ephemeral.diffie_hellman(&key)?;
        device_mac(&shared, &message, &proof.signature)?
            .verify_slice(&proof.tag)
            .map_err(|_| denied())?;
        // The proof covered the name as sent. From here on use the enrollment ID, so
        // that key wrap selection and live device revocation match either spelling.
        request.device_id = device.device_id.clone();
        Ok(AuthenticatedPull {
            changes,
            request,
            registry_revocation_epoch: registry.revocation_epoch,
            device,
            device_key_fp: fp,
            issued: pending.issued,
        })
    }

    fn check_grant_deadline(
        &self,
        issued: Instant,
        expires: DateTime<Utc>,
    ) -> Result<Instant, RemoteShareError> {
        let now = self
            .anchored_utc
            .checked_add_signed(
                chrono::Duration::from_std(self.started.elapsed()).map_err(|_| denied())?,
            )
            .ok_or_else(denied)?
            .max(Utc::now());
        if now >= expires || issued.elapsed() >= Duration::from_secs(10) {
            return Err(denied());
        }
        Instant::now()
            .checked_add((expires - now).to_std().map_err(|_| denied())?)
            .ok_or_else(denied)
    }

    fn authorize_record(
        &self,
        auth: &AuthenticatedPull,
        payload_limit: Option<usize>,
    ) -> Result<AuthorizedRecord, RemoteShareError> {
        RemoteReleaseJournal::validate_release_id(&auth.request.release_id)
            .map_err(|_| denied())?;
        let journal = RemoteReleaseJournal::open(&self.library_root)?;
        let record = journal.load_record(&auth.request.release_id)?;
        let summary = record.seal.clone().ok_or_else(denied)?;
        // The registry is a global high-water mark. Revoking another release
        // must not invalidate this release's signed, per-release epoch.
        if !matches!(
            record.state,
            RemoteReleaseState::Published | RemoteReleaseState::ReceiptCommitted
        ) || record.schema_version != REMOTE_RELEASE_SCHEMA_VERSION
            || record.revoked_at_utc.is_some()
            || record.node_id != self.node.node_id
            || !matches!(record.adapter_id.as_str(), "iroh_direct" | "iroh")
            || auth.request.revocation_epoch != record.revocation_epoch
            || record.revocation_epoch == 0
            || record.revocation_epoch > auth.registry_revocation_epoch
            || record.consent.reviewed_exported_sha256 != record.exported_sha256
            || record
                .pack_attachment
                .as_ref()
                .is_some_and(|p| !p.consent_confirmed)
            || summary.suite != SEAL_SUITE_ID
            || summary.ciphertext_bytes == 0
            || payload_limit.is_some_and(|limit| summary.ciphertext_bytes > limit as u64)
        {
            return Err(denied());
        }

        let mut entries = record
            .recipients
            .iter()
            .filter(|e| e.device_id == auth.device.device_id);
        let entry = entries.next().cloned().ok_or_else(denied)?;
        if entries.next().is_some()
            || entry.device_key_fp != auth.device_key_fp
            || entry.recipient_id != auth.device.recipient_id
            || !match auth.request.action {
                Action::View => entry.view,
                Action::Download => entry.download,
            }
        {
            return Err(denied());
        }

        let expires = DateTime::parse_from_rfc3339(&entry.not_after_utc)
            .map_err(|_| denied())?
            .to_utc();
        self.check_grant_deadline(auth.issued, expires)?;
        Ok(AuthorizedRecord {
            journal,
            record,
            summary,
            entry,
            expires,
        })
    }

    fn finalize_authorization(
        &self,
        auth: AuthenticatedPull,
        authorized: AuthorizedRecord,
        sealed: &SealedCiphertext,
        payload_limit: Option<usize>,
    ) -> Result<(Grant, SignedSealedManifest), RemoteShareError> {
        let body = &sealed.manifest().body;
        if payload_limit.is_some_and(|limit| sealed.ciphertext_bytes().len() > limit)
            || body.node_id != self.node.node_id
            || body.release_id != authorized.record.release_id
            || body.revocation_epoch != authorized.record.revocation_epoch
            || authorized.summary.object_name != body.object_name
            || authorized.summary.suite != body.suite
            || body.suite != SEAL_SUITE_ID
            || body.format_version != SEAL_FORMAT_VERSION
            || authorized.summary.ciphertext_bytes != body.ciphertext_bytes
            || authorized.summary.ciphertext_sha256 != body.ciphertext_sha256
            || sealed.ciphertext_bytes().len() as u64 != body.ciphertext_bytes
        {
            return Err(denied());
        }

        let mut wraps = body
            .wraps
            .iter()
            .filter(|w| w.device_id == auth.device.device_id);
        let wrap = wraps.next().ok_or_else(denied)?;
        if wraps.next().is_some()
            || wrap.device_key_fp != auth.device_key_fp
            || wrap.recipient_id != auth.device.recipient_id
            || !authorized.summary.wrap_ids.contains(&wrap.wrap_id)
            || authorized.entry.not_after_utc != wrap.not_after_utc
            || authorized.entry.download != wrap.allow_download
        {
            return Err(denied());
        }

        let deadline = self.check_grant_deadline(auth.issued, authorized.expires)?;
        let manifest = sealed.recipient_manifest(&self.node, &auth.request.device_id)?;
        let action = match auth.request.action {
            Action::View => "authorize_view",
            Action::Download => "authorize_download",
        };
        authorized.journal.append_audit(
            &self.node.node_id,
            action,
            &authorized.record.release_id,
            &auth.device.device_id,
        )?;
        Ok((
            Grant {
                changes: auth.changes,
                request: auth.request,
                expires: authorized.expires,
                deadline,
            },
            manifest,
        ))
    }

    /// Consumes a single connection-local challenge. Called on a blocking worker.
    pub(super) fn authorize(
        &self,
        pending: Pending,
        proof: Proof,
        sealed: &SealedCiphertext,
    ) -> Result<(Grant, SignedSealedManifest), RemoteShareError> {
        let auth = self.authenticate_peer(pending, proof)?;
        if auth.request.release_id != sealed.manifest().body.release_id {
            return Err(denied());
        }
        let authorized = self.authorize_record(&auth, None)?;
        self.finalize_authorization(auth, authorized, sealed, None)
    }

    /// Consumes a single connection-local challenge and loads the verified staged
    /// ciphertext from `<library_root>/remote_releases/staged/` only after
    /// authenticating the peer and verifying the journal record.
    pub(super) fn authorize_staged(
        &self,
        pending: Pending,
        proof: Proof,
        payload_limit: usize,
    ) -> Result<(Grant, SignedSealedManifest, Arc<SealedCiphertext>), RemoteShareError> {
        let auth = self.authenticate_peer(pending, proof)?;
        let authorized = self.authorize_record(&auth, Some(payload_limit))?;
        let sealed = LocalRfshareAdapter::new(super::publish::staged_root(&self.library_root))
            .get_sealed(&authorized.summary.object_name, &self.node.node_id)?;
        let (grant, manifest) =
            self.finalize_authorization(auth, authorized, &sealed, Some(payload_limit))?;
        Ok((grant, manifest, Arc::new(sealed)))
    }
}
