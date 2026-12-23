//! Table-driven synthetic OBS transport fixtures for session tests.

use futures_util::stream;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    },
};

use super::{
    evidence::{collect_evidence, Evidence, ObsEvidenceSnapshot, UnavailableReason},
    transport::{
        CreateAttempt, EventStream, ObsFilterRecord, ObsInputRecord, ObsInputSettingsRecord,
        ObsMutationTransport, ObsOutputFlagsRecord, ObsOutputRecord, ObsOutputStatusRecord,
        ObsProfileListRecord, ObsProfileParameterRecord, ObsReadFailure, ObsReadTransport,
        ObsSceneCollectionListRecord, ObsSensitiveString, ObsStreamServiceRecord,
        ObsVendorPresenceRecord, ObsVersionRecord, ObsVideoSettingsRecord, SceneCollectionIdentity,
        SceneIdentity, SetAttempt, TransportFuture,
    },
    ObsSessionHub,
};

pub(crate) const SENSITIVE_SENTINELS: &[&str] = &[
    "correct horse battery staple",
    "/home/private/Videos/RetakeForge",
    "Camera Secret Label",
    "Private Filter Label",
    "Private Output Label",
    "Private Profile Label",
    "Private Collection Label",
];

const PRIMARY_INPUT_UUID: &str = "11111111-2222-3333-4444-555555555555";
const SECOND_INPUT_UUID: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";

pub(crate) struct FakeObsReadTransport {
    pub version: Result<ObsVersionRecord, ObsReadFailure>,
    pub profiles: Result<ObsProfileListRecord, ObsReadFailure>,
    pub parameters: BTreeMap<(String, String), Result<ObsProfileParameterRecord, ObsReadFailure>>,
    pub collections: Result<ObsSceneCollectionListRecord, ObsReadFailure>,
    pub inputs: Result<Vec<ObsInputRecord>, ObsReadFailure>,
    pub input_settings: BTreeMap<String, Result<ObsInputSettingsRecord, ObsReadFailure>>,
    pub tracks: BTreeMap<String, Result<[bool; 6], ObsReadFailure>>,
    pub filters: BTreeMap<String, Result<Vec<ObsFilterRecord>, ObsReadFailure>>,
    pub outputs: Result<Vec<ObsOutputRecord>, ObsReadFailure>,
    pub output_status: BTreeMap<String, Result<ObsOutputStatusRecord, ObsReadFailure>>,
    pub output_settings: BTreeMap<String, Result<serde_json::Value, ObsReadFailure>>,
    pub video: Result<ObsVideoSettingsRecord, ObsReadFailure>,
    pub stream_service: Result<ObsStreamServiceRecord, ObsReadFailure>,
    pub record_directory: Result<ObsSensitiveString, ObsReadFailure>,
    pub vendors: BTreeMap<String, Result<ObsVendorPresenceRecord, ObsReadFailure>>,
    pub calls: Mutex<Vec<String>>,
    pub mutation_calls: AtomicUsize,
}

impl FakeObsReadTransport {
    pub(crate) fn fixture() -> Self {
        let source_name = "Camera Secret Label".to_string();
        let output_name = "Private Output Label".to_string();
        let mut parameters = BTreeMap::new();
        for key in super::evidence::PROFILE_PARAMETER_ALLOWLIST_V1 {
            parameters.insert(
                (key.category.to_string(), key.name.to_string()),
                Ok(ObsProfileParameterRecord {
                    value: Some(format!("{}:{}", key.category, key.name)),
                    default_value: None,
                }),
            );
        }
        let mut input_settings = BTreeMap::new();
        input_settings.insert(
            PRIMARY_INPUT_UUID.to_string(),
            Ok(ObsInputSettingsRecord {
                settings: json!({"device": "camera-1", "nested": {"b": 2, "a": 1}}),
                kind: "v4l2_input".to_string(),
            }),
        );
        let mut tracks = BTreeMap::new();
        tracks.insert(
            PRIMARY_INPUT_UUID.to_string(),
            Ok([true, false, true, false, false, false]),
        );
        let mut filters = BTreeMap::new();
        filters.insert(
            PRIMARY_INPUT_UUID.to_string(),
            Ok(vec![ObsFilterRecord {
                name: ObsSensitiveString::new("Private Filter Label"),
                enabled: true,
                index: 0,
                kind: "color_filter_v2".to_string(),
                settings: json!({"opacity": 0.5, "gamma": 1}),
            }]),
        );
        let mut output_status = BTreeMap::new();
        output_status.insert(
            output_name.clone(),
            Ok(ObsOutputStatusRecord {
                active: false,
                reconnecting: false,
                congestion: 0.0,
                bytes: 12,
                skipped_frames: 0,
                total_frames: 10,
            }),
        );
        let mut output_settings = BTreeMap::new();
        output_settings.insert(output_name.clone(), Ok(json!({"path": "shared-inbox"})));
        let mut vendors = BTreeMap::new();
        vendors.insert(
            "AdvancedSceneSwitcher".to_string(),
            Ok(ObsVendorPresenceRecord::Present),
        );
        vendors.insert(
            "source-record".to_string(),
            Ok(ObsVendorPresenceRecord::Absent),
        );

        Self {
            version: Ok(ObsVersionRecord {
                obs_version: "31.0.0".to_string(),
                websocket_version: "5.6.0".to_string(),
                rpc_version: 1,
                available_requests: vec!["GetVersion".to_string(), "GetInputList".to_string()],
                platform: "linux".to_string(),
                platform_description: "fixture".to_string(),
            }),
            profiles: Ok(ObsProfileListRecord {
                current: ObsSensitiveString::new("Private Profile Label"),
                profiles: vec![ObsSensitiveString::new("Private Profile Label")],
            }),
            parameters,
            collections: Ok(ObsSceneCollectionListRecord {
                current: ObsSensitiveString::new("Private Collection Label"),
                collections: vec![ObsSensitiveString::new("Private Collection Label")],
            }),
            inputs: Ok(vec![ObsInputRecord {
                name: ObsSensitiveString::new(source_name),
                uuid: PRIMARY_INPUT_UUID.to_string(),
                kind: "v4l2_input_v2".to_string(),
                unversioned_kind: "v4l2_input".to_string(),
            }]),
            input_settings,
            tracks,
            filters,
            outputs: Ok(vec![ObsOutputRecord {
                name: ObsSensitiveString::new(output_name),
                kind: "ffmpeg_muxer".to_string(),
                width: 1920,
                height: 1080,
                active: false,
                flags: ObsOutputFlagsRecord {
                    audio: true,
                    video: true,
                    encoded: true,
                    multi_track: true,
                    service: false,
                },
            }]),
            output_status,
            output_settings,
            video: Ok(ObsVideoSettingsRecord {
                fps_numerator: 30,
                fps_denominator: 1,
                base_width: 1920,
                base_height: 1080,
                output_width: 1920,
                output_height: 1080,
            }),
            stream_service: Ok(ObsStreamServiceRecord {
                kind: "rtmp_custom".to_string(),
                settings: json!({"server": "rtmp://localhost:1935/live"}),
            }),
            record_directory: Ok(ObsSensitiveString::new("/home/private/Videos/RetakeForge")),
            vendors,
            calls: Mutex::new(Vec::new()),
            mutation_calls: AtomicUsize::new(0),
        }
    }

    pub(crate) fn calls(&self) -> Vec<String> {
        self.calls
            .lock()
            .map(|calls| calls.clone())
            .unwrap_or_default()
    }

    fn call(&self, name: impl Into<String>) {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(name.into());
        }
    }
}

impl ObsReadTransport for FakeObsReadTransport {
    fn events(&self) -> Result<EventStream, String> {
        Ok(Box::pin(stream::empty()))
    }

    fn current_scene(&self) -> TransportFuture<'_, Result<SceneIdentity, String>> {
        Box::pin(async { Ok(SceneIdentity::named("fixture")) })
    }

    fn available_scenes(&self) -> TransportFuture<'_, Result<BTreeSet<String>, String>> {
        Box::pin(async { Ok(BTreeSet::new()) })
    }

    fn current_scene_collection(
        &self,
    ) -> TransportFuture<'_, Result<SceneCollectionIdentity, String>> {
        Box::pin(async { SceneCollectionIdentity::new("fixture").map_err(str::to_string) })
    }

    fn version(&self) -> TransportFuture<'_, Result<ObsVersionRecord, ObsReadFailure>> {
        self.call("version");
        let result = self.version.clone();
        Box::pin(async move { result })
    }

    fn profile_list(&self) -> TransportFuture<'_, Result<ObsProfileListRecord, ObsReadFailure>> {
        self.call("profile-list");
        let result = self.profiles.clone();
        Box::pin(async move { result })
    }

    fn profile_parameter<'a>(
        &'a self,
        category: &'a str,
        name: &'a str,
    ) -> TransportFuture<'a, Result<ObsProfileParameterRecord, ObsReadFailure>> {
        self.call(format!("profile-parameter:{category}:{name}"));
        let result = self
            .parameters
            .get(&(category.to_string(), name.to_string()))
            .cloned()
            .unwrap_or(Err(ObsReadFailure::Unrecognized));
        Box::pin(async move { result })
    }

    fn scene_collection_list(
        &self,
    ) -> TransportFuture<'_, Result<ObsSceneCollectionListRecord, ObsReadFailure>> {
        self.call("collection-list");
        let result = self.collections.clone();
        Box::pin(async move { result })
    }

    fn input_list(&self) -> TransportFuture<'_, Result<Vec<ObsInputRecord>, ObsReadFailure>> {
        self.call("input-list");
        let result = self.inputs.clone();
        Box::pin(async move { result })
    }

    fn input_settings<'a>(
        &'a self,
        input_uuid: &'a str,
    ) -> TransportFuture<'a, Result<ObsInputSettingsRecord, ObsReadFailure>> {
        self.call(format!("input-settings:{input_uuid}"));
        let result = self
            .input_settings
            .get(input_uuid)
            .cloned()
            .unwrap_or(Err(ObsReadFailure::Unrecognized));
        Box::pin(async move { result })
    }

    fn input_audio_tracks<'a>(
        &'a self,
        input_uuid: &'a str,
    ) -> TransportFuture<'a, Result<[bool; 6], ObsReadFailure>> {
        self.call(format!("input-tracks:{input_uuid}"));
        let result = self
            .tracks
            .get(input_uuid)
            .cloned()
            .unwrap_or(Err(ObsReadFailure::Unrecognized));
        Box::pin(async move { result })
    }

    fn source_filters<'a>(
        &'a self,
        source_uuid: &'a str,
    ) -> TransportFuture<'a, Result<Vec<ObsFilterRecord>, ObsReadFailure>> {
        self.call(format!("source-filters:{source_uuid}"));
        let result = self
            .filters
            .get(source_uuid)
            .cloned()
            .unwrap_or(Err(ObsReadFailure::Unrecognized));
        Box::pin(async move { result })
    }

    fn output_list(&self) -> TransportFuture<'_, Result<Vec<ObsOutputRecord>, ObsReadFailure>> {
        self.call("output-list");
        let result = self.outputs.clone();
        Box::pin(async move { result })
    }

    fn output_status<'a>(
        &'a self,
        output_name: &'a str,
    ) -> TransportFuture<'a, Result<ObsOutputStatusRecord, ObsReadFailure>> {
        self.call(format!("output-status:{output_name}"));
        let result = self
            .output_status
            .get(output_name)
            .cloned()
            .unwrap_or(Err(ObsReadFailure::Unrecognized));
        Box::pin(async move { result })
    }

    fn output_settings<'a>(
        &'a self,
        output_name: &'a str,
    ) -> TransportFuture<'a, Result<serde_json::Value, ObsReadFailure>> {
        self.call(format!("output-settings:{output_name}"));
        let result = self
            .output_settings
            .get(output_name)
            .cloned()
            .unwrap_or(Err(ObsReadFailure::Unrecognized));
        Box::pin(async move { result })
    }

    fn video_settings(
        &self,
    ) -> TransportFuture<'_, Result<ObsVideoSettingsRecord, ObsReadFailure>> {
        self.call("video-settings");
        let result = self.video.clone();
        Box::pin(async move { result })
    }

    fn stream_service_settings(
        &self,
    ) -> TransportFuture<'_, Result<ObsStreamServiceRecord, ObsReadFailure>> {
        self.call("stream-service");
        let result = self.stream_service.clone();
        Box::pin(async move { result })
    }

    fn record_directory(&self) -> TransportFuture<'_, Result<ObsSensitiveString, ObsReadFailure>> {
        self.call("record-directory");
        let result = self.record_directory.clone();
        Box::pin(async move { result })
    }

    fn vendor_presence<'a>(
        &'a self,
        vendor_name: &'a str,
    ) -> TransportFuture<'a, Result<ObsVendorPresenceRecord, ObsReadFailure>> {
        self.call(format!("vendor:{vendor_name}"));
        let result = self
            .vendors
            .get(vendor_name)
            .cloned()
            .unwrap_or(Ok(ObsVendorPresenceRecord::Unknown));
        Box::pin(async move { result })
    }
}

impl ObsMutationTransport for FakeObsReadTransport {
    fn create_scene<'a>(&'a self, _name: &'a str) -> TransportFuture<'a, CreateAttempt> {
        self.mutation_calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { CreateAttempt::Accepted })
    }

    fn set_current_scene<'a>(&'a self, _target: &'a str) -> TransportFuture<'a, SetAttempt> {
        self.mutation_calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { SetAttempt::Accepted })
    }
}

pub(crate) async fn snapshot_fixture() -> ObsEvidenceSnapshot {
    collect_evidence(&FakeObsReadTransport::fixture()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile_prefix(snapshot: &ObsEvidenceSnapshot) -> String {
        snapshot.profile.fingerprint.digest.prefix()
    }

    fn collection_prefix(snapshot: &ObsEvidenceSnapshot) -> String {
        snapshot.collection.fingerprint.digest.prefix()
    }

    #[tokio::test]
    async fn synthetic_collection_is_deterministic_and_never_mutates() {
        let fake = FakeObsReadTransport::fixture();
        let first = collect_evidence(&fake).await;
        let second = collect_evidence(&fake).await;
        assert_eq!(profile_prefix(&first), profile_prefix(&second));
        assert_eq!(collection_prefix(&first), collection_prefix(&second));
        assert_eq!(fake.mutation_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn evidence_reads_do_not_wait_for_the_shared_mutation_gate() {
        let hub = ObsSessionHub::new();
        let gate = hub.mutation_gate();
        let _held = gate.lock().await;
        let fake = FakeObsReadTransport::fixture();
        let snapshot =
            tokio::time::timeout(std::time::Duration::from_secs(1), collect_evidence(&fake))
                .await
                .expect("read-only evidence must not acquire the mutation gate");
        assert!(snapshot.collection.inputs.observed().is_some());
        assert_eq!(fake.mutation_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn exact_six_track_routing_is_preserved() {
        let snapshot = collect_evidence(&FakeObsReadTransport::fixture()).await;
        let input = snapshot
            .collection
            .inputs
            .observed()
            .unwrap()
            .first()
            .unwrap();
        assert_eq!(
            input.audio_tracks.observed(),
            Some(&[true, false, true, false, false, false])
        );
    }

    #[tokio::test]
    async fn response_order_does_not_change_collection_fingerprint() {
        let mut first = FakeObsReadTransport::fixture();
        let mut second = FakeObsReadTransport::fixture();
        let extra_name = "Second Camera".to_string();
        let extra = ObsInputRecord {
            name: ObsSensitiveString::new(extra_name),
            uuid: SECOND_INPUT_UUID.to_string(),
            kind: "screen_capture_v1".to_string(),
            unversioned_kind: "screen_capture".to_string(),
        };
        for fake in [&mut first, &mut second] {
            fake.inputs.as_mut().unwrap().push(extra.clone());
            fake.input_settings.insert(
                SECOND_INPUT_UUID.to_string(),
                Ok(ObsInputSettingsRecord {
                    settings: json!({"display": 1}),
                    kind: "screen_capture".to_string(),
                }),
            );
            fake.tracks
                .insert(SECOND_INPUT_UUID.to_string(), Ok([false; 6]));
            fake.filters
                .insert(SECOND_INPUT_UUID.to_string(), Ok(Vec::new()));
        }
        second.inputs.as_mut().unwrap().reverse();
        assert_eq!(
            collection_prefix(&collect_evidence(&first).await),
            collection_prefix(&collect_evidence(&second).await)
        );
    }

    #[tokio::test]
    async fn display_name_does_not_change_collection_fingerprint() {
        let first = FakeObsReadTransport::fixture();
        let mut second = FakeObsReadTransport::fixture();
        let original = second.inputs.as_mut().unwrap().first_mut().unwrap();
        original.name = ObsSensitiveString::new("Renamed Camera Hint");
        let left = collect_evidence(&first).await;
        let right = collect_evidence(&second).await;
        assert_eq!(collection_prefix(&left), collection_prefix(&right));
    }

    #[tokio::test]
    async fn dependent_reads_use_listed_uuid_not_a_reassigned_display_name() {
        let mut fake = FakeObsReadTransport::fixture();
        let reassigned_name = "Camera Secret Label".to_string();
        fake.input_settings.insert(
            reassigned_name.clone(),
            Ok(ObsInputSettingsRecord {
                settings: json!({"device": "replacement-source"}),
                kind: "replacement_input".to_string(),
            }),
        );
        fake.tracks.insert(reassigned_name.clone(), Ok([false; 6]));
        fake.filters.insert(
            reassigned_name,
            Ok(vec![ObsFilterRecord {
                name: ObsSensitiveString::new("Replacement Filter"),
                enabled: true,
                index: 0,
                kind: "replacement_filter".to_string(),
                settings: json!({"replacement": true}),
            }]),
        );

        let snapshot = collect_evidence(&fake).await;
        let input = snapshot
            .collection
            .inputs
            .observed()
            .unwrap()
            .first()
            .unwrap();
        assert_eq!(
            input.settings.observed().unwrap().settings["device"],
            json!("camera-1")
        );
        assert_eq!(
            input.audio_tracks.observed(),
            Some(&[true, false, true, false, false, false])
        );
        assert_eq!(
            input.filters.observed().unwrap()[0].name.as_str(),
            "Private Filter Label"
        );

        let calls = fake.calls.lock().unwrap();
        assert!(calls
            .iter()
            .any(|call| call == &format!("input-settings:{PRIMARY_INPUT_UUID}")));
        assert!(calls
            .iter()
            .any(|call| call == &format!("input-tracks:{PRIMARY_INPUT_UUID}")));
        assert!(calls
            .iter()
            .any(|call| call == &format!("source-filters:{PRIMARY_INPUT_UUID}")));
        assert!(!calls
            .iter()
            .any(|call| call.ends_with("Camera Secret Label")));
    }

    #[tokio::test]
    async fn uuid_filter_settings_and_track_changes_change_collection_fingerprint() {
        let baseline = collect_evidence(&FakeObsReadTransport::fixture()).await;

        let mut uuid = FakeObsReadTransport::fixture();
        uuid.inputs.as_mut().unwrap()[0].uuid = SECOND_INPUT_UUID.to_string();
        let settings = uuid.input_settings.remove(PRIMARY_INPUT_UUID).unwrap();
        let tracks = uuid.tracks.remove(PRIMARY_INPUT_UUID).unwrap();
        let filters = uuid.filters.remove(PRIMARY_INPUT_UUID).unwrap();
        uuid.input_settings
            .insert(SECOND_INPUT_UUID.to_string(), settings);
        uuid.tracks.insert(SECOND_INPUT_UUID.to_string(), tracks);
        uuid.filters.insert(SECOND_INPUT_UUID.to_string(), filters);
        assert_ne!(
            collection_prefix(&baseline),
            collection_prefix(&collect_evidence(&uuid).await)
        );

        let mut filter = FakeObsReadTransport::fixture();
        filter
            .filters
            .get_mut(PRIMARY_INPUT_UUID)
            .unwrap()
            .as_mut()
            .unwrap()[0]
            .name = ObsSensitiveString::new("Renamed Filter");
        assert_ne!(
            collection_prefix(&baseline),
            collection_prefix(&collect_evidence(&filter).await)
        );

        let mut settings = FakeObsReadTransport::fixture();
        settings
            .input_settings
            .get_mut(PRIMARY_INPUT_UUID)
            .unwrap()
            .as_mut()
            .unwrap()
            .settings = json!({"device": "camera-2"});
        assert_ne!(
            collection_prefix(&baseline),
            collection_prefix(&collect_evidence(&settings).await)
        );

        let mut tracks = FakeObsReadTransport::fixture();
        *tracks.tracks.get_mut(PRIMARY_INPUT_UUID).unwrap() = Ok([false; 6]);
        assert_ne!(
            collection_prefix(&baseline),
            collection_prefix(&collect_evidence(&tracks).await)
        );
    }

    #[tokio::test]
    async fn profile_parameter_changes_missing_empty_and_unavailable_are_distinct() {
        let baseline = collect_evidence(&FakeObsReadTransport::fixture()).await;
        let key = ("Output".to_string(), "Mode".to_string());

        let mut changed = FakeObsReadTransport::fixture();
        changed
            .parameters
            .get_mut(&key)
            .unwrap()
            .as_mut()
            .unwrap()
            .value = Some("changed".to_string());
        let changed = collect_evidence(&changed).await;
        assert_ne!(profile_prefix(&baseline), profile_prefix(&changed));

        let mut missing = FakeObsReadTransport::fixture();
        missing
            .parameters
            .get_mut(&key)
            .unwrap()
            .as_mut()
            .unwrap()
            .value = None;
        let missing = collect_evidence(&missing).await;

        let mut empty = FakeObsReadTransport::fixture();
        empty
            .parameters
            .get_mut(&key)
            .unwrap()
            .as_mut()
            .unwrap()
            .value = Some(String::new());
        let empty = collect_evidence(&empty).await;
        assert_ne!(profile_prefix(&missing), profile_prefix(&empty));

        let mut unavailable = FakeObsReadTransport::fixture();
        *unavailable.parameters.get_mut(&key).unwrap() = Err(ObsReadFailure::Timeout);
        let unavailable = collect_evidence(&unavailable).await;
        assert!(!unavailable.profile.fingerprint.complete);
        assert_ne!(profile_prefix(&empty), profile_prefix(&unavailable));
    }

    #[tokio::test]
    async fn profile_parameter_default_value_changes_fingerprint_when_value_is_missing() {
        let key = ("Output".to_string(), "Mode".to_string());
        let mut first = FakeObsReadTransport::fixture();
        let first_parameter = first.parameters.get_mut(&key).unwrap().as_mut().unwrap();
        first_parameter.value = None;
        first_parameter.default_value = Some("Simple".to_string());

        let mut second = FakeObsReadTransport::fixture();
        let second_parameter = second.parameters.get_mut(&key).unwrap().as_mut().unwrap();
        second_parameter.value = None;
        second_parameter.default_value = Some("Advanced".to_string());

        assert_ne!(
            profile_prefix(&collect_evidence(&first).await),
            profile_prefix(&collect_evidence(&second).await)
        );
    }

    #[tokio::test]
    async fn output_settings_change_profile_fingerprint_but_runtime_counters_do_not() {
        let baseline = collect_evidence(&FakeObsReadTransport::fixture()).await;

        let mut settings = FakeObsReadTransport::fixture();
        *settings
            .output_settings
            .get_mut("Private Output Label")
            .unwrap() = Ok(json!({"path": "different-inbox"}));
        let settings = collect_evidence(&settings).await;
        assert_ne!(profile_prefix(&baseline), profile_prefix(&settings));

        let mut counters = FakeObsReadTransport::fixture();
        counters
            .output_status
            .get_mut("Private Output Label")
            .unwrap()
            .as_mut()
            .unwrap()
            .bytes = 999_999;
        let counters = collect_evidence(&counters).await;
        assert_eq!(profile_prefix(&baseline), profile_prefix(&counters));
    }

    #[tokio::test]
    async fn localized_failure_marks_only_affected_evidence_incomplete() {
        let mut fake = FakeObsReadTransport::fixture();
        *fake.filters.get_mut(PRIMARY_INPUT_UUID).unwrap() = Err(ObsReadFailure::Timeout);
        let snapshot = collect_evidence(&fake).await;
        let input = snapshot
            .collection
            .inputs
            .observed()
            .unwrap()
            .first()
            .unwrap();
        assert!(matches!(
            &input.filters,
            Evidence::Unavailable {
                reason: UnavailableReason::Timeout
            }
        ));
        assert!(!snapshot.collection.fingerprint.complete);
        assert!(snapshot.profile.fingerprint.complete);
    }

    #[tokio::test]
    async fn observed_empty_inventory_is_not_failed_inventory() {
        let mut empty = FakeObsReadTransport::fixture();
        empty.inputs = Ok(Vec::new());
        let empty_snapshot = collect_evidence(&empty).await;
        assert!(
            matches!(&empty_snapshot.collection.inputs, Evidence::Observed(values) if values.is_empty())
        );

        let mut failed = FakeObsReadTransport::fixture();
        failed.inputs = Err(ObsReadFailure::Disconnected);
        let failed_snapshot = collect_evidence(&failed).await;
        assert!(matches!(
            &failed_snapshot.collection.inputs,
            Evidence::Unavailable {
                reason: UnavailableReason::Disconnected
            }
        ));
        assert_ne!(
            collection_prefix(&empty_snapshot),
            collection_prefix(&failed_snapshot)
        );
    }

    #[tokio::test]
    async fn vendor_presence_keeps_present_absent_unknown_and_timeout_distinct() {
        let baseline = collect_evidence(&FakeObsReadTransport::fixture()).await;
        assert!(matches!(
            &baseline.adapters[0].vendor_presence,
            Evidence::Observed(ObsVendorPresenceRecord::Present)
        ));
        assert!(matches!(
            &baseline.adapters[1].vendor_presence,
            Evidence::Observed(ObsVendorPresenceRecord::Absent)
        ));

        let mut fake = FakeObsReadTransport::fixture();
        fake.vendors.insert(
            "AdvancedSceneSwitcher".to_string(),
            Ok(ObsVendorPresenceRecord::Unknown),
        );
        fake.vendors
            .insert("source-record".to_string(), Err(ObsReadFailure::Timeout));
        let snapshot = collect_evidence(&fake).await;
        assert!(matches!(
            &snapshot.adapters[0].vendor_presence,
            Evidence::Observed(ObsVendorPresenceRecord::Unknown)
        ));
        assert!(matches!(
            &snapshot.adapters[1].vendor_presence,
            Evidence::Unavailable {
                reason: UnavailableReason::Timeout
            }
        ));
    }

    #[tokio::test]
    async fn diagnostic_redacts_labels_paths_and_full_digests() {
        let snapshot = snapshot_fixture().await;
        let diagnostic = format!("{:?}", snapshot.diagnostic());
        for sentinel in SENSITIVE_SENTINELS {
            assert!(!diagnostic.contains(*sentinel));
        }
        assert!(diagnostic.len() < 1024);
        assert_eq!(snapshot.profile.fingerprint.digest.prefix().len(), 12);
    }
}
