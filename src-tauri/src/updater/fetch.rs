//! Opt-in static HTTP fetcher for GitHub Releases and on-site LAN/Tailscale mirrors.
//!
//! Hard P07 invariant: when `channel == UpdateChannel::Off`, no `reqwest::Client`
//! is constructed and zero network or DNS calls occur.

#[cfg(feature = "remote-updates")]
use super::manifest::{
    filename_from_url, normalize_mirror_base_url, parse_sha256sums, validate_asset_url_for_source,
    validate_endpoint_url, validate_redirect_target, ChannelManifest, MAX_ARTIFACT_BYTES,
    MAX_CHECKSUMS_BYTES, MAX_MANIFEST_BYTES,
};
#[cfg(feature = "remote-updates")]
use super::semver::{evaluate_candidate, SemVer, VersionDecision};
#[cfg(feature = "remote-updates")]
use super::state::{LastCheckRecord, StagedUpdate, UpdateSourceKind, UpdaterLedger};
#[cfg(feature = "remote-updates")]
use super::verify::{verify_artifact_bytes, write_staged_artifact_atomic, ClaimedRelease};
#[cfg(feature = "remote-updates")]
use super::{default_github_channel_url, UpdaterError};
#[cfg(feature = "remote-updates")]
use crate::settings::{UpdateChannel, UpdateSettings};
#[cfg(feature = "remote-updates")]
use futures_util::StreamExt;
#[cfg(feature = "remote-updates")]
use minisign_verify::PublicKey;
#[cfg(feature = "remote-updates")]
use serde::{Deserialize, Serialize};
#[cfg(feature = "remote-updates")]
use std::path::Path;
#[cfg(feature = "remote-updates")]
use std::time::Duration;

#[cfg(feature = "remote-updates")]
const UPDATER_USER_AGENT: &str = "RetakeForge-Updater";

#[cfg(feature = "remote-updates")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestCheckResult {
    pub channel: UpdateChannel,
    pub source_kind: UpdateSourceKind,
    pub manifest_url: String,
    pub current_version: String,
    pub candidate_version: String,
    pub decision: CheckDecisionKind,
    pub notes: String,
    pub pub_date: String,
    pub artifact_filename: String,
    pub artifact_url: String,
    pub signature: String,
    pub checksums_url: Option<String>,
}

#[cfg(feature = "remote-updates")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckDecisionKind {
    UpdateAvailable,
    UpToDate,
    RefusedDowngrade,
}

#[cfg(feature = "remote-updates")]
pub fn resolve_manifest_endpoint(
    settings: &UpdateSettings,
) -> Result<(UpdateSourceKind, String, Option<String>), UpdaterError> {
    if settings.channel == UpdateChannel::Off {
        return Err(UpdaterError::UpdatesDisabled);
    }
    let manifest_file = settings
        .channel
        .manifest_filename()
        .ok_or(UpdaterError::UpdatesDisabled)?;

    if let Some(raw_mirror) = settings
        .custom_mirror_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let base = normalize_mirror_base_url(raw_mirror).map_err(UpdaterError::InvalidUrl)?;
        let manifest_url = format!("{base}/{manifest_file}");
        let checksums_url = format!("{base}/SHA256SUMS.txt");
        return Ok((
            UpdateSourceKind::VenueMirror,
            manifest_url,
            Some(checksums_url),
        ));
    }

    let url = default_github_channel_url(settings.channel).ok_or(UpdaterError::UpdatesDisabled)?;
    Ok((UpdateSourceKind::GitHubReleases, url, None))
}

#[cfg(feature = "remote-updates")]
fn build_http_client(
    source_kind: UpdateSourceKind,
    manifest_url: String,
) -> Result<reqwest::Client, UpdaterError> {
    let policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("Too many redirects fetching update.");
        }
        let prev_https = attempt
            .previous()
            .iter()
            .any(|u| u.scheme().eq_ignore_ascii_case("https"));
        match validate_redirect_target(attempt.url(), prev_https, source_kind, &manifest_url) {
            Ok(()) => attempt.follow(),
            Err(msg) => attempt.error(msg),
        }
    });
    reqwest::Client::builder()
        .user_agent(UPDATER_USER_AGENT)
        // This build has no HTTP/2 support, but the TLS layer still offers it. GitHub then picks
        // HTTP/2 and the client panics.
        .http1_only()
        .connect_timeout(Duration::from_secs(10))
        // Venue Wi-Fi can need many minutes for the whole file. Give up when data stops arriving.
        .read_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(60 * 60))
        .redirect(policy)
        .build()
        .map_err(|e| UpdaterError::Network(e.to_string()))
}

#[cfg(feature = "remote-updates")]
async fn fetch_bounded_bytes(
    client: &reqwest::Client,
    url: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, UpdaterError> {
    validate_endpoint_url(url).map_err(UpdaterError::InvalidUrl)?;
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| UpdaterError::Network(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(UpdaterError::HttpStatus {
            status: resp.status().as_u16(),
            url: url.to_string(),
        });
    }
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err(UpdaterError::ArtifactTooLarge(len));
        }
    }
    let mut out = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| UpdaterError::Network(e.to_string()))?;
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(UpdaterError::ArtifactTooLarge(
                out.len().saturating_add(chunk.len()) as u64,
            ));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

#[cfg(feature = "remote-updates")]
pub async fn check_for_updates(
    settings: &UpdateSettings,
    current_version: &str,
    target_platform: &str,
    ledger: &mut UpdaterLedger,
    data_dir: &Path,
) -> Result<ManifestCheckResult, UpdaterError> {
    // Hard P07 gate before creating any HTTP client.
    if settings.channel == UpdateChannel::Off {
        return Err(UpdaterError::UpdatesDisabled);
    }
    let (source_kind, manifest_url, checksums_url) = resolve_manifest_endpoint(settings)?;
    let client = build_http_client(source_kind, manifest_url.clone())?;
    let bytes = fetch_bounded_bytes(&client, &manifest_url, MAX_MANIFEST_BYTES)
        .await
        .map_err(|err| match err {
            // A channel gets its manifest with its first release, so a missing one is not a fault.
            UpdaterError::HttpStatus { status: 404, .. } => {
                UpdaterError::NothingOnChannel(settings.channel)
            }
            other => other,
        })?;
    let manifest = ChannelManifest::parse_json(&bytes).map_err(UpdaterError::ManifestInvalid)?;

    let current = SemVer::parse(current_version).map_err(UpdaterError::ManifestInvalid)?;
    let candidate = SemVer::parse(&manifest.version).map_err(UpdaterError::ManifestInvalid)?;
    if !candidate.allowed_on_channel(settings.channel) {
        return Err(UpdaterError::ChannelMismatch {
            version: manifest.version,
            channel: settings.channel.as_str().to_string(),
        });
    }

    let entry = manifest
        .platforms
        .get(target_platform)
        .ok_or_else(|| UpdaterError::PlatformMissing(target_platform.to_string()))?;
    validate_asset_url_for_source(&entry.url, source_kind, &manifest_url, &manifest.version)
        .map_err(UpdaterError::InvalidUrl)?;
    let artifact_filename = filename_from_url(&entry.url).map_err(UpdaterError::UnsafePath)?;

    let highest_seen = ledger
        .highest_seen_version
        .as_deref()
        .and_then(|v| SemVer::parse(v).ok());
    let decision = match evaluate_candidate(current, candidate, highest_seen) {
        VersionDecision::UpdateAvailable => CheckDecisionKind::UpdateAvailable,
        VersionDecision::UpToDate => CheckDecisionKind::UpToDate,
        VersionDecision::RefusedDowngrade => CheckDecisionKind::RefusedDowngrade,
    };

    // Never bump highest_seen_version from an unverified manifest check;
    // the floor advances only after Minisign signature verification in record_staged().
    let last_check = LastCheckRecord {
        checked_at_utc: chrono::Utc::now().to_rfc3339(),
        channel: settings.channel,
        source_kind,
        manifest_version: manifest.version.clone(),
        update_available: decision == CheckDecisionKind::UpdateAvailable,
        notes: manifest.notes.clone(),
    };
    if let Ok(latest) = UpdaterLedger::update(data_dir, |saved| {
        saved.last_check = Some(last_check);
        Ok(())
    }) {
        *ledger = latest;
    }

    Ok(ManifestCheckResult {
        channel: settings.channel,
        source_kind,
        manifest_url,
        current_version: current.to_string(),
        candidate_version: manifest.version,
        decision,
        notes: manifest.notes,
        pub_date: manifest.pub_date,
        artifact_filename,
        artifact_url: entry.url.clone(),
        signature: entry.signature.clone(),
        checksums_url,
    })
}

#[cfg(feature = "remote-updates")]
pub async fn download_and_stage_update(
    settings: &UpdateSettings,
    current_version: &str,
    target_platform: &str,
    pubkey: &PublicKey,
    ledger: &mut UpdaterLedger,
    data_dir: &Path,
) -> Result<StagedUpdate, UpdaterError> {
    if settings.channel == UpdateChannel::Off {
        return Err(UpdaterError::UpdatesDisabled);
    }
    let checked =
        check_for_updates(settings, current_version, target_platform, ledger, data_dir).await?;
    match checked.decision {
        CheckDecisionKind::UpdateAvailable => {}
        CheckDecisionKind::UpToDate => {
            return Err(UpdaterError::AlreadyUpToDate(checked.candidate_version));
        }
        CheckDecisionKind::RefusedDowngrade => {
            return Err(UpdaterError::DowngradeRefused {
                candidate: checked.candidate_version,
                floor: ledger
                    .highest_seen_version
                    .clone()
                    .unwrap_or_else(|| current_version.to_string()),
            });
        }
    }

    let client = build_http_client(checked.source_kind, checked.manifest_url.clone())?;

    // Optional SHA256SUMS cross-check when served by a venue mirror.
    let expected_sha = if let Some(cs_url) = checked.checksums_url.as_deref() {
        if let Ok(raw) = fetch_bounded_bytes(&client, cs_url, MAX_CHECKSUMS_BYTES).await {
            if let Ok(text) = String::from_utf8(raw) {
                parse_sha256sums(&text)
                    .ok()
                    .and_then(|map| map.get(&checked.artifact_filename).cloned())
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    let artifact_bytes =
        fetch_bounded_bytes(&client, &checked.artifact_url, MAX_ARTIFACT_BYTES as usize).await?;
    let version =
        SemVer::parse(&checked.candidate_version).map_err(UpdaterError::ManifestInvalid)?;
    let sha256 = verify_artifact_bytes(
        pubkey,
        &checked.signature,
        &artifact_bytes,
        expected_sha.as_deref(),
        ClaimedRelease {
            version,
            platform: target_platform,
            filename: &checked.artifact_filename,
        },
    )?;

    let staged_path = write_staged_artifact_atomic(
        data_dir,
        &checked.candidate_version,
        &checked.artifact_filename,
        &artifact_bytes,
    )?;

    let staged = StagedUpdate {
        version: checked.candidate_version,
        channel: checked.channel,
        platform: target_platform.to_string(),
        artifact_filename: checked.artifact_filename,
        staged_path: staged_path.to_string_lossy().to_string(),
        sha256,
        bytes: artifact_bytes.len() as u64,
        verified_at_utc: chrono::Utc::now().to_rfc3339(),
        source_kind: checked.source_kind,
        notes: checked.notes,
        apply_after_practice: false,
    };

    *ledger = UpdaterLedger::commit_staged(data_dir, current_version, &staged)?;
    Ok(staged)
}
