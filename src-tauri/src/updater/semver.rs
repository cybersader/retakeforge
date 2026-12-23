//! Strict SemVer parsing and monotonic ordering aligned with `scripts/release-assets.mjs`.

use crate::settings::UpdateChannel;
use std::cmp::Ordering;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreKind {
    Alpha,
    Beta,
}

impl PreKind {
    fn rank(self) -> u8 {
        match self {
            Self::Alpha => 0,
            Self::Beta => 1,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Alpha => "alpha",
            Self::Beta => "beta",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<(PreKind, u64)>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        let clean = trimmed.strip_prefix('v').unwrap_or(trimmed);
        if clean.is_empty() {
            return Err("Version string is empty.".into());
        }
        let (core, pre_part) = match clean.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (clean, None),
        };
        let mut nums = core.split('.');
        let major = parse_canonical_u64(nums.next().ok_or("Missing major version.")?)?;
        let minor = parse_canonical_u64(nums.next().ok_or("Missing minor version.")?)?;
        let patch = parse_canonical_u64(nums.next().ok_or("Missing patch version.")?)?;
        if nums.next().is_some() {
            return Err(format!("Unexpected extra version segment in \"{raw}\"."));
        }

        let pre = match pre_part {
            None => None,
            Some(pre_str) => {
                let (kind_str, num_str) = pre_str
                    .split_once('.')
                    .ok_or_else(|| format!("Invalid prerelease \"{pre_str}\" in \"{raw}\"."))?;
                let kind = match kind_str {
                    "alpha" => PreKind::Alpha,
                    "beta" => PreKind::Beta,
                    _ => {
                        return Err(format!(
                            "Unsupported prerelease tag \"{kind_str}\" in \"{raw}\"."
                        ))
                    }
                };
                let num = parse_canonical_u64(num_str)?;
                if num == 0 {
                    return Err(format!("Prerelease number must be >= 1 in \"{raw}\"."));
                }
                Some((kind, num))
            }
        };

        Ok(Self {
            major,
            minor,
            patch,
            pre,
        })
    }

    pub fn channel(self) -> UpdateChannel {
        match self.pre {
            None => UpdateChannel::Stable,
            Some((PreKind::Beta, _)) => UpdateChannel::Beta,
            Some((PreKind::Alpha, _)) => UpdateChannel::Alpha,
        }
    }

    /// Returns true if a manifest version is permitted on the requested channel.
    /// Stable builds may cascade into Beta and Alpha channels; Alpha never enters Stable.
    pub fn allowed_on_channel(self, channel: UpdateChannel) -> bool {
        match channel {
            UpdateChannel::Off => false,
            UpdateChannel::Stable => self.pre.is_none(),
            UpdateChannel::Beta => match self.pre {
                None => true,
                Some((PreKind::Beta, _)) => true,
                Some((PreKind::Alpha, _)) => false,
            },
            UpdateChannel::Alpha => true,
        }
    }
}

fn parse_canonical_u64(part: &str) -> Result<u64, String> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("Invalid numeric segment \"{part}\"."));
    }
    if part.len() > 1 && part.starts_with('0') {
        return Err(format!(
            "Leading zero not allowed in version segment \"{part}\"."
        ));
    }
    part.parse::<u64>()
        .map_err(|_| format!("Version segment out of range: \"{part}\"."))
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        self.major
            .cmp(&other.major)
            .then_with(|| self.minor.cmp(&other.minor))
            .then_with(|| self.patch.cmp(&other.patch))
            .then_with(|| match (self.pre, other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some((ak, an)), Some((bk, bn))) => {
                    ak.rank().cmp(&bk.rank()).then_with(|| an.cmp(&bn))
                }
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.pre {
            None => write!(f, "{}.{}.{}", self.major, self.minor, self.patch),
            Some((kind, num)) => write!(
                f,
                "{}.{}.{}-{}.{}",
                self.major,
                self.minor,
                self.patch,
                kind.as_str(),
                num
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionDecision {
    UpdateAvailable,
    UpToDate,
    RefusedDowngrade,
}

/// Checks a candidate version against the running version and highest previously seen floor.
pub fn evaluate_candidate(
    current: SemVer,
    candidate: SemVer,
    highest_seen: Option<SemVer>,
) -> VersionDecision {
    if let Some(floor) = highest_seen {
        if candidate < floor {
            return VersionDecision::RefusedDowngrade;
        }
    }
    match candidate.cmp(&current) {
        Ordering::Greater => VersionDecision::UpdateAvailable,
        Ordering::Equal => VersionDecision::UpToDate,
        Ordering::Less => VersionDecision::RefusedDowngrade,
    }
}
