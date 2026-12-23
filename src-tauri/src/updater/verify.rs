//! Minisign/Ed25519 signature verification and offline USB/local bundle staging.

use super::manifest::{
    assert_safe_filename, filename_from_url, parse_sha256sums, release_artifact_filename,
    ChannelManifest, MAX_ARTIFACT_BYTES, MAX_CHECKSUMS_BYTES, MAX_MANIFEST_BYTES,
};
use super::semver::{evaluate_candidate, SemVer, VersionDecision};
use super::state::{StagedUpdate, UpdateSourceKind, UpdaterLedger};
use super::UpdaterError;
use crate::settings::UpdateChannel;
use base64::Engine;
use minisign_verify::{PublicKey, Signature};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Decodes a Tauri updater public key (either base64-wrapped minisign text,
/// raw 2-line minisign pubkey, or single-line `RW...` base64 key).
pub fn parse_public_key(raw: &str) -> Result<PublicKey, UpdaterError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(UpdaterError::PublicKeyNotConfigured);
    }
    if let Ok(pk) = PublicKey::from_base64(trimmed) {
        return Ok(pk);
    }
    if let Ok(pk) = PublicKey::decode(trimmed) {
        return Ok(pk);
    }
    if let Ok(decoded_bytes) = base64::engine::general_purpose::STANDARD.decode(trimmed) {
        if let Ok(decoded_text) = String::from_utf8(decoded_bytes) {
            if let Ok(pk) = PublicKey::decode(decoded_text.trim()) {
                return Ok(pk);
            }
        }
    }
    Err(UpdaterError::InvalidPublicKey(
        "Unrecognized Minisign/Tauri public key format.".into(),
    ))
}

/// Decodes a Tauri `.sig` payload (base64-wrapped minisign text or raw minisign text).
pub fn parse_signature(raw: &str) -> Result<Signature, UpdaterError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(UpdaterError::SignatureInvalid("Signature is empty.".into()));
    }
    if let Ok(sig) = Signature::decode(trimmed) {
        return Ok(sig);
    }
    if let Ok(decoded_bytes) = base64::engine::general_purpose::STANDARD.decode(trimmed) {
        if let Ok(decoded_text) = String::from_utf8(decoded_bytes) {
            if let Ok(sig) = Signature::decode(decoded_text.trim()) {
                return Ok(sig);
            }
        }
    }
    Err(UpdaterError::SignatureInvalid(
        "Could not decode Minisign signature.".into(),
    ))
}

/// Extracts a short human-readable key ID prefix from a parsed public key string for UI display.
pub fn key_id_fingerprint(raw: &str) -> Option<String> {
    parse_public_key(raw).ok()?;
    let trimmed = raw.trim();
    let candidate =
        if let Ok(decoded_bytes) = base64::engine::general_purpose::STANDARD.decode(trimmed) {
            if let Ok(decoded_text) = String::from_utf8(decoded_bytes) {
                decoded_text
                    .lines()
                    .map(str::trim)
                    .find(|l| l.starts_with("RW"))
                    .unwrap_or(trimmed)
                    .to_string()
            } else {
                trimmed.to_string()
            }
        } else {
            trimmed
                .lines()
                .map(str::trim)
                .find(|l| l.starts_with("RW"))
                .unwrap_or(trimmed)
                .to_string()
        };
    Some(candidate.chars().take(12).collect())
}

/// What an unsigned manifest claims about an artifact, to be checked against its signature.
#[derive(Debug, Clone, Copy)]
pub struct ClaimedRelease<'a> {
    pub version: SemVer,
    pub platform: &'a str,
    pub filename: &'a str,
}

/// Reads the single `file:` field Tauri writes (`timestamp:<t>\tfile:<name>`).
/// Only meaningful after `PublicKey::verify`, which also checks the signature over this comment.
fn signed_filename(trusted_comment: &str) -> Option<&str> {
    let mut names = trusted_comment
        .split('\t')
        .filter_map(|field| field.strip_prefix("file:"));
    let name = names.next()?;
    names.next().is_none().then_some(name)
}

/// Channel manifests are unsigned, so a mirror or USB stick can relabel an old signed installer.
/// The signed filename carries the version, which ties the bytes to the claimed release.
fn verify_release_identity(sig: &Signature, claim: ClaimedRelease) -> Result<(), UpdaterError> {
    let expected = release_artifact_filename(claim.platform, claim.version)
        .ok_or_else(|| UpdaterError::PlatformMissing(claim.platform.to_string()))?;
    let signed = signed_filename(sig.trusted_comment()).ok_or_else(|| {
        UpdaterError::ReleaseMismatch("The signature does not name the installer.".into())
    })?;
    if signed != expected {
        return Err(UpdaterError::ReleaseMismatch(format!(
            "This was offered as version {}, but the installer is signed as \"{signed}\" instead of \"{expected}\".",
            claim.version
        )));
    }
    if claim.filename != expected {
        return Err(UpdaterError::ReleaseMismatch(format!(
            "The installer file was renamed to \"{}\". It should be \"{expected}\".",
            claim.filename
        )));
    }
    Ok(())
}

/// Verifies artifact bytes against the trusted Minisign public key, checks that the signature was
/// made for the claimed release, and returns the lowercase SHA-256.
pub fn verify_artifact_bytes(
    pubkey: &PublicKey,
    signature_raw: &str,
    bytes: &[u8],
    expected_sha256: Option<&str>,
    claim: ClaimedRelease,
) -> Result<String, UpdaterError> {
    let sig = parse_signature(signature_raw)?;
    pubkey
        .verify(bytes, &sig, false)
        .map_err(|e| UpdaterError::SignatureInvalid(e.to_string()))?;
    verify_release_identity(&sig, claim)?;

    let digest = sha256_hex(bytes);
    if let Some(expected) = expected_sha256 {
        if !digest.eq_ignore_ascii_case(expected.trim()) {
            return Err(UpdaterError::ChecksumMismatch {
                expected: expected.to_ascii_lowercase(),
                actual: digest,
            });
        }
    }
    Ok(digest)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

pub fn hash_file_streaming(path: &Path) -> Result<(String, u64), UpdaterError> {
    let meta = fs::symlink_metadata(path).map_err(|e| UpdaterError::Io(e.to_string()))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(UpdaterError::UnsafePath(
            "Refusing symlink or non-regular file.".into(),
        ));
    }
    let mut file = File::open(path).map_err(|e| UpdaterError::Io(e.to_string()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| UpdaterError::Io(e.to_string()))?;
        if n == 0 {
            break;
        }
        total = total
            .checked_add(n as u64)
            .ok_or_else(|| UpdaterError::Io("File size overflow.".into()))?;
        if total > MAX_ARTIFACT_BYTES {
            return Err(UpdaterError::ArtifactTooLarge(total));
        }
        hasher.update(&buf[..n]);
    }
    Ok((format!("{:x}", hasher.finalize()), total))
}

fn read_regular_file_bounded(path: &Path, max_bytes: usize) -> Result<Vec<u8>, UpdaterError> {
    let meta = fs::symlink_metadata(path).map_err(|e| UpdaterError::Io(e.to_string()))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(UpdaterError::UnsafePath(format!(
            "Refusing symlink or non-regular file: {}",
            path.display()
        )));
    }
    if meta.len() > max_bytes as u64 {
        return Err(UpdaterError::ArtifactTooLarge(meta.len()));
    }
    let file = File::open(path).map_err(|e| UpdaterError::Io(e.to_string()))?;
    let mut buf = Vec::with_capacity(meta.len() as usize);
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| UpdaterError::Io(e.to_string()))?;
    if buf.len() > max_bytes {
        return Err(UpdaterError::ArtifactTooLarge(buf.len() as u64));
    }
    Ok(buf)
}

/// Writes verified artifact bytes into `<data_dir>/updates/staging/<version>/<filename>` atomically.
pub fn write_staged_artifact_atomic(
    data_dir: &Path,
    version: &str,
    filename: &str,
    bytes: &[u8],
) -> Result<PathBuf, UpdaterError> {
    assert_safe_filename(filename).map_err(UpdaterError::UnsafePath)?;
    let version_dir = data_dir.join("updates").join("staging").join(version);
    fs::create_dir_all(&version_dir).map_err(|e| UpdaterError::Io(e.to_string()))?;
    let tmp_path = version_dir.join(format!(".{filename}.tmp"));
    let final_path = version_dir.join(filename);
    {
        let mut f = File::create(&tmp_path).map_err(|e| UpdaterError::Io(e.to_string()))?;
        f.write_all(bytes)
            .map_err(|e| UpdaterError::Io(e.to_string()))?;
        f.sync_all().map_err(|e| UpdaterError::Io(e.to_string()))?;
    }
    fs::rename(&tmp_path, &final_path).map_err(|e| UpdaterError::Io(e.to_string()))?;
    Ok(final_path)
}

/// Verifies an offline local/USB update directory (produced by `scripts/alpha-mirror.mjs pack`
/// or `scripts/release-assets.mjs assemble`) and copies the verified payload to local staging.
///
/// Never executes directly from removable media and rejects symlinks, path traversal,
/// channel downgrades, tampered signatures, and checksum mismatches.
pub fn verify_and_stage_local_bundle(
    bundle_dir: &Path,
    data_dir: &Path,
    current_version: &str,
    target_platform: &str,
    pubkey: &PublicKey,
    preferred_channel: UpdateChannel,
    ledger: &mut UpdaterLedger,
) -> Result<StagedUpdate, UpdaterError> {
    let dir_meta = fs::symlink_metadata(bundle_dir).map_err(|e| UpdaterError::Io(e.to_string()))?;
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return Err(UpdaterError::UnsafePath(
            "Bundle path must be a real directory (symlinks are refused).".into(),
        ));
    }

    let manifest_candidates: Vec<&str> = match preferred_channel.manifest_filename() {
        Some(primary) => {
            let mut list = vec![primary];
            for fallback in [
                "latest-stable.json",
                "latest-beta.json",
                "latest-alpha.json",
            ] {
                if !list.contains(&fallback) {
                    list.push(fallback);
                }
            }
            list
        }
        None => vec![
            "latest-stable.json",
            "latest-beta.json",
            "latest-alpha.json",
        ],
    };

    let manifest_path = manifest_candidates
        .iter()
        .map(|name| bundle_dir.join(name))
        .find(|p| p.exists())
        .ok_or_else(|| {
            UpdaterError::ManifestInvalid(
                "No latest-{stable,beta,alpha}.json manifest found in selected folder.".into(),
            )
        })?;

    let manifest_bytes = read_regular_file_bounded(&manifest_path, MAX_MANIFEST_BYTES)?;
    let manifest =
        ChannelManifest::parse_json(&manifest_bytes).map_err(UpdaterError::ManifestInvalid)?;

    let current = SemVer::parse(current_version).map_err(UpdaterError::ManifestInvalid)?;
    let candidate = SemVer::parse(&manifest.version).map_err(UpdaterError::ManifestInvalid)?;
    if preferred_channel != UpdateChannel::Off && !candidate.allowed_on_channel(preferred_channel) {
        return Err(UpdaterError::ChannelMismatch {
            version: manifest.version,
            channel: preferred_channel.as_str().to_string(),
        });
    }
    let highest_seen = ledger
        .highest_seen_version
        .as_deref()
        .and_then(|v| SemVer::parse(v).ok());

    match evaluate_candidate(current, candidate, highest_seen) {
        VersionDecision::UpdateAvailable => {}
        VersionDecision::UpToDate => return Err(UpdaterError::AlreadyUpToDate(manifest.version)),
        VersionDecision::RefusedDowngrade => {
            return Err(UpdaterError::DowngradeRefused {
                candidate: manifest.version,
                floor: highest_seen
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| current.to_string()),
            });
        }
    }

    let entry = manifest
        .platforms
        .get(target_platform)
        .ok_or_else(|| UpdaterError::PlatformMissing(target_platform.to_string()))?;
    let filename = filename_from_url(&entry.url).map_err(UpdaterError::UnsafePath)?;
    let artifact_path = bundle_dir.join(&filename);
    if !artifact_path.exists() {
        return Err(UpdaterError::ArtifactMissing(filename));
    }

    let checksums_path = bundle_dir.join("SHA256SUMS.txt");
    let expected_sha = if checksums_path.exists() {
        let raw = read_regular_file_bounded(&checksums_path, MAX_CHECKSUMS_BYTES)?;
        let text = String::from_utf8(raw)
            .map_err(|_| UpdaterError::ManifestInvalid("SHA256SUMS.txt is not UTF-8.".into()))?;
        let map = parse_sha256sums(&text).map_err(UpdaterError::ManifestInvalid)?;
        map.get(&filename).cloned()
    } else {
        None
    };

    let artifact_bytes = read_regular_file_bounded(&artifact_path, MAX_ARTIFACT_BYTES as usize)?;
    let sha256 = verify_artifact_bytes(
        pubkey,
        &entry.signature,
        &artifact_bytes,
        expected_sha.as_deref(),
        ClaimedRelease {
            version: candidate,
            platform: target_platform,
            filename: &filename,
        },
    )?;

    let staged_path =
        write_staged_artifact_atomic(data_dir, &manifest.version, &filename, &artifact_bytes)?;
    let staged = StagedUpdate {
        version: manifest.version.clone(),
        channel: candidate.channel(),
        platform: target_platform.to_string(),
        artifact_filename: filename,
        staged_path: staged_path.to_string_lossy().to_string(),
        sha256,
        bytes: artifact_bytes.len() as u64,
        verified_at_utc: chrono::Utc::now().to_rfc3339(),
        source_kind: UpdateSourceKind::LocalBundle,
        notes: manifest.notes,
        apply_after_practice: false,
    };

    *ledger = UpdaterLedger::commit_staged(data_dir, current_version, &staged)?;
    Ok(staged)
}
