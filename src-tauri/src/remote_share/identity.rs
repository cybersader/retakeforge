//! Node Ed25519 identity, commit-then-reveal pairing, and enrolled recipient ledger.
//!
//! Node identity and device enrollments live in `<data_dir>/remote_share/` (never
//! inside restorable library backups) so replacement-node restores always mint a
//! fresh `node_id` and require deliberate re-enrollment.

use super::RemoteShareError;
use base64::Engine;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret as X25519StaticSecret};
use zeroize::Zeroizing;

const IDENTITY_SCHEMA_VERSION: u32 = 1;
const RECIPIENTS_SCHEMA_VERSION: u32 = 1;
const PAIRING_TTL: Duration = Duration::from_secs(600);
const MAX_PENDING_PAIRINGS: usize = 32;

const DEVICE_KEY_FILENAME: &str = "recipient_device.key";
const DEVICE_KEY_MAGIC: [u8; 4] = *b"RFD1";
const DEVICE_KEY_DOMAIN: &[u8] = b"retakeforge.recipient.device_key.v1\0";
const DEVICE_KEY_RECORD_LEN: usize = 4 + 32 + 32;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredNodeIdentity {
    schema_version: u32,
    node_id: String,
    ed25519_secret_b64: String,
    ed25519_public_b64: String,
    created_at_utc: String,
}

#[derive(Clone)]
pub struct NodeIdentity {
    pub node_id: String,
    signing_key: SigningKey,
    pub verifying_key_b64: String,
    pub created_at_utc: String,
}

impl NodeIdentity {
    pub fn generate() -> Result<Self, RemoteShareError> {
        let mut seed = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut *seed).map_err(|e| RemoteShareError::Crypto(e.to_string()))?;
        let signing_key = SigningKey::from_bytes(&seed);
        let vk = signing_key.verifying_key();
        let vk_bytes = vk.to_bytes();
        let node_id = fingerprint_hex(&vk_bytes);
        let verifying_key_b64 = base64::engine::general_purpose::STANDARD.encode(vk_bytes);
        Ok(Self {
            node_id,
            signing_key,
            verifying_key_b64,
            created_at_utc: chrono::Utc::now().to_rfc3339(),
        })
    }

    pub fn load_or_create(data_dir: &Path) -> Result<Self, RemoteShareError> {
        let dir = data_dir.join("remote_share");
        let path = dir.join("node_identity.json");
        if path.exists() {
            let raw = Zeroizing::new(
                fs::read_to_string(&path).map_err(|e| RemoteShareError::Io(e.to_string()))?,
            );
            let stored: StoredNodeIdentity = serde_json::from_str(&raw)
                .map_err(|e| RemoteShareError::CorruptState(e.to_string()))?;
            if stored.schema_version != IDENTITY_SCHEMA_VERSION {
                return Err(RemoteShareError::CorruptState(format!(
                    "Unsupported node identity schema {}",
                    stored.schema_version
                )));
            }
            let secret_bytes = Zeroizing::new(
                base64::engine::general_purpose::STANDARD
                    .decode(&stored.ed25519_secret_b64)
                    .map_err(|e| RemoteShareError::CorruptState(e.to_string()))?,
            );
            let seed_arr: [u8; 32] = secret_bytes
                .as_slice()
                .try_into()
                .map_err(|_| RemoteShareError::CorruptState("Invalid Ed25519 key length".into()))?;
            let seed = Zeroizing::new(seed_arr);
            let signing_key = SigningKey::from_bytes(&seed);
            let vk_bytes = signing_key.verifying_key().to_bytes();
            let expected_id = fingerprint_hex(&vk_bytes);
            if expected_id != stored.node_id {
                return Err(RemoteShareError::CorruptState(
                    "Node identity fingerprint mismatch.".into(),
                ));
            }
            return Ok(Self {
                node_id: expected_id,
                signing_key,
                verifying_key_b64: base64::engine::general_purpose::STANDARD.encode(vk_bytes),
                created_at_utc: stored.created_at_utc,
            });
        }

        let created = Self::generate()?;
        let secret_b64 = Zeroizing::new(
            base64::engine::general_purpose::STANDARD.encode(created.signing_key.to_bytes()),
        );
        let stored = StoredNodeIdentity {
            schema_version: IDENTITY_SCHEMA_VERSION,
            node_id: created.node_id.clone(),
            ed25519_secret_b64: secret_b64.to_string(),
            ed25519_public_b64: created.verifying_key_b64.clone(),
            created_at_utc: created.created_at_utc.clone(),
        };
        write_private_json_atomic(&dir, "node_identity.json", &stored)?;
        Ok(created)
    }

    pub fn sign_bytes(&self, payload: &[u8]) -> String {
        let sig = self.signing_key.sign(payload);
        base64::engine::general_purpose::STANDARD.encode(sig.to_bytes())
    }
}

pub fn verify_node_signature(
    verifying_key_b64: &str,
    expected_node_id: &str,
    payload: &[u8],
    sig_b64: &str,
) -> Result<(), RemoteShareError> {
    let vk_vec = base64::engine::general_purpose::STANDARD
        .decode(verifying_key_b64.trim())
        .map_err(|e| RemoteShareError::Crypto(format!("Invalid node public key: {e}")))?;
    let vk_bytes: [u8; 32] = vk_vec
        .try_into()
        .map_err(|_| RemoteShareError::Crypto("Invalid node public key length.".into()))?;
    if fingerprint_hex(&vk_bytes) != expected_node_id {
        return Err(RemoteShareError::Crypto(
            "Node public key does not match expected paired node_id.".into(),
        ));
    }
    let vk = VerifyingKey::from_bytes(&vk_bytes)
        .map_err(|e| RemoteShareError::Crypto(format!("Malformed Ed25519 public key: {e}")))?;
    let sig_vec = base64::engine::general_purpose::STANDARD
        .decode(sig_b64.trim())
        .map_err(|e| RemoteShareError::Crypto(format!("Invalid signature base64: {e}")))?;
    let sig_bytes: [u8; 64] = sig_vec
        .try_into()
        .map_err(|_| RemoteShareError::Crypto("Invalid Ed25519 signature length.".into()))?;
    let sig = Signature::from_bytes(&sig_bytes);
    vk.verify_strict(payload, &sig)
        .map_err(|e| RemoteShareError::Crypto(format!("Manifest signature invalid: {e}")))
}

fn device_key_checksum(secret: &[u8; 32]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(DEVICE_KEY_DOMAIN);
    h.update(secret);
    h.finalize().into()
}

fn encode_device_key_record(secret: &[u8; 32]) -> Zeroizing<[u8; DEVICE_KEY_RECORD_LEN]> {
    let mut record = Zeroizing::new([0u8; DEVICE_KEY_RECORD_LEN]);
    record[..4].copy_from_slice(&DEVICE_KEY_MAGIC);
    record[4..36].copy_from_slice(secret);
    record[36..].copy_from_slice(&device_key_checksum(secret));
    record
}

/// This installation's own X25519 keypair for receiving releases. The secret stays on
/// the receiving device. A sending node only ever learns the public key.
pub struct RecipientDeviceKeypair {
    secret: X25519StaticSecret,
    public: X25519PublicKey,
}

impl RecipientDeviceKeypair {
    pub fn generate() -> Result<Self, RemoteShareError> {
        let mut raw = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut *raw).map_err(|e| RemoteShareError::Crypto(e.to_string()))?;
        Ok(Self::from_secret_bytes(&raw))
    }

    fn from_secret_bytes(raw: &[u8; 32]) -> Self {
        let secret = X25519StaticSecret::from(*raw);
        let public = X25519PublicKey::from(&secret);
        Self { secret, public }
    }

    /// Load the stable receiving key, creating it on first use. Only call this when the
    /// operator asks to receive clips. A damaged key is never replaced silently, because
    /// a new key would orphan every enrollment and release made for the old one.
    pub fn load_or_create(data_dir: &Path) -> Result<Self, RemoteShareError> {
        let dir = data_dir.join("remote_share");
        let unreadable = |_| RemoteShareError::Io("The saved device key could not be read.".into());
        let corrupt = || RemoteShareError::CorruptState("The saved device key is invalid.".into());
        let mut secret = Zeroizing::new([0u8; 32]);
        match File::open(dir.join(DEVICE_KEY_FILENAME)) {
            Ok(mut file) => {
                verify_private_file_permissions(&file).map_err(|_| corrupt())?;
                let mut record = Zeroizing::new([0u8; DEVICE_KEY_RECORD_LEN]);
                file.read_exact(&mut *record).map_err(|e| match e.kind() {
                    ErrorKind::UnexpectedEof => corrupt(),
                    _ => unreadable(e),
                })?;
                let mut extra = Zeroizing::new([0u8; 1]);
                let oversized = file.read(&mut *extra).map_err(unreadable)? != 0;
                secret.copy_from_slice(&record[4..36]);
                let checksum_diff = record[36..]
                    .iter()
                    .zip(device_key_checksum(&secret))
                    .fold(0u8, |acc, (a, b)| acc | (a ^ b));
                if oversized
                    || record[..4] != DEVICE_KEY_MAGIC
                    || checksum_diff != 0
                    || secret.iter().all(|&b| b == 0)
                {
                    return Err(corrupt());
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                getrandom::fill(&mut *secret)
                    .map_err(|e| RemoteShareError::Crypto(e.to_string()))?;
                let record = encode_device_key_record(&secret);
                write_private_atomic(&dir, DEVICE_KEY_FILENAME, &*record).map_err(|_| {
                    RemoteShareError::Io("The device key could not be saved.".into())
                })?;
            }
            Err(e) => return Err(unreadable(e)),
        }
        Ok(Self::from_secret_bytes(&secret))
    }

    pub fn public_key_b64(&self) -> String {
        base64::engine::general_purpose::STANDARD.encode(self.public.as_bytes())
    }

    pub fn device_key_fp(&self) -> String {
        fingerprint_hex(self.public.as_bytes())
    }

    pub(crate) fn diffie_hellman(
        &self,
        peer_public: &X25519PublicKey,
    ) -> Result<Zeroizing<[u8; 32]>, RemoteShareError> {
        let shared = self.secret.diffie_hellman(peer_public);
        if !shared.was_contributory() {
            return Err(RemoteShareError::Crypto(
                "Non-contributory X25519 shared secret rejected.".into(),
            ));
        }
        Ok(Zeroizing::new(*shared.as_bytes()))
    }
}

pub fn parse_x25519_public_key(b64: &str) -> Result<(X25519PublicKey, String), RemoteShareError> {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .map_err(|e| RemoteShareError::InvalidInput(format!("Invalid X25519 key base64: {e}")))?;
    let bytes: [u8; 32] = raw.try_into().map_err(|_| {
        RemoteShareError::InvalidInput("X25519 public key must be 32 bytes.".into())
    })?;
    if bytes.iter().all(|&b| b == 0) {
        return Err(RemoteShareError::InvalidInput(
            "Zero X25519 public key is invalid.".into(),
        ));
    }
    let pk = X25519PublicKey::from(bytes);
    let fp = fingerprint_hex(pk.as_bytes());
    Ok((pk, fp))
}

/// Deterministic 6-digit safety code derived from node identity, committed device key, and node nonce.
pub fn compute_pairing_safety_code(
    node_id: &str,
    device_x25519_pub_b64: &str,
    invite_nonce: &str,
) -> String {
    let mut h = Sha256::new();
    h.update(b"retakeforge.pairing.safety-code.v1\0");
    h.update(node_id.as_bytes());
    h.update(b"\0");
    h.update(device_x25519_pub_b64.trim().as_bytes());
    h.update(b"\0");
    h.update(invite_nonce.trim().as_bytes());
    let digest = h.finalize();
    let num = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % 1_000_000;
    format!("{num:06}")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingChallengeDto {
    pub invite_id: String,
    pub invite_nonce: String,
    pub safety_code: String,
    pub device_key_fp: String,
    pub expires_at_utc: String,
}

#[derive(Debug, Clone)]
struct PendingPairingEntry {
    x25519_public_key_b64: String,
    safety_code: String,
    expires_at: Instant,
}

/// Runtime-only, single-use commit-then-reveal pairing store.
/// Device commits its X25519 public key BEFORE the node mints a random nonce and 6-digit code,
/// preventing an attacker from grinding a colliding key against a known nonce.
#[derive(Default)]
pub struct PendingPairingStore {
    entries: HashMap<String, PendingPairingEntry>,
}

impl PendingPairingStore {
    fn prune_expired(&mut self, now: Instant) {
        self.entries.retain(|_, v| v.expires_at > now);
    }

    pub fn begin(
        &mut self,
        node_id: &str,
        x25519_public_key_b64: &str,
    ) -> Result<PairingChallengeDto, RemoteShareError> {
        let now = Instant::now();
        self.prune_expired(now);
        if self.entries.len() >= MAX_PENDING_PAIRINGS {
            return Err(RemoteShareError::InvalidInput(
                "Too many pending pairing requests. Complete or wait for an existing invite to expire."
                    .into(),
            ));
        }
        let (_, fp) = parse_x25519_public_key(x25519_public_key_b64)?;
        let invite_id = random_hex_id(16)?;
        let invite_nonce = random_hex_id(16)?;
        let safety_code =
            compute_pairing_safety_code(node_id, x25519_public_key_b64, &invite_nonce);
        let expires_at = now + PAIRING_TTL;
        let expires_at_utc = (chrono::Utc::now() + chrono::Duration::seconds(600)).to_rfc3339();
        self.entries.insert(
            invite_id.clone(),
            PendingPairingEntry {
                x25519_public_key_b64: x25519_public_key_b64.trim().to_string(),
                safety_code: safety_code.clone(),
                expires_at,
            },
        );
        Ok(PairingChallengeDto {
            invite_id,
            invite_nonce,
            safety_code,
            device_key_fp: fp,
            expires_at_utc,
        })
    }

    pub fn verify_and_consume(
        &mut self,
        invite_id: &str,
        confirmed_safety_code: &str,
    ) -> Result<String, RemoteShareError> {
        let now = Instant::now();
        self.prune_expired(now);
        let Some(entry) = self.entries.remove(invite_id.trim()) else {
            return Err(RemoteShareError::Unauthorized(
                "Pairing invite is missing, already used, or expired.".into(),
            ));
        };
        if entry.expires_at <= now {
            return Err(RemoteShareError::Expired("Pairing invite expired.".into()));
        }
        let expected = entry.safety_code.as_bytes();
        let provided = confirmed_safety_code.trim().as_bytes();
        let matches = expected.len() == provided.len()
            && expected
                .iter()
                .zip(provided.iter())
                .fold(0u8, |acc, (a, b)| acc | (a ^ b))
                == 0;
        if !matches {
            return Err(RemoteShareError::Unauthorized(
                "Safety code mismatch; pairing invite invalidated.".into(),
            ));
        }
        Ok(entry.x25519_public_key_b64)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EnrolledRecipientDevice {
    pub recipient_id: String,
    pub device_id: String,
    pub display_label: String,
    pub x25519_public_key_b64: String,
    pub device_key_fp: String,
    pub default_allow_download: bool,
    pub enrolled_at_utc: String,
    #[serde(default)]
    pub revoked_at_utc: Option<String>,
}

impl EnrolledRecipientDevice {
    pub fn is_active(&self) -> bool {
        self.revoked_at_utc.is_none()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecipientRegistry {
    pub schema_version: u32,
    pub revocation_epoch: u64,
    pub devices: Vec<EnrolledRecipientDevice>,
}

impl Default for RecipientRegistry {
    fn default() -> Self {
        Self {
            schema_version: RECIPIENTS_SCHEMA_VERSION,
            revocation_epoch: 1,
            devices: Vec::new(),
        }
    }
}

impl RecipientRegistry {
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("remote_share").join("recipients.json")
    }

    pub fn load(data_dir: &Path) -> Result<Self, RemoteShareError> {
        let path = Self::path(data_dir);
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(&path).map_err(|e| RemoteShareError::Io(e.to_string()))?;
        let parsed: Self = serde_json::from_str(&raw)
            .map_err(|e| RemoteShareError::CorruptState(e.to_string()))?;
        if parsed.schema_version != RECIPIENTS_SCHEMA_VERSION {
            return Err(RemoteShareError::CorruptState(format!(
                "Unsupported recipients schema {}",
                parsed.schema_version
            )));
        }
        Ok(parsed)
    }

    pub fn save(&self, data_dir: &Path) -> Result<(), RemoteShareError> {
        let dir = data_dir.join("remote_share");
        write_private_json_atomic(&dir, "recipients.json", self)?;
        // Close the race with pulls admitted between revoke_device and persistence.
        #[cfg(feature = "remote-share-iroh")]
        super::authority::invalidate(super::authority::Invalidation::Registry(
            self.devices
                .iter()
                .filter(|d| !d.is_active())
                .map(|d| d.device_id.clone())
                .collect(),
        ));
        Ok(())
    }

    pub fn enroll_device(
        &mut self,
        recipient_id: String,
        display_label: String,
        x25519_public_key_b64: String,
        default_allow_download: bool,
    ) -> Result<EnrolledRecipientDevice, RemoteShareError> {
        let recipient_id = recipient_id.trim().to_string();
        let display_label = display_label.trim().to_string();
        if recipient_id.is_empty() || display_label.is_empty() {
            return Err(RemoteShareError::InvalidInput(
                "Recipient ID and display label are required.".into(),
            ));
        }
        let (_pk, fp) = parse_x25519_public_key(&x25519_public_key_b64)?;
        if self
            .devices
            .iter()
            .any(|d| d.device_key_fp == fp && d.is_active())
        {
            return Err(RemoteShareError::InvalidInput(
                "This device key is already enrolled.".into(),
            ));
        }
        let device = EnrolledRecipientDevice {
            recipient_id,
            device_id: random_hex_id(16)?,
            display_label,
            x25519_public_key_b64: x25519_public_key_b64.trim().to_string(),
            device_key_fp: fp,
            default_allow_download,
            enrolled_at_utc: chrono::Utc::now().to_rfc3339(),
            revoked_at_utc: None,
        };
        self.devices.push(device.clone());
        Ok(device)
    }

    pub fn revoke_device(
        &mut self,
        device_id: &str,
    ) -> Result<EnrolledRecipientDevice, RemoteShareError> {
        let Some(dev) = self.devices.iter_mut().find(|d| d.device_id == device_id) else {
            return Err(RemoteShareError::NotFound(format!(
                "Unknown device {device_id}"
            )));
        };
        if dev.revoked_at_utc.is_none() {
            dev.revoked_at_utc = Some(chrono::Utc::now().to_rfc3339());
            self.revocation_epoch = self.revocation_epoch.saturating_add(1);
        }
        #[cfg(feature = "remote-share-iroh")]
        super::authority::invalidate(super::authority::Invalidation::Registry(
            [dev.device_id.clone()].into(),
        ));
        Ok(dev.clone())
    }

    /// A recipient never learns the random `device_id` its sender minted, so it may
    /// name itself by its key fingerprint. This only selects which enrollment to
    /// check. The caller must still demand proof that the peer holds that key.
    #[cfg(feature = "remote-share-iroh")]
    pub(super) fn find_active_device_for_pull(
        &self,
        id_or_key_fp: &str,
    ) -> Option<&EnrolledRecipientDevice> {
        let active = || self.devices.iter().filter(|d| d.is_active());
        active()
            .find(|d| d.device_id == id_or_key_fp)
            .or_else(|| active().find(|d| d.device_key_fp == id_or_key_fp))
    }

    pub fn get_active_device(
        &self,
        device_id: &str,
    ) -> Result<&EnrolledRecipientDevice, RemoteShareError> {
        self.devices
            .iter()
            .find(|d| d.device_id == device_id && d.is_active())
            .ok_or_else(|| {
                RemoteShareError::Unauthorized(format!(
                    "Device {device_id} is not enrolled or has been revoked."
                ))
            })
    }
}

pub fn fingerprint_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let digest = h.finalize();
    format!("{:x}", digest)[..32].to_string()
}

pub fn random_hex_id(num_bytes: usize) -> Result<String, RemoteShareError> {
    let mut buf = vec![0u8; num_bytes];
    getrandom::fill(&mut buf).map_err(|e| RemoteShareError::Crypto(e.to_string()))?;
    let mut out = String::with_capacity(num_bytes * 2);
    for b in buf {
        out.push_str(&format!("{b:02x}"));
    }
    Ok(out)
}

pub(crate) fn sync_dir(dir: &Path) -> Result<(), RemoteShareError> {
    #[cfg(unix)]
    {
        if let Ok(d) = File::open(dir) {
            d.sync_all()
                .map_err(|e| RemoteShareError::Io(format!("Directory sync failed: {e}")))?;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
    Ok(())
}

pub(crate) fn write_private_json_atomic<T: Serialize>(
    dir: &Path,
    filename: &str,
    value: &T,
) -> Result<(), RemoteShareError> {
    let json = Zeroizing::new(
        serde_json::to_string_pretty(value).map_err(|e| RemoteShareError::Io(e.to_string()))?,
    );
    write_private_atomic(dir, filename, json.as_bytes())
}

pub(crate) fn verify_private_file_permissions(file: &File) -> Result<(), RemoteShareError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = file
            .metadata()
            .map_err(|e| RemoteShareError::Io(e.to_string()))?
            .permissions()
            .mode();
        if mode & 0o077 != 0 {
            return Err(RemoteShareError::CorruptState(
                "Private file permissions are too permissive.".into(),
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = file;
    Ok(())
}

pub(crate) fn write_private_atomic(
    dir: &Path,
    filename: &str,
    bytes: &[u8],
) -> Result<(), RemoteShareError> {
    fs::create_dir_all(dir).map_err(|e| RemoteShareError::Io(e.to_string()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| RemoteShareError::Io(e.to_string()))?;
    }
    let suffix = random_hex_id(8)?;
    let tmp_path = dir.join(format!(".{filename}.{suffix}.tmp"));
    let final_path = dir.join(filename);
    let write_res: Result<(), RemoteShareError> = (|| {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts
            .open(&tmp_path)
            .map_err(|e| RemoteShareError::Io(e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|e| RemoteShareError::Io(e.to_string()))?;
        }
        f.write_all(bytes)
            .map_err(|e| RemoteShareError::Io(e.to_string()))?;
        f.sync_all()
            .map_err(|e| RemoteShareError::Io(e.to_string()))?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    fs::rename(&tmp_path, &final_path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        RemoteShareError::Io(e.to_string())
    })?;
    sync_dir(dir)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn recipient_device_key_is_stable_private_and_the_expected_record() {
        let data = TempDir::new().unwrap();
        let first = RecipientDeviceKeypair::load_or_create(data.path()).unwrap();
        let again = RecipientDeviceKeypair::load_or_create(data.path()).unwrap();
        assert_eq!(first.public_key_b64(), again.public_key_b64());
        assert_eq!(first.device_key_fp(), again.device_key_fp());
        let (_, fp) = parse_x25519_public_key(&first.public_key_b64()).unwrap();
        assert_eq!(fp, first.device_key_fp());

        let path = data.path().join("remote_share").join(DEVICE_KEY_FILENAME);
        let raw = fs::read(&path).unwrap();
        assert_eq!(raw.len(), 68);
        assert_eq!(&raw[..4], b"RFD1");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let other = TempDir::new().unwrap();
        let other = RecipientDeviceKeypair::load_or_create(other.path()).unwrap();
        assert_ne!(first.device_key_fp(), other.device_key_fp());
    }

    #[test]
    fn damaged_recipient_device_key_is_rejected_and_left_untouched() {
        let data = TempDir::new().unwrap();
        let dir = data.path().join("remote_share");
        let path = dir.join(DEVICE_KEY_FILENAME);
        let assert_rejected = || {
            let error = RecipientDeviceKeypair::load_or_create(data.path())
                .err()
                .unwrap();
            for text in [error.to_string(), format!("{error:?}")] {
                assert!(!text.contains("KKKK") && !text.contains("75, 75"));
                assert!(!text.contains(data.path().to_str().unwrap()));
                assert!(!text.contains(DEVICE_KEY_FILENAME));
            }
        };
        let valid = encode_device_key_record(&[0x42; 32]);
        let mut cases = vec![
            vec![],
            vec![b'K'; 32],
            valid[..67].to_vec(),
            [&valid[..], b"K"].concat(),
            encode_device_key_record(&[0; 32]).to_vec(),
        ];
        // Damage to the magic, the secret or the checksum must be caught at every byte.
        cases.extend((0..DEVICE_KEY_RECORD_LEN).map(|i| {
            let mut flipped = valid.to_vec();
            flipped[i] ^= 1;
            flipped
        }));
        for bytes in cases {
            write_private_atomic(&dir, DEVICE_KEY_FILENAME, &bytes).unwrap();
            assert_rejected();
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
        write_private_atomic(&dir, DEVICE_KEY_FILENAME, &*valid).unwrap();
        RecipientDeviceKeypair::load_or_create(data.path()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            assert_rejected();
            assert_eq!(fs::read(&path).unwrap(), &*valid);
        }
    }
}
