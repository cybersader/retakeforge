use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::Serialize;

use super::hmac::BundleSalt;
use super::schema::{
    ArchKind, DiagCategory, DiagEvent, DiagEventKind, DiagLane, DiagOutcome, FeBundleInput,
    FeClockSyncSummary, IdDomain, LauncherKind, PlatformKind, SymptomTag, DIAG_SCHEMA_VERSION,
    MAX_FE_EVENTS_PER_BUNDLE, MAX_FE_RECTS_PER_BUNDLE, MAX_SYMPTOM_TAGS, MAX_WATCHED_TARGETS,
};

#[derive(Clone)]
pub struct FrozenSnapshot {
    pub freeze_id: u64,
    pub created_at: Instant,
    pub captured_day: String,
    pub captured_node_us: u64,
    pub launcher: LauncherKind,
    pub window_ms: u64,
    pub sticky_count: usize,
    pub stream_count: usize,
    pub rust_event_count: usize,
    pub rust_ndjson: String,
    pub bundle_suffix: String,
    pub dropped_by_category: BTreeMap<String, u64>,
    pub stream_shed_active: bool,
    pub recovered_mirrored: bool,
}

#[derive(Debug, Clone, Serialize)]
struct SerializedRustEvent {
    node_us: u64,
    lane: DiagLane,
    category: &'static str,
    kind: DiagEventKind,
    outcome: DiagOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    entity_domain: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    entity_hmac: Option<String>,
    metric_a: i64,
    metric_b: i64,
    metric_c: u32,
    flags: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct BundleManifest {
    pub schema_version: u32,
    pub format: &'static str,
    pub app_version: &'static str,
    pub launcher: LauncherKind,
    pub platform: PlatformKind,
    pub arch: ArchKind,
    pub captured_day: String,
    pub captured_node_us: u64,
    pub window_ms: u64,
    pub clock_sync: FeClockSyncSummary,
    pub counts: BundleCounts,
    pub bytes: BundleBytes,
    pub dropped_by_category: BTreeMap<String, u64>,
    pub stream_shed_active: bool,
    pub hmac_domain_version: u32,
    pub personal_files: u32,
    pub video_frames: u32,
    pub audio_samples: u32,
    pub screenshots: u32,
    pub symptoms: Vec<SymptomTag>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BundleCounts {
    pub rust_events: usize,
    pub rust_sticky: usize,
    pub rust_stream: usize,
    pub fe_events: usize,
    pub fe_rects: usize,
    pub skeleton_nodes: usize,
    pub total_events: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct BundleBytes {
    pub rust_ndjson: usize,
    pub fe_ndjson: usize,
    pub fe_rects_ndjson: usize,
    pub skeleton_json: usize,
    pub consent_json: usize,
    pub total_bytes: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct BundleConsent {
    pub tier: u8,
    pub local_only: bool,
    pub release_granted: bool,
    pub included_classes: [&'static str; 1],
    pub excluded_classes: [&'static str; 3],
    pub raw_logs_excluded: bool,
    pub media_excluded: bool,
    pub symptoms: Vec<SymptomTag>,
}

#[derive(Debug, Clone)]
pub struct WrittenBundle {
    pub bundle_name: String,
    pub bundle_dir: PathBuf,
    pub relative_path: String,
    pub total_events: usize,
    pub total_bytes: usize,
    pub file_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BundleWriteError {
    ValidationFailed,
    IoFailed,
}

pub fn validate_fe_input(fe: &FeBundleInput) -> Result<(), BundleWriteError> {
    if fe.events.len() > MAX_FE_EVENTS_PER_BUNDLE
        || fe.rects.len() > MAX_FE_RECTS_PER_BUNDLE
        || fe.skeleton.nodes.len() > MAX_WATCHED_TARGETS
        || fe.symptoms.len() > MAX_SYMPTOM_TAGS
    {
        return Err(BundleWriteError::ValidationFailed);
    }
    for ev in &fe.events {
        if !ev.a.is_finite() || !ev.b.is_finite() || !ev.c.is_finite() || !ev.d.is_finite() {
            return Err(BundleWriteError::ValidationFailed);
        }
    }
    for rect in &fe.rects {
        if !rect.x.is_finite()
            || !rect.y.is_finite()
            || !rect.w.is_finite()
            || !rect.h.is_finite()
            || !rect.dx.is_finite()
            || !rect.dy.is_finite()
        {
            return Err(BundleWriteError::ValidationFailed);
        }
    }
    for node in &fe.skeleton.nodes {
        if !node.x.is_finite() || !node.y.is_finite() || !node.w.is_finite() || !node.h.is_finite()
        {
            return Err(BundleWriteError::ValidationFailed);
        }
    }
    Ok(())
}

pub fn encode_rust_ndjson(
    events: &[DiagEvent],
    salt: &BundleSalt,
) -> Result<String, BundleWriteError> {
    let mut out = String::with_capacity(events.len() * 96);
    for ev in events {
        let (entity_domain, entity_hmac) = if ev.entity_domain == IdDomain::None {
            (None, None)
        } else {
            let domain = ev.entity_domain.as_str();
            (Some(domain), Some(salt.tag_u64(domain, ev.entity_raw_id)))
        };
        let row = SerializedRustEvent {
            node_us: ev.node_us,
            lane: ev.lane,
            category: ev.category.as_key(),
            kind: ev.kind,
            outcome: ev.outcome,
            entity_domain,
            entity_hmac,
            metric_a: ev.metric_a,
            metric_b: ev.metric_b,
            metric_c: ev.metric_c,
            flags: ev.flags,
        };
        let line = serde_json::to_string(&row).map_err(|_| BundleWriteError::IoFailed)?;
        out.push_str(&line);
        out.push('\n');
    }
    Ok(out)
}

struct StagingGuard {
    path: PathBuf,
    armed: bool,
}

impl StagingGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StagingGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

fn ensure_private_dir(path: &Path) -> Result<(), BundleWriteError> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(BundleWriteError::IoFailed);
        }
        return Ok(());
    }
    fs::create_dir_all(path).map_err(|_| BundleWriteError::IoFailed)?;
    let meta = fs::symlink_metadata(path).map_err(|_| BundleWriteError::IoFailed)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(BundleWriteError::IoFailed);
    }
    Ok(())
}

fn create_exclusive_dir(path: &Path) -> Result<(), BundleWriteError> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path).map_err(|_| BundleWriteError::IoFailed)
}

fn write_file_exclusive(path: &Path, bytes: &[u8]) -> Result<(), BundleWriteError> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path).map_err(|_| BundleWriteError::IoFailed)?;
    file.write_all(bytes)
        .map_err(|_| BundleWriteError::IoFailed)?;
    file.sync_all().map_err(|_| BundleWriteError::IoFailed)
}

pub fn write_rfbug_bundle(
    log_root: &Path,
    snapshot: &FrozenSnapshot,
    fe: &FeBundleInput,
) -> Result<WrittenBundle, BundleWriteError> {
    validate_fe_input(fe)?;
    if let Ok(meta) = fs::symlink_metadata(log_root) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(BundleWriteError::IoFailed);
        }
    }
    let reports_root = log_root.join("issue-reports");
    ensure_private_dir(&reports_root)?;

    let bundle_name = format!(
        "rfbug-{}-{}.rfbug",
        snapshot.captured_day, snapshot.bundle_suffix
    );
    let bundle_dir = reports_root.join(&bundle_name);
    if fs::symlink_metadata(&bundle_dir).is_ok() {
        return Err(BundleWriteError::IoFailed);
    }

    let stage_salt = BundleSalt::random().map_err(|_| BundleWriteError::IoFailed)?;
    let staging_dir = reports_root.join(format!(".staging-{}.tmp", stage_salt.bundle_suffix()));
    create_exclusive_dir(&staging_dir)?;
    let mut guard = StagingGuard::new(staging_dir.clone());

    let timeline_dir = staging_dir.join("timeline");
    let dom_dir = staging_dir.join("dom");
    create_exclusive_dir(&timeline_dir)?;
    create_exclusive_dir(&dom_dir)?;

    let rust_ndjson = &snapshot.rust_ndjson;
    let fe_ndjson = encode_ndjson(&fe.events)?;
    let fe_rects_ndjson = encode_ndjson(&fe.rects)?;
    let skeleton_json =
        serde_json::to_string_pretty(&fe.skeleton).map_err(|_| BundleWriteError::IoFailed)?;

    let mut dropped = snapshot.dropped_by_category.clone();
    merge_fe_drops(&mut dropped, &fe.dropped);

    let total_events = snapshot.rust_event_count + fe.events.len() + fe.rects.len();

    let consent = BundleConsent {
        tier: 2,
        local_only: true,
        release_granted: false,
        included_classes: ["C0"],
        excluded_classes: ["C1", "C2", "C3"],
        raw_logs_excluded: true,
        media_excluded: true,
        symptoms: fe.symptoms.clone(),
    };
    let consent_json =
        serde_json::to_string_pretty(&consent).map_err(|_| BundleWriteError::IoFailed)?;

    let content_bytes = rust_ndjson.len()
        + fe_ndjson.len()
        + fe_rects_ndjson.len()
        + skeleton_json.len()
        + consent_json.len();

    let manifest = BundleManifest {
        schema_version: DIAG_SCHEMA_VERSION,
        format: "retakeforge.rfbug.v1",
        app_version: env!("CARGO_PKG_VERSION"),
        launcher: snapshot.launcher,
        platform: PlatformKind::current(),
        arch: ArchKind::current(),
        captured_day: snapshot.captured_day.clone(),
        captured_node_us: snapshot.captured_node_us,
        window_ms: snapshot.window_ms,
        clock_sync: fe.clock_sync,
        counts: BundleCounts {
            rust_events: snapshot.rust_event_count,
            rust_sticky: snapshot.sticky_count,
            rust_stream: snapshot.stream_count,
            fe_events: fe.events.len(),
            fe_rects: fe.rects.len(),
            skeleton_nodes: fe.skeleton.nodes.len(),
            total_events,
        },
        bytes: BundleBytes {
            rust_ndjson: rust_ndjson.len(),
            fe_ndjson: fe_ndjson.len(),
            fe_rects_ndjson: fe_rects_ndjson.len(),
            skeleton_json: skeleton_json.len(),
            consent_json: consent_json.len(),
            total_bytes: content_bytes,
        },
        dropped_by_category: dropped,
        stream_shed_active: snapshot.stream_shed_active,
        hmac_domain_version: 1,
        personal_files: 0,
        video_frames: 0,
        audio_samples: 0,
        screenshots: 0,
        symptoms: fe.symptoms.clone(),
    };
    let manifest_json =
        serde_json::to_string_pretty(&manifest).map_err(|_| BundleWriteError::IoFailed)?;

    // Write payload files first and manifest.json last inside the private staging directory.
    write_file_exclusive(&timeline_dir.join("rust.ndjson"), rust_ndjson.as_bytes())?;
    write_file_exclusive(&timeline_dir.join("fe.ndjson"), fe_ndjson.as_bytes())?;
    write_file_exclusive(
        &timeline_dir.join("fe_rects.ndjson"),
        fe_rects_ndjson.as_bytes(),
    )?;
    write_file_exclusive(&dom_dir.join("skeleton.json"), skeleton_json.as_bytes())?;
    write_file_exclusive(&staging_dir.join("consent.json"), consent_json.as_bytes())?;
    write_file_exclusive(&staging_dir.join("manifest.json"), manifest_json.as_bytes())?;

    // Reject an existing destination right before atomic rename.
    if fs::symlink_metadata(&bundle_dir).is_ok() {
        return Err(BundleWriteError::IoFailed);
    }
    fs::rename(&staging_dir, &bundle_dir).map_err(|_| BundleWriteError::IoFailed)?;
    guard.disarm();

    let total_bytes = content_bytes + manifest_json.len();

    Ok(WrittenBundle {
        relative_path: format!("issue-reports/{bundle_name}"),
        bundle_name,
        bundle_dir,
        total_events,
        total_bytes,
        file_count: 6,
    })
}

fn encode_ndjson<T: Serialize>(items: &[T]) -> Result<String, BundleWriteError> {
    let mut out = String::with_capacity(items.len() * 80);
    for item in items {
        let line = serde_json::to_string(item).map_err(|_| BundleWriteError::IoFailed)?;
        out.push_str(&line);
        out.push('\n');
    }
    Ok(out)
}

fn merge_fe_drops(target: &mut BTreeMap<String, u64>, dropped: &super::schema::FeDroppedCounts) {
    let pairs = [
        (DiagCategory::FrameStrip, dropped.frame_strip),
        (DiagCategory::LayoutRect, dropped.layout_rect),
        (DiagCategory::InputPointer, dropped.input_pointer),
        (DiagCategory::UiAction, dropped.ui_action),
        (DiagCategory::StateTransition, dropped.state_transition),
        (DiagCategory::IpcDelay, dropped.ipc_delay),
        (DiagCategory::DiagMeta, dropped.diag_meta),
    ];
    for (cat, count) in pairs {
        if count > 0 {
            *target.entry(cat.as_key().to_string()).or_insert(0) += count;
        }
    }
}
