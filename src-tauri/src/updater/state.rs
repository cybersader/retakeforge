//! Durable updater ledger (`<data_dir>/updates/state.json`) and safe apply handoff.

use super::manifest::release_artifact_filename;
use super::semver::{evaluate_candidate, SemVer, VersionDecision};
use super::verify::hash_file_streaming;
use super::UpdaterError;
use crate::settings::UpdateChannel;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Bumped when verification gets stricter. Records written under an older policy are not trusted.
/// Policy 1 ties every installer to the version in its signed filename.
const VERIFICATION_POLICY: u32 = 1;

static LEDGER_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateSourceKind {
    GitHubReleases,
    VenueMirror,
    LocalBundle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StagedUpdate {
    pub version: String,
    pub channel: UpdateChannel,
    pub platform: String,
    pub artifact_filename: String,
    pub staged_path: String,
    pub sha256: String,
    pub bytes: u64,
    pub verified_at_utc: String,
    pub source_kind: UpdateSourceKind,
    pub notes: String,
    #[serde(default)]
    pub apply_after_practice: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastCheckRecord {
    pub checked_at_utc: String,
    pub channel: UpdateChannel,
    pub source_kind: UpdateSourceKind,
    pub manifest_version: String,
    pub update_available: bool,
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdaterLedger {
    /// Missing in files written by 0.1.0-alpha.5 and earlier, which reads as 0.
    #[serde(default)]
    verification_policy: u32,
    #[serde(default)]
    pub highest_seen_version: Option<String>,
    #[serde(default)]
    pub previous_version: Option<String>,
    #[serde(default)]
    pub staged: Option<StagedUpdate>,
    #[serde(default)]
    pub last_check: Option<LastCheckRecord>,
}

impl Default for UpdaterLedger {
    fn default() -> Self {
        Self {
            verification_policy: VERIFICATION_POLICY,
            highest_seen_version: None,
            previous_version: None,
            staged: None,
            last_check: None,
        }
    }
}

impl UpdaterLedger {
    pub fn state_path(data_dir: &Path) -> PathBuf {
        data_dir.join("updates").join("state.json")
    }

    pub fn load(data_dir: &Path) -> Self {
        let path = Self::state_path(data_dir);
        let Ok(raw) = fs::read_to_string(&path) else {
            return Self::default();
        };
        let mut ledger: Self = serde_json::from_str(&raw).unwrap_or_default();
        if ledger.verification_policy < VERIFICATION_POLICY {
            // An older app may have staged a relabelled installer and raised the floor with it.
            // The running version still blocks downgrades, so both can be dropped safely.
            ledger.staged = None;
            ledger.highest_seen_version = None;
            ledger.verification_policy = VERIFICATION_POLICY;
        }
        ledger
    }

    /// Applies one change to the latest saved ledger. Every writer must use this, because a slow
    /// download can overlap a USB update, and saving an old copy would undo the newer record.
    pub fn update(
        data_dir: &Path,
        change: impl FnOnce(&mut Self) -> Result<(), UpdaterError>,
    ) -> Result<Self, UpdaterError> {
        let _guard = LEDGER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = data_dir.join("updates");
        fs::create_dir_all(&dir).map_err(|e| UpdaterError::Io(e.to_string()))?;
        let lock_file =
            File::create(dir.join(".state.lock")).map_err(|e| UpdaterError::Io(e.to_string()))?;
        // Also covers a second app process. Filesystems without locks keep the in-process guard.
        let _ = lock_file.lock();
        let mut ledger = Self::load(data_dir);
        change(&mut ledger)?;
        ledger.save(data_dir)?;
        Ok(ledger)
    }

    /// Records a verified installer, unless a newer one was recorded while it was downloading.
    pub fn commit_staged(
        data_dir: &Path,
        current_version: &str,
        staged: &StagedUpdate,
    ) -> Result<Self, UpdaterError> {
        Self::update(data_dir, |ledger| {
            ledger.require_newer(&staged.version, current_version)?;
            ledger.record_staged(staged.clone());
            Ok(())
        })
    }

    fn require_newer(&self, version: &str, current_version: &str) -> Result<SemVer, UpdaterError> {
        let current = SemVer::parse(current_version).map_err(UpdaterError::ManifestInvalid)?;
        let candidate = SemVer::parse(version).map_err(UpdaterError::ManifestInvalid)?;
        let floor = self
            .highest_seen_version
            .as_deref()
            .and_then(|v| SemVer::parse(v).ok());
        match evaluate_candidate(current, candidate, floor) {
            VersionDecision::UpdateAvailable => Ok(candidate),
            VersionDecision::UpToDate => Err(UpdaterError::AlreadyUpToDate(version.to_string())),
            VersionDecision::RefusedDowngrade => Err(UpdaterError::DowngradeRefused {
                candidate: version.to_string(),
                floor: floor.unwrap_or(current).to_string(),
            }),
        }
    }

    pub fn save(&self, data_dir: &Path) -> Result<(), UpdaterError> {
        let dir = data_dir.join("updates");
        fs::create_dir_all(&dir).map_err(|e| UpdaterError::Io(e.to_string()))?;
        let tmp = dir.join(".state.json.tmp");
        let final_path = Self::state_path(data_dir);
        let json =
            serde_json::to_string_pretty(self).map_err(|e| UpdaterError::Io(e.to_string()))?;
        {
            let mut f = File::create(&tmp).map_err(|e| UpdaterError::Io(e.to_string()))?;
            f.write_all(json.as_bytes())
                .map_err(|e| UpdaterError::Io(e.to_string()))?;
            f.sync_all().map_err(|e| UpdaterError::Io(e.to_string()))?;
        }
        fs::rename(&tmp, &final_path).map_err(|e| UpdaterError::Io(e.to_string()))?;
        Ok(())
    }

    pub fn bump_floor(&mut self, version: &str) {
        let Ok(candidate) = SemVer::parse(version) else {
            return;
        };
        let keep = self
            .highest_seen_version
            .as_deref()
            .and_then(|v| SemVer::parse(v).ok())
            .is_none_or(|existing| candidate > existing);
        if keep {
            self.highest_seen_version = Some(candidate.to_string());
        }
    }

    pub fn record_staged(&mut self, staged: StagedUpdate) {
        self.bump_floor(&staged.version);
        self.staged = Some(staged);
    }

    pub fn discard_staged(&mut self, data_dir: &Path) -> Result<(), UpdaterError> {
        if let Some(staged) = self.staged.take() {
            let p = PathBuf::from(&staged.staged_path);
            let staging_root = data_dir.join("updates").join("staging");
            if p.starts_with(&staging_root) && p.exists() {
                let _ = fs::remove_file(&p);
            }
        }
        self.save(data_dir)
    }

    /// Re-verifies the staged artifact's SHA-256 on disk before apply (prevents TOCTOU tampering),
    /// and that it is still newer than the running app, which may have been updated by hand since.
    pub fn verify_staged_integrity(
        &self,
        current_version: &str,
        platform: &str,
    ) -> Result<&StagedUpdate, UpdaterError> {
        let staged = self
            .staged
            .as_ref()
            .ok_or_else(|| UpdaterError::ManifestInvalid("No staged update available.".into()))?;
        let version = self.require_newer(&staged.version, current_version)?;
        if staged.platform != platform
            || release_artifact_filename(platform, version).as_deref()
                != Some(staged.artifact_filename.as_str())
        {
            return Err(UpdaterError::ReleaseMismatch(
                "The waiting installer is not for this computer.".into(),
            ));
        }
        let path = Path::new(&staged.staged_path);
        if !path.exists() {
            return Err(UpdaterError::ArtifactMissing(
                staged.artifact_filename.clone(),
            ));
        }
        let (actual_sha, actual_bytes) = hash_file_streaming(path)?;
        if actual_bytes != staged.bytes || !actual_sha.eq_ignore_ascii_case(&staged.sha256) {
            return Err(UpdaterError::ChecksumMismatch {
                expected: staged.sha256.clone(),
                actual: actual_sha,
            });
        }
        Ok(staged)
    }
}
