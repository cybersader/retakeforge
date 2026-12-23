//! Pluggable fail-closed `TransferAdapter` boundary and offline `.rfshare` adapter.
//!
//! Transport priority:
//! 1. `iroh` + configurable `iroh-relay` (live NAT traversal with HTTPS/443 fallback)
//! 2. Thin HTTPS E2EE Mailbox + R2/S3 & BYO storage fallbacks (offline-Node viewing)
//!
//! Plaintext remote transfer is unrepresentable here: `put_sealed` accepts ONLY `&SealedCiphertext`.

use super::identity::{random_hex_id, sync_dir};
use super::mailbox_adapter::{MAX_MAILBOX_CIPHERTEXT_BYTES, MAX_MAILBOX_MANIFEST_BYTES};
use super::seal::{SealedCiphertext, SignedSealedManifest};
use super::RemoteShareError;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Configurable relay/transport settings (never hard-locked to a single host).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayConfig {
    /// Optional `iroh-relay` HTTPS URL (None = off / local LAN `presets::Minimal` only).
    #[serde(default)]
    pub iroh_relay_url: Option<String>,
    /// Optional async E2EE mailbox base URL (offline-Node fallback).
    #[serde(default)]
    pub mailbox_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PutSealedReceipt {
    pub adapter_id: String,
    pub object_name: String,
    pub verified_ciphertext_sha256: String,
    pub bytes: u64,
    pub location: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteResult {
    pub deleted_guaranteed: bool,
    pub summary: String,
}

/// Fail-closed transport contract: accepts ONLY `SealedCiphertext`, never plaintext bytes or Take paths.
pub trait TransferAdapter: Send + Sync {
    fn adapter_id(&self) -> &'static str;
    fn put_sealed(&self, sealed: &SealedCiphertext) -> Result<PutSealedReceipt, RemoteShareError>;
    fn get_sealed(
        &self,
        object_name: &str,
        expected_node_id: &str,
    ) -> Result<SealedCiphertext, RemoteShareError>;
    fn delete_sealed(&self, object_name: &str) -> Result<DeleteResult, RemoteShareError>;
}

/// Zero-server local `.rfshare` directory adapter for offline E2EE bundle verification.
pub struct LocalRfshareAdapter {
    root: PathBuf,
}

impl LocalRfshareAdapter {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    fn bundle_dir(&self, object_name: &str) -> Result<PathBuf, RemoteShareError> {
        if object_name.is_empty()
            || object_name.starts_with('.')
            || !object_name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return Err(RemoteShareError::InvalidInput(format!(
                "Unsafe object_name \"{object_name}\"."
            )));
        }
        Ok(self.root.join(object_name))
    }
}

fn ensure_no_symlink(path: &Path) -> Result<(), RemoteShareError> {
    if path.exists() {
        let meta = fs::symlink_metadata(path).map_err(|e| RemoteShareError::Io(e.to_string()))?;
        if meta.file_type().is_symlink() {
            return Err(RemoteShareError::InvalidInput(
                "Refusing symlink in .rfshare bundle.".into(),
            ));
        }
    }
    Ok(())
}

impl TransferAdapter for LocalRfshareAdapter {
    fn adapter_id(&self) -> &'static str {
        "local_rfshare_bundle"
    }

    fn put_sealed(&self, sealed: &SealedCiphertext) -> Result<PutSealedReceipt, RemoteShareError> {
        let dir = self.bundle_dir(sealed.object_name())?;
        if dir.exists() {
            return Err(RemoteShareError::AlreadyExists(
                sealed.object_name().to_string(),
            ));
        }
        fs::create_dir_all(&self.root).map_err(|e| RemoteShareError::Io(e.to_string()))?;
        let suffix = random_hex_id(8)?;
        let tmp_dir = self
            .root
            .join(format!(".{}.{}.tmp", sealed.object_name(), suffix));
        fs::create_dir_all(&tmp_dir).map_err(|e| RemoteShareError::Io(e.to_string()))?;

        let manifest_json = serde_json::to_vec_pretty(sealed.manifest())
            .map_err(|e| RemoteShareError::Io(e.to_string()))?;
        {
            let mut mf = File::create(tmp_dir.join("manifest.json"))
                .map_err(|e| RemoteShareError::Io(e.to_string()))?;
            mf.write_all(&manifest_json)
                .map_err(|e| RemoteShareError::Io(e.to_string()))?;
            mf.sync_all()
                .map_err(|e| RemoteShareError::Io(e.to_string()))?;
        }
        {
            let mut bf = File::create(tmp_dir.join("payload.enc"))
                .map_err(|e| RemoteShareError::Io(e.to_string()))?;
            bf.write_all(sealed.ciphertext_bytes())
                .map_err(|e| RemoteShareError::Io(e.to_string()))?;
            bf.sync_all()
                .map_err(|e| RemoteShareError::Io(e.to_string()))?;
        }
        fs::rename(&tmp_dir, &dir).map_err(|e| {
            let _ = fs::remove_dir_all(&tmp_dir);
            RemoteShareError::Io(e.to_string())
        })?;
        sync_dir(&self.root)?;

        Ok(PutSealedReceipt {
            adapter_id: self.adapter_id().to_string(),
            object_name: sealed.object_name().to_string(),
            verified_ciphertext_sha256: sealed.manifest().body.ciphertext_sha256.clone(),
            bytes: sealed.manifest().body.ciphertext_bytes,
            location: dir.to_string_lossy().to_string(),
        })
    }

    fn get_sealed(
        &self,
        object_name: &str,
        expected_node_id: &str,
    ) -> Result<SealedCiphertext, RemoteShareError> {
        let dir = self.bundle_dir(object_name)?;
        ensure_no_symlink(&dir)?;
        let mf_path = dir.join("manifest.json");
        let blob_path = dir.join("payload.enc");
        ensure_no_symlink(&mf_path)?;
        ensure_no_symlink(&blob_path)?;

        let mf_limit = (4 * MAX_MAILBOX_MANIFEST_BYTES) as u64;
        let blob_limit =
            (MAX_MAILBOX_CIPHERTEXT_BYTES + MAX_MAILBOX_CIPHERTEXT_BYTES / 1024) as u64;
        let mf_raw = read_bounded(&mf_path, mf_limit)?;
        let manifest: SignedSealedManifest = serde_json::from_slice(&mf_raw)
            .map_err(|e| RemoteShareError::CorruptState(e.to_string()))?;
        let blob = read_bounded(&blob_path, blob_limit)?;
        SealedCiphertext::from_verified_storage(manifest, blob, expected_node_id)
    }

    fn delete_sealed(&self, object_name: &str) -> Result<DeleteResult, RemoteShareError> {
        let dir = self.bundle_dir(object_name)?;
        if !dir.exists() {
            return Ok(DeleteResult {
                deleted_guaranteed: true,
                summary: "Staged ciphertext already absent. Copies already downloaded cannot be recalled.".into(),
            });
        }
        ensure_no_symlink(&dir)?;
        fs::remove_dir_all(&dir).map_err(|e| RemoteShareError::Io(e.to_string()))?;
        Ok(DeleteResult {
            deleted_guaranteed: true,
            summary:
                "Staged ciphertext deleted locally. Copies already downloaded cannot be recalled."
                    .into(),
        })
    }
}

fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>, RemoteShareError> {
    let file = File::open(path).map_err(|e| RemoteShareError::Io(e.to_string()))?;
    let mut buf = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| RemoteShareError::Io(e.to_string()))?;
    if buf.len() as u64 > limit {
        return Err(RemoteShareError::InvalidInput(
            "Encrypted bundle exceeds its size limit.".into(),
        ));
    }
    Ok(buf)
}
