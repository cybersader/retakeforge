//! Read-only OBS evidence collection. Nothing in this module authorizes or mutates OBS.

use serde_json::Value;

use super::{
    digest::{
        canonical_json_bytes, DigestEvidence, EvidenceDigest, EvidenceFingerprint,
        FingerprintBuilder,
    },
    transport::{
        ObsFilterRecord, ObsInputRecord, ObsInputSettingsRecord, ObsOutputRecord,
        ObsOutputStatusRecord, ObsProfileListRecord, ObsProfileParameterRecord, ObsReadFailure,
        ObsReadTransport, ObsSceneCollectionListRecord, ObsSensitiveString, ObsStreamServiceRecord,
        ObsVendorPresenceRecord, ObsVersionRecord, ObsVideoSettingsRecord,
    },
};

pub(crate) const PROFILE_PARAMETER_ALLOWLIST_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProfileParameterKey {
    pub category: &'static str,
    pub name: &'static str,
}

pub(crate) const PROFILE_PARAMETER_ALLOWLIST_V1: &[ProfileParameterKey] = &[
    ProfileParameterKey {
        category: "Output",
        name: "Mode",
    },
    ProfileParameterKey {
        category: "SimpleOutput",
        name: "RecFormat2",
    },
    ProfileParameterKey {
        category: "SimpleOutput",
        name: "RecEncoder",
    },
    ProfileParameterKey {
        category: "SimpleOutput",
        name: "RecTracks",
    },
    ProfileParameterKey {
        category: "SimpleOutput",
        name: "VBitrate",
    },
    ProfileParameterKey {
        category: "SimpleOutput",
        name: "ABitrate",
    },
    ProfileParameterKey {
        category: "AdvOut",
        name: "RecType",
    },
    ProfileParameterKey {
        category: "AdvOut",
        name: "RecFormat2",
    },
    ProfileParameterKey {
        category: "AdvOut",
        name: "RecEncoder",
    },
    ProfileParameterKey {
        category: "AdvOut",
        name: "RecTracks",
    },
    ProfileParameterKey {
        category: "AdvOut",
        name: "Track1Bitrate",
    },
    ProfileParameterKey {
        category: "AdvOut",
        name: "Track2Bitrate",
    },
    ProfileParameterKey {
        category: "AdvOut",
        name: "Track3Bitrate",
    },
    ProfileParameterKey {
        category: "AdvOut",
        name: "Track4Bitrate",
    },
    ProfileParameterKey {
        category: "AdvOut",
        name: "Track5Bitrate",
    },
    ProfileParameterKey {
        category: "AdvOut",
        name: "Track6Bitrate",
    },
    ProfileParameterKey {
        category: "Audio",
        name: "SampleRate",
    },
    ProfileParameterKey {
        category: "Audio",
        name: "ChannelSetup",
    },
];

const KNOWN_VENDOR_PROBES: &[(&str, &str)] = &[
    ("advanced-scene-switcher", "AdvancedSceneSwitcher"),
    ("source-record", "source-record"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnsupportedReason {
    FilterUuid,
    SceneMembershipIdentity,
    VendorEnumeration,
    PluginPackageBuild,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnavailableReason {
    Timeout,
    Disconnected,
    RequestFailed,
    Unrecognized,
}

#[derive(Clone, PartialEq)]
pub(crate) enum Evidence<T> {
    Observed(T),
    Unsupported { reason: UnsupportedReason },
    Unavailable { reason: UnavailableReason },
    NotAttempted,
}

impl<T> Evidence<T> {
    pub(crate) fn observed(&self) -> Option<&T> {
        match self {
            Self::Observed(value) => Some(value),
            _ => None,
        }
    }

    pub(crate) fn state_name(&self) -> &'static str {
        match self {
            Self::Observed(_) => "observed",
            Self::Unsupported { .. } => "unsupported",
            Self::Unavailable {
                reason: UnavailableReason::Timeout,
            } => "timeout",
            Self::Unavailable {
                reason: UnavailableReason::Disconnected,
            } => "disconnected",
            Self::Unavailable {
                reason: UnavailableReason::RequestFailed,
            } => "request-failed",
            Self::Unavailable {
                reason: UnavailableReason::Unrecognized,
            } => "unrecognized",
            Self::NotAttempted => "not-attempted",
        }
    }
}

impl From<ObsReadFailure> for UnavailableReason {
    fn from(value: ObsReadFailure) -> Self {
        match value {
            ObsReadFailure::Timeout => Self::Timeout,
            ObsReadFailure::Disconnected => Self::Disconnected,
            ObsReadFailure::RequestFailed => Self::RequestFailed,
            ObsReadFailure::Unrecognized => Self::Unrecognized,
        }
    }
}

fn evidence<T>(result: Result<T, ObsReadFailure>) -> Evidence<T> {
    match result {
        Ok(value) => Evidence::Observed(value),
        Err(reason) => Evidence::Unavailable {
            reason: reason.into(),
        },
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct ProfileParameterEvidence {
    pub key: ProfileParameterKey,
    pub value: Evidence<ObsProfileParameterRecord>,
}

#[derive(Clone, PartialEq)]
pub(crate) struct ObsFilterEvidence {
    pub owner_uuid: String,
    pub name: ObsSensitiveString,
    pub kind: String,
    pub enabled: bool,
    pub index: u32,
    pub settings: Value,
    pub uuid: Evidence<String>,
    pub identity_digest: EvidenceDigest,
}

#[derive(Clone, PartialEq)]
pub(crate) struct ObsInputEvidence {
    pub name_hint: ObsSensitiveString,
    pub uuid: String,
    pub kind: String,
    pub unversioned_kind: String,
    pub settings: Evidence<ObsInputSettingsRecord>,
    pub audio_tracks: Evidence<[bool; 6]>,
    pub filters: Evidence<Vec<ObsFilterEvidence>>,
}

#[derive(Clone, PartialEq)]
pub(crate) struct ObsOutputEvidence {
    pub name: ObsSensitiveString,
    pub kind: String,
    pub width: u32,
    pub height: u32,
    pub active: bool,
    pub flags: super::transport::ObsOutputFlagsRecord,
    pub status: Evidence<ObsOutputStatusRecord>,
    pub settings: Evidence<Value>,
}

#[derive(Clone, PartialEq)]
pub(crate) struct ObsProfileEvidence {
    pub list: Evidence<ObsProfileListRecord>,
    pub parameters: Vec<ProfileParameterEvidence>,
    pub video_settings: Evidence<ObsVideoSettingsRecord>,
    pub record_directory: Evidence<ObsSensitiveString>,
    pub stream_service: Evidence<ObsStreamServiceRecord>,
    pub fingerprint: EvidenceFingerprint,
}

#[derive(Clone, PartialEq)]
pub(crate) struct ObsSceneCollectionEvidence {
    pub list: Evidence<ObsSceneCollectionListRecord>,
    pub inputs: Evidence<Vec<ObsInputEvidence>>,
    pub scene_membership: Evidence<()>,
    pub fingerprint: EvidenceFingerprint,
}

#[derive(Clone, PartialEq)]
pub(crate) struct ObsAdapterPresenceEvidence {
    pub key: &'static str,
    pub vendor_presence: Evidence<ObsVendorPresenceRecord>,
    pub package_build: Evidence<()>,
}

/// Full backend evidence. Intentionally has no `Debug` or `Serialize` implementation.
#[derive(Clone, PartialEq)]
pub(crate) struct ObsEvidenceSnapshot {
    pub version: Evidence<ObsVersionRecord>,
    pub profile: ObsProfileEvidence,
    pub collection: ObsSceneCollectionEvidence,
    pub outputs: Evidence<Vec<ObsOutputEvidence>>,
    pub adapters: Vec<ObsAdapterPresenceEvidence>,
    pub vendor_enumeration: Evidence<()>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ObsEvidenceDiagnostic {
    pub version_state: &'static str,
    pub profile_state: &'static str,
    pub collection_state: &'static str,
    pub input_count: Option<usize>,
    pub output_count: Option<usize>,
    pub adapter_states: Vec<(&'static str, &'static str)>,
    pub profile_fingerprint_prefix: String,
    pub profile_complete: bool,
    pub collection_fingerprint_prefix: String,
    pub collection_complete: bool,
}

impl ObsEvidenceSnapshot {
    pub(crate) fn diagnostic(&self) -> ObsEvidenceDiagnostic {
        ObsEvidenceDiagnostic {
            version_state: self.version.state_name(),
            profile_state: self.profile.list.state_name(),
            collection_state: self.collection.list.state_name(),
            input_count: self.collection.inputs.observed().map(Vec::len),
            output_count: self.outputs.observed().map(Vec::len),
            adapter_states: self
                .adapters
                .iter()
                .map(|adapter| (adapter.key, adapter.vendor_presence.state_name()))
                .collect(),
            profile_fingerprint_prefix: self.profile.fingerprint.digest.prefix(),
            profile_complete: self.profile.fingerprint.complete,
            collection_fingerprint_prefix: self.collection.fingerprint.digest.prefix(),
            collection_complete: self.collection.fingerprint.complete,
        }
    }
}

pub(crate) async fn collect_evidence(transport: &dyn ObsReadTransport) -> ObsEvidenceSnapshot {
    collect_evidence_with_policy(transport, CollectionPolicy::default())
        .await
        .0
}

#[derive(Clone, Copy, Default)]
pub(crate) struct CollectionPolicy {
    pub skip_vendor: bool,
    pub max_inputs: Option<usize>,
    pub max_outputs: Option<usize>,
    pub max_filters: Option<usize>,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct CollectionTruncation {
    pub inputs: bool,
    pub outputs: bool,
    pub filters: bool,
}

pub(crate) async fn collect_evidence_with_policy(
    transport: &dyn ObsReadTransport,
    policy: CollectionPolicy,
) -> (ObsEvidenceSnapshot, CollectionTruncation) {
    let mut truncation = CollectionTruncation::default();
    let mut remaining_filters = policy.max_filters.unwrap_or(usize::MAX);
    let version = evidence(transport.version().await);
    let profile_list = evidence(transport.profile_list().await);
    let scene_collection_list = evidence(transport.scene_collection_list().await);
    let video_settings = evidence(transport.video_settings().await);
    let record_directory = evidence(transport.record_directory().await);
    let stream_service = evidence(transport.stream_service_settings().await);

    let parameters = if matches!(&profile_list, Evidence::Observed(_)) {
        let mut parameters = Vec::with_capacity(PROFILE_PARAMETER_ALLOWLIST_V1.len());
        for key in PROFILE_PARAMETER_ALLOWLIST_V1 {
            parameters.push(ProfileParameterEvidence {
                key: *key,
                value: evidence(transport.profile_parameter(key.category, key.name).await),
            });
        }
        parameters
    } else {
        PROFILE_PARAMETER_ALLOWLIST_V1
            .iter()
            .copied()
            .map(|key| ProfileParameterEvidence {
                key,
                value: Evidence::NotAttempted,
            })
            .collect()
    };

    let input_records = if matches!(&scene_collection_list, Evidence::Observed(_)) {
        evidence(transport.input_list().await)
    } else {
        Evidence::NotAttempted
    };

    let inputs = match input_records {
        Evidence::Observed(mut records) => {
            if let Some(cap) = policy.max_inputs {
                truncation.inputs = records.len() > cap;
                records.truncate(cap);
            }
            let mut inputs = Vec::with_capacity(records.len());
            for record in records {
                inputs.push(
                    collect_input(transport, record, &mut remaining_filters, &mut truncation).await,
                );
            }
            inputs.sort_by(|left, right| left.uuid.cmp(&right.uuid));
            Evidence::Observed(inputs)
        }
        Evidence::Unsupported { reason } => Evidence::Unsupported { reason },
        Evidence::Unavailable { reason } => Evidence::Unavailable { reason },
        Evidence::NotAttempted => Evidence::NotAttempted,
    };

    let output_records = evidence(transport.output_list().await);
    let outputs = match output_records {
        Evidence::Observed(mut records) => {
            if let Some(cap) = policy.max_outputs {
                truncation.outputs = records.len() > cap;
                records.truncate(cap);
            }
            let mut outputs = Vec::with_capacity(records.len());
            for record in records {
                outputs.push(collect_output(transport, record).await);
            }
            outputs.sort_by(|left, right| {
                left.name
                    .as_str()
                    .cmp(right.name.as_str())
                    .then_with(|| left.kind.cmp(&right.kind))
            });
            Evidence::Observed(outputs)
        }
        Evidence::Unsupported { reason } => Evidence::Unsupported { reason },
        Evidence::Unavailable { reason } => Evidence::Unavailable { reason },
        Evidence::NotAttempted => Evidence::NotAttempted,
    };

    let adapters = if policy.skip_vendor {
        KNOWN_VENDOR_PROBES
            .iter()
            .map(|(key, _)| ObsAdapterPresenceEvidence {
                key,
                vendor_presence: Evidence::NotAttempted,
                package_build: Evidence::Unsupported {
                    reason: UnsupportedReason::PluginPackageBuild,
                },
            })
            .collect()
    } else {
        collect_adapters(transport).await
    };
    let mut profile_fingerprint = profile_fingerprint(
        &profile_list,
        &parameters,
        &video_settings,
        &record_directory,
        &stream_service,
        &outputs,
    );
    let mut collection_fingerprint = collection_fingerprint(&scene_collection_list, &inputs);
    if truncation.inputs || truncation.filters {
        collection_fingerprint.complete = false;
    }
    if truncation.outputs {
        profile_fingerprint.complete = false;
    }

    (
        ObsEvidenceSnapshot {
            version,
            profile: ObsProfileEvidence {
                list: profile_list,
                parameters,
                video_settings,
                record_directory,
                stream_service,
                fingerprint: profile_fingerprint,
            },
            collection: ObsSceneCollectionEvidence {
                list: scene_collection_list,
                inputs,
                scene_membership: Evidence::Unsupported {
                    reason: UnsupportedReason::SceneMembershipIdentity,
                },
                fingerprint: collection_fingerprint,
            },
            outputs,
            adapters,
            vendor_enumeration: Evidence::Unsupported {
                reason: UnsupportedReason::VendorEnumeration,
            },
        },
        truncation,
    )
}

async fn collect_input(
    transport: &dyn ObsReadTransport,
    record: ObsInputRecord,
    remaining_filters: &mut usize,
    truncation: &mut CollectionTruncation,
) -> ObsInputEvidence {
    let settings = evidence(transport.input_settings(&record.uuid).await);
    let audio_tracks = evidence(transport.input_audio_tracks(&record.uuid).await);
    let filter_result = if *remaining_filters == 0 {
        truncation.filters = true;
        Evidence::NotAttempted
    } else {
        evidence(transport.source_filters(&record.uuid).await)
    };
    let filters = match filter_result {
        Evidence::Observed(mut filters) => {
            if filters.len() > *remaining_filters {
                truncation.filters = true;
                filters.truncate(*remaining_filters);
            }
            *remaining_filters -= filters.len();
            let mut mapped = filters
                .into_iter()
                .map(|filter| map_filter(&record.uuid, filter))
                .collect::<Vec<_>>();
            mapped.sort_by(|left, right| {
                left.index
                    .cmp(&right.index)
                    .then_with(|| left.name.as_str().cmp(right.name.as_str()))
                    .then_with(|| left.kind.cmp(&right.kind))
            });
            Evidence::Observed(mapped)
        }
        Evidence::Unsupported { reason } => Evidence::Unsupported { reason },
        Evidence::Unavailable { reason } => Evidence::Unavailable { reason },
        Evidence::NotAttempted => Evidence::NotAttempted,
    };

    ObsInputEvidence {
        name_hint: record.name,
        uuid: record.uuid,
        kind: record.kind,
        unversioned_kind: record.unversioned_kind,
        settings,
        audio_tracks,
        filters,
    }
}

fn map_filter(owner_uuid: &str, filter: ObsFilterRecord) -> ObsFilterEvidence {
    let mut builder = FingerprintBuilder::new(b"retakeforge-obs-filter-identity-v1");
    builder.field(b"owner-uuid", owner_uuid.as_bytes());
    builder.field(b"name", filter.name.as_str().as_bytes());
    builder.field(b"kind", filter.kind.as_bytes());
    builder.field(b"enabled", &[u8::from(filter.enabled)]);
    builder.field(b"index", &filter.index.to_le_bytes());
    builder.field(b"settings", &canonical_json_bytes(&filter.settings));
    ObsFilterEvidence {
        owner_uuid: owner_uuid.to_string(),
        name: filter.name,
        kind: filter.kind,
        enabled: filter.enabled,
        index: filter.index,
        settings: filter.settings,
        uuid: Evidence::Unsupported {
            reason: UnsupportedReason::FilterUuid,
        },
        identity_digest: builder.finish().digest,
    }
}

async fn collect_output(
    transport: &dyn ObsReadTransport,
    record: ObsOutputRecord,
) -> ObsOutputEvidence {
    let status = evidence(transport.output_status(record.name.as_str()).await);
    let settings = evidence(transport.output_settings(record.name.as_str()).await);
    ObsOutputEvidence {
        name: record.name,
        kind: record.kind,
        width: record.width,
        height: record.height,
        active: record.active,
        flags: record.flags,
        status,
        settings,
    }
}

async fn collect_adapters(transport: &dyn ObsReadTransport) -> Vec<ObsAdapterPresenceEvidence> {
    let mut adapters = Vec::with_capacity(KNOWN_VENDOR_PROBES.len());
    for (key, vendor) in KNOWN_VENDOR_PROBES {
        adapters.push(ObsAdapterPresenceEvidence {
            key,
            vendor_presence: evidence(transport.vendor_presence(vendor).await),
            package_build: Evidence::Unsupported {
                reason: UnsupportedReason::PluginPackageBuild,
            },
        });
    }
    adapters
}

fn digest_state<T>(
    builder: &mut FingerprintBuilder,
    tag: &[u8],
    value: &Evidence<T>,
    observed: impl FnOnce(&T) -> Vec<u8>,
) {
    match value {
        Evidence::Observed(value) => {
            let bytes = observed(value);
            builder.state(tag, DigestEvidence::Observed(&bytes));
        }
        Evidence::Unsupported { reason } => {
            builder.state(tag, DigestEvidence::Unsupported(unsupported_code(*reason)));
        }
        Evidence::Unavailable { reason } => {
            builder.state(tag, DigestEvidence::Unavailable(unavailable_code(*reason)));
        }
        Evidence::NotAttempted => builder.state(tag, DigestEvidence::NotAttempted),
    }
}

fn digest_optional_string(builder: &mut FingerprintBuilder, tag: &[u8], value: &Option<String>) {
    match value {
        Some(value) => builder.state(tag, DigestEvidence::Observed(value.as_bytes())),
        None => builder.state(tag, DigestEvidence::ObservedMissing),
    }
}

fn profile_fingerprint(
    list: &Evidence<ObsProfileListRecord>,
    parameters: &[ProfileParameterEvidence],
    video: &Evidence<ObsVideoSettingsRecord>,
    record_directory: &Evidence<ObsSensitiveString>,
    stream_service: &Evidence<ObsStreamServiceRecord>,
    outputs: &Evidence<Vec<ObsOutputEvidence>>,
) -> EvidenceFingerprint {
    let mut builder = FingerprintBuilder::new(b"retakeforge-obs-profile-evidence-v1");
    builder.field(
        b"allowlist-version",
        &PROFILE_PARAMETER_ALLOWLIST_VERSION.to_le_bytes(),
    );
    digest_state(&mut builder, b"profile", list, |list| {
        list.current.as_str().as_bytes().to_vec()
    });
    for parameter in parameters {
        builder.field(b"parameter-category", parameter.key.category.as_bytes());
        builder.field(b"parameter-name", parameter.key.name.as_bytes());
        match &parameter.value {
            Evidence::Observed(parameter) => {
                digest_optional_string(&mut builder, b"parameter-value", &parameter.value);
                digest_optional_string(
                    &mut builder,
                    b"parameter-default-value",
                    &parameter.default_value,
                );
            }
            Evidence::Unsupported { reason } => {
                let reason = unsupported_code(*reason);
                builder.state(b"parameter-value", DigestEvidence::Unsupported(reason));
                builder.state(
                    b"parameter-default-value",
                    DigestEvidence::Unsupported(reason),
                );
            }
            Evidence::Unavailable { reason } => {
                let reason = unavailable_code(*reason);
                builder.state(b"parameter-value", DigestEvidence::Unavailable(reason));
                builder.state(
                    b"parameter-default-value",
                    DigestEvidence::Unavailable(reason),
                );
            }
            Evidence::NotAttempted => {
                builder.state(b"parameter-value", DigestEvidence::NotAttempted);
                builder.state(b"parameter-default-value", DigestEvidence::NotAttempted);
            }
        }
    }
    digest_state(&mut builder, b"video", video, |video| {
        [
            video.fps_numerator,
            video.fps_denominator,
            video.base_width,
            video.base_height,
            video.output_width,
            video.output_height,
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect()
    });
    digest_state(
        &mut builder,
        b"record-directory",
        record_directory,
        |path| path.as_str().as_bytes().to_vec(),
    );
    digest_state(&mut builder, b"stream-service", stream_service, |service| {
        let mut bytes = service.kind.as_bytes().to_vec();
        bytes.extend(canonical_json_bytes(&service.settings));
        bytes
    });
    digest_state(&mut builder, b"outputs", outputs, encode_outputs);
    if let Evidence::Observed(outputs) = outputs {
        for output in outputs {
            mark_gap(&mut builder, b"output-settings-gap", &output.settings);
        }
    }
    builder.finish()
}

fn collection_fingerprint(
    list: &Evidence<ObsSceneCollectionListRecord>,
    inputs: &Evidence<Vec<ObsInputEvidence>>,
) -> EvidenceFingerprint {
    let mut builder = FingerprintBuilder::new(b"retakeforge-obs-collection-evidence-v1");
    digest_state(&mut builder, b"collection", list, |list| {
        list.current.as_str().as_bytes().to_vec()
    });
    digest_state(&mut builder, b"inputs", inputs, encode_inputs);
    if let Evidence::Observed(inputs) = inputs {
        for input in inputs {
            mark_gap(&mut builder, b"input-settings-gap", &input.settings);
            mark_gap(&mut builder, b"input-tracks-gap", &input.audio_tracks);
            mark_gap(&mut builder, b"input-filters-gap", &input.filters);
        }
    }
    builder.finish()
}

fn mark_gap<T>(builder: &mut FingerprintBuilder, tag: &[u8], value: &Evidence<T>) {
    match value {
        Evidence::Observed(_) => {}
        Evidence::Unsupported { reason } => {
            builder.state(tag, DigestEvidence::Unsupported(unsupported_code(*reason)));
        }
        Evidence::Unavailable { reason } => {
            builder.state(tag, DigestEvidence::Unavailable(unavailable_code(*reason)));
        }
        Evidence::NotAttempted => builder.state(tag, DigestEvidence::NotAttempted),
    }
}

fn encode_outputs(outputs: &Vec<ObsOutputEvidence>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for output in outputs {
        push(&mut bytes, output.name.as_str().as_bytes());
        push(&mut bytes, output.kind.as_bytes());
        bytes.extend(output.width.to_le_bytes());
        bytes.extend(output.height.to_le_bytes());
        bytes.push(u8::from(output.flags.audio));
        bytes.push(u8::from(output.flags.video));
        bytes.push(u8::from(output.flags.encoded));
        bytes.push(u8::from(output.flags.multi_track));
        bytes.push(u8::from(output.flags.service));
        match &output.settings {
            Evidence::Observed(settings) => {
                bytes.push(1);
                push(&mut bytes, &canonical_json_bytes(settings));
            }
            other => push_evidence_marker(&mut bytes, other),
        }
    }
    bytes
}

fn encode_inputs(inputs: &Vec<ObsInputEvidence>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for input in inputs {
        push(&mut bytes, input.uuid.as_bytes());
        push(&mut bytes, input.kind.as_bytes());
        push(&mut bytes, input.unversioned_kind.as_bytes());
        match &input.settings {
            Evidence::Observed(settings) => {
                bytes.push(1);
                push(&mut bytes, &canonical_json_bytes(&settings.settings));
            }
            other => push_evidence_marker(&mut bytes, other),
        }
        match &input.audio_tracks {
            Evidence::Observed(tracks) => {
                bytes.push(1);
                bytes.extend(tracks.iter().map(|enabled| u8::from(*enabled)));
            }
            other => push_evidence_marker(&mut bytes, other),
        }
        match &input.filters {
            Evidence::Observed(filters) => {
                bytes.push(1);
                for filter in filters {
                    push(&mut bytes, filter.owner_uuid.as_bytes());
                    push(&mut bytes, filter.name.as_str().as_bytes());
                    push(&mut bytes, filter.kind.as_bytes());
                    bytes.extend(filter.index.to_le_bytes());
                    bytes.push(u8::from(filter.enabled));
                    push(&mut bytes, &canonical_json_bytes(&filter.settings));
                }
            }
            other => push_evidence_marker(&mut bytes, other),
        }
    }
    bytes
}

fn push(bytes: &mut Vec<u8>, value: &[u8]) {
    bytes.extend((value.len() as u64).to_le_bytes());
    bytes.extend(value);
}

fn push_evidence_marker<T>(bytes: &mut Vec<u8>, evidence: &Evidence<T>) {
    match evidence {
        Evidence::Observed(_) => bytes.push(1),
        Evidence::Unsupported { reason } => {
            bytes.push(2);
            push(bytes, unsupported_code(*reason).as_bytes());
        }
        Evidence::Unavailable { reason } => {
            bytes.push(3);
            push(bytes, unavailable_code(*reason).as_bytes());
        }
        Evidence::NotAttempted => bytes.push(4),
    }
}

fn unsupported_code(reason: UnsupportedReason) -> &'static str {
    match reason {
        UnsupportedReason::FilterUuid => "filter-uuid",
        UnsupportedReason::SceneMembershipIdentity => "scene-membership-identity",
        UnsupportedReason::VendorEnumeration => "vendor-enumeration",
        UnsupportedReason::PluginPackageBuild => "plugin-package-build",
    }
}

fn unavailable_code(reason: UnavailableReason) -> &'static str {
    match reason {
        UnavailableReason::Timeout => "timeout",
        UnavailableReason::Disconnected => "disconnected",
        UnavailableReason::RequestFailed => "request-failed",
        UnavailableReason::Unrecognized => "unrecognized",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_reasons_remain_distinct() {
        assert_ne!(
            unavailable_code(UnavailableReason::Timeout),
            unavailable_code(UnavailableReason::Disconnected)
        );
        assert_ne!(
            unavailable_code(UnavailableReason::RequestFailed),
            unavailable_code(UnavailableReason::Unrecognized)
        );
    }

    #[tokio::test]
    async fn diagnostic_has_only_counts_states_and_short_prefixes() {
        let snapshot = super::super::test_support::snapshot_fixture().await;
        let diagnostic = snapshot.diagnostic();
        let rendered = format!("{diagnostic:?}");
        for secret in super::super::test_support::SENSITIVE_SENTINELS {
            assert!(!rendered.contains(*secret));
        }
        assert_eq!(diagnostic.profile_fingerprint_prefix.len(), 12);
        assert_eq!(diagnostic.collection_fingerprint_prefix.len(), 12);
    }

    #[test]
    fn canonical_settings_digest_is_order_independent() {
        let left = serde_json::json!({"b": 2, "a": {"y": 2, "x": 1}});
        let right = serde_json::json!({"a": {"x": 1, "y": 2}, "b": 2});
        assert_eq!(
            super::super::digest::canonical_json_digest(&left).prefix(),
            super::super::digest::canonical_json_digest(&right).prefix()
        );
    }
}
