//! Channel manifest parsing, SHA256SUMS parsing, and strict mirror URL validation.

use super::semver::SemVer;
use super::state::UpdateSourceKind;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use url::Url;

pub const GITHUB_RELEASE_DOWNLOAD_PREFIX: &str =
    "https://github.com/cybersader/retakeforge/releases/download/";
pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;
pub const MAX_CHECKSUMS_BYTES: usize = 64 * 1024;
pub const MAX_ARTIFACT_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformEntry {
    pub signature: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelManifest {
    pub version: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub pub_date: String,
    pub platforms: BTreeMap<String, PlatformEntry>,
}

impl ChannelManifest {
    pub fn parse_json(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_MANIFEST_BYTES {
            return Err("Update manifest exceeds size limit.".into());
        }
        let manifest: Self = serde_json::from_slice(bytes)
            .map_err(|e| format!("Invalid update manifest JSON: {e}"))?;
        if manifest.version.trim().is_empty() {
            return Err("Update manifest is missing version.".into());
        }
        if manifest.platforms.is_empty() {
            return Err("Update manifest has no platform entries.".into());
        }
        Ok(manifest)
    }
}

pub fn assert_safe_filename(name: &str) -> Result<&str, String> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.starts_with('.')
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(format!("Unsafe artifact filename: \"{name}\""));
    }
    Ok(name)
}

/// The only updater payload name a release may use for `platform`, or `None` if we ship none.
///
/// Must match `releaseArtifactFilename` in `scripts/release-assets.mjs`. Installed clients
/// enforce these names, so changing one strands them.
pub fn release_artifact_filename(platform: &str, version: SemVer) -> Option<String> {
    let suffix = match platform {
        "linux-x86_64" => "amd64.AppImage",
        "windows-x86_64" => "x64-setup.exe",
        "darwin-aarch64" => "aarch64.app.tar.gz",
        _ => return None,
    };
    Some(format!("RetakeForge_{version}_{suffix}"))
}

pub fn filename_from_url(raw_url: &str) -> Result<String, String> {
    let parsed = Url::parse(raw_url).map_err(|e| format!("Invalid artifact URL: {e}"))?;
    let seg = parsed
        .path_segments()
        .and_then(|mut s| s.next_back())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Artifact URL has no filename.".to_string())?;
    let decoded = percent_decode_simple(seg)?;
    assert_safe_filename(&decoded)?;
    Ok(decoded)
}

fn percent_decode_simple(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("Malformed percent-encoding in URL filename.".into());
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                .map_err(|_| "Invalid UTF-8 in URL filename.".to_string())?;
            let val = u8::from_str_radix(hex, 16)
                .map_err(|_| "Invalid hex escape in URL filename.".to_string())?;
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "Non-UTF-8 artifact filename.".to_string())
}

/// Parses `SHA256SUMS.txt` lines (`<64-hex>  <filename>`) matching `scripts/release-assets.mjs`.
pub fn parse_sha256sums(text: &str) -> Result<BTreeMap<String, String>, String> {
    if text.len() > MAX_CHECKSUMS_BYTES {
        return Err("SHA256SUMS.txt exceeds size limit.".into());
    }
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let digest = parts
            .next()
            .ok_or_else(|| "Malformed SHA256SUMS line.".to_string())?;
        let filename = parts
            .next()
            .ok_or_else(|| "Malformed SHA256SUMS line: missing filename.".to_string())?;
        if parts.next().is_some() {
            return Err("Malformed SHA256SUMS line: unexpected extra columns.".into());
        }
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!(
                "Invalid SHA-256 digest in SHA256SUMS: \"{digest}\""
            ));
        }
        assert_safe_filename(filename)?;
        map.insert(filename.to_string(), digest.to_ascii_lowercase());
    }
    Ok(map)
}

pub fn is_private_lan_or_tailscale_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_loopback()
        || o[0] == 10
        || (o[0] == 172 && (16..=31).contains(&o[1]))
        || (o[0] == 192 && o[1] == 168)
        || (o[0] == 100 && (64..=127).contains(&o[1]))
}

pub fn is_local_or_private_host(url: &Url) -> bool {
    match url.host_str() {
        Some("localhost") => true,
        Some(host) => {
            let unbracketed = host
                .strip_prefix('[')
                .and_then(|h| h.strip_suffix(']'))
                .unwrap_or(host);
            if let Ok(ip) = unbracketed.parse::<IpAddr>() {
                match ip {
                    IpAddr::V4(v4) => is_private_lan_or_tailscale_ipv4(v4),
                    IpAddr::V6(v6) => {
                        v6.is_loopback()
                            || is_unique_local_ipv6(v6)
                            || v6
                                .to_ipv4_mapped()
                                .is_some_and(is_private_lan_or_tailscale_ipv4)
                    }
                }
            } else {
                false
            }
        }
        None => false,
    }
}

fn is_unique_local_ipv6(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xfe00) == 0xfc00
}

/// Validates an update base or asset URL.
/// HTTPS is always permitted; plain HTTP is restricted strictly to local loopback,
/// RFC1918 venue LAN, or Tailscale CGNAT mirrors (never public internet HTTP).
/// Signature verification still gates every artifact byte regardless of transport.
pub fn validate_endpoint_url(raw: &str) -> Result<Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("The address is empty.".into());
    }
    let url = Url::parse(trimmed).map_err(|e| format!("This is not a valid web address: {e}."))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("The address must not contain a user name or password.".into());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(
            "The address must not contain a question mark (?) or a number sign (#).".into(),
        );
    }
    match url.scheme() {
        "https" => Ok(url),
        "http" => {
            if is_local_or_private_host(&url) {
                Ok(url)
            } else {
                Err(
                    "An address that starts with http:// must be on your local network, on Tailscale or on this computer, and it must use a number such as 192.168.1.42 or localhost. Use https:// for any other address."
                        .into(),
                )
            }
        }
        other => Err(format!(
            "The address must start with https:// or http://. This one starts with \"{other}\"."
        )),
    }
}

pub fn normalize_mirror_base_url(raw: &str) -> Result<String, String> {
    let url = validate_endpoint_url(raw)?;
    Ok(url.as_str().trim_end_matches('/').to_string())
}

/// Validates a manifest payload URL against the configured update source and expected version.
/// - GitHub Releases: must match `https://github.com/cybersader/retakeforge/releases/download/v<version>/<safe_filename>`
///   with no query string, fragment, credentials, or extra segments.
/// - Venue Mirror: must stay on the exact `scheme://host[:port]` origin of the configured mirror URL.
pub fn validate_asset_url_for_source(
    raw: &str,
    source_kind: UpdateSourceKind,
    manifest_url: &str,
    expected_version: &str,
) -> Result<Url, String> {
    let url = validate_endpoint_url(raw)?;
    match source_kind {
        UpdateSourceKind::GitHubReleases => {
            let trimmed = raw.trim();
            let rest = trimmed
                .strip_prefix(GITHUB_RELEASE_DOWNLOAD_PREFIX)
                .ok_or_else(|| {
                    "GitHub update payload URL must use the official HTTPS GitHub Releases download path."
                        .to_string()
                })?;
            if rest.contains('\\') || rest.contains("..") {
                return Err("GitHub update payload URL contains forbidden path characters.".into());
            }
            let mut segments = rest.split('/');
            let tag = segments
                .next()
                .ok_or_else(|| "GitHub update payload URL is missing release tag.".to_string())?;
            let filename = segments
                .next()
                .ok_or_else(|| "GitHub update payload URL is missing filename.".to_string())?;
            if segments.next().is_some() {
                return Err("GitHub update payload URL has unexpected extra path segments.".into());
            }
            let expected_tag = format!("v{expected_version}");
            if tag != expected_tag {
                return Err(format!(
                    "Update payload tag \"{tag}\" does not match manifest version \"{expected_tag}\"."
                ));
            }
            assert_safe_filename(filename)?;
            Ok(url)
        }
        UpdateSourceKind::VenueMirror => {
            let mirror = validate_endpoint_url(manifest_url)?;
            if url.origin() != mirror.origin() {
                return Err(
                    "Venue mirror payload URL must stay on the configured mirror origin.".into(),
                );
            }
            filename_from_url(raw)?;
            Ok(url)
        }
        UpdateSourceKind::LocalBundle => {
            filename_from_url(raw)?;
            Ok(url)
        }
    }
}

/// Validates every HTTP redirect hop during update fetches.
/// Never allows HTTPS-to-HTTP downgrade or redirects to arbitrary third-party hosts.
pub fn validate_redirect_target(
    next: &Url,
    previous_was_https: bool,
    source_kind: UpdateSourceKind,
    manifest_url: &str,
) -> Result<(), String> {
    if !next.username().is_empty() || next.password().is_some() {
        return Err("Redirect URL must not contain embedded credentials.".into());
    }
    if previous_was_https && next.scheme() != "https" {
        return Err("Refused HTTPS-to-HTTP redirect downgrade.".into());
    }
    match source_kind {
        UpdateSourceKind::GitHubReleases => {
            if next.scheme() != "https" {
                return Err("GitHub update redirect must use HTTPS.".into());
            }
            let host = next.host_str().unwrap_or("");
            if matches!(
                host,
                "github.com"
                    | "objects.githubusercontent.com"
                    | "release-assets.githubusercontent.com"
            ) {
                Ok(())
            } else {
                Err(format!(
                    "Refused GitHub update redirect to disallowed host \"{host}\"."
                ))
            }
        }
        UpdateSourceKind::VenueMirror => {
            let mirror = validate_endpoint_url(manifest_url)?;
            if next.origin() != mirror.origin() {
                return Err("Refused venue mirror redirect to a different origin.".into());
            }
            Ok(())
        }
        UpdateSourceKind::LocalBundle => {
            Err("Local bundle updates do not follow HTTP redirects.".into())
        }
    }
}
