//! Streaming chunked AEAD E2EE sealing and recipient decryption.
//!
//! - Fresh random 256-bit CEK per Release (never per Take).
//! - 64 KiB ChaCha20-Poly1305 authenticated chunks with chunk index + final flag in AAD.
//! - Per-recipient X25519 ephemeral key wrapping binding capabilities and expiry.
//! - Random 128-bit remote `object_name` (never a content hash).
//! - Fail-closed `SealedCiphertext` wrapper: plaintext cannot pass to `TransferAdapter`.

use super::identity::{
    parse_x25519_public_key, random_hex_id, verify_node_signature, EnrolledRecipientDevice,
    NodeIdentity, RecipientDeviceKeypair,
};
use super::RemoteShareError;
use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret as X25519StaticSecret};
use zeroize::Zeroizing;

pub const SEAL_SUITE_ID: &str = "rfshare-v1-x25519-chacha20poly1305-64k";
pub const SEAL_FORMAT_VERSION: u32 = 1;
pub const CHUNK_PLAINTEXT_BYTES: usize = 64 * 1024;
const AEAD_TAG_BYTES: usize = 16;
#[cfg(feature = "remote-share-iroh")]
pub(super) const SEALED_FRAME_BYTES: usize = 4 + CHUNK_PLAINTEXT_BYTES + AEAD_TAG_BYTES;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackAttachmentPayload {
    pub pack_id: String,
    pub pack_revision: u64,
    pub snapshot_sha256: String,
    pub summary_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EncryptedClipMetadata {
    pub release_id: String,
    pub take_id: String,
    pub trim_revision: u64,
    pub trim_start_ms: u64,
    pub trim_end_ms: u64,
    pub exported_duration_ms: u64,
    pub exported_sha256: String,
    pub exported_bytes: u64,
    pub stem: String,
    #[serde(default)]
    pub pack_attachment: Option<PackAttachmentPayload>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecipientGrantSpec {
    pub device: EnrolledRecipientDevice,
    pub allow_download: bool,
    pub not_after_utc: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecipientKeyWrap {
    pub wrap_id: String,
    pub recipient_id: String,
    pub device_id: String,
    pub device_key_fp: String,
    pub allow_download: bool,
    pub not_after_utc: String,
    pub ephemeral_x25519_pub_b64: String,
    pub nonce_b64: String,
    pub wrapped_cek_b64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SealedManifestBody {
    pub format_version: u32,
    pub suite: String,
    pub release_id: String,
    pub node_id: String,
    pub node_verifying_key_b64: String,
    /// Random 128-bit opaque remote object name (never a content hash).
    pub object_name: String,
    pub revocation_epoch: u64,
    pub chunk_size: usize,
    pub chunk_count: u32,
    pub ciphertext_bytes: u64,
    pub ciphertext_sha256: String,
    pub encrypted_metadata_nonce_b64: String,
    pub encrypted_metadata_b64: String,
    pub wraps: Vec<RecipientKeyWrap>,
    pub sealed_at_utc: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignedSealedManifest {
    pub body: SealedManifestBody,
    pub node_signature_b64: String,
}

/// Fail-closed wrapper guaranteeing only authenticated E2EE ciphertext crosses `TransferAdapter`.
#[derive(Debug, Clone)]
pub struct SealedCiphertext {
    manifest: SignedSealedManifest,
    ciphertext_chunks: Vec<u8>,
}

impl SealedCiphertext {
    pub fn manifest(&self) -> &SignedSealedManifest {
        &self.manifest
    }

    /// Never disclose other recipients' identities or wrapped keys on a peer pull.
    /// Only the original node can sign the narrowed manifest; media is unchanged.
    #[cfg(feature = "remote-share-iroh")]
    pub(super) fn recipient_manifest(
        &self,
        node: &NodeIdentity,
        device_id: &str,
    ) -> Result<SignedSealedManifest, RemoteShareError> {
        let mut body = self.manifest.body.clone();
        body.wraps.retain(|wrap| wrap.device_id == device_id);
        if body.node_id != node.node_id || body.wraps.len() != 1 {
            return Err(super::authority::denied());
        }
        let node_signature_b64 = node.sign_bytes(&canonical_manifest_bytes(&body)?);
        Ok(SignedSealedManifest {
            body,
            node_signature_b64,
        })
    }

    pub fn ciphertext_bytes(&self) -> &[u8] {
        &self.ciphertext_chunks
    }

    pub fn object_name(&self) -> &str {
        &self.manifest.body.object_name
    }

    pub fn from_verified_storage(
        manifest: SignedSealedManifest,
        ciphertext_chunks: Vec<u8>,
        expected_node_id: &str,
    ) -> Result<Self, RemoteShareError> {
        if manifest.body.node_id != expected_node_id {
            return Err(RemoteShareError::Unauthorized(
                "Manifest node_id does not match paired node.".into(),
            ));
        }
        let canonical = canonical_manifest_bytes(&manifest.body)?;
        verify_node_signature(
            &manifest.body.node_verifying_key_b64,
            expected_node_id,
            &canonical,
            &manifest.node_signature_b64,
        )?;
        if ciphertext_chunks.len() as u64 != manifest.body.ciphertext_bytes {
            return Err(RemoteShareError::Crypto(
                "Ciphertext byte length does not match signed manifest.".into(),
            ));
        }
        let actual_sha = sha256_hex(&ciphertext_chunks);
        if actual_sha != manifest.body.ciphertext_sha256 {
            return Err(RemoteShareError::Crypto(
                "Ciphertext SHA-256 does not match signed manifest.".into(),
            ));
        }
        Ok(Self {
            manifest,
            ciphertext_chunks,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedRelease {
    pub metadata: EncryptedClipMetadata,
    pub allow_download: bool,
    pub not_after_utc: String,
    pub media_bytes: Vec<u8>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

fn canonical_manifest_bytes(body: &SealedManifestBody) -> Result<Vec<u8>, RemoteShareError> {
    serde_json::to_vec(body).map_err(|e| RemoteShareError::Crypto(e.to_string()))
}

fn derive_chunk_nonce(chunk_index: u32, is_final: bool) -> Nonce {
    let mut bytes = [0u8; 12];
    bytes[0..4].copy_from_slice(&chunk_index.to_be_bytes());
    bytes[4] = u8::from(is_final);
    *Nonce::from_slice(&bytes)
}

fn chunk_aad(release_id: &str, chunk_index: u32, is_final: bool) -> Vec<u8> {
    let mut aad = Vec::with_capacity(release_id.len() + 24);
    aad.extend_from_slice(b"rfshare.chunk.v1\0");
    aad.extend_from_slice(release_id.as_bytes());
    aad.push(0);
    aad.extend_from_slice(&chunk_index.to_be_bytes());
    aad.push(u8::from(is_final));
    aad
}

fn metadata_aad(release_id: &str, node_id: &str) -> Vec<u8> {
    let mut aad = Vec::with_capacity(release_id.len() + node_id.len() + 24);
    aad.extend_from_slice(b"rfshare.meta.v1\0");
    aad.extend_from_slice(release_id.as_bytes());
    aad.push(0);
    aad.extend_from_slice(node_id.as_bytes());
    aad
}

fn wrap_aad(
    release_id: &str,
    recipient_id: &str,
    device_key_fp: &str,
    allow_download: bool,
    not_after_utc: &str,
) -> Vec<u8> {
    let mut aad = Vec::new();
    aad.extend_from_slice(b"rfshare.wrap.v1\0");
    aad.extend_from_slice(release_id.as_bytes());
    aad.push(0);
    aad.extend_from_slice(recipient_id.as_bytes());
    aad.push(0);
    aad.extend_from_slice(device_key_fp.as_bytes());
    aad.push(0);
    aad.push(u8::from(allow_download));
    aad.push(0);
    aad.extend_from_slice(not_after_utc.as_bytes());
    aad
}

fn derive_wrap_key(
    shared_secret: &[u8; 32],
    release_id: &str,
) -> Result<Zeroizing<[u8; 32]>, RemoteShareError> {
    let hk = Hkdf::<Sha256>::new(Some(release_id.as_bytes()), shared_secret);
    let mut okm = Zeroizing::new([0u8; 32]);
    hk.expand(b"retakeforge.rfshare.wrap.v1", &mut *okm)
        .map_err(|_| RemoteShareError::Crypto("HKDF wrap key expansion failed.".into()))?;
    Ok(okm)
}

fn derive_meta_key(
    cek: &[u8; 32],
    release_id: &str,
) -> Result<Zeroizing<[u8; 32]>, RemoteShareError> {
    let hk = Hkdf::<Sha256>::new(Some(release_id.as_bytes()), cek);
    let mut okm = Zeroizing::new([0u8; 32]);
    hk.expand(b"retakeforge.rfshare.meta.v1", &mut *okm)
        .map_err(|_| RemoteShareError::Crypto("HKDF metadata key expansion failed.".into()))?;
    Ok(okm)
}

/// Seals a verified codec-copy fMP4 clip + encrypted metadata for one or more enrolled recipients.
pub fn seal_release(
    node: &NodeIdentity,
    metadata: &EncryptedClipMetadata,
    media_bytes: &[u8],
    grants: &[RecipientGrantSpec],
    revocation_epoch: u64,
) -> Result<SealedCiphertext, RemoteShareError> {
    if media_bytes.is_empty() {
        return Err(RemoteShareError::InvalidInput(
            "Cannot seal an empty media payload.".into(),
        ));
    }
    if grants.is_empty() {
        return Err(RemoteShareError::InvalidInput(
            "At least one enrolled recipient device is required.".into(),
        ));
    }
    let actual_media_sha = sha256_hex(media_bytes);
    if actual_media_sha != metadata.exported_sha256
        || media_bytes.len() as u64 != metadata.exported_bytes
    {
        return Err(RemoteShareError::InvalidInput(
            "Media bytes do not match reviewed exported_sha256 / exported_bytes.".into(),
        ));
    }

    // Fresh random 256-bit content encryption key per Release (never per Take).
    let mut cek = Zeroizing::new([0u8; 32]);
    getrandom::fill(&mut *cek).map_err(|e| RemoteShareError::Crypto(e.to_string()))?;
    let media_cipher = ChaCha20Poly1305::new((&*cek).into());

    // Stream-encrypt media in 64 KiB authenticated chunks (framed as [u32 BE ct_len][ciphertext+tag]).
    let total_chunks = media_bytes.len().div_ceil(CHUNK_PLAINTEXT_BYTES);
    let mut ciphertext_chunks =
        Vec::with_capacity(media_bytes.len() + total_chunks * (AEAD_TAG_BYTES + 4));
    for (idx, chunk) in media_bytes.chunks(CHUNK_PLAINTEXT_BYTES).enumerate() {
        let chunk_idx = u32::try_from(idx).map_err(|_| {
            RemoteShareError::InvalidInput("Media exceeds maximum chunk count.".into())
        })?;
        let is_final = idx + 1 == total_chunks;
        let nonce = derive_chunk_nonce(chunk_idx, is_final);
        let aad = chunk_aad(&metadata.release_id, chunk_idx, is_final);
        let ct = media_cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: chunk,
                    aad: &aad,
                },
            )
            .map_err(|_| RemoteShareError::Crypto("Chunk encryption failed.".into()))?;
        let ct_len = u32::try_from(ct.len())
            .map_err(|_| RemoteShareError::Crypto("Chunk length overflow.".into()))?;
        ciphertext_chunks.extend_from_slice(&ct_len.to_be_bytes());
        ciphertext_chunks.extend_from_slice(&ct);
    }

    // Encrypt metadata envelope under derived metadata key (so buckets see zero names/notes).
    let meta_key = derive_meta_key(&cek, &metadata.release_id)?;
    let meta_cipher = ChaCha20Poly1305::new((&*meta_key).into());
    let mut meta_nonce_bytes = [0u8; 12];
    getrandom::fill(&mut meta_nonce_bytes).map_err(|e| RemoteShareError::Crypto(e.to_string()))?;
    let meta_json =
        serde_json::to_vec(metadata).map_err(|e| RemoteShareError::Crypto(e.to_string()))?;
    let meta_aad = metadata_aad(&metadata.release_id, &node.node_id);
    let encrypted_meta = meta_cipher
        .encrypt(
            Nonce::from_slice(&meta_nonce_bytes),
            Payload {
                msg: &meta_json,
                aad: &meta_aad,
            },
        )
        .map_err(|_| RemoteShareError::Crypto("Metadata encryption failed.".into()))?;

    // Wrap CEK once per enrolled, active recipient device using fresh ephemeral X25519 key.
    let mut wraps = Vec::with_capacity(grants.len());
    for grant in grants {
        if !grant.device.is_active() {
            return Err(RemoteShareError::Unauthorized(format!(
                "Refusing to seal for revoked device {}.",
                grant.device.device_id
            )));
        }
        chrono::DateTime::parse_from_rfc3339(&grant.not_after_utc).map_err(|_| {
            RemoteShareError::InvalidInput("Recipient expiry must be valid RFC 3339 UTC.".into())
        })?;
        let (recipient_pk, computed_fp) =
            parse_x25519_public_key(&grant.device.x25519_public_key_b64)?;
        if computed_fp != grant.device.device_key_fp {
            return Err(RemoteShareError::CorruptState(
                "Stored device fingerprint does not match X25519 public key.".into(),
            ));
        }

        let mut eph_raw = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut *eph_raw).map_err(|e| RemoteShareError::Crypto(e.to_string()))?;
        let eph_sk = X25519StaticSecret::from(*eph_raw);
        let eph_pk = X25519PublicKey::from(&eph_sk);
        let shared_dh = eph_sk.diffie_hellman(&recipient_pk);
        if !shared_dh.was_contributory() {
            return Err(RemoteShareError::Crypto(
                "Non-contributory X25519 recipient public key rejected.".into(),
            ));
        }
        let shared = Zeroizing::new(*shared_dh.as_bytes());
        let wrap_key = derive_wrap_key(&shared, &metadata.release_id)?;
        let wrap_cipher = ChaCha20Poly1305::new((&*wrap_key).into());

        let mut wrap_nonce_bytes = [0u8; 12];
        getrandom::fill(&mut wrap_nonce_bytes)
            .map_err(|e| RemoteShareError::Crypto(e.to_string()))?;
        let aad = wrap_aad(
            &metadata.release_id,
            &grant.device.recipient_id,
            &grant.device.device_key_fp,
            grant.allow_download,
            &grant.not_after_utc,
        );
        let wrapped = wrap_cipher
            .encrypt(
                Nonce::from_slice(&wrap_nonce_bytes),
                Payload {
                    msg: &*cek,
                    aad: &aad,
                },
            )
            .map_err(|_| RemoteShareError::Crypto("Key wrap encryption failed.".into()))?;

        wraps.push(RecipientKeyWrap {
            wrap_id: random_hex_id(12)?,
            recipient_id: grant.device.recipient_id.clone(),
            device_id: grant.device.device_id.clone(),
            device_key_fp: grant.device.device_key_fp.clone(),
            allow_download: grant.allow_download,
            not_after_utc: grant.not_after_utc.clone(),
            ephemeral_x25519_pub_b64: base64::engine::general_purpose::STANDARD
                .encode(eph_pk.as_bytes()),
            nonce_b64: base64::engine::general_purpose::STANDARD.encode(wrap_nonce_bytes),
            wrapped_cek_b64: base64::engine::general_purpose::STANDARD.encode(wrapped),
        });
    }

    let body = SealedManifestBody {
        format_version: SEAL_FORMAT_VERSION,
        suite: SEAL_SUITE_ID.to_string(),
        release_id: metadata.release_id.clone(),
        node_id: node.node_id.clone(),
        node_verifying_key_b64: node.verifying_key_b64.clone(),
        object_name: format!("{}.rfblob", random_hex_id(16)?),
        revocation_epoch,
        chunk_size: CHUNK_PLAINTEXT_BYTES,
        chunk_count: total_chunks as u32,
        ciphertext_bytes: ciphertext_chunks.len() as u64,
        ciphertext_sha256: sha256_hex(&ciphertext_chunks),
        encrypted_metadata_nonce_b64: base64::engine::general_purpose::STANDARD
            .encode(meta_nonce_bytes),
        encrypted_metadata_b64: base64::engine::general_purpose::STANDARD.encode(encrypted_meta),
        wraps,
        sealed_at_utc: chrono::Utc::now().to_rfc3339(),
    };
    let canonical = canonical_manifest_bytes(&body)?;
    let node_signature_b64 = node.sign_bytes(&canonical);

    Ok(SealedCiphertext {
        manifest: SignedSealedManifest {
            body,
            node_signature_b64,
        },
        ciphertext_chunks,
    })
}

/// Verifies pinned node identity, manifest signature, expiry, recipient wrap, and every 64 KiB chunk.
pub fn open_sealed_release(
    sealed: &SealedCiphertext,
    recipient_keypair: &RecipientDeviceKeypair,
    expected_node_id: &str,
    anchored_now_utc: chrono::DateTime<chrono::Utc>,
) -> Result<OpenedRelease, RemoteShareError> {
    let body = &sealed.manifest.body;
    if body.node_id != expected_node_id {
        return Err(RemoteShareError::Unauthorized(
            "Release was not signed by the expected paired node.".into(),
        ));
    }
    if body.format_version != SEAL_FORMAT_VERSION || body.suite != SEAL_SUITE_ID {
        return Err(RemoteShareError::Crypto(
            "Unsupported seal format or cipher suite.".into(),
        ));
    }
    let canonical = canonical_manifest_bytes(body)?;
    verify_node_signature(
        &body.node_verifying_key_b64,
        expected_node_id,
        &canonical,
        &sealed.manifest.node_signature_b64,
    )?;

    let my_fp = recipient_keypair.device_key_fp();
    let wrap = body
        .wraps
        .iter()
        .find(|w| w.device_key_fp == my_fp)
        .ok_or_else(|| {
            RemoteShareError::Unauthorized(
                "Access denied: this device is not authorized for this release.".into(),
            )
        })?;

    let not_after = chrono::DateTime::parse_from_rfc3339(&wrap.not_after_utc)
        .map_err(|_| RemoteShareError::Crypto("Invalid wrap expiry timestamp.".into()))?
        .with_timezone(&chrono::Utc);
    if anchored_now_utc > not_after {
        return Err(RemoteShareError::Expired(wrap.not_after_utc.clone()));
    }

    let (eph_pk, _) = parse_x25519_public_key(&wrap.ephemeral_x25519_pub_b64)?;
    let shared = recipient_keypair.diffie_hellman(&eph_pk)?;
    let wrap_key = derive_wrap_key(&shared, &body.release_id)?;
    let wrap_cipher = ChaCha20Poly1305::new((&*wrap_key).into());

    let wrap_nonce_vec = base64::engine::general_purpose::STANDARD
        .decode(&wrap.nonce_b64)
        .map_err(|e| RemoteShareError::Crypto(format!("Invalid wrap nonce: {e}")))?;
    let wrap_nonce_arr: [u8; 12] = wrap_nonce_vec
        .try_into()
        .map_err(|_| RemoteShareError::Crypto("Invalid wrap nonce length.".into()))?;
    let wrapped_bytes = base64::engine::general_purpose::STANDARD
        .decode(&wrap.wrapped_cek_b64)
        .map_err(|e| RemoteShareError::Crypto(format!("Invalid wrapped key: {e}")))?;
    let aad = wrap_aad(
        &body.release_id,
        &wrap.recipient_id,
        &wrap.device_key_fp,
        wrap.allow_download,
        &wrap.not_after_utc,
    );
    let cek_vec = Zeroizing::new(
        wrap_cipher
            .decrypt(
                Nonce::from_slice(&wrap_nonce_arr),
                Payload {
                    msg: &wrapped_bytes,
                    aad: &aad,
                },
            )
            .map_err(|_| {
                RemoteShareError::Crypto("Failed to unwrap release content key.".into())
            })?,
    );
    let cek_arr: [u8; 32] = cek_vec
        .as_slice()
        .try_into()
        .map_err(|_| RemoteShareError::Crypto("Invalid unwrapped CEK length.".into()))?;
    let cek = Zeroizing::new(cek_arr);

    // Decrypt metadata envelope.
    let meta_key = derive_meta_key(&cek, &body.release_id)?;
    let meta_cipher = ChaCha20Poly1305::new((&*meta_key).into());
    let meta_nonce_vec = base64::engine::general_purpose::STANDARD
        .decode(&body.encrypted_metadata_nonce_b64)
        .map_err(|e| RemoteShareError::Crypto(format!("Invalid metadata nonce: {e}")))?;
    let meta_nonce_arr: [u8; 12] = meta_nonce_vec
        .try_into()
        .map_err(|_| RemoteShareError::Crypto("Invalid metadata nonce length.".into()))?;
    let meta_ct = base64::engine::general_purpose::STANDARD
        .decode(&body.encrypted_metadata_b64)
        .map_err(|e| RemoteShareError::Crypto(format!("Invalid metadata ciphertext: {e}")))?;
    let meta_aad = metadata_aad(&body.release_id, &body.node_id);
    let meta_plain = meta_cipher
        .decrypt(
            Nonce::from_slice(&meta_nonce_arr),
            Payload {
                msg: &meta_ct,
                aad: &meta_aad,
            },
        )
        .map_err(|_| RemoteShareError::Crypto("Metadata authentication failed.".into()))?;
    let metadata: EncryptedClipMetadata = serde_json::from_slice(&meta_plain)
        .map_err(|e| RemoteShareError::Crypto(format!("Invalid decrypted metadata: {e}")))?;
    if metadata.release_id != body.release_id {
        return Err(RemoteShareError::Crypto(
            "Decrypted metadata release_id mismatch.".into(),
        ));
    }

    // Authenticate and decrypt every 64 KiB chunk, verifying exact count and final-chunk flag.
    let media_cipher = ChaCha20Poly1305::new((&*cek).into());
    let mut cursor = 0usize;
    let raw = &sealed.ciphertext_chunks;
    if metadata.exported_bytes > raw.len() as u64 {
        return Err(RemoteShareError::Crypto(
            "Declared clip length exceeds ciphertext length.".into(),
        ));
    }
    let mut media_bytes = Vec::with_capacity(metadata.exported_bytes as usize);
    for idx in 0..body.chunk_count {
        if cursor + 4 > raw.len() {
            return Err(RemoteShareError::Crypto(
                "Truncated ciphertext stream.".into(),
            ));
        }
        let ct_len = u32::from_be_bytes([
            raw[cursor],
            raw[cursor + 1],
            raw[cursor + 2],
            raw[cursor + 3],
        ]) as usize;
        cursor += 4;
        if ct_len == 0 || cursor + ct_len > raw.len() {
            return Err(RemoteShareError::Crypto(
                "Corrupt or truncated chunk frame.".into(),
            ));
        }
        let ct_slice = &raw[cursor..cursor + ct_len];
        cursor += ct_len;
        let is_final = idx + 1 == body.chunk_count;
        let nonce = derive_chunk_nonce(idx, is_final);
        let aad = chunk_aad(&body.release_id, idx, is_final);
        let pt = media_cipher
            .decrypt(
                &nonce,
                Payload {
                    msg: ct_slice,
                    aad: &aad,
                },
            )
            .map_err(|_| RemoteShareError::Crypto(format!("Chunk {idx} authentication failed.")))?;
        media_bytes.extend_from_slice(&pt);
    }
    if cursor != raw.len() {
        return Err(RemoteShareError::Crypto(
            "Trailing unauthenticated bytes after final chunk.".into(),
        ));
    }
    if media_bytes.len() as u64 != metadata.exported_bytes
        || sha256_hex(&media_bytes) != metadata.exported_sha256
    {
        return Err(RemoteShareError::Crypto(
            "Decrypted media digest mismatch.".into(),
        ));
    }

    Ok(OpenedRelease {
        metadata,
        allow_download: wrap.allow_download,
        not_after_utc: wrap.not_after_utc.clone(),
        media_bytes,
    })
}
