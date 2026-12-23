//! Opt-in signed update verifier, practice-safe Maintenance Interlock, and staging store.
//!
//! Wire-compatible with `.github/workflows/release.yml`, `scripts/release-assets.mjs`,
//! and `scripts/alpha-mirror.mjs` (`latest-{stable,beta,alpha}.json` + Minisign `.sig`).

pub mod fetch;
pub mod interlock;
pub mod manifest;
pub mod semver;
pub mod state;
pub mod verify;

#[cfg(test)]
mod tests;

use crate::settings::UpdateChannel;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const DEFAULT_GITHUB_REPO: &str = "cybersader/retakeforge";

/// Compile-time pinned Minisign/Ed25519 release public key (key ID 3464D8DA24A6B6B5).
/// Never overridden via runtime environment variables or config files (P09).
pub const EMBEDDED_UPDATER_PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDM0NjREOERBMjRBNkI2QjUKUldTMXRxWWsydGhrTk12WGxqL3pIUkliWkRSd2Zua0pBNVRteVdCcEV6M0d3dEp2ay94Z1lhbUkK";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PubkeySource {
    Embedded,
    Unconfigured,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PubkeyInfo {
    pub configured: bool,
    pub source: PubkeySource,
    pub key_id: Option<String>,
}

pub fn resolve_trusted_pubkey_raw() -> (PubkeySource, Option<String>) {
    let embedded = EMBEDDED_UPDATER_PUBKEY.trim();
    if !embedded.is_empty() {
        return (PubkeySource::Embedded, Some(embedded.to_string()));
    }
    (PubkeySource::Unconfigured, None)
}

pub fn pubkey_info() -> PubkeyInfo {
    let (source, raw) = resolve_trusted_pubkey_raw();
    match raw {
        Some(ref key) => match verify::key_id_fingerprint(key) {
            Some(id) => PubkeyInfo {
                configured: true,
                source,
                key_id: Some(id),
            },
            None => PubkeyInfo {
                configured: false,
                source,
                key_id: None,
            },
        },
        None => PubkeyInfo {
            configured: false,
            source: PubkeySource::Unconfigured,
            key_id: None,
        },
    }
}

pub fn current_target_platform() -> &'static str {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "linux-x86_64"
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "windows-x86_64"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "darwin-aarch64"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "darwin-x86_64"
    } else {
        "unknown"
    }
}

pub fn default_github_channel_url(channel: UpdateChannel) -> Option<String> {
    let holder = channel.holder_tag()?;
    let file = channel.manifest_filename()?;
    Some(format!(
        "https://github.com/{DEFAULT_GITHUB_REPO}/releases/download/{holder}/{file}"
    ))
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum UpdaterError {
    #[error("Updates are disabled (channel is Off).")]
    UpdatesDisabled,
    #[error("No trusted release public key is embedded in this build.")]
    PublicKeyNotConfigured,
    #[error("Invalid release public key: {0}")]
    InvalidPublicKey(String),
    #[error("Invalid update URL: {0}")]
    InvalidUrl(String),
    #[error("Invalid update manifest: {0}")]
    ManifestInvalid(String),
    #[error(
        "Refused channel mismatch: version {version} is not allowed on the {channel} channel."
    )]
    ChannelMismatch { version: String, channel: String },
    #[error("No update payload available for platform {0}.")]
    PlatformMissing(String),
    #[error("Already up to date ({0}).")]
    AlreadyUpToDate(String),
    #[error("Refused downgrade: candidate {candidate} is older than version floor {floor}.")]
    DowngradeRefused { candidate: String, floor: String },
    #[error("Signature verification failed: {0}")]
    SignatureInvalid(String),
    #[error("Refused update: {0} Nothing was installed. Get the update from the official release and try again.")]
    ReleaseMismatch(String),
    #[error("Checksum mismatch: expected {expected}, got {actual}.")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("Artifact exceeds size limit ({0} bytes).")]
    ArtifactTooLarge(u64),
    #[error("Artifact file missing: {0}")]
    ArtifactMissing(String),
    #[error("Unsafe path refused: {0}")]
    UnsafePath(String),
    #[error("Network request failed: {0}")]
    Network(String),
    #[error("I/O error: {0}")]
    Io(String),
}
