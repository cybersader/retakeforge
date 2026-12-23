//! Versioned transcript evidence and its pure validation rules.

use crate::types::{ProjectId, TakeId, TakeOwnershipId};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

#[allow(unused_imports)]
pub use crate::timeaxis::{
    timing_table_digest, AssumedPrimingBasis, CitedDelayExample, DurationMs, Seq,
    TakeMediaRevision, TakeMs, TimingQualification, TimingQualificationError,
    TimingQualificationKind,
};

pub const TRANSCRIPT_SCHEMA_VERSION: u32 = 1;
/// JavaScript's largest exactly representable integer. Sample and byte counts
/// remain JSON numbers only while validation proves they stay under this bound.
pub const JSON_SAFE_U64_MAX: u64 = 9_007_199_254_740_991;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EvidenceRunId(pub String);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TranscriptWordId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TranscriptSegmentId(pub u32);

fn serialize_u64_decimal<S>(value: u64, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    serializer.serialize_str(&value.to_string())
}

fn deserialize_u64_decimal<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    let value = String::deserialize(deserializer)?;
    if value.is_empty()
        || (value.len() > 1 && value.starts_with('0'))
        || !value.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(serde::de::Error::custom(
            "expected a canonical unsigned decimal string",
        ));
    }
    value.parse().map_err(serde::de::Error::custom)
}

pub(crate) mod u64_decimal {
    use super::*;

    pub fn serialize<S>(value: &u64, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serialize_u64_decimal(*value, serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<u64, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserialize_u64_decimal(deserializer)
    }
}

mod take_ms_decimal {
    use super::*;

    pub fn serialize<S>(value: &TakeMs, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serialize_u64_decimal(value.0, serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<TakeMs, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserialize_u64_decimal(deserializer).map(TakeMs)
    }
}

mod take_media_revision_wire {
    use super::*;

    #[derive(Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct WireRevision {
        project_id: String,
        take_id: String,
        #[serde(with = "u64_decimal")]
        media_generation: u64,
        #[serde(with = "u64_decimal")]
        first_seq: u64,
        #[serde(with = "u64_decimal")]
        last_seq: u64,
        #[serde(with = "u64_decimal")]
        gop_count: u64,
        #[serde(with = "u64_decimal")]
        duration_ms: u64,
    }

    pub fn serialize<S>(value: &TakeMediaRevision, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        WireRevision {
            project_id: value.project_id.clone(),
            take_id: value.take_id.clone(),
            media_generation: value.media_generation,
            first_seq: value.first_seq.0,
            last_seq: value.last_seq.0,
            gop_count: value.gop_count,
            duration_ms: value.duration_ms.0,
        }
        .serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<TakeMediaRevision, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = WireRevision::deserialize(deserializer)?;
        Ok(TakeMediaRevision {
            project_id: value.project_id,
            take_id: value.take_id,
            media_generation: value.media_generation,
            first_seq: Seq(value.first_seq),
            last_seq: Seq(value.last_seq),
            gop_count: value.gop_count,
            duration_ms: DurationMs(value.duration_ms),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TranscriptStatus {
    None,
    Pending,
    Ok,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TranscriptPhase {
    Queued,
    WaitingForCapture,
    ResolvingMedia,
    DecodingAudio,
    Transcribing,
    WritingArtifact,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptFailureSummary {
    pub code: String,
    pub message: String,
}

/// Advisory lifecycle state for the latest attempt. This sidecar is derived
/// metadata: its absence, staleness, or corruption never invalidates a validated
/// transcript artifact, and transcript words never enter it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptStatusRecord {
    /// Absent only for legacy numeric status files, which remain decodable but are never attached
    /// to a current take without an independently persisted ownership identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub take_ownership_id: Option<TakeOwnershipId>,
    #[serde(with = "u64_decimal")]
    pub generation: u64,
    pub status: TranscriptStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<TranscriptPhase>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<TranscriptFailureSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_run_id: Option<EvidenceRunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_schema_version: Option<u32>,
}

/// Canonical notification and status-query DTO. The nullable fields are
/// intentionally present as JSON `null`; consumers receive one stable shape for
/// every lifecycle state rather than inferring missing keys.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TranscriptUpdatedPayload {
    pub project_id: ProjectId,
    pub take_id: TakeId,
    #[serde(with = "u64_decimal")]
    pub generation: u64,
    pub status: TranscriptStatus,
    pub phase: Option<TranscriptPhase>,
    #[serde(
        default,
        serialize_with = "serialize_optional_progress",
        deserialize_with = "deserialize_optional_progress"
    )]
    pub progress: Option<f32>,
    pub active_run_id: Option<EvidenceRunId>,
    pub artifact_schema_version: Option<u32>,
    pub stale_artifact_available: bool,
    pub error: Option<TranscriptFailureSummary>,
}

fn serialize_optional_progress<S>(value: &Option<f32>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    match value {
        None => serializer.serialize_none(),
        Some(value) if value.is_finite() && (0.0..=1.0).contains(value) => {
            serializer.serialize_some(value)
        }
        Some(_) => Err(serde::ser::Error::custom(
            "transcript progress must be finite and inside [0, 1]",
        )),
    }
}

fn deserialize_optional_progress<'de, D>(deserializer: D) -> Result<Option<f32>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<f32>::deserialize(deserializer)?;
    if value.is_some_and(|value| !value.is_finite() || !(0.0..=1.0).contains(&value)) {
        return Err(serde::de::Error::custom(
            "transcript progress must be finite and inside [0, 1]",
        ));
    }
    Ok(value)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedAudioRevision {
    pub sample_rate_hz: u32,
    pub channels: u8,
    pub sample_format: String,
    pub sample_count: u64,
    pub pcm_sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptLanguage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested: Option<String>,
    pub resolved: String,
    pub source: TranscriptLanguageSource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TranscriptLanguageSource {
    Requested,
    Detected,
    EngineDefault,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptPolicyIdentity {
    pub id: String,
    pub version: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptEngineProvenance {
    pub engine_id: String,
    pub adapter_version: u32,
    pub runtime_name: String,
    pub runtime_version: String,
    pub runtime_revision: String,
    pub word_time_unit_ms: u32,
    pub word_grouping_version: u32,
    /// Absent only for historical schema-v1 artifacts written before chunk-policy provenance was
    /// added. Absence is unknown evidence and is never defaulted to the current policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chunk_policy: Option<TranscriptPolicyIdentity>,
    pub confidence_method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precision_qualification: Option<String>,
    pub precision_edits_authorized: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptModelProvenance {
    pub model_id: String,
    pub artifact_name: String,
    pub format: String,
    pub quantization: String,
    pub byte_length: u64,
    pub sha256: String,
    pub source_revision: String,
    pub license: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptSegment {
    pub id: TranscriptSegmentId,
    #[serde(with = "take_ms_decimal")]
    pub start_ms: TakeMs,
    #[serde(with = "take_ms_decimal")]
    pub end_ms: TakeMs,
    pub word_start: u32,
    pub word_end: u32,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptWord {
    pub id: TranscriptWordId,
    pub segment_id: TranscriptSegmentId,
    #[serde(with = "take_ms_decimal")]
    pub start_ms: TakeMs,
    #[serde(with = "take_ms_decimal")]
    pub end_ms: TakeMs,
    pub text: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_optional_finite_f32"
    )]
    pub confidence: Option<f32>,
}

fn serialize_optional_finite_f32<S>(value: &Option<f32>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    match value {
        None => serializer.serialize_none(),
        Some(value) if value.is_finite() => serializer.serialize_some(value),
        Some(_) => Err(serde::ser::Error::custom(
            "transcript confidence must be finite",
        )),
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptArtifact {
    pub schema_version: u32,
    pub run_id: EvidenceRunId,
    /// Absent only for legacy evidence. Current-take APIs require an exact owner-bound namespace and
    /// record match, so an old numeric artifact cannot be adopted by a replacement take.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub take_ownership_id: Option<TakeOwnershipId>,
    #[serde(with = "take_media_revision_wire")]
    pub media_revision: TakeMediaRevision,
    #[serde(with = "u64_decimal")]
    pub timing_table_digest: u64,
    pub normalized_audio: NormalizedAudioRevision,
    /// How well this evidence's time coordinate is tied to real audio content. Additive in
    /// schema version 1: an older artifact without this key reads back as `Unknown`, which is
    /// never upgraded into a stronger claim.
    #[serde(default = "TimingQualification::unknown")]
    pub timing_qualification: TimingQualification,
    pub language: TranscriptLanguage,
    pub engine: TranscriptEngineProvenance,
    pub model: TranscriptModelProvenance,
    pub generated_at: String,
    pub status: TranscriptStatus,
    pub text: String,
    pub segments: Vec<TranscriptSegment>,
    pub words: Vec<TranscriptWord>,
}

impl TranscriptArtifact {
    /// Effective operation authority for this artifact. The engine flag records only that the
    /// runtime/model/adapter axis was qualified; readers must never use it alone. A missing legacy
    /// timing field deserializes to `Unknown`, and both timing variants available today deny
    /// precision without rewriting the historical engine evidence.
    pub fn effective_precision_edits_authorized(&self) -> bool {
        let engine_axis_valid = self.engine.precision_edits_authorized
            && self
                .engine
                .precision_qualification
                .as_deref()
                .is_some_and(|qualification| !qualification.trim().is_empty())
            && self.engine.chunk_policy.is_some();
        engine_axis_valid && self.timing_qualification.authorizes_precision_edits()
    }
}

/// The four extraction-owned fields that must move into a transcript artifact together. Fields
/// are private and the supported `apply_to` path replaces all four in one operation, preventing a
/// caller from pairing one extraction's timing caveat with another extraction's identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscriptArtifactEvidence {
    media_revision: TakeMediaRevision,
    timing_table_digest: u64,
    normalized_audio: NormalizedAudioRevision,
    timing_qualification: TimingQualification,
}

impl TranscriptArtifactEvidence {
    pub(crate) fn from_extraction(
        media_revision: TakeMediaRevision,
        timing_table_digest: u64,
        normalized_audio: NormalizedAudioRevision,
        timing_qualification: TimingQualification,
    ) -> Self {
        Self {
            media_revision,
            timing_table_digest,
            normalized_audio,
            timing_qualification,
        }
    }

    pub fn media_revision(&self) -> &TakeMediaRevision {
        &self.media_revision
    }

    pub fn timing_table_digest(&self) -> u64 {
        self.timing_table_digest
    }

    pub fn normalized_audio(&self) -> &NormalizedAudioRevision {
        &self.normalized_audio
    }

    pub fn timing_qualification(&self) -> &TimingQualification {
        &self.timing_qualification
    }

    pub fn apply_to(&self, artifact: &mut TranscriptArtifact) {
        artifact.media_revision = self.media_revision.clone();
        artifact.timing_table_digest = self.timing_table_digest;
        artifact.normalized_audio = self.normalized_audio.clone();
        artifact.timing_qualification = self.timing_qualification.clone();
    }
}

#[derive(Debug, Error)]
pub enum TranscriptValidationError {
    #[error("unsupported transcript schema version {found}; supported version is {supported}")]
    UnknownSchemaVersion { found: u32, supported: u32 },
    #[error("the active transcript artifact status must be ok, found {found:?}")]
    ArtifactStatusNotOk { found: TranscriptStatus },
    #[error("transcript identity field {field} is empty")]
    EmptyIdentity { field: &'static str },
    #[error("invalid take media revision: {reason}")]
    InvalidMediaRevision { reason: &'static str },
    #[error("take media revision GOP count is {actual}, expected {expected}")]
    MediaRevisionGopCountMismatch { expected: u64, actual: u64 },
    #[error("segment ID at index {index} is {actual:?}, expected {expected:?}")]
    NonContiguousSegmentId {
        index: usize,
        expected: TranscriptSegmentId,
        actual: TranscriptSegmentId,
    },
    #[error("word ID at index {index} is {actual:?}, expected {expected:?}")]
    NonContiguousWordId {
        index: usize,
        expected: TranscriptWordId,
        actual: TranscriptWordId,
    },
    #[error(
        "segment {id:?} has invalid half-open range {start:?}..{end:?} for duration {duration:?}"
    )]
    InvalidSegmentRange {
        id: TranscriptSegmentId,
        start: TakeMs,
        end: TakeMs,
        duration: DurationMs,
    },
    #[error("segment {current:?} is reordered or overlaps segment {previous:?}")]
    SegmentOrderOrOverlap {
        previous: TranscriptSegmentId,
        current: TranscriptSegmentId,
    },
    #[error(
        "word {id:?} has invalid half-open range {start:?}..{end:?} for duration {duration:?}"
    )]
    InvalidWordRange {
        id: TranscriptWordId,
        start: TakeMs,
        end: TakeMs,
        duration: DurationMs,
    },
    #[error("word {current:?} is reordered or overlaps word {previous:?}")]
    WordOrderOrOverlap {
        previous: TranscriptWordId,
        current: TranscriptWordId,
    },
    #[error("word {word:?} references unknown segment {segment:?}")]
    UnknownWordSegment {
        word: TranscriptWordId,
        segment: TranscriptSegmentId,
    },
    #[error("word {word:?} lies outside segment {segment:?}")]
    WordOutsideSegment {
        word: TranscriptWordId,
        segment: TranscriptSegmentId,
    },
    #[error(
        "segment {segment:?} has invalid word index range {start}..{end} for {word_count} words"
    )]
    InvalidSegmentWordRange {
        segment: TranscriptSegmentId,
        start: u32,
        end: u32,
        word_count: usize,
    },
    #[error("segment {segment:?} word range includes word {word:?} owned by {actual_segment:?}")]
    SegmentWordRangeForeignWord {
        segment: TranscriptSegmentId,
        word: TranscriptWordId,
        actual_segment: TranscriptSegmentId,
    },
    #[error("word {word:?} references segment {segment:?} but lies outside its word range")]
    SegmentWordRangeMissingWord {
        segment: TranscriptSegmentId,
        word: TranscriptWordId,
    },
    #[error("word {word:?} confidence {confidence} is not finite or outside [0, 1]")]
    InvalidConfidence {
        word: TranscriptWordId,
        confidence: f32,
    },
    #[error("normalized audio must be 16000 Hz, found {actual}")]
    InvalidSampleRate { actual: u32 },
    #[error("normalized audio must have one channel, found {actual}")]
    InvalidChannelCount { actual: u8 },
    #[error("normalized audio must use s16le, found {actual}")]
    InvalidSampleFormat { actual: String },
    #[error("normalized audio sampleCount must be positive")]
    EmptyNormalizedAudio,
    #[error("evidence count {field} must be positive")]
    InvalidEvidenceCount { field: &'static str },
    #[error("wire number {field} is {actual}, exceeding JavaScript's safe integer maximum")]
    UnsafeWireNumber { field: &'static str, actual: u64 },
    #[error("required digest or runtime revision {field} is empty")]
    EmptyDigest { field: &'static str },
    #[error("{field} must be a 64-character hexadecimal SHA-256 digest")]
    InvalidSha256 { field: &'static str },
    #[error("required provenance version or unit {field} must be positive")]
    InvalidProvenanceVersion { field: &'static str },
    #[error("engine.confidenceMethod must end in a positive -vN version suffix")]
    InvalidConfidenceMethod,
    #[error("engine.chunkPolicy is malformed: {reason}")]
    InvalidChunkPolicyIdentity { reason: &'static str },
    #[error("an empty-word no-speech artifact must also have empty segments and text")]
    ContradictoryNoSpeechArtifact,
    #[error("a transcript with timed words must have nonempty transcript text")]
    EmptyTranscriptText,
    #[error("precision edits require a nonempty precision qualification")]
    PrecisionQualificationRequired,
    #[error("timing qualification is malformed: {0}")]
    InvalidTimingQualification(TimingQualificationError),
}

pub fn validate_transcript_artifact(
    artifact: &TranscriptArtifact,
) -> Result<(), TranscriptValidationError> {
    if artifact.schema_version != TRANSCRIPT_SCHEMA_VERSION {
        return Err(TranscriptValidationError::UnknownSchemaVersion {
            found: artifact.schema_version,
            supported: TRANSCRIPT_SCHEMA_VERSION,
        });
    }
    if artifact.status != TranscriptStatus::Ok {
        return Err(TranscriptValidationError::ArtifactStatusNotOk {
            found: artifact.status,
        });
    }
    require_identity("runId", &artifact.run_id.0)?;
    require_identity(
        "mediaRevision.projectId",
        &artifact.media_revision.project_id,
    )?;
    require_identity("mediaRevision.takeId", &artifact.media_revision.take_id)?;
    validate_media_revision(&artifact.media_revision)?;

    if artifact.normalized_audio.sample_rate_hz != 16_000 {
        return Err(TranscriptValidationError::InvalidSampleRate {
            actual: artifact.normalized_audio.sample_rate_hz,
        });
    }
    if artifact.normalized_audio.channels != 1 {
        return Err(TranscriptValidationError::InvalidChannelCount {
            actual: artifact.normalized_audio.channels,
        });
    }
    if artifact.normalized_audio.sample_format != "s16le" {
        return Err(TranscriptValidationError::InvalidSampleFormat {
            actual: artifact.normalized_audio.sample_format.clone(),
        });
    }
    if artifact.normalized_audio.sample_count == 0 {
        return Err(TranscriptValidationError::EmptyNormalizedAudio);
    }
    require_json_safe_number(
        "normalizedAudio.sampleCount",
        artifact.normalized_audio.sample_count,
    )?;
    require_sha256(
        "normalizedAudio.pcmSha256",
        &artifact.normalized_audio.pcm_sha256,
    )?;

    require_identity("language.resolved", &artifact.language.resolved)?;
    if let Some(requested) = &artifact.language.requested {
        require_identity("language.requested", requested)?;
    }
    require_identity("generatedAt", &artifact.generated_at)?;

    require_identity("engine.engineId", &artifact.engine.engine_id)?;
    require_identity("engine.runtimeName", &artifact.engine.runtime_name)?;
    require_identity("engine.runtimeVersion", &artifact.engine.runtime_version)?;
    require_digest("engine.runtimeRevision", &artifact.engine.runtime_revision)?;
    require_versioned_confidence_method(&artifact.engine.confidence_method)?;
    require_positive("engine.adapterVersion", artifact.engine.adapter_version)?;
    require_positive("engine.wordTimeUnitMs", artifact.engine.word_time_unit_ms)?;
    require_positive(
        "engine.wordGroupingVersion",
        artifact.engine.word_grouping_version,
    )?;
    if let Some(policy) = &artifact.engine.chunk_policy {
        if policy.id.trim().is_empty() {
            return Err(TranscriptValidationError::InvalidChunkPolicyIdentity {
                reason: "present policy ID is empty",
            });
        }
        if policy.version == 0 {
            return Err(TranscriptValidationError::InvalidChunkPolicyIdentity {
                reason: "present policy version is zero",
            });
        }
    }

    require_identity("model.modelId", &artifact.model.model_id)?;
    require_identity("model.artifactName", &artifact.model.artifact_name)?;
    require_identity("model.format", &artifact.model.format)?;
    require_identity("model.quantization", &artifact.model.quantization)?;
    require_identity("model.sourceRevision", &artifact.model.source_revision)?;
    require_identity("model.license", &artifact.model.license)?;
    if artifact.model.byte_length == 0 {
        return Err(TranscriptValidationError::InvalidEvidenceCount {
            field: "model.byteLength",
        });
    }
    require_json_safe_number("model.byteLength", artifact.model.byte_length)?;
    require_sha256("model.sha256", &artifact.model.sha256)?;

    if artifact.words.is_empty() {
        if !artifact.segments.is_empty() || !artifact.text.trim().is_empty() {
            return Err(TranscriptValidationError::ContradictoryNoSpeechArtifact);
        }
    } else if artifact.text.trim().is_empty() {
        return Err(TranscriptValidationError::EmptyTranscriptText);
    }

    // Validate both evidence axes structurally, but do not confuse an engine qualification claim
    // with authority for this artifact's timing. Historical engine evidence remains readable;
    // `TranscriptArtifact::effective_precision_edits_authorized` computes the weaker-axis result.
    artifact
        .timing_qualification
        .check_shape(artifact.normalized_audio.sample_rate_hz)
        .map_err(TranscriptValidationError::InvalidTimingQualification)?;
    if let Some(basis) = &artifact.timing_qualification.basis {
        require_json_safe_number(
            "timingQualification.basis.assumedPrimingSourceSamples",
            basis.assumed_priming_source_samples,
        )?;
        require_json_safe_number(
            "timingQualification.basis.assumedPrimingNormalizedSamples",
            basis.assumed_priming_normalized_samples,
        )?;
        for example in &basis.cited_delay_examples {
            require_json_safe_number(
                "timingQualification.basis.citedDelayExamples[].delaySourceSamples",
                example.delay_source_samples,
            )?;
            require_json_safe_number(
                "timingQualification.basis.citedDelayExamples[].shiftNormalizedSamples",
                example.shift_normalized_samples,
            )?;
        }
    }
    if artifact.engine.precision_edits_authorized
        && artifact
            .engine
            .precision_qualification
            .as_deref()
            .is_none_or(|qualification| qualification.trim().is_empty())
    {
        return Err(TranscriptValidationError::PrecisionQualificationRequired);
    }

    validate_segments(artifact)?;
    validate_words(artifact)?;
    validate_segment_word_ranges(artifact)?;
    Ok(())
}

pub fn validate_transcript_status_record(
    record: &TranscriptStatusRecord,
) -> Result<(), TranscriptStatusValidationError> {
    if let Some(run_id) = &record.active_run_id {
        if run_id.0.trim().is_empty() {
            return Err(TranscriptStatusValidationError::EmptyActiveRunId);
        }
    }
    if let Some(version) = record.artifact_schema_version {
        if version != TRANSCRIPT_SCHEMA_VERSION {
            return Err(
                TranscriptStatusValidationError::UnknownArtifactSchemaVersion {
                    found: version,
                    supported: TRANSCRIPT_SCHEMA_VERSION,
                },
            );
        }
    }
    match record.status {
        TranscriptStatus::Failed => {
            let failure = record
                .failure
                .as_ref()
                .ok_or(TranscriptStatusValidationError::MissingFailure)?;
            if failure.code.trim().is_empty() || failure.message.trim().is_empty() {
                return Err(TranscriptStatusValidationError::EmptyFailureSummary);
            }
        }
        _ if record.failure.is_some() => {
            return Err(TranscriptStatusValidationError::UnexpectedFailure)
        }
        TranscriptStatus::Ok => {
            if record.active_run_id.is_none() || record.artifact_schema_version.is_none() {
                return Err(TranscriptStatusValidationError::IncompleteOkStatus);
            }
        }
        TranscriptStatus::None | TranscriptStatus::Pending => {}
    }
    Ok(())
}

#[derive(Debug, Error)]
pub enum TranscriptStatusValidationError {
    #[error("activeRunId is empty")]
    EmptyActiveRunId,
    #[error(
        "unsupported status artifact schema version {found}; supported version is {supported}"
    )]
    UnknownArtifactSchemaVersion { found: u32, supported: u32 },
    #[error("failed transcript status is missing its failure summary")]
    MissingFailure,
    #[error("transcript failure code and message must be nonempty")]
    EmptyFailureSummary,
    #[error("a non-failed transcript status cannot carry a failure summary")]
    UnexpectedFailure,
    #[error("ok transcript status requires activeRunId and artifactSchemaVersion")]
    IncompleteOkStatus,
}

fn require_identity(field: &'static str, value: &str) -> Result<(), TranscriptValidationError> {
    if value.trim().is_empty() {
        return Err(TranscriptValidationError::EmptyIdentity { field });
    }
    Ok(())
}

fn require_digest(field: &'static str, value: &str) -> Result<(), TranscriptValidationError> {
    if value.trim().is_empty() {
        return Err(TranscriptValidationError::EmptyDigest { field });
    }
    Ok(())
}

fn require_sha256(field: &'static str, value: &str) -> Result<(), TranscriptValidationError> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(TranscriptValidationError::InvalidSha256 { field });
    }
    Ok(())
}

fn require_versioned_confidence_method(value: &str) -> Result<(), TranscriptValidationError> {
    let valid = value.rsplit_once("-v").is_some_and(|(name, version)| {
        !name.trim().is_empty() && version.parse::<u32>().is_ok_and(|version| version > 0)
    });
    if !valid {
        return Err(TranscriptValidationError::InvalidConfidenceMethod);
    }
    Ok(())
}

fn require_positive(field: &'static str, value: u32) -> Result<(), TranscriptValidationError> {
    if value == 0 {
        return Err(TranscriptValidationError::InvalidProvenanceVersion { field });
    }
    Ok(())
}

fn require_json_safe_number(
    field: &'static str,
    value: u64,
) -> Result<(), TranscriptValidationError> {
    if value > JSON_SAFE_U64_MAX {
        return Err(TranscriptValidationError::UnsafeWireNumber {
            field,
            actual: value,
        });
    }
    Ok(())
}

fn validate_media_revision(revision: &TakeMediaRevision) -> Result<(), TranscriptValidationError> {
    if revision.duration_ms.0 == 0 {
        return Err(TranscriptValidationError::InvalidMediaRevision {
            reason: "durationMs must be positive",
        });
    }
    if revision.first_seq > revision.last_seq {
        return Err(TranscriptValidationError::InvalidMediaRevision {
            reason: "firstSeq exceeds lastSeq",
        });
    }
    let expected = revision
        .last_seq
        .0
        .checked_sub(revision.first_seq.0)
        .and_then(|span| span.checked_add(1))
        .ok_or(TranscriptValidationError::InvalidMediaRevision {
            reason: "inclusive sequence count overflows",
        })?;
    if revision.gop_count != expected {
        return Err(TranscriptValidationError::MediaRevisionGopCountMismatch {
            expected,
            actual: revision.gop_count,
        });
    }
    Ok(())
}

fn validate_segments(artifact: &TranscriptArtifact) -> Result<(), TranscriptValidationError> {
    let duration = artifact.media_revision.duration_ms;
    for (index, segment) in artifact.segments.iter().enumerate() {
        let expected = TranscriptSegmentId(u32::try_from(index).unwrap_or(u32::MAX));
        if segment.id != expected {
            return Err(TranscriptValidationError::NonContiguousSegmentId {
                index,
                expected,
                actual: segment.id,
            });
        }
        if segment.start_ms >= segment.end_ms || segment.end_ms.0 > duration.0 {
            return Err(TranscriptValidationError::InvalidSegmentRange {
                id: segment.id,
                start: segment.start_ms,
                end: segment.end_ms,
                duration,
            });
        }
        if let Some(previous) = index
            .checked_sub(1)
            .map(|previous| &artifact.segments[previous])
        {
            if previous.end_ms > segment.start_ms {
                return Err(TranscriptValidationError::SegmentOrderOrOverlap {
                    previous: previous.id,
                    current: segment.id,
                });
            }
        }
    }
    Ok(())
}

fn validate_words(artifact: &TranscriptArtifact) -> Result<(), TranscriptValidationError> {
    let duration = artifact.media_revision.duration_ms;
    for (index, word) in artifact.words.iter().enumerate() {
        let expected = TranscriptWordId(u32::try_from(index).unwrap_or(u32::MAX));
        if word.id != expected {
            return Err(TranscriptValidationError::NonContiguousWordId {
                index,
                expected,
                actual: word.id,
            });
        }
        if word.start_ms >= word.end_ms || word.end_ms.0 > duration.0 {
            return Err(TranscriptValidationError::InvalidWordRange {
                id: word.id,
                start: word.start_ms,
                end: word.end_ms,
                duration,
            });
        }
        if let Some(previous) = index
            .checked_sub(1)
            .map(|previous| &artifact.words[previous])
        {
            if previous.end_ms > word.start_ms {
                return Err(TranscriptValidationError::WordOrderOrOverlap {
                    previous: previous.id,
                    current: word.id,
                });
            }
        }
        let segment = artifact.segments.get(word.segment_id.0 as usize).ok_or(
            TranscriptValidationError::UnknownWordSegment {
                word: word.id,
                segment: word.segment_id,
            },
        )?;
        if segment.id != word.segment_id {
            return Err(TranscriptValidationError::UnknownWordSegment {
                word: word.id,
                segment: word.segment_id,
            });
        }
        if word.start_ms < segment.start_ms || word.end_ms > segment.end_ms {
            return Err(TranscriptValidationError::WordOutsideSegment {
                word: word.id,
                segment: word.segment_id,
            });
        }
        if let Some(confidence) = word.confidence {
            if !confidence.is_finite() || !(0.0..=1.0).contains(&confidence) {
                return Err(TranscriptValidationError::InvalidConfidence {
                    word: word.id,
                    confidence,
                });
            }
        }
    }
    Ok(())
}

fn validate_segment_word_ranges(
    artifact: &TranscriptArtifact,
) -> Result<(), TranscriptValidationError> {
    for segment in &artifact.segments {
        let start = segment.word_start as usize;
        let end = segment.word_end as usize;
        if start > end || end > artifact.words.len() {
            return Err(TranscriptValidationError::InvalidSegmentWordRange {
                segment: segment.id,
                start: segment.word_start,
                end: segment.word_end,
                word_count: artifact.words.len(),
            });
        }
        for word in &artifact.words[start..end] {
            if word.segment_id != segment.id {
                return Err(TranscriptValidationError::SegmentWordRangeForeignWord {
                    segment: segment.id,
                    word: word.id,
                    actual_segment: word.segment_id,
                });
            }
        }
        for (index, word) in artifact.words.iter().enumerate() {
            if word.segment_id == segment.id && !(start..end).contains(&index) {
                return Err(TranscriptValidationError::SegmentWordRangeMissingWord {
                    segment: segment.id,
                    word: word.id,
                });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// The single canonical profile extraction produces for 48 kHz AAC-LC fixtures.
    fn approximate_navigation_fixture() -> TimingQualification {
        TimingQualification::current_approximate_navigation(16_000).unwrap()
    }

    fn rich_artifact() -> TranscriptArtifact {
        TranscriptArtifact {
            schema_version: TRANSCRIPT_SCHEMA_VERSION,
            run_id: EvidenceRunId("run-0001".into()),
            take_ownership_id: None,
            media_revision: TakeMediaRevision {
                project_id: "project-1".into(),
                take_id: "take-7".into(),
                media_generation: 3,
                first_seq: Seq(40),
                last_seq: Seq(42),
                gop_count: 3,
                duration_ms: DurationMs(3_000),
            },
            timing_table_digest: 0x1234_5678,
            normalized_audio: NormalizedAudioRevision {
                sample_rate_hz: 16_000,
                channels: 1,
                sample_format: "s16le".into(),
                sample_count: 48_000,
                pcm_sha256: "a".repeat(64),
            },
            timing_qualification: approximate_navigation_fixture(),
            language: TranscriptLanguage {
                requested: Some("en-US".into()),
                resolved: "en-US".into(),
                source: TranscriptLanguageSource::Requested,
            },
            engine: TranscriptEngineProvenance {
                engine_id: "parakeet".into(),
                adapter_version: 2,
                runtime_name: "whisper.cpp".into(),
                runtime_version: "v1.9.2".into(),
                runtime_revision: "306c88f4".into(),
                word_time_unit_ms: 10,
                word_grouping_version: 1,
                chunk_policy: Some(TranscriptPolicyIdentity {
                    id: "parakeet-whole-word-hypothesis-v2".into(),
                    version: 2,
                }),
                confidence_method: "geometric-mean-v1".into(),
                precision_qualification: Some("rf-word-start-v1".into()),
                // Evidence produced under the approved approximate-navigation contract can
                // never authorize precision edits, so the shared fixture keeps this false and
                // the dedicated timing-veto tests opt in explicitly.
                precision_edits_authorized: false,
            },
            model: TranscriptModelProvenance {
                model_id: "nvidia/parakeet-tdt-0.6b-v3".into(),
                artifact_name: "ggml-parakeet.bin".into(),
                format: "whisper.cpp-parakeet-bin".into(),
                quantization: "q8_0".into(),
                byte_length: 668_757_119,
                sha256: "b".repeat(64),
                source_revision: "35156454".into(),
                license: "CC-BY-4.0".into(),
            },
            generated_at: "2026-08-16T00:00:00Z".into(),
            status: TranscriptStatus::Ok,
            text: "hello world".into(),
            segments: vec![TranscriptSegment {
                id: TranscriptSegmentId(0),
                start_ms: TakeMs(100),
                end_ms: TakeMs(3_000),
                word_start: 0,
                word_end: 2,
                text: "hello world".into(),
            }],
            words: vec![
                TranscriptWord {
                    id: TranscriptWordId(0),
                    segment_id: TranscriptSegmentId(0),
                    start_ms: TakeMs(100),
                    end_ms: TakeMs(500),
                    text: "hello".into(),
                    confidence: Some(0.95),
                },
                TranscriptWord {
                    id: TranscriptWordId(1),
                    segment_id: TranscriptSegmentId(0),
                    start_ms: TakeMs(500),
                    end_ms: TakeMs(3_000),
                    text: "world".into(),
                    confidence: None,
                },
            ],
        }
    }

    fn assert_exact_keys(value: &Value, expected: &[&str]) {
        let object = value.as_object().expect("expected JSON object");
        let mut actual: Vec<_> = object.keys().map(String::as_str).collect();
        let mut expected = expected.to_vec();
        actual.sort_unstable();
        expected.sort_unstable();
        assert_eq!(actual, expected);
    }

    #[test]
    fn rich_artifact_round_trips_with_exact_camel_case_keys() {
        let artifact = rich_artifact();
        let value = serde_json::to_value(&artifact).unwrap();
        assert_exact_keys(
            &value,
            &[
                "schemaVersion",
                "runId",
                "mediaRevision",
                "timingTableDigest",
                "normalizedAudio",
                "timingQualification",
                "language",
                "engine",
                "model",
                "generatedAt",
                "status",
                "text",
                "segments",
                "words",
            ],
        );
        assert_exact_keys(
            &value["mediaRevision"],
            &[
                "projectId",
                "takeId",
                "mediaGeneration",
                "firstSeq",
                "lastSeq",
                "gopCount",
                "durationMs",
            ],
        );
        assert_exact_keys(
            &value["normalizedAudio"],
            &[
                "sampleRateHz",
                "channels",
                "sampleFormat",
                "sampleCount",
                "pcmSha256",
            ],
        );
        assert_exact_keys(&value["timingQualification"], &["kind", "basis"]);
        assert_eq!(
            value["timingQualification"]["kind"],
            "approximate-navigation"
        );
        assert_exact_keys(
            &value["timingQualification"]["basis"],
            &[
                "assumedPrimingSourceSamples",
                "assumedPrimingNormalizedSamples",
                "measuredConfigurationSourceRateHz",
                "measuredConfigurationEncoder",
                "citedDelayExamples",
            ],
        );
        assert_exact_keys(
            &value["timingQualification"]["basis"]["citedDelayExamples"][0],
            &["encoder", "delaySourceSamples", "shiftNormalizedSamples"],
        );
        assert_exact_keys(&value["language"], &["requested", "resolved", "source"]);
        assert_exact_keys(
            &value["engine"],
            &[
                "engineId",
                "adapterVersion",
                "runtimeName",
                "runtimeVersion",
                "runtimeRevision",
                "wordTimeUnitMs",
                "wordGroupingVersion",
                "chunkPolicy",
                "confidenceMethod",
                "precisionQualification",
                "precisionEditsAuthorized",
            ],
        );
        assert_exact_keys(&value["engine"]["chunkPolicy"], &["id", "version"]);
        assert_exact_keys(
            &value["model"],
            &[
                "modelId",
                "artifactName",
                "format",
                "quantization",
                "byteLength",
                "sha256",
                "sourceRevision",
                "license",
            ],
        );
        assert_exact_keys(
            &value["segments"][0],
            &["id", "startMs", "endMs", "wordStart", "wordEnd", "text"],
        );
        assert_exact_keys(
            &value["words"][0],
            &["id", "segmentId", "startMs", "endMs", "text", "confidence"],
        );
        assert_eq!(value["status"], json!("ok"));
        assert_eq!(value["language"]["source"], json!("requested"));
        assert_eq!(value["timingTableDigest"], json!("305419896"));
        assert_eq!(value["mediaRevision"]["mediaGeneration"], json!("3"));
        assert_eq!(value["mediaRevision"]["firstSeq"], json!("40"));
        assert_eq!(value["mediaRevision"]["lastSeq"], json!("42"));
        assert_eq!(value["mediaRevision"]["gopCount"], json!("3"));
        assert_eq!(value["mediaRevision"]["durationMs"], json!("3000"));
        assert_eq!(value["segments"][0]["startMs"], json!("100"));
        assert_eq!(value["words"][1]["endMs"], json!("3000"));
        let back: TranscriptArtifact = serde_json::from_value(value).unwrap();
        assert_eq!(back, artifact);
    }

    #[test]
    fn owner_bound_artifact_round_trips_with_explicit_owner_key() {
        let owner = TakeOwnershipId::fixture(0xabc);
        let mut artifact = rich_artifact();
        artifact.take_ownership_id = Some(owner.clone());

        let value = serde_json::to_value(&artifact).unwrap();
        assert_eq!(value["takeOwnershipId"], json!(owner.as_str()));
        assert_exact_keys(
            &value,
            &[
                "schemaVersion",
                "runId",
                "takeOwnershipId",
                "mediaRevision",
                "timingTableDigest",
                "normalizedAudio",
                "timingQualification",
                "language",
                "engine",
                "model",
                "generatedAt",
                "status",
                "text",
                "segments",
                "words",
            ],
        );
        assert_eq!(
            serde_json::from_value::<TranscriptArtifact>(value).unwrap(),
            artifact
        );
    }

    #[test]
    fn owner_bound_status_round_trips_with_explicit_owner_key() {
        let owner = TakeOwnershipId::fixture(0xdef);
        let record = TranscriptStatusRecord {
            take_ownership_id: Some(owner.clone()),
            generation: 9,
            status: TranscriptStatus::Pending,
            phase: Some(TranscriptPhase::Queued),
            failure: None,
            active_run_id: Some(EvidenceRunId("run-owner".into())),
            artifact_schema_version: None,
        };

        let value = serde_json::to_value(&record).unwrap();
        assert_eq!(value["takeOwnershipId"], json!(owner.as_str()));
        assert_exact_keys(
            &value,
            &[
                "takeOwnershipId",
                "generation",
                "status",
                "phase",
                "activeRunId",
            ],
        );
        assert_eq!(
            serde_json::from_value::<TranscriptStatusRecord>(value).unwrap(),
            record
        );
    }

    #[test]
    fn malformed_owner_wire_values_are_rejected_but_legacy_absence_reads() {
        let legacy = serde_json::to_value(rich_artifact()).unwrap();
        assert!(legacy.get("takeOwnershipId").is_none());
        assert!(serde_json::from_value::<TranscriptArtifact>(legacy.clone()).is_ok());

        for malformed in [
            json!("1"),
            json!("ABCDEF0123456789ABCDEF0123456789"),
            json!("00000000000000000000000000000000"),
        ] {
            let mut value = legacy.clone();
            value["takeOwnershipId"] = malformed;
            assert!(serde_json::from_value::<TranscriptArtifact>(value).is_err());
        }
    }

    #[test]
    fn status_record_round_trips_with_exact_camel_case_keys() {
        let record = TranscriptStatusRecord {
            take_ownership_id: None,
            generation: 9,
            status: TranscriptStatus::Failed,
            phase: Some(TranscriptPhase::DecodingAudio),
            failure: Some(TranscriptFailureSummary {
                code: "ffmpeg-decode-failed".into(),
                message: "Audio decoding failed.".into(),
            }),
            active_run_id: Some(EvidenceRunId("run-previous".into())),
            artifact_schema_version: Some(TRANSCRIPT_SCHEMA_VERSION),
        };
        let json = serde_json::to_string(&record).unwrap();
        assert_eq!(
            json,
            r#"{"generation":"9","status":"failed","phase":"decoding-audio","failure":{"code":"ffmpeg-decode-failed","message":"Audio decoding failed."},"activeRunId":"run-previous","artifactSchemaVersion":1}"#
        );
        assert_eq!(
            serde_json::from_str::<TranscriptStatusRecord>(&json).unwrap(),
            record
        );
        validate_transcript_status_record(&record).unwrap();
    }

    #[test]
    fn c11_payload_has_exact_keys_explicit_nulls_and_scalar_progress() {
        let payload = TranscriptUpdatedPayload {
            project_id: 7,
            take_id: 9,
            generation: u64::MAX,
            status: TranscriptStatus::Pending,
            phase: None,
            progress: Some(0.5),
            active_run_id: None,
            artifact_schema_version: None,
            stale_artifact_available: false,
            error: None,
        };
        let value = serde_json::to_value(&payload).unwrap();
        assert_exact_keys(
            &value,
            &[
                "projectId",
                "takeId",
                "generation",
                "status",
                "phase",
                "progress",
                "activeRunId",
                "artifactSchemaVersion",
                "staleArtifactAvailable",
                "error",
            ],
        );
        assert_eq!(value["generation"], json!(u64::MAX.to_string()));
        assert_eq!(value["progress"], json!(0.5));
        for key in ["phase", "activeRunId", "artifactSchemaVersion", "error"] {
            assert!(value[key].is_null(), "{key} must be explicit null");
        }
        assert!(value.get("segmentId").is_none());
        assert_eq!(
            serde_json::from_value::<TranscriptUpdatedPayload>(value).unwrap(),
            payload
        );
    }

    #[test]
    fn c11_payload_rejects_noncanonical_generation_unknown_keys_and_invalid_progress() {
        let mut payload = TranscriptUpdatedPayload {
            project_id: 1,
            take_id: 2,
            generation: 3,
            status: TranscriptStatus::Pending,
            phase: Some(TranscriptPhase::Transcribing),
            progress: Some(f32::NAN),
            active_run_id: Some(EvidenceRunId("run-3".into())),
            artifact_schema_version: Some(1),
            stale_artifact_available: true,
            error: None,
        };
        assert!(serde_json::to_value(&payload).is_err());
        payload.progress = Some(1.01);
        assert!(serde_json::to_value(&payload).is_err());
        let base = r#"{"projectId":1,"takeId":2,"generation":"3","status":"pending","phase":null,"progress":null,"activeRunId":null,"artifactSchemaVersion":null,"staleArtifactAvailable":false,"error":null}"#;
        assert!(serde_json::from_str::<TranscriptUpdatedPayload>(base).is_ok());
        assert!(
            serde_json::from_str::<TranscriptUpdatedPayload>(&base.replace("\"3\"", "\"03\""))
                .is_err()
        );
        assert!(serde_json::from_str::<TranscriptUpdatedPayload>(
            &base.replace("\"progress\":null", "\"progress\":2")
        )
        .is_err());
        assert!(serde_json::from_str::<TranscriptUpdatedPayload>(
            &base.replace("\"error\":null", "\"error\":null,\"segmentId\":4")
        )
        .is_err());
    }

    #[test]
    fn rejects_unknown_schema_version_distinctly() {
        let mut artifact = rich_artifact();
        artifact.schema_version = 99;
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::UnknownSchemaVersion { found: 99, .. })
        ));
    }

    #[test]
    fn rejects_zero_width_and_inverted_ranges() {
        let mut artifact = rich_artifact();
        artifact.words[0].end_ms = artifact.words[0].start_ms;
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::InvalidWordRange { .. })
        ));

        let mut artifact = rich_artifact();
        artifact.segments[0].start_ms = TakeMs(2_000);
        artifact.segments[0].end_ms = TakeMs(1_000);
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::InvalidSegmentRange { .. })
        ));
    }

    #[test]
    fn rejects_word_past_media_duration() {
        let mut artifact = rich_artifact();
        artifact.words[1].end_ms = TakeMs(3_001);
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::InvalidWordRange { .. })
        ));
    }

    #[test]
    fn rejects_out_of_order_and_overlapping_words() {
        let mut artifact = rich_artifact();
        artifact.words[1].start_ms = TakeMs(400);
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::WordOrderOrOverlap { .. })
        ));

        let mut artifact = rich_artifact();
        artifact.words.swap(0, 1);
        artifact.words[0].id = TranscriptWordId(0);
        artifact.words[1].id = TranscriptWordId(1);
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::WordOrderOrOverlap { .. })
        ));
    }

    #[test]
    fn rejects_word_outside_referenced_segment() {
        let mut artifact = rich_artifact();
        artifact.segments[0].start_ms = TakeMs(200);
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::WordOutsideSegment { .. })
        ));
    }

    #[test]
    fn rejects_segment_range_that_references_foreign_words() {
        let mut artifact = rich_artifact();
        artifact.segments = vec![
            TranscriptSegment {
                id: TranscriptSegmentId(0),
                start_ms: TakeMs(100),
                end_ms: TakeMs(500),
                word_start: 0,
                word_end: 2,
                text: "hello".into(),
            },
            TranscriptSegment {
                id: TranscriptSegmentId(1),
                start_ms: TakeMs(500),
                end_ms: TakeMs(3_000),
                word_start: 1,
                word_end: 2,
                text: "world".into(),
            },
        ];
        artifact.words[1].segment_id = TranscriptSegmentId(1);
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::SegmentWordRangeForeignWord { .. })
        ));
    }

    #[test]
    fn rejects_duplicate_or_noncontiguous_ids() {
        let mut artifact = rich_artifact();
        artifact.words[1].id = TranscriptWordId(0);
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::NonContiguousWordId { .. })
        ));

        let mut artifact = rich_artifact();
        artifact.segments[0].id = TranscriptSegmentId(2);
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::NonContiguousSegmentId { .. })
        ));
    }

    #[test]
    fn rejects_confidence_out_of_range_or_nan() {
        for confidence in [-0.01, 1.01, f32::NAN] {
            let mut artifact = rich_artifact();
            artifact.words[0].confidence = Some(confidence);
            assert!(matches!(
                validate_transcript_artifact(&artifact),
                Err(TranscriptValidationError::InvalidConfidence { .. })
            ));
        }
    }

    #[test]
    fn rejects_wrong_normalized_audio_format() {
        let mut artifact = rich_artifact();
        artifact.normalized_audio.sample_rate_hz = 48_000;
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::InvalidSampleRate { .. })
        ));

        let mut artifact = rich_artifact();
        artifact.normalized_audio.channels = 2;
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::InvalidChannelCount { .. })
        ));

        let mut artifact = rich_artifact();
        artifact.normalized_audio.sample_format = "f32le".into();
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::InvalidSampleFormat { .. })
        ));
    }

    #[test]
    fn rejects_empty_audio_engine_and_model_digests() {
        let mut artifact = rich_artifact();
        artifact.normalized_audio.pcm_sha256.clear();
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::InvalidSha256 {
                field: "normalizedAudio.pcmSha256"
            })
        ));

        let mut artifact = rich_artifact();
        artifact.engine.runtime_revision = "  ".into();
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::EmptyDigest {
                field: "engine.runtimeRevision"
            })
        ));

        let mut artifact = rich_artifact();
        artifact.model.sha256.clear();
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::InvalidSha256 {
                field: "model.sha256"
            })
        ));

        let mut artifact = rich_artifact();
        artifact.model.source_revision.clear();
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::EmptyIdentity {
                field: "model.sourceRevision"
            })
        ));
    }

    #[test]
    fn rejects_precision_authorization_without_qualification() {
        let mut artifact = rich_artifact();
        artifact.engine.precision_edits_authorized = true;
        artifact.engine.precision_qualification = Some(" ".into());
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::PrecisionQualificationRequired)
        ));
    }

    #[test]
    fn chunk_policy_identity_is_optional_only_for_legacy_and_malformed_presence_is_rejected() {
        let mut legacy = rich_artifact();
        legacy.engine.chunk_policy = None;
        validate_transcript_artifact(&legacy).unwrap();
        assert!(!legacy.effective_precision_edits_authorized());

        let mut empty = rich_artifact();
        empty.engine.chunk_policy = Some(TranscriptPolicyIdentity {
            id: " ".into(),
            version: 2,
        });
        assert!(matches!(
            validate_transcript_artifact(&empty),
            Err(TranscriptValidationError::InvalidChunkPolicyIdentity { .. })
        ));

        let mut zero = rich_artifact();
        zero.engine.chunk_policy = Some(TranscriptPolicyIdentity {
            id: "parakeet-whole-word-hypothesis-v2".into(),
            version: 0,
        });
        assert!(matches!(
            validate_transcript_artifact(&zero),
            Err(TranscriptValidationError::InvalidChunkPolicyIdentity { .. })
        ));
    }

    #[test]
    fn accepts_empty_words_ok_as_no_speech() {
        let mut artifact = rich_artifact();
        artifact.text.clear();
        artifact.segments.clear();
        artifact.words.clear();
        validate_transcript_artifact(&artifact).unwrap();
    }

    #[test]
    fn accepts_touching_words_and_word_ending_at_duration() {
        let artifact = rich_artifact();
        assert_eq!(artifact.words[0].end_ms, artifact.words[1].start_ms);
        assert_eq!(artifact.words[1].end_ms, TakeMs(3_000));
        validate_transcript_artifact(&artifact).unwrap();
    }

    #[test]
    fn rejects_non_ok_artifact_and_inconsistent_media_revision() {
        let mut artifact = rich_artifact();
        artifact.status = TranscriptStatus::Failed;
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::ArtifactStatusNotOk { .. })
        ));

        let mut artifact = rich_artifact();
        artifact.media_revision.gop_count = 2;
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::MediaRevisionGopCountMismatch { .. })
        ));
    }

    #[test]
    fn rejects_contradictory_no_speech_artifacts() {
        let mut artifact = rich_artifact();
        artifact.words.clear();
        artifact.segments.clear();
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::ContradictoryNoSpeechArtifact)
        ));

        let mut artifact = rich_artifact();
        artifact.words.clear();
        artifact.segments[0].word_start = 0;
        artifact.segments[0].word_end = 0;
        artifact.text.clear();
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::ContradictoryNoSpeechArtifact)
        ));
    }

    #[test]
    fn rejects_zero_audio_or_model_evidence_and_unsafe_wire_counts() {
        let mut artifact = rich_artifact();
        artifact.normalized_audio.sample_count = 0;
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::EmptyNormalizedAudio)
        ));

        let mut artifact = rich_artifact();
        artifact.model.byte_length = 0;
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::InvalidEvidenceCount {
                field: "model.byteLength"
            })
        ));

        for field in ["sampleCount", "byteLength"] {
            let mut artifact = rich_artifact();
            if field == "sampleCount" {
                artifact.normalized_audio.sample_count = JSON_SAFE_U64_MAX + 1;
            } else {
                artifact.model.byte_length = JSON_SAFE_U64_MAX + 1;
            }
            assert!(matches!(
                validate_transcript_artifact(&artifact),
                Err(TranscriptValidationError::UnsafeWireNumber { .. })
            ));
        }
    }

    #[test]
    fn rejects_incomplete_engine_model_language_and_timestamp_identity() {
        let mut mutations: Vec<Box<dyn Fn(&mut TranscriptArtifact)>> = vec![
            Box::new(|artifact| artifact.language.resolved.clear()),
            Box::new(|artifact| artifact.generated_at.clear()),
            Box::new(|artifact| artifact.engine.engine_id.clear()),
            Box::new(|artifact| artifact.engine.runtime_name.clear()),
            Box::new(|artifact| artifact.engine.runtime_version.clear()),
            Box::new(|artifact| artifact.model.model_id.clear()),
            Box::new(|artifact| artifact.model.artifact_name.clear()),
            Box::new(|artifact| artifact.model.format.clear()),
            Box::new(|artifact| artifact.model.quantization.clear()),
            Box::new(|artifact| artifact.model.license.clear()),
        ];
        for mutate in mutations.drain(..) {
            let mut artifact = rich_artifact();
            mutate(&mut artifact);
            assert!(matches!(
                validate_transcript_artifact(&artifact),
                Err(TranscriptValidationError::EmptyIdentity { .. })
            ));
        }

        let mut artifact = rich_artifact();
        artifact.engine.confidence_method = "geometric-mean".into();
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::InvalidConfidenceMethod)
        ));

        for field in ["adapter", "time-unit", "grouping"] {
            let mut artifact = rich_artifact();
            match field {
                "adapter" => artifact.engine.adapter_version = 0,
                "time-unit" => artifact.engine.word_time_unit_ms = 0,
                _ => artifact.engine.word_grouping_version = 0,
            }
            assert!(matches!(
                validate_transcript_artifact(&artifact),
                Err(TranscriptValidationError::InvalidProvenanceVersion { .. })
            ));
        }
    }

    #[test]
    fn rejects_malformed_sha256_evidence() {
        for digest in ["", "abc", &"g".repeat(64), &"a".repeat(63)] {
            let mut artifact = rich_artifact();
            artifact.normalized_audio.pcm_sha256 = digest.to_string();
            assert!(matches!(
                validate_transcript_artifact(&artifact),
                Err(TranscriptValidationError::InvalidSha256 {
                    field: "normalizedAudio.pcmSha256"
                })
            ));
        }

        let mut artifact = rich_artifact();
        artifact.model.sha256 = "z".repeat(64);
        assert!(matches!(
            validate_transcript_artifact(&artifact),
            Err(TranscriptValidationError::InvalidSha256 {
                field: "model.sha256"
            })
        ));
    }

    #[test]
    fn full_range_u64_fields_round_trip_as_decimal_strings_only() {
        let mut artifact = rich_artifact();
        artifact.timing_table_digest = u64::MAX;
        artifact.media_revision.media_generation = u64::MAX;
        artifact.media_revision.first_seq = Seq(u64::MAX);
        artifact.media_revision.last_seq = Seq(u64::MAX);
        artifact.media_revision.gop_count = 1;
        artifact.media_revision.duration_ms = DurationMs(u64::MAX);
        artifact.segments[0].end_ms = TakeMs(u64::MAX);
        artifact.words[1].end_ms = TakeMs(u64::MAX);

        let value = serde_json::to_value(&artifact).unwrap();
        assert_eq!(value["timingTableDigest"], json!(u64::MAX.to_string()));
        assert_eq!(
            value["mediaRevision"]["mediaGeneration"],
            json!(u64::MAX.to_string())
        );
        assert_eq!(
            value["mediaRevision"]["firstSeq"],
            json!(u64::MAX.to_string())
        );
        assert_eq!(value["segments"][0]["endMs"], json!(u64::MAX.to_string()));
        let back: TranscriptArtifact = serde_json::from_value(value).unwrap();
        assert_eq!(back, artifact);

        let mut numeric = serde_json::to_value(rich_artifact()).unwrap();
        numeric["timingTableDigest"] = json!(55);
        assert!(serde_json::from_value::<TranscriptArtifact>(numeric).is_err());
    }

    #[test]
    fn typescript_shaped_wire_fixture_deserializes_and_reserializes_exact_keys() {
        let value = json!({
            "schemaVersion": 1,
            "runId": "run-ts",
            "mediaRevision": {
                "projectId": "project-1",
                "takeId": "take-7",
                "mediaGeneration": "3",
                "firstSeq": "40",
                "lastSeq": "40",
                "gopCount": "1",
                "durationMs": "1000"
            },
            "timingTableDigest": "18446744073709551615",
            "normalizedAudio": {
                "sampleRateHz": 16000,
                "channels": 1,
                "sampleFormat": "s16le",
                "sampleCount": 16000,
                "pcmSha256": "a".repeat(64)
            },
            "timingQualification": {
                "kind": "approximate-navigation",
                "basis": {
                    "assumedPrimingSourceSamples": 1024,
                    "assumedPrimingNormalizedSamples": 341,
                    "measuredConfigurationSourceRateHz": 48000,
                    "measuredConfigurationEncoder": "ffmpeg-aac",
                    "citedDelayExamples": [
                        {
                            "encoder": "libfdk_aac",
                            "delaySourceSamples": 2048,
                            "shiftNormalizedSamples": 341
                        },
                        {
                            "encoder": "common-hardware",
                            "delaySourceSamples": 2112,
                            "shiftNormalizedSamples": 362
                        }
                    ]
                }
            },
            "language": {
                "requested": "en",
                "resolved": "en",
                "source": "requested"
            },
            "engine": {
                "engineId": "parakeet",
                "adapterVersion": 1,
                "runtimeName": "whisper.cpp",
                "runtimeVersion": "v1.9.2",
                "runtimeRevision": "306c88f4",
                "wordTimeUnitMs": 10,
                "wordGroupingVersion": 1,
                "chunkPolicy": {
                    "id": "parakeet-whole-word-hypothesis-v2",
                    "version": 2
                },
                "confidenceMethod": "geometric-mean-v1",
                "precisionQualification": "rf-word-start-v1",
                "precisionEditsAuthorized": false
            },
            "model": {
                "modelId": "parakeet-v3",
                "artifactName": "parakeet.bin",
                "format": "parakeet-bin",
                "quantization": "q8_0",
                "byteLength": 100,
                "sha256": "b".repeat(64),
                "sourceRevision": "source-revision",
                "license": "CC-BY-4.0"
            },
            "generatedAt": "2026-08-16T00:00:00Z",
            "status": "ok",
            "text": "hello",
            "segments": [{
                "id": 0,
                "startMs": "100",
                "endMs": "500",
                "wordStart": 0,
                "wordEnd": 1,
                "text": "hello"
            }],
            "words": [{
                "id": 0,
                "segmentId": 0,
                "startMs": "100",
                "endMs": "500",
                "text": "hello",
                "confidence": 0.9
            }]
        });
        let artifact: TranscriptArtifact = serde_json::from_value(value).unwrap();
        validate_transcript_artifact(&artifact).unwrap();
        let serialized = serde_json::to_value(artifact).unwrap();
        assert_exact_keys(
            &serialized,
            &[
                "schemaVersion",
                "runId",
                "mediaRevision",
                "timingTableDigest",
                "normalizedAudio",
                "timingQualification",
                "language",
                "engine",
                "model",
                "generatedAt",
                "status",
                "text",
                "segments",
                "words",
            ],
        );
        assert_exact_keys(
            &serialized["language"],
            &["requested", "resolved", "source"],
        );
    }

    // -----------------------------------------------------------------------------------------
    // Timing qualification (approximate-navigation profile)
    // -----------------------------------------------------------------------------------------

    /// Drop the timingQualification key entirely to model an older artifact on disk.
    fn artifact_json_without_timing_qualification() -> Value {
        let mut value = serde_json::to_value(rich_artifact()).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .remove("timingQualification")
            .unwrap();
        value
    }

    #[test]
    fn a_pre_amendment_artifact_reads_back_as_unknown_and_never_authorizes_precision() {
        let mut value = artifact_json_without_timing_qualification();
        value["engine"]["precisionEditsAuthorized"] = json!(true);
        let artifact: TranscriptArtifact = serde_json::from_value(value).unwrap();
        assert_eq!(
            artifact.timing_qualification,
            TimingQualification::unknown(),
            "a missing key is unknown, never an assumed measurement"
        );
        assert!(artifact.timing_qualification.basis.is_none());
        assert!(!artifact.timing_qualification.authorizes_precision_edits());
        assert!(
            !artifact.timing_qualification.authorizes_navigation(),
            "an unqualified coordinate is not even navigational"
        );
        // Historical engine evidence remains readable, but is only one necessary axis.
        validate_transcript_artifact(&artifact).unwrap();
        assert!(!artifact.effective_precision_edits_authorized());
    }

    #[test]
    fn approximate_navigation_allows_navigation_but_never_precision_edits() {
        let artifact = rich_artifact();
        assert_eq!(
            artifact.timing_qualification.kind,
            TimingQualificationKind::ApproximateNavigation
        );
        assert!(artifact.timing_qualification.authorizes_navigation());
        assert!(
            !artifact.timing_qualification.authorizes_precision_edits(),
            "B3 evidence can be navigated, never precision-edited"
        );
        validate_transcript_artifact(&artifact).unwrap();
    }

    #[test]
    fn engine_precision_evidence_remains_readable_but_never_overrides_timing() {
        for qualification in [
            approximate_navigation_fixture(),
            TimingQualification::unknown(),
        ] {
            let mut artifact = rich_artifact();
            artifact.timing_qualification = qualification;
            // The engine/runtime axis is qualified, but operation authority is the conjunction.
            artifact.engine.precision_qualification = Some("rf-word-start-v1".into());
            artifact.engine.precision_edits_authorized = true;
            validate_transcript_artifact(&artifact).unwrap();
            assert!(!artifact.effective_precision_edits_authorized());
        }
    }

    #[test]
    fn the_engine_precision_qualification_gate_is_unchanged_by_the_timing_gate() {
        let mut artifact = rich_artifact();
        artifact.engine.precision_qualification = Some("   ".into());
        artifact.engine.precision_edits_authorized = true;
        assert!(matches!(
            validate_transcript_artifact(&artifact).unwrap_err(),
            TranscriptValidationError::PrecisionQualificationRequired
        ));
    }

    #[test]
    fn contradictory_and_inconsistent_qualification_combinations_are_rejected() {
        // Unknown must not smuggle a basis in.
        let mut artifact = rich_artifact();
        artifact.timing_qualification = TimingQualification {
            kind: TimingQualificationKind::Unknown,
            basis: Some(match approximate_navigation_fixture().basis {
                Some(basis) => basis,
                None => unreachable!("fixture carries a basis"),
            }),
        };
        assert!(matches!(
            validate_transcript_artifact(&artifact).unwrap_err(),
            TranscriptValidationError::InvalidTimingQualification(
                TimingQualificationError::UnknownCarriesBasis
            )
        ));

        // Approximate navigation with no basis at all.
        let mut artifact = rich_artifact();
        artifact.timing_qualification = TimingQualification {
            kind: TimingQualificationKind::ApproximateNavigation,
            basis: None,
        };
        assert!(matches!(
            validate_transcript_artifact(&artifact).unwrap_err(),
            TranscriptValidationError::InvalidTimingQualification(
                TimingQualificationError::MissingBasis
            )
        ));

        // A normalized priming that does not follow from the source assumption and rate.
        let mut artifact = rich_artifact();
        if let Some(basis) = artifact.timing_qualification.basis.as_mut() {
            basis.assumed_priming_normalized_samples = 512;
        }
        assert!(matches!(
            validate_transcript_artifact(&artifact).unwrap_err(),
            TranscriptValidationError::InvalidTimingQualification(
                TimingQualificationError::InconsistentNormalizedPriming {
                    declared: 512,
                    expected: 341
                }
            )
        ));

        // An empty measured-configuration encoder cannot stand in for provenance.
        let mut artifact = rich_artifact();
        if let Some(basis) = artifact.timing_qualification.basis.as_mut() {
            basis.measured_configuration_encoder = "  ".into();
        }
        assert!(matches!(
            validate_transcript_artifact(&artifact).unwrap_err(),
            TranscriptValidationError::InvalidTimingQualification(
                TimingQualificationError::EmptyIdentity {
                    field: "measuredConfigurationEncoder"
                }
            )
        ));
    }

    #[test]
    fn a_cited_delay_example_is_an_example_not_a_bound() {
        let artifact = rich_artifact();
        let basis = artifact
            .timing_qualification
            .basis
            .as_ref()
            .expect("fixture carries a basis");
        // The shape carries a LIST of citations, each tied to a named encoder, and nothing on the
        // type is a maximum: there is no field a consumer could mistake for an error bound.
        assert!(!basis.cited_delay_examples.is_empty());
        for example in &basis.cited_delay_examples {
            assert!(!example.encoder.trim().is_empty());
            assert_ne!(
                example.delay_source_samples,
                basis.assumed_priming_source_samples
            );
        }
        // A citation whose shift does not follow from its own delay is refused, so the numbers
        // cannot be edited into a reassuring but wrong "bound".
        let mut artifact = rich_artifact();
        if let Some(basis) = artifact.timing_qualification.basis.as_mut() {
            basis.cited_delay_examples[0].shift_normalized_samples = 1;
        }
        assert!(matches!(
            validate_transcript_artifact(&artifact).unwrap_err(),
            TranscriptValidationError::InvalidTimingQualification(
                TimingQualificationError::InconsistentCitedShift {
                    declared: 1,
                    expected: 341
                }
            )
        ));
    }

    #[test]
    fn the_qualification_survives_a_serialize_read_back_round_trip() {
        let artifact = rich_artifact();
        let bytes = serde_json::to_vec(&artifact).unwrap();
        let restored: TranscriptArtifact = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(restored.timing_qualification, artifact.timing_qualification);
        validate_transcript_artifact(&restored).unwrap();
    }
}
