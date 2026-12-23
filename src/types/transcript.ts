/** Versioned transcript evidence mirrored from the Rust transcription module. */

import type { ProjectId, TakeId, TakeOwnershipId } from "./primitives";

/** Canonical unsigned decimal string used for exact Rust u64 wire values. */
export type U64Decimal = string;
export type Seq = U64Decimal;
export type TakeMs = U64Decimal;
export type DurationMs = U64Decimal;
export type EvidenceRunId = string;
export type TranscriptWordId = number;
export type TranscriptSegmentId = number;

export interface TakeMediaRevision {
  projectId: string;
  takeId: string;
  mediaGeneration: U64Decimal;
  firstSeq: Seq;
  lastSeq: Seq;
  gopCount: U64Decimal;
  durationMs: DurationMs;
}

export type TranscriptStatus = "none" | "pending" | "ok" | "failed";

export type TranscriptPhase =
  | "queued"
  | "waiting-for-capture"
  | "resolving-media"
  | "decoding-audio"
  | "transcribing"
  | "writing-artifact";

export interface TranscriptFailureSummary {
  code: string;
  message: string;
}

/** Canonical transcript event and status-query payload. Nullable keys are always present. */
export interface TranscriptUpdatedPayload {
  projectId: ProjectId;
  takeId: TakeId;
  generation: U64Decimal;
  status: TranscriptStatus;
  phase: TranscriptPhase | null;
  progress: number | null;
  activeRunId: EvidenceRunId | null;
  artifactSchemaVersion: number | null;
  staleArtifactAvailable: boolean;
  error: TranscriptFailureSummary | null;
}

export interface TranscriptionCommandError {
  code: string;
  message: string;
}

/** Advisory derived lifecycle state. Artifact validity never depends on it. */
export interface TranscriptStatusRecord {
  /** Missing only in legacy numeric files, which current-take APIs never attach automatically. */
  takeOwnershipId?: TakeOwnershipId;
  generation: U64Decimal;
  status: TranscriptStatus;
  phase?: TranscriptPhase;
  failure?: TranscriptFailureSummary;
  activeRunId?: EvidenceRunId;
  artifactSchemaVersion?: number;
}

export interface NormalizedAudioRevision {
  sampleRateHz: number;
  channels: number;
  sampleFormat: string;
  /** JSON number validated by Rust to stay at or below Number.MAX_SAFE_INTEGER. */
  sampleCount: number;
  pcmSha256: string;
}

export interface TranscriptLanguage {
  requested?: string;
  resolved: string;
  source: "requested" | "detected" | "engine-default" | "unknown";
}

/**
 * How well a transcript's time coordinate is tied to real audio content.
 *
 * `approximate-navigation`: suitable for seeking, scrubbing, and word highlighting.
 * Codec priming folded into the timing map is measured on fixtures for the source
 * configuration rather than proven for the take's own encoder.
 * `unknown`: no qualification travelled with legacy evidence; never upgraded retroactively.
 */
export type TimingQualificationKind = "approximate-navigation" | "unknown";

/**
 * One published AAC-LC encoder delay that differs from the assumption, kept as an illustration.
 * These are cited examples, NOT a survey and NOT a maximum: an encoder outside the list can shift
 * further, so `shiftNormalizedSamples` must never be read as an error bound.
 */
export interface CitedDelayExample {
  encoder: string;
  delaySourceSamples: number;
  shiftNormalizedSamples: number;
}

/** Every number here is an assumption or a fixture measurement of a CONFIGURATION, never of the take. */
export interface AssumedPrimingBasis {
  assumedPrimingSourceSamples: number;
  assumedPrimingNormalizedSamples: number;
  measuredConfigurationSourceRateHz: number;
  /** The encoder the fixtures measured, not a detection of the take's encoder. */
  measuredConfigurationEncoder: string;
  citedDelayExamples: CitedDelayExample[];
}

/** Present exactly when `kind` is "approximate-navigation"; Rust rejects any other pairing. */
export interface TimingQualification {
  kind: TimingQualificationKind;
  basis?: AssumedPrimingBasis;
}

export interface TranscriptPolicyIdentity {
  id: string;
  version: number;
}

export interface TranscriptEngineProvenance {
  engineId: string;
  adapterVersion: number;
  runtimeName: string;
  runtimeVersion: string;
  runtimeRevision: string;
  wordTimeUnitMs: number;
  wordGroupingVersion: number;
  /** Missing only on historical schema-v1 artifacts; never infer the current policy. */
  chunkPolicy?: TranscriptPolicyIdentity;
  confidenceMethod: string;
  precisionQualification?: string;
  precisionEditsAuthorized: boolean;
}

export interface TranscriptModelProvenance {
  modelId: string;
  artifactName: string;
  format: string;
  quantization: string;
  /** JSON number validated by Rust to stay at or below Number.MAX_SAFE_INTEGER. */
  byteLength: number;
  sha256: string;
  sourceRevision: string;
  license: string;
}

export interface TranscriptSegment {
  id: TranscriptSegmentId;
  startMs: TakeMs;
  endMs: TakeMs;
  wordStart: number;
  wordEnd: number;
  text: string;
}

export interface TranscriptWord {
  id: TranscriptWordId;
  segmentId: TranscriptSegmentId;
  startMs: TakeMs;
  endMs: TakeMs;
  text: string;
  confidence?: number;
}

export type TranscriptArtifactSource = "active" | "backup-fallback";

export interface TranscriptLoadPayload {
  artifact: TranscriptArtifact;
  source: TranscriptArtifactSource;
  recoveryReason: TranscriptFailureSummary | null;
}

export type RuntimeAvailability =
  | "not-built"
  | "unsupported-runtime"
  | "sidecar-missing"
  | "available";

export type InstalledModelStatus = "installed" | "not-installed" | "invalid";

export interface ModelAttributionPayload {
  modelId: string;
  artifactName: string;
  creator: string;
  license: string;
  conversionCreator: string;
  modificationStatement: string;
  noEndorsementStatement: string;
}

export interface TranscriptionModelStatusPayload {
  runtimeStatus: RuntimeAvailability;
  modelStatus: InstalledModelStatus;
  attribution: ModelAttributionPayload;
  error: TranscriptFailureSummary | null;
}

export type ModelImportResultStatus = "installed" | "already-installed";

export interface TranscriptionModelImportPayload {
  status: ModelImportResultStatus;
  model: TranscriptionModelStatusPayload;
}

export interface TranscriptArtifact {
  schemaVersion: number;
  runId: EvidenceRunId;
  /** Missing only for legacy evidence; current evidence always carries an immutable take owner. */
  takeOwnershipId?: TakeOwnershipId;
  mediaRevision: TakeMediaRevision;
  timingTableDigest: U64Decimal;
  normalizedAudio: NormalizedAudioRevision;
  /**
   * Additive in schema version 1: older artifacts omit this key and Rust reads them back
   * as `{ kind: "unknown" }`.
   */
  timingQualification?: TimingQualification;
  language: TranscriptLanguage;
  engine: TranscriptEngineProvenance;
  model: TranscriptModelProvenance;
  generatedAt: string;
  status: TranscriptStatus;
  text: string;
  segments: TranscriptSegment[];
  words: TranscriptWord[];
}

/**
 * Effective artifact-level authority, not the historical engine-axis claim by itself.
 * Missing schema-v1 timing evidence is `unknown` and therefore fails closed.
 */
export function effectivePrecisionEditsAuthorized(artifact: TranscriptArtifact): boolean {
  const engineAxisQualified =
    artifact.engine.precisionEditsAuthorized &&
    Boolean(artifact.engine.precisionQualification?.trim()) &&
    artifact.engine.chunkPolicy !== undefined;

  if (!engineAxisQualified) return false;

  switch (artifact.timingQualification?.kind ?? "unknown") {
    case "approximate-navigation":
    case "unknown":
    default:
      return false;
  }
}

type EqualKeys<T, Expected extends PropertyKey> =
  Exclude<keyof T, Expected> extends never
    ? Exclude<Expected, keyof T> extends never
      ? true
      : false
    : false;
type Assert<T extends true> = T;

/** Compile-time parity assertions paired with Rust's exact serialized-key tests. */
export type TranscriptUpdatedPayloadKeyParity = Assert<
  EqualKeys<
    TranscriptUpdatedPayload,
    | "projectId"
    | "takeId"
    | "generation"
    | "status"
    | "phase"
    | "progress"
    | "activeRunId"
    | "artifactSchemaVersion"
    | "staleArtifactAvailable"
    | "error"
  >
>;
export type TranscriptionCommandErrorKeyParity = Assert<
  EqualKeys<TranscriptionCommandError, "code" | "message">
>;
export type TranscriptLoadPayloadKeyParity = Assert<
  EqualKeys<TranscriptLoadPayload, "artifact" | "source" | "recoveryReason">
>;
export type ModelAttributionPayloadKeyParity = Assert<
  EqualKeys<
    ModelAttributionPayload,
    | "modelId"
    | "artifactName"
    | "creator"
    | "license"
    | "conversionCreator"
    | "modificationStatement"
    | "noEndorsementStatement"
  >
>;
export type TranscriptionModelStatusPayloadKeyParity = Assert<
  EqualKeys<
    TranscriptionModelStatusPayload,
    "runtimeStatus" | "modelStatus" | "attribution" | "error"
  >
>;
export type TranscriptionModelImportPayloadKeyParity = Assert<
  EqualKeys<TranscriptionModelImportPayload, "status" | "model">
>;
export type TranscriptArtifactKeyParity = Assert<
  EqualKeys<
    TranscriptArtifact,
    | "schemaVersion"
    | "runId"
    | "takeOwnershipId"
    | "mediaRevision"
    | "timingTableDigest"
    | "normalizedAudio"
    | "timingQualification"
    | "language"
    | "engine"
    | "model"
    | "generatedAt"
    | "status"
    | "text"
    | "segments"
    | "words"
  >
>;
export type TakeMediaRevisionKeyParity = Assert<
  EqualKeys<
    TakeMediaRevision,
    | "projectId"
    | "takeId"
    | "mediaGeneration"
    | "firstSeq"
    | "lastSeq"
    | "gopCount"
    | "durationMs"
  >
>;
export type TranscriptStatusRecordKeyParity = Assert<
  EqualKeys<
    TranscriptStatusRecord,
    | "takeOwnershipId"
    | "generation"
    | "status"
    | "phase"
    | "failure"
    | "activeRunId"
    | "artifactSchemaVersion"
  >
>;
export type TranscriptFailureSummaryKeyParity = Assert<
  EqualKeys<TranscriptFailureSummary, "code" | "message">
>;
export type NormalizedAudioRevisionKeyParity = Assert<
  EqualKeys<
    NormalizedAudioRevision,
    "sampleRateHz" | "channels" | "sampleFormat" | "sampleCount" | "pcmSha256"
  >
>;
export type TranscriptLanguageKeyParity = Assert<
  EqualKeys<TranscriptLanguage, "requested" | "resolved" | "source">
>;
export type TimingQualificationKeyParity = Assert<
  EqualKeys<TimingQualification, "kind" | "basis">
>;
export type AssumedPrimingBasisKeyParity = Assert<
  EqualKeys<
    AssumedPrimingBasis,
    | "assumedPrimingSourceSamples"
    | "assumedPrimingNormalizedSamples"
    | "measuredConfigurationSourceRateHz"
    | "measuredConfigurationEncoder"
    | "citedDelayExamples"
  >
>;
export type CitedDelayExampleKeyParity = Assert<
  EqualKeys<
    CitedDelayExample,
    "encoder" | "delaySourceSamples" | "shiftNormalizedSamples"
  >
>;
export type TranscriptEngineProvenanceKeyParity = Assert<
  EqualKeys<
    TranscriptEngineProvenance,
    | "engineId"
    | "adapterVersion"
    | "runtimeName"
    | "runtimeVersion"
    | "runtimeRevision"
    | "wordTimeUnitMs"
    | "wordGroupingVersion"
    | "chunkPolicy"
    | "confidenceMethod"
    | "precisionQualification"
    | "precisionEditsAuthorized"
  >
>;
export type TranscriptPolicyIdentityKeyParity = Assert<
  EqualKeys<TranscriptPolicyIdentity, "id" | "version">
>;
export type TranscriptModelProvenanceKeyParity = Assert<
  EqualKeys<
    TranscriptModelProvenance,
    | "modelId"
    | "artifactName"
    | "format"
    | "quantization"
    | "byteLength"
    | "sha256"
    | "sourceRevision"
    | "license"
  >
>;
export type TranscriptSegmentKeyParity = Assert<
  EqualKeys<TranscriptSegment, "id" | "startMs" | "endMs" | "wordStart" | "wordEnd" | "text">
>;
export type TranscriptWordKeyParity = Assert<
  EqualKeys<
    TranscriptWord,
    "id" | "segmentId" | "startMs" | "endMs" | "text" | "confidence"
  >
>;

const transcriptTypeFixture = {
  schemaVersion: 1,
  runId: "run-1",
  mediaRevision: {
    projectId: "project-1",
    takeId: "take-1",
    mediaGeneration: "1",
    firstSeq: "10",
    lastSeq: "10",
    gopCount: "1",
    durationMs: "1000",
  },
  timingTableDigest: "18446744073709551615",
  normalizedAudio: {
    sampleRateHz: 16_000,
    channels: 1,
    sampleFormat: "s16le",
    sampleCount: 16_000,
    pcmSha256: "a".repeat(64),
  },
  timingQualification: {
    kind: "approximate-navigation",
    basis: {
      assumedPrimingSourceSamples: 1024,
      assumedPrimingNormalizedSamples: 341,
      measuredConfigurationSourceRateHz: 48_000,
      measuredConfigurationEncoder: "ffmpeg-aac",
      citedDelayExamples: [
        {
          encoder: "libfdk_aac",
          delaySourceSamples: 2048,
          shiftNormalizedSamples: 341,
        },
        {
          encoder: "common-hardware",
          delaySourceSamples: 2112,
          shiftNormalizedSamples: 362,
        },
      ],
    },
  },
  language: {
    requested: "en",
    resolved: "en",
    source: "requested",
  },
  engine: {
    engineId: "parakeet",
    adapterVersion: 1,
    runtimeName: "whisper.cpp",
    runtimeVersion: "v1.9.2",
    runtimeRevision: "306c88f4",
    wordTimeUnitMs: 10,
    wordGroupingVersion: 1,
    chunkPolicy: {
      id: "parakeet-whole-word-hypothesis-v2",
      version: 2,
    },
    confidenceMethod: "geometric-mean-v1",
    precisionQualification: "rf-word-start-v1",
    // Approximate navigation timing can never authorize precision edits.
    precisionEditsAuthorized: false,
  },
  model: {
    modelId: "parakeet-v3",
    artifactName: "parakeet.bin",
    format: "parakeet-bin",
    quantization: "q8_0",
    byteLength: 100,
    sha256: "b".repeat(64),
    sourceRevision: "source-revision",
    license: "CC-BY-4.0",
  },
  generatedAt: "2026-08-16T00:00:00Z",
  status: "ok",
  text: "hello",
  segments: [
    {
      id: 0,
      startMs: "100",
      endMs: "500",
      wordStart: 0,
      wordEnd: 1,
      text: "hello",
    },
  ],
  words: [
    {
      id: 0,
      segmentId: 0,
      startMs: "100",
      endMs: "500",
      text: "hello",
      confidence: 0.9,
    },
  ],
} satisfies TranscriptArtifact;

const transcriptUpdatedTypeFixture = {
  projectId: 1,
  takeId: 2,
  generation: "18446744073709551615",
  status: "pending",
  phase: "transcribing",
  progress: 0.5,
  activeRunId: "run-live",
  artifactSchemaVersion: 1,
  staleArtifactAvailable: true,
  error: null,
} satisfies TranscriptUpdatedPayload;

const modelStatusTypeFixture = {
  runtimeStatus: "not-built",
  modelStatus: "not-installed",
  attribution: {
    modelId: "nvidia/parakeet-tdt-0.6b-v3",
    artifactName: "ggml-parakeet-tdt-0.6b-v3-q8_0.bin",
    creator: "NVIDIA",
    license: "CC-BY-4.0",
    conversionCreator: "ggml-org",
    modificationStatement: "Byte-preserving verified local import.",
    noEndorsementStatement: "No endorsement.",
  },
  error: null,
} satisfies TranscriptionModelStatusPayload;

const transcriptStatusTypeFixture = {
  generation: "18446744073709551615",
  status: "failed",
  phase: "decoding-audio",
  failure: {
    code: "interrupted",
    message: "Transcription was interrupted before it completed.",
  },
  activeRunId: "run-previous",
  artifactSchemaVersion: 1,
} satisfies TranscriptStatusRecord;

void transcriptTypeFixture;
void transcriptUpdatedTypeFixture;
void modelStatusTypeFixture;
void transcriptStatusTypeFixture;
