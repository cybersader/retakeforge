//! Versioned, bounded JSON Lines contract between RetakeForge and `retakeforge-asr`.
//!
//! All large counters travel as canonical unsigned decimal strings. A protocol line is bounded
//! before JSON allocation, and a successful result is budgeted while words are accumulated.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::HashSet;
use thiserror::Error;

pub const PROTOCOL_VERSION: u32 = 1;
pub const ADAPTER_VERSION: u32 = 3;
pub const WORD_GROUPING_VERSION: u32 = 1;
pub const CHUNK_POLICY_VERSION: u32 = 2;
pub const CONTROL_FRAME_MAX_BYTES: usize = 64 * 1024;
pub const RESULT_FRAME_MAX_BYTES: usize = 8 * 1024 * 1024;
pub const STDERR_MAX_BYTES: usize = 64 * 1024;
pub const SAMPLE_RATE_HZ: u32 = 16_000;
pub const CHANNELS: u8 = 1;
pub const SAMPLE_FORMAT: &str = "s16le";
pub const HOP_SAMPLES: u64 = 160;
pub const MODEL_AUDIO_CONTEXT_FRAMES: u64 = 5_000;
pub const MODEL_MAX_TOKENS_PER_TIMESTEP: u32 = 10;
pub const SUPPORTED_SUBSAMPLING_FACTOR: u32 = 8;
pub const TOKEN_GRID_QUANTUM_SAMPLES: u64 = HOP_SAMPLES * SUPPORTED_SUBSAMPLING_FACTOR as u64;
/// `mel.n_len = floor(samples / 160) + 1`, therefore 800,000 samples would be 5,001 frames.
pub const MODEL_MAX_INPUT_SAMPLES: u64 = 799_840;
/// Policy v2 keeps every nonterminal inference window on the loaded model's 1,280-sample grid.
pub const MAX_CHUNK_SAMPLES: u64 = 797_440;
pub const CHUNK_CONTEXT_SAMPLES: u64 = 79_360;
pub const CHUNK_OWNED_SAMPLES: u64 = 638_720;
pub const CHUNK_POLICY_ID: &str = "parakeet-whole-word-hypothesis-v2";
/// A typed refusal before native work for pathological input. Twelve hours is well beyond a normal
/// take and keeps counters/result estimates bounded without implying product support for that size.
pub const MAX_JOB_SAMPLES: u64 = SAMPLE_RATE_HZ as u64 * 60 * 60 * 12;
/// Pinned `n_audio_ctx=5000` multiplied by pinned `n_max_tokens=10`. The callback
/// permits these tokens and trips before a 50,001st transient token can be accepted.
pub const MAX_NATIVE_TOKENS_PER_CHUNK: usize = 50_000;
pub const MAX_RETAINED_NATIVE_RESULT_SEGMENTS_PER_CHUNK: u8 = 1;
pub const NATIVE_RESULT_STATE_SCOPE: &str = "fresh-per-chunk";
pub const MAX_RESULT_WORDS: usize = 100_000;
pub const MAX_RESULT_SEAMS: usize = (MAX_JOB_SAMPLES / CHUNK_OWNED_SAMPLES) as usize;
pub const MAX_SEAM_ANCHOR_TOKENS: usize = 64;
pub const MAX_WORD_TEXT_BYTES: usize = 4 * 1024;

pub const RUNTIME_NAME: &str = "whisper.cpp-libparakeet";
pub const RUNTIME_VERSION: &str = "1.9.2";
pub const RUNTIME_REVISION: &str = "306c88f4d1286aec1bf96e544632897886af5501";
pub const RUNTIME_SOURCE_TREE: &str = "8f71d09d10a51543a6d1b476a88080d2e33a163d";
pub const MODEL_ID: &str = "nvidia/parakeet-tdt-0.6b-v3";
pub const MODEL_ARTIFACT: &str = "ggml-parakeet-tdt-0.6b-v3-q8_0.bin";
pub const MODEL_BYTES: u64 = 668_757_119;
pub const MODEL_SHA256: &str = "4d64e9e96c2792186d072fde0034df0ad670cf680a2f53069052ead827fd600e";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CanonicalU64(pub u64);

impl Serialize for CanonicalU64 {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.0.to_string())
    }
}

impl<'de> Deserialize<'de> for CanonicalU64 {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        parse_canonical_u64(&value)
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}

pub fn parse_canonical_u64(value: &str) -> Result<u64, ProtocolError> {
    if value.is_empty() {
        return Err(ProtocolError::NonCanonicalDecimal(value.into()));
    }
    if value.len() > 1 && value.starts_with('0') {
        return Err(ProtocolError::NonCanonicalDecimal(value.into()));
    }
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(ProtocolError::NonCanonicalDecimal(value.into()));
    }
    value
        .parse::<u64>()
        .map_err(|_| ProtocolError::DecimalOverflow(value.into()))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeIdentity {
    pub name: String,
    pub version: String,
    pub revision: String,
    pub source_tree: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildIdentity {
    pub adapter_version: u32,
    pub word_grouping_version: u32,
    pub chunk_policy_version: u32,
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeLimits {
    pub sample_rate_hz: u32,
    pub channels: u8,
    pub max_chunk_samples: CanonicalU64,
    pub max_job_samples: CanonicalU64,
    pub max_result_bytes: usize,
    pub max_native_tokens_per_chunk: usize,
    pub max_retained_native_result_segments_per_chunk: u8,
    pub native_result_state_scope: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelIdentity {
    pub inherited_fd: u32,
    pub model_id: String,
    pub artifact_name: String,
    pub byte_length: CanonicalU64,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PcmIdentity {
    pub inherited_fd: u32,
    pub sample_count: CanonicalU64,
    pub sample_rate_hz: u32,
    pub channels: u8,
    pub sample_format: String,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChunkPolicy {
    pub id: String,
    pub version: u32,
    pub max_chunk_samples: CanonicalU64,
    pub left_context_samples: CanonicalU64,
    pub right_context_samples: CanonicalU64,
    pub owned_samples: CanonicalU64,
    pub token_grid_quantum_samples: CanonicalU64,
    pub supported_subsampling_factor: u32,
    pub ownership: String,
}

impl ChunkPolicy {
    pub fn current() -> Self {
        Self {
            id: CHUNK_POLICY_ID.into(),
            version: CHUNK_POLICY_VERSION,
            max_chunk_samples: CanonicalU64(MAX_CHUNK_SAMPLES),
            left_context_samples: CanonicalU64(CHUNK_CONTEXT_SAMPLES),
            right_context_samples: CanonicalU64(CHUNK_CONTEXT_SAMPLES),
            owned_samples: CanonicalU64(CHUNK_OWNED_SAMPLES),
            token_grid_quantum_samples: CanonicalU64(TOKEN_GRID_QUANTUM_SAMPLES),
            supported_subsampling_factor: SUPPORTED_SUBSAMPLING_FACTOR,
            ownership: "whole-word-left-prefix-right-suffix".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResultStatus {
    Ok,
    Error,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProtocolWord {
    pub start_sample: CanonicalU64,
    pub end_sample: CanonicalU64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SelectedHypothesis {
    Left,
    Right,
    NoWords,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProtocolSeamAnchor {
    pub left_word_index: u32,
    pub right_word_index: u32,
    pub token_ids: Vec<i32>,
    pub token_ids_clipped: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProtocolSeam {
    pub policy_id: String,
    pub policy_version: u32,
    pub left_chunk_index: u32,
    pub right_chunk_index: u32,
    pub left_window_start: CanonicalU64,
    pub left_window_end: CanonicalU64,
    pub right_window_start: CanonicalU64,
    pub right_window_end: CanonicalU64,
    pub nominal_boundary: CanonicalU64,
    pub compatible_start: CanonicalU64,
    pub compatible_end: CanonicalU64,
    pub selected_cut: CanonicalU64,
    pub left_retained_words: u32,
    pub right_suffix_word_index: u32,
    pub selected_local_hypothesis: SelectedHypothesis,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<ProtocolSeamAnchor>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProtocolFailure {
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ProtocolMessage {
    Ready {
        #[serde(rename = "protocolVersion")]
        protocol_version: u32,
        runtime: RuntimeIdentity,
        build: BuildIdentity,
        limits: RuntimeLimits,
    },
    Infer {
        #[serde(rename = "protocolVersion")]
        protocol_version: u32,
        #[serde(rename = "runId")]
        run_id: String,
        model: ModelIdentity,
        pcm: PcmIdentity,
        #[serde(rename = "chunkPolicy")]
        chunk_policy: ChunkPolicy,
    },
    Progress {
        #[serde(rename = "protocolVersion")]
        protocol_version: u32,
        #[serde(rename = "runId")]
        run_id: String,
        #[serde(rename = "completedOwnedSamples")]
        completed_owned_samples: CanonicalU64,
        #[serde(rename = "totalSamples")]
        total_samples: CanonicalU64,
    },
    Result {
        #[serde(rename = "protocolVersion")]
        protocol_version: u32,
        #[serde(rename = "runId")]
        run_id: String,
        status: ResultStatus,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        words: Vec<ProtocolWord>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        seams: Vec<ProtocolSeam>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<ProtocolFailure>,
    },
    Cancel {
        #[serde(rename = "protocolVersion")]
        protocol_version: u32,
        #[serde(rename = "runId")]
        run_id: String,
    },
}

impl ProtocolMessage {
    pub fn protocol_version(&self) -> u32 {
        match self {
            Self::Ready {
                protocol_version, ..
            }
            | Self::Infer {
                protocol_version, ..
            }
            | Self::Progress {
                protocol_version, ..
            }
            | Self::Result {
                protocol_version, ..
            }
            | Self::Cancel {
                protocol_version, ..
            } => *protocol_version,
        }
    }

    pub fn run_id(&self) -> Option<&str> {
        match self {
            Self::Ready { .. } => None,
            Self::Infer { run_id, .. }
            | Self::Progress { run_id, .. }
            | Self::Result { run_id, .. }
            | Self::Cancel { run_id, .. } => Some(run_id),
        }
    }

    pub fn ready(target: impl Into<String>) -> Self {
        Self::Ready {
            protocol_version: PROTOCOL_VERSION,
            runtime: RuntimeIdentity {
                name: RUNTIME_NAME.into(),
                version: RUNTIME_VERSION.into(),
                revision: RUNTIME_REVISION.into(),
                source_tree: RUNTIME_SOURCE_TREE.into(),
            },
            build: BuildIdentity {
                adapter_version: ADAPTER_VERSION,
                word_grouping_version: WORD_GROUPING_VERSION,
                chunk_policy_version: CHUNK_POLICY_VERSION,
                target: target.into(),
            },
            limits: RuntimeLimits {
                sample_rate_hz: SAMPLE_RATE_HZ,
                channels: CHANNELS,
                max_chunk_samples: CanonicalU64(MAX_CHUNK_SAMPLES),
                max_job_samples: CanonicalU64(MAX_JOB_SAMPLES),
                max_result_bytes: RESULT_FRAME_MAX_BYTES,
                max_native_tokens_per_chunk: MAX_NATIVE_TOKENS_PER_CHUNK,
                max_retained_native_result_segments_per_chunk:
                    MAX_RETAINED_NATIVE_RESULT_SEGMENTS_PER_CHUNK,
                native_result_state_scope: NATIVE_RESULT_STATE_SCOPE.into(),
            },
        }
    }

    pub fn cancel(run_id: impl Into<String>) -> Self {
        Self::Cancel {
            protocol_version: PROTOCOL_VERSION,
            run_id: run_id.into(),
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProtocolError {
    #[error("non-canonical unsigned decimal {0:?}")]
    NonCanonicalDecimal(String),
    #[error("unsigned decimal overflows u64: {0:?}")]
    DecimalOverflow(String),
    #[error("protocol line exceeds {limit} bytes")]
    FrameTooLarge { limit: usize },
    #[error("protocol stream ended with a truncated line")]
    TruncatedLine,
    #[error("empty protocol line")]
    EmptyLine,
    #[error("CRLF is not canonical JSONL")]
    NonCanonicalLineEnding,
    #[error("protocol JSON is invalid: {0}")]
    Json(String),
    #[error("protocol version {found} is unsupported")]
    WrongVersion { found: u32 },
    #[error("invalid run ID")]
    InvalidRunId,
    #[error("unexpected protocol message in state {state}: {kind}")]
    UnexpectedMessage {
        state: &'static str,
        kind: &'static str,
    },
    #[error("runtime identity mismatch: {0}")]
    RuntimeIdentity(String),
    #[error("model identity mismatch: {0}")]
    ModelIdentity(String),
    #[error("PCM identity is invalid: {0}")]
    PcmIdentity(String),
    #[error("chunk policy mismatch: {0}")]
    ChunkPolicy(String),
    #[error("progress is invalid: {0}")]
    Progress(String),
    #[error("result is invalid: {0}")]
    Result(String),
    #[error("result budget exceeds {limit} bytes")]
    ResultBudgetExceeded { limit: usize },
}

pub fn message_kind(message: &ProtocolMessage) -> &'static str {
    match message {
        ProtocolMessage::Ready { .. } => "ready",
        ProtocolMessage::Infer { .. } => "infer",
        ProtocolMessage::Progress { .. } => "progress",
        ProtocolMessage::Result { .. } => "result",
        ProtocolMessage::Cancel { .. } => "cancel",
    }
}

pub fn validate_run_id(run_id: &str) -> Result<(), ProtocolError> {
    if run_id.is_empty() || run_id.len() > 128 || run_id.bytes().any(|byte| byte.is_ascii_control())
    {
        Err(ProtocolError::InvalidRunId)
    } else {
        Ok(())
    }
}

pub fn validate_ready(message: &ProtocolMessage) -> Result<(), ProtocolError> {
    let ProtocolMessage::Ready {
        protocol_version,
        runtime,
        build,
        limits,
    } = message
    else {
        return Err(ProtocolError::UnexpectedMessage {
            state: "await-ready",
            kind: message_kind(message),
        });
    };
    validate_version(*protocol_version)?;
    if runtime.name != RUNTIME_NAME
        || runtime.version != RUNTIME_VERSION
        || runtime.revision != RUNTIME_REVISION
        || runtime.source_tree != RUNTIME_SOURCE_TREE
    {
        return Err(ProtocolError::RuntimeIdentity(format!(
            "observed {} {} {} {}",
            runtime.name, runtime.version, runtime.revision, runtime.source_tree
        )));
    }
    if build.adapter_version != ADAPTER_VERSION
        || build.word_grouping_version != WORD_GROUPING_VERSION
        || build.chunk_policy_version != CHUNK_POLICY_VERSION
    {
        return Err(ProtocolError::RuntimeIdentity(
            "adapter, word-grouping, or chunk-policy version differs".into(),
        ));
    }
    if limits.sample_rate_hz != SAMPLE_RATE_HZ
        || limits.channels != CHANNELS
        || limits.max_chunk_samples.0 != MAX_CHUNK_SAMPLES
        || limits.max_job_samples.0 != MAX_JOB_SAMPLES
        || limits.max_result_bytes != RESULT_FRAME_MAX_BYTES
        || limits.max_native_tokens_per_chunk != MAX_NATIVE_TOKENS_PER_CHUNK
        || limits.max_retained_native_result_segments_per_chunk
            != MAX_RETAINED_NATIVE_RESULT_SEGMENTS_PER_CHUNK
        || limits.native_result_state_scope != NATIVE_RESULT_STATE_SCOPE
    {
        return Err(ProtocolError::RuntimeIdentity(
            "sidecar limits differ from adapter limits".into(),
        ));
    }
    Ok(())
}

pub fn validate_infer(message: &ProtocolMessage) -> Result<(), ProtocolError> {
    let ProtocolMessage::Infer {
        protocol_version,
        run_id,
        model,
        pcm,
        chunk_policy,
    } = message
    else {
        return Err(ProtocolError::UnexpectedMessage {
            state: "await-infer",
            kind: message_kind(message),
        });
    };
    validate_version(*protocol_version)?;
    validate_run_id(run_id)?;
    if model.inherited_fd < 3 {
        return Err(ProtocolError::ModelIdentity(
            "inherited file descriptor is reserved".into(),
        ));
    }
    if model.model_id != MODEL_ID
        || model.artifact_name != MODEL_ARTIFACT
        || model.byte_length.0 != MODEL_BYTES
        || model.sha256 != MODEL_SHA256
    {
        return Err(ProtocolError::ModelIdentity(
            "model ID, artifact, byte length, or digest differs".into(),
        ));
    }
    if pcm.inherited_fd < 3 {
        return Err(ProtocolError::PcmIdentity(
            "inherited file descriptor is reserved".into(),
        ));
    }
    if pcm.inherited_fd == model.inherited_fd {
        return Err(ProtocolError::PcmIdentity(
            "PCM and model file descriptors must differ".into(),
        ));
    }
    if pcm.sample_rate_hz != SAMPLE_RATE_HZ
        || pcm.channels != CHANNELS
        || pcm.sample_format != SAMPLE_FORMAT
        || pcm.sample_count.0 == 0
        || pcm.sample_count.0 > MAX_JOB_SAMPLES
        || !is_sha256(&pcm.sha256)
    {
        return Err(ProtocolError::PcmIdentity(
            "format, sample count, or digest is outside the v1 contract".into(),
        ));
    }
    validate_chunk_policy(chunk_policy)?;
    Ok(())
}

pub fn validate_chunk_policy(policy: &ChunkPolicy) -> Result<(), ProtocolError> {
    if policy != &ChunkPolicy::current() {
        return Err(ProtocolError::ChunkPolicy(
            "policy identity, version, grid, or numeric limits differ".into(),
        ));
    }
    let total = CHUNK_OWNED_SAMPLES
        .checked_add(CHUNK_CONTEXT_SAMPLES * 2)
        .ok_or_else(|| ProtocolError::ChunkPolicy("sample arithmetic overflow".into()))?;
    if total != MAX_CHUNK_SAMPLES
        || MAX_CHUNK_SAMPLES > MODEL_MAX_INPUT_SAMPLES
        || MAX_CHUNK_SAMPLES % TOKEN_GRID_QUANTUM_SAMPLES != 0
        || CHUNK_OWNED_SAMPLES % TOKEN_GRID_QUANTUM_SAMPLES != 0
        || CHUNK_CONTEXT_SAMPLES % TOKEN_GRID_QUANTUM_SAMPLES != 0
    {
        return Err(ProtocolError::ChunkPolicy(
            "compiled policy constants are inconsistent".into(),
        ));
    }
    Ok(())
}

pub fn validate_progress(
    message: &ProtocolMessage,
    expected_run_id: &str,
    expected_total: u64,
    previous: u64,
) -> Result<u64, ProtocolError> {
    let ProtocolMessage::Progress {
        protocol_version,
        run_id,
        completed_owned_samples,
        total_samples,
    } = message
    else {
        return Err(ProtocolError::UnexpectedMessage {
            state: "running",
            kind: message_kind(message),
        });
    };
    validate_version(*protocol_version)?;
    if run_id != expected_run_id {
        return Err(ProtocolError::Progress("run ID mismatch".into()));
    }
    if total_samples.0 != expected_total {
        return Err(ProtocolError::Progress(
            "total differs from immutable PCM identity".into(),
        ));
    }
    let completed = completed_owned_samples.0;
    if completed < previous || completed > expected_total {
        return Err(ProtocolError::Progress(
            "completed count is non-monotonic or out of range".into(),
        ));
    }
    Ok(completed)
}

pub fn validate_result(
    message: &ProtocolMessage,
    expected_run_id: &str,
    total_samples: u64,
) -> Result<(), ProtocolError> {
    let ProtocolMessage::Result {
        protocol_version,
        run_id,
        status,
        words,
        seams,
        error,
    } = message
    else {
        return Err(ProtocolError::UnexpectedMessage {
            state: "running",
            kind: message_kind(message),
        });
    };
    validate_version(*protocol_version)?;
    if run_id != expected_run_id {
        return Err(ProtocolError::Result("run ID mismatch".into()));
    }
    match status {
        ResultStatus::Ok if error.is_some() => {
            return Err(ProtocolError::Result(
                "successful result carries an error".into(),
            ))
        }
        ResultStatus::Error if error.is_none() || !words.is_empty() || !seams.is_empty() => {
            return Err(ProtocolError::Result(
                "failed result must carry one error and no partial words or seams".into(),
            ))
        }
        _ => {}
    }
    if matches!(status, ResultStatus::Ok) {
        validate_result_seams(seams, total_samples)?;
    }
    if words.len() > MAX_RESULT_WORDS {
        return Err(ProtocolError::Result("word-count limit exceeded".into()));
    }
    let mut previous_end = 0_u64;
    for (index, word) in words.iter().enumerate() {
        if word.text.is_empty() || word.text.len() > MAX_WORD_TEXT_BYTES {
            return Err(ProtocolError::Result(format!(
                "word {index} text is empty or oversized"
            )));
        }
        if word.confidence.is_some() {
            return Err(ProtocolError::Result(
                "v1 confidence method is none; confidence must be null".into(),
            ));
        }
        let start = word.start_sample.0;
        let end = word.end_sample.0;
        if start >= end || end > total_samples || start < previous_end {
            return Err(ProtocolError::Result(format!(
                "word {index} has invalid, overlapping, or out-of-range half-open span"
            )));
        }
        if start % HOP_SAMPLES != 0 || end % HOP_SAMPLES != 0 {
            return Err(ProtocolError::Result(format!(
                "word {index} endpoint is not a native hop boundary"
            )));
        }
        previous_end = end;
    }
    Ok(())
}

fn validate_result_seams(seams: &[ProtocolSeam], total_samples: u64) -> Result<(), ProtocolError> {
    let chunk_count = total_samples
        .checked_add(CHUNK_OWNED_SAMPLES - 1)
        .ok_or_else(|| ProtocolError::Result("chunk-count arithmetic overflow".into()))?
        / CHUNK_OWNED_SAMPLES;
    let expected = usize::try_from(chunk_count.saturating_sub(1))
        .map_err(|_| ProtocolError::Result("seam-count conversion overflow".into()))?;
    if seams.len() != expected || seams.len() > MAX_RESULT_SEAMS {
        return Err(ProtocolError::Result(format!(
            "success carries {} seams, expected {expected}",
            seams.len()
        )));
    }

    let mut previous_cut = None;
    for (index, seam) in seams.iter().enumerate() {
        let left_index = u32::try_from(index)
            .map_err(|_| ProtocolError::Result("seam index conversion overflow".into()))?;
        let right_index = left_index
            .checked_add(1)
            .ok_or_else(|| ProtocolError::Result("seam index overflow".into()))?;
        if seam.policy_id != CHUNK_POLICY_ID
            || seam.policy_version != CHUNK_POLICY_VERSION
            || seam.left_chunk_index != left_index
            || seam.right_chunk_index != right_index
        {
            return Err(ProtocolError::Result(format!(
                "seam {index} policy identity or chunk indices differ"
            )));
        }

        let nominal = u64::try_from(index + 1)
            .ok()
            .and_then(|value| value.checked_mul(CHUNK_OWNED_SAMPLES))
            .ok_or_else(|| ProtocolError::Result("seam boundary arithmetic overflow".into()))?;
        let left_core_start = nominal - CHUNK_OWNED_SAMPLES;
        let right_core_end = nominal
            .checked_add(CHUNK_OWNED_SAMPLES)
            .ok_or_else(|| ProtocolError::Result("right core arithmetic overflow".into()))?
            .min(total_samples);
        let expected_left_start = left_core_start.saturating_sub(CHUNK_CONTEXT_SAMPLES);
        let expected_left_end = nominal
            .checked_add(CHUNK_CONTEXT_SAMPLES)
            .ok_or_else(|| ProtocolError::Result("left window arithmetic overflow".into()))?
            .min(total_samples);
        let expected_right_start = nominal.saturating_sub(CHUNK_CONTEXT_SAMPLES);
        let expected_right_end = right_core_end
            .checked_add(CHUNK_CONTEXT_SAMPLES)
            .ok_or_else(|| ProtocolError::Result("right window arithmetic overflow".into()))?
            .min(total_samples);
        if seam.nominal_boundary.0 != nominal
            || seam.left_window_start.0 != expected_left_start
            || seam.left_window_end.0 != expected_left_end
            || seam.right_window_start.0 != expected_right_start
            || seam.right_window_end.0 != expected_right_end
        {
            return Err(ProtocolError::Result(format!(
                "seam {index} window provenance differs from the compiled plan"
            )));
        }
        let shared_start = expected_left_start.max(expected_right_start);
        let shared_end = expected_left_end.min(expected_right_end);
        if seam.compatible_start.0 > seam.compatible_end.0
            || seam.compatible_start.0 < shared_start
            || seam.compatible_end.0 > shared_end
            || seam.selected_cut.0 < seam.compatible_start.0
            || seam.selected_cut.0 > seam.compatible_end.0
        {
            return Err(ProtocolError::Result(format!(
                "seam {index} cut is outside its compatible shared interval"
            )));
        }
        if previous_cut.is_some_and(|previous| previous >= seam.selected_cut.0) {
            return Err(ProtocolError::Result(
                "seam cuts are not strictly monotonic".into(),
            ));
        }
        previous_cut = Some(seam.selected_cut.0);

        match (&seam.selected_local_hypothesis, &seam.anchor) {
            (SelectedHypothesis::NoWords, None) => {}
            (SelectedHypothesis::Left | SelectedHypothesis::Right, Some(anchor))
                if !anchor.token_ids.is_empty()
                    && anchor.token_ids.len() <= MAX_SEAM_ANCHOR_TOKENS => {}
            _ => {
                return Err(ProtocolError::Result(format!(
                    "seam {index} has malformed selected-hypothesis provenance"
                )))
            }
        }
    }
    Ok(())
}

fn validate_version(version: u32) -> Result<(), ProtocolError> {
    if version == PROTOCOL_VERSION {
        Ok(())
    } else {
        Err(ProtocolError::WrongVersion { found: version })
    }
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

/// Bounded JSONL accumulator. It never holds more than `max_line + 1` bytes.
pub struct LineAccumulator {
    line: Vec<u8>,
    max_line: usize,
}

impl LineAccumulator {
    pub fn new(max_line: usize) -> Self {
        Self {
            line: Vec::with_capacity(max_line.min(8 * 1024)),
            max_line,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Vec<u8>>, ProtocolError> {
        let mut complete = Vec::new();
        let mut offset = 0;
        while offset < bytes.len() {
            if let Some(relative) = bytes[offset..].iter().position(|byte| *byte == b'\n') {
                let end = offset + relative;
                self.extend_checked(&bytes[offset..end])?;
                if self.line.is_empty() {
                    return Err(ProtocolError::EmptyLine);
                }
                if self.line.last() == Some(&b'\r') {
                    return Err(ProtocolError::NonCanonicalLineEnding);
                }
                complete.push(std::mem::take(&mut self.line));
                offset = end + 1;
            } else {
                self.extend_checked(&bytes[offset..])?;
                break;
            }
        }
        Ok(complete)
    }

    fn extend_checked(&mut self, bytes: &[u8]) -> Result<(), ProtocolError> {
        if self.line.len().saturating_add(bytes.len()) > self.max_line {
            return Err(ProtocolError::FrameTooLarge {
                limit: self.max_line,
            });
        }
        self.line.extend_from_slice(bytes);
        Ok(())
    }

    pub fn finish(&self) -> Result<(), ProtocolError> {
        if self.line.is_empty() {
            Ok(())
        } else {
            Err(ProtocolError::TruncatedLine)
        }
    }
}

pub fn encode_line(message: &ProtocolMessage) -> Result<Vec<u8>, ProtocolError> {
    let mut bytes =
        serde_json::to_vec(message).map_err(|error| ProtocolError::Json(error.to_string()))?;
    let limit = match message {
        ProtocolMessage::Result { .. } => RESULT_FRAME_MAX_BYTES,
        _ => CONTROL_FRAME_MAX_BYTES,
    };
    if bytes.len() > limit {
        return Err(ProtocolError::FrameTooLarge { limit });
    }
    bytes.push(b'\n');
    Ok(bytes)
}

pub fn decode_line(line: &[u8]) -> Result<ProtocolMessage, ProtocolError> {
    if line.is_empty() {
        return Err(ProtocolError::EmptyLine);
    }
    if line.len() > RESULT_FRAME_MAX_BYTES {
        return Err(ProtocolError::FrameTooLarge {
            limit: RESULT_FRAME_MAX_BYTES,
        });
    }
    let message: ProtocolMessage =
        serde_json::from_slice(line).map_err(|error| ProtocolError::Json(error.to_string()))?;
    let limit = match message {
        ProtocolMessage::Result { .. } => RESULT_FRAME_MAX_BYTES,
        _ => CONTROL_FRAME_MAX_BYTES,
    };
    if line.len() > limit {
        return Err(ProtocolError::FrameTooLarge { limit });
    }
    validate_version(message.protocol_version())?;
    Ok(message)
}

/// Conservative incremental terminal-result budget. JSON escaping can consume six bytes per input
/// byte, so this refuses before the actual serializer could cross the wire limit.
pub struct ResultBudget {
    estimated_bytes: usize,
    words: usize,
    seen_spans: HashSet<(u64, u64)>,
}

impl ResultBudget {
    pub fn new() -> Self {
        Self {
            estimated_bytes: 256,
            words: 0,
            seen_spans: HashSet::new(),
        }
    }

    pub fn admit(&mut self, word: &ProtocolWord) -> Result<(), ProtocolError> {
        if self.words >= MAX_RESULT_WORDS {
            return Err(ProtocolError::ResultBudgetExceeded {
                limit: RESULT_FRAME_MAX_BYTES,
            });
        }
        let text_budget =
            word.text
                .len()
                .checked_mul(6)
                .ok_or(ProtocolError::ResultBudgetExceeded {
                    limit: RESULT_FRAME_MAX_BYTES,
                })?;
        let increment =
            160usize
                .checked_add(text_budget)
                .ok_or(ProtocolError::ResultBudgetExceeded {
                    limit: RESULT_FRAME_MAX_BYTES,
                })?;
        let next = self.estimated_bytes.checked_add(increment).ok_or(
            ProtocolError::ResultBudgetExceeded {
                limit: RESULT_FRAME_MAX_BYTES,
            },
        )?;
        if next > RESULT_FRAME_MAX_BYTES {
            return Err(ProtocolError::ResultBudgetExceeded {
                limit: RESULT_FRAME_MAX_BYTES,
            });
        }
        if !self
            .seen_spans
            .insert((word.start_sample.0, word.end_sample.0))
        {
            return Err(ProtocolError::Result(
                "duplicate word span while accumulating result".into(),
            ));
        }
        self.estimated_bytes = next;
        self.words += 1;
        Ok(())
    }
}

impl Default for ResultBudget {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn infer_json(count: &str) -> String {
        format!(
            r#"{{"type":"infer","protocolVersion":1,"runId":"r","model":{{"inheritedFd":3,"modelId":"{MODEL_ID}","artifactName":"{MODEL_ARTIFACT}","byteLength":"{MODEL_BYTES}","sha256":"{MODEL_SHA256}"}},"pcm":{{"inheritedFd":4,"sampleCount":"{count}","sampleRateHz":16000,"channels":1,"sampleFormat":"s16le","sha256":"{}"}},"chunkPolicy":{{"id":"{CHUNK_POLICY_ID}","version":{CHUNK_POLICY_VERSION},"maxChunkSamples":"{MAX_CHUNK_SAMPLES}","leftContextSamples":"{CHUNK_CONTEXT_SAMPLES}","rightContextSamples":"{CHUNK_CONTEXT_SAMPLES}","ownedSamples":"{CHUNK_OWNED_SAMPLES}","tokenGridQuantumSamples":"{TOKEN_GRID_QUANTUM_SAMPLES}","supportedSubsamplingFactor":{SUPPORTED_SUBSAMPLING_FACTOR},"ownership":"whole-word-left-prefix-right-suffix"}}}}"#,
            "a".repeat(64)
        )
    }

    #[test]
    fn canonical_decimal_rejects_aliases_signs_and_overflow() {
        for bad in [
            "",
            "00",
            "01",
            "+1",
            "-1",
            " 1",
            "1 ",
            "18446744073709551616",
        ] {
            assert!(parse_canonical_u64(bad).is_err(), "accepted {bad:?}");
        }
        assert_eq!(parse_canonical_u64("0"), Ok(0));
        assert_eq!(parse_canonical_u64("18446744073709551615"), Ok(u64::MAX));
    }

    #[test]
    fn line_accumulator_bounds_before_json_and_rejects_truncation() {
        let mut bounded = LineAccumulator::new(8);
        assert_eq!(
            bounded.feed(b"123456789"),
            Err(ProtocolError::FrameTooLarge { limit: 8 })
        );
        let mut split = LineAccumulator::new(64);
        assert!(split.feed(br#"{"type":"#).unwrap().is_empty());
        assert_eq!(split.finish(), Err(ProtocolError::TruncatedLine));
        assert!(matches!(
            LineAccumulator::new(64).feed(b"{}\r\n"),
            Err(ProtocolError::NonCanonicalLineEnding)
        ));
    }

    #[test]
    fn infer_validation_binds_exact_model_pcm_and_policy() {
        let message = decode_line(infer_json("176000").as_bytes()).unwrap();
        validate_infer(&message).unwrap();

        let leading_zero = serde_json::from_str::<ProtocolMessage>(&infer_json("0176000"));
        assert!(leading_zero.is_err());

        let too_long =
            decode_line(infer_json(&(MAX_JOB_SAMPLES + 1).to_string()).as_bytes()).unwrap();
        assert!(matches!(
            validate_infer(&too_long),
            Err(ProtocolError::PcmIdentity(_))
        ));
    }

    #[test]
    fn old_policy_or_ready_build_identity_is_rejected() {
        let mut policy = ChunkPolicy::current();
        policy.version = 1;
        policy.id = "parakeet-overlap-consensus-v1".into();
        assert!(matches!(
            validate_chunk_policy(&policy),
            Err(ProtocolError::ChunkPolicy(_))
        ));

        let mut ready = ProtocolMessage::ready("x86_64-unknown-linux-gnu");
        let ProtocolMessage::Ready { build, .. } = &mut ready else {
            unreachable!()
        };
        build.chunk_policy_version = 1;
        assert!(matches!(
            validate_ready(&ready),
            Err(ProtocolError::RuntimeIdentity(_))
        ));

        let mut ready = ProtocolMessage::ready("x86_64-unknown-linux-gnu");
        let ProtocolMessage::Ready { build, .. } = &mut ready else {
            unreachable!()
        };
        build.adapter_version = 2;
        assert!(matches!(
            validate_ready(&ready),
            Err(ProtocolError::RuntimeIdentity(_))
        ));
    }

    #[test]
    fn ready_binds_fresh_state_native_history_limits() {
        let ready = ProtocolMessage::ready("x86_64-unknown-linux-gnu");
        let ProtocolMessage::Ready { limits, .. } = &ready else {
            unreachable!()
        };
        assert_eq!(limits.max_native_tokens_per_chunk, 50_000);
        assert_eq!(limits.max_retained_native_result_segments_per_chunk, 1);
        assert_eq!(limits.native_result_state_scope, "fresh-per-chunk");
        validate_ready(&ready).unwrap();

        for mutate in 0..3 {
            let mut changed = ready.clone();
            let ProtocolMessage::Ready { limits, .. } = &mut changed else {
                unreachable!()
            };
            match mutate {
                0 => limits.max_native_tokens_per_chunk += 1,
                1 => limits.max_retained_native_result_segments_per_chunk += 1,
                _ => limits.native_result_state_scope = "job-persistent".into(),
            }
            assert!(matches!(
                validate_ready(&changed),
                Err(ProtocolError::RuntimeIdentity(_))
            ));
        }
    }

    #[test]
    fn chunk_constants_match_pinned_context_math() {
        assert_eq!(
            MODEL_MAX_INPUT_SAMPLES / HOP_SAMPLES + 1,
            MODEL_AUDIO_CONTEXT_FRAMES
        );
        assert_eq!(
            CHUNK_OWNED_SAMPLES + 2 * CHUNK_CONTEXT_SAMPLES,
            MAX_CHUNK_SAMPLES
        );
        assert_eq!(TOKEN_GRID_QUANTUM_SAMPLES, 1_280);
        assert_eq!(CHUNK_OWNED_SAMPLES / TOKEN_GRID_QUANTUM_SAMPLES, 499);
        assert_eq!(CHUNK_CONTEXT_SAMPLES / TOKEN_GRID_QUANTUM_SAMPLES, 62);
        assert_eq!(MAX_CHUNK_SAMPLES / TOKEN_GRID_QUANTUM_SAMPLES, 623);
        assert_eq!(
            MAX_NATIVE_TOKENS_PER_CHUNK,
            MODEL_AUDIO_CONTEXT_FRAMES as usize * MODEL_MAX_TOKENS_PER_TIMESTEP as usize
        );
        assert!(MAX_CHUNK_SAMPLES < MODEL_MAX_INPUT_SAMPLES);
        assert_eq!(
            (MODEL_MAX_INPUT_SAMPLES + HOP_SAMPLES) / HOP_SAMPLES + 1,
            5_001
        );
        validate_chunk_policy(&ChunkPolicy::current()).unwrap();
    }

    #[test]
    fn progress_is_monotonic_and_bound_to_pcm_total() {
        let progress = ProtocolMessage::Progress {
            protocol_version: 1,
            run_id: "r".into(),
            completed_owned_samples: CanonicalU64(160),
            total_samples: CanonicalU64(320),
        };
        assert_eq!(validate_progress(&progress, "r", 320, 0), Ok(160));
        assert!(validate_progress(&progress, "r", 321, 0).is_err());
        assert!(validate_progress(&progress, "r", 320, 161).is_err());
    }

    #[test]
    fn successful_multichunk_result_requires_bound_v2_seam_provenance() {
        let total = CHUNK_OWNED_SAMPLES * 2;
        let seam = ProtocolSeam {
            policy_id: CHUNK_POLICY_ID.into(),
            policy_version: CHUNK_POLICY_VERSION,
            left_chunk_index: 0,
            right_chunk_index: 1,
            left_window_start: CanonicalU64(0),
            left_window_end: CanonicalU64(CHUNK_OWNED_SAMPLES + CHUNK_CONTEXT_SAMPLES),
            right_window_start: CanonicalU64(CHUNK_OWNED_SAMPLES - CHUNK_CONTEXT_SAMPLES),
            right_window_end: CanonicalU64(total),
            nominal_boundary: CanonicalU64(CHUNK_OWNED_SAMPLES),
            compatible_start: CanonicalU64(CHUNK_OWNED_SAMPLES),
            compatible_end: CanonicalU64(CHUNK_OWNED_SAMPLES),
            selected_cut: CanonicalU64(CHUNK_OWNED_SAMPLES),
            left_retained_words: 0,
            right_suffix_word_index: 0,
            selected_local_hypothesis: SelectedHypothesis::NoWords,
            anchor: None,
        };
        let mut result = ProtocolMessage::Result {
            protocol_version: PROTOCOL_VERSION,
            run_id: "r".into(),
            status: ResultStatus::Ok,
            words: Vec::new(),
            seams: vec![seam],
            error: None,
        };
        validate_result(&result, "r", total).unwrap();
        let ProtocolMessage::Result { seams, .. } = &mut result else {
            unreachable!()
        };
        seams[0].policy_id = "unrelated-policy".into();
        assert!(validate_result(&result, "r", total).is_err());
    }

    #[test]
    fn result_rejects_bogus_final_partial_endpoint_instead_of_clamping() {
        let result = ProtocolMessage::Result {
            protocol_version: 1,
            run_id: "r".into(),
            status: ResultStatus::Ok,
            words: vec![ProtocolWord {
                start_sample: CanonicalU64(160),
                end_sample: CanonicalU64(320),
                text: "word".into(),
                confidence: None,
            }],
            seams: Vec::new(),
            error: None,
        };
        assert!(validate_result(&result, "r", 319).is_err());
        validate_result(&result, "r", 321).unwrap();
    }

    #[test]
    fn failed_result_cannot_smuggle_partial_words() {
        let result = ProtocolMessage::Result {
            protocol_version: 1,
            run_id: "r".into(),
            status: ResultStatus::Error,
            words: vec![ProtocolWord {
                start_sample: CanonicalU64(0),
                end_sample: CanonicalU64(160),
                text: "partial".into(),
                confidence: None,
            }],
            seams: Vec::new(),
            error: Some(ProtocolFailure {
                code: "boom".into(),
                message: "failed".into(),
            }),
        };
        assert!(validate_result(&result, "r", 160).is_err());
    }

    #[test]
    fn result_budget_refuses_before_serializer_limit() {
        let mut budget = ResultBudget::new();
        let word = ProtocolWord {
            start_sample: CanonicalU64(0),
            end_sample: CanonicalU64(160),
            text: "x".repeat(MAX_WORD_TEXT_BYTES),
            confidence: None,
        };
        let mut refused = false;
        for index in 0..MAX_RESULT_WORDS {
            let mut next = word.clone();
            next.start_sample = CanonicalU64(index as u64 * 320);
            next.end_sample = CanonicalU64(index as u64 * 320 + 160);
            if budget.admit(&next).is_err() {
                refused = true;
                break;
            }
        }
        assert!(refused);
    }
}
