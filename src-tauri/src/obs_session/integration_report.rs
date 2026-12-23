//! Manual, observational OBS integration report. No setup or capture authority lives here.
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    connection::{ConnectFailure, ObsSessionHub},
    digest::EvidenceDigest,
    evidence::{
        collect_evidence_with_policy, CollectionPolicy, CollectionTruncation, Evidence,
        ObsEvidenceSnapshot,
    },
    transport::{ObsReadTransport, ObsSensitiveString, ObsVersionRecord, ProductionObsTransport},
};

const DEADLINE: Duration = Duration::from_secs(20);
const BASELINE_TTL: Duration = Duration::from_secs(600);
const LABEL_LIMIT: usize = 120;

/// A proposal only. A qualified profile requires a binding and qualification receipt, neither
/// of which this type can contain.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureProfileDraft {
    pub schema_version: u32,
    pub roles: Vec<DraftRole>,
    pub filter_intent: IntentState,
    pub track_intent: IntentState,
    pub adapter_intent: IntentState,
    pub filename_intent: IntentState,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftRole {
    pub role_id: String,
    pub media_kind: &'static str,
    pub source_uuid_hint: Option<String>,
    pub source_name_hint: Option<String>,
    pub requirement: &'static str,
    pub confirmed: bool,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IntentState {
    Unresolved,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CompatibilityManifest {
    schema_version: u32,
    entries: Vec<CompatibilityEntry>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CompatibilityEntry {
    obs_version: String,
    websocket_version: String,
    rpc_version: u32,
    platform_package: String,
    adapter_protocol: String,
    adapter_build: String,
    fixture_digest: String,
    operation: String,
}
const MANIFEST: &str = r#"{"schemaVersion":1,"entries":[]}"#;
fn qualified_operation(
    manifest: &str,
    obs: &str,
    websocket: &str,
    rpc: u32,
    platform_package: &str,
    adapter_protocol: &str,
    build: &str,
    fixture_digest: &str,
    operation: &str,
) -> bool {
    let Ok(manifest) = serde_json::from_str::<CompatibilityManifest>(manifest) else {
        return false;
    };
    manifest.schema_version == 1
        && !platform_package.is_empty()
        && !adapter_protocol.is_empty()
        && !build.is_empty()
        && !fixture_digest.is_empty()
        && manifest.entries.iter().any(|entry| {
            entry.obs_version == obs
                && entry.websocket_version == websocket
                && entry.rpc_version == rpc
                && entry.platform_package == platform_package
                && entry.adapter_protocol == adapter_protocol
                && entry.adapter_build == build
                && entry.fixture_digest == fixture_digest
                && entry.operation == operation
        })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportField<T: Serialize> {
    pub state: &'static str,
    pub value: Option<T>,
}
fn field<T: Serialize, U>(evidence: &Evidence<U>, project: impl FnOnce(&U) -> T) -> ReportField<T> {
    ReportField {
        state: evidence.state_name(),
        value: evidence.observed().map(project),
    }
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionView {
    pub obs: String,
    pub websocket: String,
    pub rpc: u32,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InputView {
    pub uuid: String,
    pub name: String,
    pub kind: String,
    pub audio_tracks: ReportField<Vec<u8>>,
    pub filters: ReportField<Vec<FilterView>>,
    pub suggested_role: Option<&'static str>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FilterView {
    pub name: String,
    pub kind: String,
    pub enabled: bool,
    pub uuid_state: &'static str,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputView {
    pub name: String,
    pub kind: String,
    pub active: bool,
    pub status_state: &'static str,
    pub settings_state: &'static str,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterView {
    pub key: &'static str,
    pub presence_state: &'static str,
    pub build_state: &'static str,
    pub capability_state: &'static str,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TruncationView {
    pub inputs: bool,
    pub outputs: bool,
    pub filters: bool,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IntegrationReport {
    pub status: &'static str,
    pub comparison: &'static str,
    pub comparison_token: Option<String>,
    pub collected_at: String,
    pub version: ReportField<VersionView>,
    pub profile: ReportField<String>,
    pub collection: ReportField<String>,
    pub inputs: ReportField<Vec<InputView>>,
    pub outputs: ReportField<Vec<OutputView>>,
    pub adapters: Vec<AdapterView>,
    pub truncation: TruncationView,
    pub draft: CaptureProfileDraft,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportResult {
    pub status: &'static str,
    pub report: Option<IntegrationReport>,
}
impl ReportResult {
    fn state(status: &'static str) -> Self {
        Self {
            status,
            report: None,
        }
    }
}

fn label(text: &ObsSensitiveString) -> String {
    bounded(text.as_str())
}
fn bounded(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(LABEL_LIMIT)
        .collect()
}
fn safe_kind(kind: &str) -> String {
    if kind.len() <= 80
        && !kind.is_empty()
        && kind
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b':'))
    {
        kind.to_string()
    } else {
        "unknown".to_string()
    }
}
fn safe_uuid(uuid: &str) -> Option<String> {
    (uuid.len() == 36
        && uuid.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        }))
    .then(|| uuid.to_string())
}
fn role(kind: &str) -> Option<(&'static str, &'static str)> {
    match kind {
        "v4l2_input" | "dshow_input" | "av_capture_input" => Some(("camera", "video")),
        "monitor_capture"
        | "xshm_input"
        | "pipewire-screen-capture-source"
        | "display_capture"
        | "screen_capture" => Some(("screen", "video")),
        "wasapi_input_capture" | "pulse_input_capture" | "coreaudio_input_capture" => {
            Some(("microphone", "audio"))
        }
        "wasapi_output_capture" | "pulse_output_capture" | "coreaudio_output_capture" => {
            Some(("desktop-audio", "audio"))
        }
        _ => None,
    }
}
fn draft(snapshot: &ObsEvidenceSnapshot) -> CaptureProfileDraft {
    let roles = snapshot
        .collection
        .inputs
        .observed()
        .into_iter()
        .flatten()
        .filter_map(|input| {
            role(&input.unversioned_kind).map(|(role_id, media_kind)| DraftRole {
                role_id: role_id.to_string(),
                media_kind,
                source_uuid_hint: safe_uuid(&input.uuid),
                source_name_hint: Some(label(&input.name_hint)),
                requirement: "optional",
                confirmed: false,
            })
        })
        .collect();
    CaptureProfileDraft {
        schema_version: 1,
        roles,
        filter_intent: IntentState::Unresolved,
        track_intent: IntentState::Unresolved,
        adapter_intent: IntentState::Unresolved,
        filename_intent: IntentState::Unresolved,
    }
}
fn project(
    snapshot: &ObsEvidenceSnapshot,
    truncation: CollectionTruncation,
    comparison: &'static str,
    token: Option<String>,
) -> IntegrationReport {
    let incomplete = !complete_observation(snapshot, truncation);
    let draft = draft(snapshot);
    IntegrationReport {
        status: if incomplete { "partial" } else { "observed" },
        comparison,
        comparison_token: token,
        collected_at: chrono::Utc::now().to_rfc3339(),
        version: field(&snapshot.version, |v| VersionView {
            obs: safe_kind(&v.obs_version),
            websocket: safe_kind(&v.websocket_version),
            rpc: v.rpc_version,
        }),
        profile: field(&snapshot.profile.list, |v| label(&v.current)),
        collection: field(&snapshot.collection.list, |v| label(&v.current)),
        inputs: field(&snapshot.collection.inputs, |inputs| {
            inputs
                .iter()
                .map(|v| InputView {
                    uuid: safe_uuid(&v.uuid).unwrap_or_default(),
                    name: label(&v.name_hint),
                    kind: safe_kind(&v.kind),
                    audio_tracks: field(&v.audio_tracks, |tracks| {
                        tracks
                            .iter()
                            .enumerate()
                            .filter_map(|(n, enabled)| enabled.then_some((n + 1) as u8))
                            .collect()
                    }),
                    filters: field(&v.filters, |filters| {
                        filters
                            .iter()
                            .map(|f| FilterView {
                                name: label(&f.name),
                                kind: safe_kind(&f.kind),
                                enabled: f.enabled,
                                uuid_state: f.uuid.state_name(),
                            })
                            .collect()
                    }),
                    suggested_role: role(&v.unversioned_kind).map(|(id, _)| id),
                })
                .collect()
        }),
        outputs: field(&snapshot.outputs, |outputs| {
            outputs
                .iter()
                .map(|v| OutputView {
                    name: label(&v.name),
                    kind: safe_kind(&v.kind),
                    // GetOutputStatus follows GetOutputList and can observe a transition.
                    active: v.status.observed().map_or(v.active, |status| status.active),
                    status_state: v.status.state_name(),
                    settings_state: v.settings.state_name(),
                })
                .collect()
        }),
        adapters: snapshot
            .adapters
            .iter()
            .map(|v| AdapterView {
                key: v.key,
                presence_state: v.vendor_presence.state_name(),
                build_state: v.package_build.state_name(),
                capability_state: "not-attempted",
            })
            .collect(),
        truncation: TruncationView {
            inputs: truncation.inputs,
            outputs: truncation.outputs,
            filters: truncation.filters,
        },
        draft,
    }
}
// The profile digest covers output settings, but deliberately excludes volatile output status.
// A failed required status read still makes this observation incomplete, never a new baseline.
// Permanently unsupported filter UUID/build/capability axes are not required report reads.
fn complete_observation(snapshot: &ObsEvidenceSnapshot, truncation: CollectionTruncation) -> bool {
    snapshot.profile.fingerprint.complete
        && snapshot.collection.fingerprint.complete
        && snapshot.version.observed().is_some()
        && snapshot.outputs.observed().is_some_and(|outputs| {
            outputs
                .iter()
                .all(|output| output.status.observed().is_some())
        })
        && !truncation.inputs
        && !truncation.outputs
        && !truncation.filters
}

// Compare full digests and the full observed OBS/WebSocket/RPC tuple, never display prefixes.
fn compare(
    previous: &Baseline,
    snapshot: &ObsEvidenceSnapshot,
    opening: &(Option<String>, Option<String>),
    complete: bool,
) -> &'static str {
    if opening.0.as_deref() != Some(previous.profile_name.as_str())
        || opening.1.as_deref() != Some(previous.collection_name.as_str())
    {
        "context-changed"
    } else if !complete {
        "indeterminate"
    } else if previous.profile_digest != snapshot.profile.fingerprint.digest
        || previous.collection_digest != snapshot.collection.fingerprint.digest
        || snapshot
            .version
            .observed()
            .is_some_and(|version| previous.version != version_tuple(version))
    {
        "changes-detected"
    } else {
        "no-change-detected"
    }
}
fn version_tuple(version: &ObsVersionRecord) -> (String, String, u32) {
    (
        version.obs_version.clone(),
        version.websocket_version.clone(),
        version.rpc_version,
    )
}
fn baseline_valid(baseline: &Baseline, generation: u64, credential_identity: &[u8; 32]) -> bool {
    baseline.at.elapsed() < BASELINE_TTL
        && baseline.generation == generation
        && &baseline.credential_identity == credential_identity
}
struct Baseline {
    token: String,
    at: Instant,
    generation: u64,
    credential_identity: [u8; 32],
    profile_name: String,
    collection_name: String,
    profile_digest: EvidenceDigest,
    collection_digest: EvidenceDigest,
    version: (String, String, u32),
}
pub struct IntegrationReportService {
    hub: Arc<ObsSessionHub>,
    busy: tokio::sync::Semaphore,
    baseline: Mutex<Option<Baseline>>,
    salt: [u8; 32],
    rtmp_port: u16,
}
impl IntegrationReportService {
    pub fn new(hub: Arc<ObsSessionHub>, rtmp_port: u16) -> Self {
        let mut salt = [0; 32];
        getrandom::fill(&mut salt).expect("OS randomness is required for comparison tokens");
        Self {
            hub,
            busy: tokio::sync::Semaphore::new(1),
            baseline: Mutex::new(None),
            salt,
            rtmp_port,
        }
    }
    fn credential_identity(&self, password: &Option<String>) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(self.salt);
        hash.update(password.as_deref().unwrap_or("").as_bytes());
        hash.finalize().into()
    }
    pub async fn inspect(
        &self,
        password: Option<String>,
        comparison_token: Option<String>,
    ) -> ReportResult {
        let Ok(_permit) = self.busy.try_acquire() else {
            return ReportResult::state("busy");
        };
        let generation = self.hub.credential_generation();
        let identity = self.credential_identity(&password);
        let observed = tokio::time::timeout(DEADLINE, async {
            let transport =
                ProductionObsTransport::connect_for_report(&self.hub, password, self.rtmp_port)
                    .await?;
            Ok::<_, ConnectFailure>(self.observe(&transport).await)
        })
        .await;
        match observed {
            Err(_) => ReportResult::state("timeout"),
            Ok(Err(ConnectFailure::Auth)) => ReportResult::state("authentication-required"),
            Ok(Err(ConnectFailure::Timeout)) => ReportResult::state("timeout"),
            Ok(Err(_)) => ReportResult::state("unavailable"),
            Ok(Ok((snapshot, truncation, opening, closing))) => {
                if generation != self.hub.credential_generation()
                    || opening != closing
                    || opening.0.is_none()
                    || opening.1.is_none()
                    || snapshot.profile.list.observed().map(|v| v.current.as_str())
                        != opening.0.as_deref()
                    || snapshot
                        .collection
                        .list
                        .observed()
                        .map(|v| v.current.as_str())
                        != opening.1.as_deref()
                {
                    return ReportResult::state("stale");
                }
                let (comparison, next_token) = self.compare_and_remember(
                    &snapshot,
                    truncation,
                    &opening,
                    generation,
                    identity,
                    comparison_token.as_deref(),
                );
                ReportResult {
                    status: "report",
                    report: Some(project(&snapshot, truncation, comparison, next_token)),
                }
            }
        }
    }
    fn compare_and_remember(
        &self,
        snapshot: &ObsEvidenceSnapshot,
        truncation: CollectionTruncation,
        opening: &(Option<String>, Option<String>),
        generation: u64,
        identity: [u8; 32],
        comparison_token: Option<&str>,
    ) -> (&'static str, Option<String>) {
        let complete = complete_observation(snapshot, truncation)
            && opening.0.is_some()
            && opening.1.is_some();
        let mut comparison = "not-compared";
        let mut next_token = None;
        if let Ok(mut slot) = self.baseline.lock() {
            if slot
                .as_ref()
                .is_some_and(|b| !baseline_valid(b, generation, &identity))
            {
                *slot = None;
            }
            if let Some(previous) = slot
                .as_ref()
                .filter(|b| comparison_token == Some(b.token.as_str()))
            {
                comparison = compare(previous, snapshot, opening, complete);
            }
            if complete {
                if let (Some(version), Some(profile_name), Some(collection_name)) = (
                    snapshot.version.observed(),
                    opening.0.as_ref(),
                    opening.1.as_ref(),
                ) {
                    let mut raw = [0u8; 32];
                    if getrandom::fill(&mut raw).is_ok() {
                        let token = raw.iter().map(|b| format!("{b:02x}")).collect::<String>();
                        *slot = Some(Baseline {
                            token: token.clone(),
                            at: Instant::now(),
                            generation,
                            credential_identity: identity,
                            profile_name: profile_name.clone(),
                            collection_name: collection_name.clone(),
                            profile_digest: snapshot.profile.fingerprint.digest.clone(),
                            collection_digest: snapshot.collection.fingerprint.digest.clone(),
                            version: version_tuple(version),
                        });
                        next_token = Some(token);
                    }
                }
            }
        }
        (comparison, next_token)
    }
    async fn observe(
        &self,
        transport: &dyn ObsReadTransport,
    ) -> (
        ObsEvidenceSnapshot,
        CollectionTruncation,
        (Option<String>, Option<String>),
        (Option<String>, Option<String>),
    ) {
        let opening = context(transport).await;
        let (snapshot, truncation) = collect_evidence_with_policy(
            transport,
            CollectionPolicy {
                skip_vendor: true,
                max_inputs: Some(64),
                max_outputs: Some(32),
                max_filters: Some(256),
            },
        )
        .await;
        let closing = context(transport).await;
        (snapshot, truncation, opening, closing)
    }
}
async fn context(transport: &dyn ObsReadTransport) -> (Option<String>, Option<String>) {
    let profile = transport
        .profile_list()
        .await
        .ok()
        .map(|v| v.current.as_str().to_string());
    let collection = transport
        .scene_collection_list()
        .await
        .ok()
        .map(|v| v.current.as_str().to_string());
    (profile, collection)
}
#[tauri::command]
pub async fn obs_integration_report(
    password: Option<String>,
    comparison_token: Option<String>,
    state: tauri::State<'_, crate::AppState>,
) -> Result<ReportResult, &'static str> {
    Ok(state
        .obs_integration_report
        .inspect(password, comparison_token)
        .await)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_manifest_never_qualifies_and_exact_axes_required() {
        let matches = |manifest, obs, build| {
            qualified_operation(
                manifest,
                obs,
                "5",
                1,
                "linux-flatpak",
                "v1",
                build,
                "fixture-digest",
                "start",
            )
        };
        assert!(!matches(MANIFEST, "31", "a"));
        assert!(!matches("garbage", "31", "a"));
        assert!(!matches(r#"{"schemaVersion":2,"entries":[]}"#, "31", "a"));
        let exact = r#"{"schemaVersion":1,"entries":[{"obsVersion":"31","websocketVersion":"5","rpcVersion":1,"platformPackage":"linux-flatpak","adapterProtocol":"v1","adapterBuild":"a","fixtureDigest":"fixture-digest","operation":"start"}]}"#;
        assert!(matches(exact, "31", "a"));
        assert!(!matches(exact, "31.1", "a"));
        assert!(!matches(exact, "31", "b"));
        assert!(!qualified_operation(
            exact,
            "31",
            "5",
            1,
            "linux-native",
            "v1",
            "a",
            "fixture-digest",
            "start"
        ));
        assert!(!qualified_operation(
            exact,
            "31",
            "5",
            1,
            "linux-flatpak",
            "v1",
            "a",
            "",
            "start"
        ));
    }
    #[tokio::test]
    async fn caps_limit_dependent_reads_and_never_complete_subset_fingerprints() {
        let mut fake = super::super::test_support::FakeObsReadTransport::fixture();
        let source = fake.inputs.as_ref().unwrap()[0].clone();
        fake.inputs = Ok(vec![source; 65]);
        let output = fake.outputs.as_ref().unwrap()[0].clone();
        fake.outputs = Ok(vec![output; 33]);
        let (snapshot, truncated) = collect_evidence_with_policy(
            &fake,
            CollectionPolicy {
                skip_vendor: true,
                max_inputs: Some(64),
                max_outputs: Some(32),
                max_filters: Some(256),
            },
        )
        .await;
        assert!(truncated.inputs && truncated.outputs);
        assert!(
            !snapshot.collection.fingerprint.complete && !snapshot.profile.fingerprint.complete
        );
        let calls = fake.calls();
        assert_eq!(
            calls
                .iter()
                .filter(|call| call.starts_with("input-settings:"))
                .count(),
            64
        );
        assert_eq!(
            calls
                .iter()
                .filter(|call| call.starts_with("output-settings:"))
                .count(),
            32
        );
        assert!(!calls.iter().any(|call| call.contains("vendor")));
        let result = project(&snapshot, truncated, "not-compared", None);
        assert_eq!(result.status, "partial");
    }
    #[tokio::test]
    async fn filter_cap_marks_partial_and_stops_followup_filter_lists() {
        let mut fake = super::super::test_support::FakeObsReadTransport::fixture();
        let input = fake.inputs.as_ref().unwrap()[0].clone();
        fake.inputs = Ok(vec![input.clone(), input]);
        let key = fake.filters.keys().next().unwrap().clone();
        let filter = fake.filters.get(&key).unwrap().as_ref().unwrap()[0].clone();
        fake.filters.insert(key, Ok(vec![filter; 257]));
        let (snapshot, truncation) = collect_evidence_with_policy(
            &fake,
            CollectionPolicy {
                skip_vendor: true,
                max_inputs: Some(64),
                max_outputs: Some(32),
                max_filters: Some(256),
            },
        )
        .await;
        assert!(truncation.filters);
        assert!(!snapshot.collection.fingerprint.complete);
        assert_eq!(
            fake.calls()
                .iter()
                .filter(|c| c.starts_with("source-filters:"))
                .count(),
            1
        );
        assert_eq!(
            snapshot.collection.inputs.observed().unwrap()[0]
                .filters
                .observed()
                .unwrap()
                .len(),
            256
        );
    }
    #[tokio::test]
    async fn full_digest_comparison_distinguishes_change_context_and_gaps() {
        let first = collect_evidence_with_policy(
            &super::super::test_support::FakeObsReadTransport::fixture(),
            CollectionPolicy {
                skip_vendor: true,
                max_inputs: Some(64),
                max_outputs: Some(32),
                max_filters: Some(256),
            },
        )
        .await
        .0;
        let names = (
            Some("Private Profile Label".to_string()),
            Some("Private Collection Label".to_string()),
        );
        let baseline = Baseline {
            token: "opaque".into(),
            at: Instant::now(),
            generation: 0,
            credential_identity: [0; 32],
            profile_name: names.0.clone().unwrap(),
            collection_name: names.1.clone().unwrap(),
            profile_digest: first.profile.fingerprint.digest.clone(),
            collection_digest: first.collection.fingerprint.digest.clone(),
            version: version_tuple(first.version.observed().unwrap()),
        };
        assert!(baseline_valid(&baseline, 0, &[0; 32]));
        assert!(!baseline_valid(&baseline, 1, &[0; 32]));
        assert!(!baseline_valid(&baseline, 0, &[1; 32]));
        let expired = Baseline {
            at: Instant::now() - BASELINE_TTL,
            ..baseline
        };
        assert!(!baseline_valid(&expired, 0, &[0; 32]));
        let baseline = Baseline {
            at: Instant::now(),
            ..expired
        };
        assert_eq!(
            compare(&baseline, &first, &names, true),
            "no-change-detected"
        );
        assert_eq!(compare(&baseline, &first, &names, false), "indeterminate");
        assert_eq!(
            compare(
                &baseline,
                &first,
                &(Some("other".into()), names.1.clone()),
                true
            ),
            "context-changed"
        );
        let mut modified = super::super::test_support::FakeObsReadTransport::fixture();
        modified
            .tracks
            .values_mut()
            .next()
            .unwrap()
            .as_mut()
            .unwrap()[1] = true;
        let second = collect_evidence_with_policy(
            &modified,
            CollectionPolicy {
                skip_vendor: true,
                max_inputs: Some(64),
                max_outputs: Some(32),
                max_filters: Some(256),
            },
        )
        .await
        .0;
        assert_eq!(
            compare(&baseline, &second, &names, true),
            "changes-detected"
        );
        for axis in 0..3 {
            let mut upgraded = super::super::test_support::FakeObsReadTransport::fixture();
            let version = upgraded.version.as_mut().unwrap();
            match axis {
                0 => version.obs_version = "32.0.0".into(),
                1 => version.websocket_version = "5.7.0".into(),
                _ => version.rpc_version = 2,
            }
            let upgraded = collect_evidence_with_policy(
                &upgraded,
                CollectionPolicy {
                    skip_vendor: true,
                    ..CollectionPolicy::default()
                },
            )
            .await
            .0;
            assert_eq!(
                first.profile.fingerprint.digest,
                upgraded.profile.fingerprint.digest
            );
            assert_eq!(
                first.collection.fingerprint.digest,
                upgraded.collection.fingerprint.digest
            );
            assert_eq!(
                compare(&baseline, &upgraded, &names, true),
                "changes-detected"
            );
        }
        assert_eq!(
            project(
                &first,
                CollectionTruncation::default(),
                "not-compared",
                None
            )
            .status,
            "observed"
        );
        assert!(first.collection.scene_membership.observed().is_none());
        assert!(first
            .adapters
            .iter()
            .all(|adapter| adapter.vendor_presence.state_name() == "not-attempted"));
    }
    #[tokio::test]
    async fn dedicated_output_status_supersedes_stale_inventory_in_both_directions() {
        let mut fake = super::super::test_support::FakeObsReadTransport::fixture();
        for active in [true, false] {
            fake.outputs.as_mut().unwrap()[0].active = !active;
            let status = fake.output_status.values_mut().next().unwrap();
            status.as_mut().unwrap().active = active;
            let (snapshot, truncation) =
                collect_evidence_with_policy(&fake, CollectionPolicy::default()).await;
            let report = project(&snapshot, truncation, "not-compared", None);
            let outputs = report.outputs.value.unwrap();
            assert_eq!(outputs[0].status_state, "observed");
            assert_eq!(outputs[0].active, active);
        }
    }

    #[tokio::test]
    async fn failed_output_status_cannot_replace_complete_baseline() {
        let service = IntegrationReportService::new(Arc::new(ObsSessionHub::new()), 1935);
        let policy = CollectionPolicy {
            skip_vendor: true,
            ..CollectionPolicy::default()
        };
        let (first, truncation) = collect_evidence_with_policy(
            &super::super::test_support::FakeObsReadTransport::fixture(),
            policy,
        )
        .await;
        let names = (
            Some("Private Profile Label".to_string()),
            Some("Private Collection Label".to_string()),
        );
        let identity = [0; 32];
        let (comparison, token) =
            service.compare_and_remember(&first, truncation, &names, 0, identity, None);
        assert_eq!(comparison, "not-compared");
        let token = token.expect("complete observation establishes baseline");

        let mut failed = super::super::test_support::FakeObsReadTransport::fixture();
        failed.outputs.as_mut().unwrap()[0].active = true;
        *failed
            .output_status
            .get_mut("Private Output Label")
            .unwrap() = Err(super::super::transport::ObsReadFailure::Timeout);
        let (partial, truncated) = collect_evidence_with_policy(&failed, policy).await;
        assert!(partial.profile.fingerprint.complete); // settings succeeded; status is a separate required read
        assert!(!complete_observation(&partial, truncated));
        let report = project(&partial, truncated, "not-compared", None);
        assert_eq!(report.status, "partial");
        let outputs = report.outputs.value.unwrap();
        assert!(outputs[0].active, "fall back to inventory on timeout");
        assert_eq!(outputs[0].status_state, "timeout");
        let (comparison, replacement) =
            service.compare_and_remember(&partial, truncated, &names, 0, identity, Some(&token));
        assert_eq!(comparison, "indeterminate");
        assert!(replacement.is_none());
        assert_eq!(
            service.baseline.lock().unwrap().as_ref().unwrap().token,
            token
        );
        let (comparison, replacement) = service.compare_and_remember(
            &first,
            CollectionTruncation::default(),
            &names,
            0,
            identity,
            Some(&token),
        );
        assert_eq!(comparison, "no-change-detected");
        assert!(replacement.is_some());
    }
    #[tokio::test]
    async fn single_flight_is_independent_of_mutation_gate() {
        let service = IntegrationReportService::new(Arc::new(ObsSessionHub::new()), 1935);
        let _mutation = service.hub.mutation_gate().lock_owned().await;
        let permit = service.busy.acquire().await.unwrap();
        assert_eq!(service.inspect(None, None).await.status, "busy");
        drop(permit);
        assert!(service.busy.try_acquire().is_ok());
    }
    #[tokio::test]
    async fn deadline_drops_inflight_observation_and_releases_single_flight() {
        let service = IntegrationReportService::new(Arc::new(ObsSessionHub::new()), 1935);
        let timed_out = tokio::time::timeout(Duration::from_millis(1), async {
            let _permit = service.busy.acquire().await.unwrap();
            std::future::pending::<()>().await;
        })
        .await;
        assert!(timed_out.is_err());
        assert!(service.busy.try_acquire().is_ok());
    }
    #[tokio::test]
    async fn projection_leaks_no_internal_settings_or_fingerprints() {
        let fake = super::super::test_support::FakeObsReadTransport::fixture();
        let (snapshot, truncated) = collect_evidence_with_policy(
            &fake,
            CollectionPolicy {
                skip_vendor: true,
                max_inputs: Some(64),
                max_outputs: Some(32),
                max_filters: Some(256),
            },
        )
        .await;
        let serialized =
            serde_json::to_string(&project(&snapshot, truncated, "not-compared", None)).unwrap();
        for sensitive in [
            "correct horse battery staple",
            "/home/private/Videos/RetakeForge",
        ] {
            assert!(!serialized.contains(sensitive), "sensitive sentinel leaked");
        }
        assert!(serialized.contains("Camera Secret Label")); // bounded local display labels are allowed.
        assert!(serialized.contains("not-attempted"));
        assert!(fake.calls().iter().all(|call| !call.contains("vendor")
            && !call.contains("create")
            && !call.contains("set-current")));
    }
}
