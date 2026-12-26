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

/// Shown to coaches and creators as written. Keep the first line plain, and put anything only a
/// technician needs after a line break.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum UpdaterError {
    #[error("Updates are off. Choose Stable, Beta or Alpha first.")]
    UpdatesDisabled,
    #[error("This copy of RetakeForge cannot tell whether an update is genuine, so it will not install one. Get the official version from github.com/cybersader/retakeforge/releases.")]
    PublicKeyNotConfigured,
    #[error("This copy of RetakeForge cannot tell whether an update is genuine, so it will not install one. Get the official version from github.com/cybersader/retakeforge/releases.\nTechnical detail: {0}")]
    InvalidPublicKey(String),
    #[error("The update uses an address that RetakeForge does not accept. Nothing was downloaded.\nTechnical detail: {0}")]
    InvalidUrl(String),
    #[error("RetakeForge could not read the update information, so nothing was installed. Try again later.\nTechnical detail: {0}")]
    ManifestInvalid(String),
    #[error("There is no update in this folder. Choose the folder that contains the installer and a file named latest-stable.json, latest-beta.json or latest-alpha.json.")]
    NoUpdateInFolder,
    #[error("There is no downloaded update to install. Check for a new version first.")]
    NothingDownloaded,
    #[error("No version of this kind is available right now.")]
    NothingOnChannel(UpdateChannel),
    #[error("Version {version} is a different kind of version than the one you chose ({channel}), so it was not used. If you want it, choose its kind first.")]
    ChannelMismatch { version: String, channel: String },
    #[error("This update has no file for your kind of computer, so nothing was installed.\nTechnical detail: {0}")]
    PlatformMissing(String),
    #[error("You already have the newest version offered ({0}).")]
    AlreadyUpToDate(String),
    #[error("Version {candidate} is older than version {floor}, which this computer already received. RetakeForge does not go back to an older version.")]
    DowngradeRefused { candidate: String, floor: String },
    #[error("The file did not pass its safety check, so it was not installed. It may be damaged, or it may not come from the RetakeForge project. Get the update from github.com/cybersader/retakeforge/releases.\nTechnical detail: {0}")]
    SignatureInvalid(String),
    #[error("The update was refused because its file is not the one it was offered as. Nothing was installed. Get the update from github.com/cybersader/retakeforge/releases.\nTechnical detail: {0}")]
    ReleaseMismatch(String),
    #[error("The update file is damaged or was changed, so it was not installed. Remove the download if there is one, and then get the update again.\nTechnical detail: expected {expected}, got {actual}")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("The update is larger than RetakeForge accepts, so nothing was installed.\nTechnical detail: {0} bytes")]
    ArtifactTooLarge(u64),
    #[error("The update file is missing, so nothing was installed. Remove the download if there is one, and then get the update again.\nMissing file: {0}")]
    ArtifactMissing(String),
    #[error("RetakeForge does not accept this file or folder, because it has an unexpected name or is a link to another place. Nothing was installed.\nTechnical detail: {0}")]
    UnsafePath(String),
    #[error("The connection failed or was interrupted. Check your internet or local network and try again. Nothing was installed.\nTechnical detail: {0}")]
    Network(String),
    #[error("The place that offers updates answered with an error. Try again later. Nothing was installed.\nTechnical detail: HTTP {status} from {url}")]
    HttpStatus { status: u16, url: String },
    #[error("The update stopped unexpectedly. Nothing was installed. Try again, and restart RetakeForge if it happens again.")]
    TaskStopped,
    #[error("RetakeForge could not read or save a file on this computer. Check that the drive is not full and try again. Nothing was installed.\nTechnical detail: {0}")]
    Io(String),
}
