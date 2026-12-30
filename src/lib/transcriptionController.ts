import type { TakeOwnershipId, TakeRef } from "../types/primitives";
import type {
  EvidenceRunId,
  RuntimeAvailability,
  TranscriptFailureSummary,
  TranscriptPhase,
  TranscriptStatus,
  TranscriptUpdatedPayload,
  TranscriptionModelImportPayload,
  TranscriptionModelStatusPayload,
  U64Decimal,
} from "../types/transcript";
import type { TranscriptionCancelRequest } from "../ipc/transcript";

export interface TranscriptSubscription {
  ready: Promise<void>;
  dispose: () => void;
}

export interface TranscriptControlApi {
  start: (takeRef: TakeRef, expectedTakeOwnershipId: TakeOwnershipId) => Promise<TranscriptUpdatedPayload>;
  cancel: (request: TranscriptionCancelRequest) => Promise<TranscriptUpdatedPayload>;
  status: (takeRef: TakeRef, expectedTakeOwnershipId: TakeOwnershipId) => Promise<TranscriptUpdatedPayload>;
  subscribe: (onUpdate: (payload: TranscriptUpdatedPayload) => void) => TranscriptSubscription;
}

export interface TranscriptTarget {
  takeRef: TakeRef;
  takeOwnershipId: TakeOwnershipId;
  /** The footage of the Take. Undo can change it, and then an older transcript is out of date. */
  footage?: string;
}

export interface UserSafeFailure {
  code: string;
  message: string;
}

export interface TranscriptControlSnapshot {
  enabled: boolean;
  ready: boolean;
  target: TranscriptTarget | null;
  payload: TranscriptUpdatedPayload | null;
  refreshing: boolean;
  starting: boolean;
  cancelling: boolean;
  connectionError: UserSafeFailure | null;
  error: UserSafeFailure | null;
}

interface RequestContext {
  epoch: number;
  targetKey: string;
  target: TranscriptTarget;
  ordinal: number;
  baseVersion: number;
}

type Listener<T> = (snapshot: T) => void;

const OWNER_PATTERN = /^[0-9a-f]{32}$/;
const DECIMAL_PATTERN = /^(0|[1-9][0-9]*)$/;
const PHASE_ORDER: Record<TranscriptPhase, number> = {
  queued: 0,
  "waiting-for-capture": 1,
  "resolving-media": 2,
  "decoding-audio": 3,
  transcribing: 4,
  "writing-artifact": 5,
};
const STATUS_ORDER: Record<TranscriptStatus, number> = {
  none: 0,
  pending: 1,
  ok: 2,
  failed: 2,
};

/** Product-owned messages for every transcription error code the frontend intentionally exposes. */
const SAFE_ERROR_MESSAGES = {
  "not-built": "This RetakeForge build does not include native transcription.",
  "unsupported-runtime": "Native transcription is not supported on this platform.",
  "sidecar-missing": "The packaged transcription runtime is missing.",
  "transcription-capacity": "One transcription is active and one is pending. Try again later.",
  "transcription-already-requested": "This take already has an active or pending transcription request.",
  "project-changing": "The project is changing. Try transcription again afterward.",
  "shutting-down": "RetakeForge is shutting down.",
  "generation-overflow": "No further transcript attempt can be allocated for this take.",
  "run-id-unavailable": "A fresh transcript run identity could not be created.",
  "stale-transcript-attempt": "That transcript attempt is no longer current.",
  "transcript-attempt-not-found": "No matching transcript attempt is active or pending.",
  "commit-already-claimed": "The transcript is already being installed and can no longer be cancelled.",
  "model-operation-busy": "Another model verification or import operation is active.",
  "transcription-unavailable": "Transcription is currently unavailable.",
  "recording-take": "A recording take cannot be transcribed, even while capture is paused.",
  "take-not-found": "The selected take is not available in the open project.",
  "unavailable-media": "The selected take does not have transcribable frozen media evidence.",
  cancelled: "Transcription was cancelled.",
  preempted: "Capture or Delay Loop started. Retry transcription manually.",
  "insufficient-disk-space": "There is not enough verified free space to prepare transcript audio.",
  "disk-space-unavailable": "Verified free space is unavailable for this operation.",
  "audio-extraction-failed": "The take audio could not be prepared for transcription.",
  "model-not-installed": "Import the pinned local model before transcribing.",
  "invalid-model-installation": "The installed model does not match the pinned verified package.",
  "transcription-timeout": "Native transcription exceeded its bounded deadline.",
  "transcription-resource-limit": "Native transcription exceeded its resource limit.",
  "native-transcription-failed": "The native transcription runtime did not return valid evidence.",
  "invalid-model-source": "Choose the exact regular model file, not a link or directory.",
  "model-mismatch": "The selected file does not match the pinned model identity.",
  "model-activation-uncertain": "Model activation could not be confirmed durably.",
  "model-import-failed": "The model could not be imported into verified storage.",
} as const;

type SafeErrorCode = keyof typeof SAFE_ERROR_MESSAGES;

export function isPersistedTakeOwnershipId(value: string | undefined): value is TakeOwnershipId {
  return Boolean(value && OWNER_PATTERN.test(value) && value !== "00000000000000000000000000000000");
}

export function compareU64Decimal(left: U64Decimal, right: U64Decimal): -1 | 0 | 1 | null {
  if (!DECIMAL_PATTERN.test(left) || !DECIMAL_PATTERN.test(right)) return null;
  if (left.length !== right.length) return left.length < right.length ? -1 : 1;
  if (left === right) return 0;
  return left < right ? -1 : 1;
}

function parsedErrorCode(error: unknown): string | null {
  try {
    if (error && typeof error === "object" && typeof (error as { code?: unknown }).code === "string") {
      return (error as { code: string }).code;
    }
    if (typeof error !== "string") return null;
    const parsed = JSON.parse(error) as unknown;
    return parsed && typeof parsed === "object" && typeof (parsed as { code?: unknown }).code === "string"
      ? (parsed as { code: string }).code
      : null;
  } catch {
    return null;
  }
}

export function safeUserFailure(error: unknown, fallback: string): UserSafeFailure {
  const code = parsedErrorCode(error);
  if (code && Object.prototype.hasOwnProperty.call(SAFE_ERROR_MESSAGES, code)) {
    const safeCode = code as SafeErrorCode;
    return { code: safeCode, message: SAFE_ERROR_MESSAGES[safeCode] };
  }
  return { code: "transcription-unavailable", message: fallback };
}

function safePayloadFailure(error: TranscriptFailureSummary | null, fallback: string): UserSafeFailure | null {
  return error ? safeUserFailure(error, fallback) : null;
}

function targetKey(target: TranscriptTarget): string {
  const { project, segment, take } = target.takeRef;
  return `${project}/${segment}/${take}/${target.takeOwnershipId}/${target.footage ?? ""}`;
}

function validPayload(payload: TranscriptUpdatedPayload, target: TranscriptTarget): boolean {
  return (
    payload.projectId === target.takeRef.project &&
    payload.takeId === target.takeRef.take &&
    DECIMAL_PATTERN.test(payload.generation) &&
    (payload.activeRunId === null || (typeof payload.activeRunId === "string" && payload.activeRunId.length > 0)) &&
    (payload.progress === null || (Number.isFinite(payload.progress) && payload.progress >= 0 && payload.progress <= 1))
  );
}

function payloadRegresses(current: TranscriptUpdatedPayload, next: TranscriptUpdatedPayload): boolean {
  const generation = compareU64Decimal(next.generation, current.generation);
  if (generation === null || generation < 0) return true;
  if (generation > 0) return false;

  if (STATUS_ORDER[next.status] < STATUS_ORDER[current.status]) return true;
  if (current.status !== next.status) {
    return STATUS_ORDER[current.status] === 2 && STATUS_ORDER[next.status] === 2;
  }
  if (next.status !== "pending" || current.status !== "pending") return false;

  const currentPhase = current.phase === null ? -1 : PHASE_ORDER[current.phase];
  const nextPhase = next.phase === null ? -1 : PHASE_ORDER[next.phase];
  if (nextPhase < currentPhase) return true;
  if (nextPhase > currentPhase) return false;
  if (current.progress !== null && next.progress === null) return true;
  return current.progress !== null && next.progress !== null && next.progress < current.progress;
}

export class TranscriptController {
  private enabled = false;
  private disposed = false;
  private target: TranscriptTarget | null = null;
  private currentTargetKey = "";
  private requestEpoch = 0;
  private payload: TranscriptUpdatedPayload | null = null;
  private refreshing = false;
  private starting = false;
  private cancelling = false;
  private connectionError: UserSafeFailure | null = null;
  private error: UserSafeFailure | null = null;
  private stateVersion = 0;
  private requestOrdinal = 0;
  private lastAppliedResponseOrdinal = 0;
  private establishedRuns = new Set<EvidenceRunId>();
  private listeners = new Set<Listener<TranscriptControlSnapshot>>();
  private subscription: TranscriptSubscription | null = null;
  private subscriptionReady = false;
  private subscriptionToken = 0;
  private refreshEpoch = -1;
  private refreshPromise: Promise<void> | null = null;
  private refreshAgain = false;
  private unknownRefreshBudget = 0;

  constructor(private readonly api: TranscriptControlApi) {}

  snapshot(): TranscriptControlSnapshot {
    return {
      enabled: this.enabled,
      ready: this.subscriptionReady,
      target: this.target,
      payload: this.payload,
      refreshing: this.refreshing,
      starting: this.starting,
      cancelling: this.cancelling,
      connectionError: this.connectionError,
      error: this.error,
    };
  }

  subscribe(listener: Listener<TranscriptControlSnapshot>): () => void {
    this.listeners.add(listener);
    listener(this.snapshot());
    return () => this.listeners.delete(listener);
  }

  setEnabled(enabled: boolean): boolean {
    if (this.disposed || this.enabled === enabled) return false;
    this.enabled = enabled;
    this.requestEpoch += 1;
    this.resetRequestEpoch();

    if (!enabled) {
      this.invalidateSubscription();
      this.connectionError = null;
      this.emit();
      return true;
    }

    this.ensureSubscription();
    this.emit();
    return true;
  }

  /** Explicit, bounded retry path. Target changes never call this after a registration failure. */
  ensureSubscription(): boolean {
    if (this.disposed || !this.enabled || this.subscription) return false;

    const token = ++this.subscriptionToken;
    let subscription: TranscriptSubscription;
    try {
      subscription = this.api.subscribe((payload) => {
        if (this.subscriptionToken === token && this.subscription === subscription) {
          this.acceptEvent(payload);
        }
      });
    } catch (error) {
      this.connectionError = safeUserFailure(error, "Transcript updates could not be connected.");
      this.emit();
      return false;
    }

    this.subscription = subscription;
    this.subscriptionReady = false;
    this.connectionError = null;
    this.emit();
    void subscription.ready
      .then(() => {
        if (this.disposed || !this.enabled || this.subscriptionToken !== token || this.subscription !== subscription) {
          return;
        }
        this.subscriptionReady = true;
        this.connectionError = null;
        this.emit();
        if (this.target) void this.refresh();
      })
      .catch((error: unknown) => {
        if (this.disposed || !this.enabled || this.subscriptionToken !== token || this.subscription !== subscription) {
          return;
        }
        subscription.dispose();
        this.subscription = null;
        this.subscriptionReady = false;
        this.connectionError = safeUserFailure(error, "Transcript updates could not be connected.");
        this.emit();
      });
    return true;
  }

  setTarget(target: TranscriptTarget | null): boolean {
    if (this.disposed) return false;
    const nextKey = target ? targetKey(target) : "";
    if (nextKey === this.currentTargetKey) return false;

    this.target = target;
    this.currentTargetKey = nextKey;
    this.requestEpoch += 1;
    this.resetRequestEpoch();
    this.emit();
    if (this.enabled && this.subscriptionReady && target) void this.refresh();
    return true;
  }

  async refresh(): Promise<void> {
    if (!this.canRequest()) return;
    if (this.refreshPromise && this.refreshEpoch === this.requestEpoch) return this.refreshPromise;

    const context = this.requestContext();
    if (!context) return;
    this.refreshing = true;
    this.refreshEpoch = context.epoch;
    this.emit();

    const operation = this.api
      .status(context.target.takeRef, context.target.takeOwnershipId)
      .then((payload) => {
        this.applyQualifiedResponse(payload, context);
      })
      .catch((error: unknown) => {
        if (!this.isCurrent(context)) return;
        this.error = safeUserFailure(error, "Transcript status could not be checked.");
        this.emit();
      })
      .finally(() => {
        if (this.isCurrent(context)) {
          this.refreshing = false;
          this.emit();
        }
        if (this.refreshPromise === operation) {
          this.refreshPromise = null;
          this.refreshEpoch = -1;
        }
        if (this.isCurrent(context) && this.refreshAgain && this.unknownRefreshBudget > 0) {
          this.refreshAgain = false;
          this.unknownRefreshBudget -= 1;
          void this.refresh();
        }
      });

    this.refreshPromise = operation;
    return operation;
  }

  async start(): Promise<void> {
    if (!this.canRequest() || this.starting || this.cancelling || this.payload?.status === "pending") return;
    const context = this.requestContext();
    if (!context) return;

    this.starting = true;
    this.error = null;
    this.emit();
    let receivedResponse = false;
    try {
      const payload = await this.api.start(context.target.takeRef, context.target.takeOwnershipId);
      receivedResponse = true;
      this.applyQualifiedResponse(payload, context);
    } catch (error) {
      if (this.isCurrent(context)) {
        this.error = safeUserFailure(error, "Transcription could not be started.");
        this.emit();
      }
    } finally {
      if (this.isCurrent(context)) {
        this.starting = false;
        this.emit();
      }
    }

    if (receivedResponse && this.isCurrent(context)) await this.refreshAfterCurrent(context);
  }

  async cancel(): Promise<void> {
    const current = this.payload;
    if (
      !this.canRequest() ||
      this.starting ||
      this.cancelling ||
      current?.status !== "pending" ||
      !current.activeRunId
    ) {
      return;
    }
    const context = this.requestContext();
    if (!context) return;

    const request: TranscriptionCancelRequest = {
      projectId: context.target.takeRef.project,
      takeId: context.target.takeRef.take,
      takeOwnershipId: context.target.takeOwnershipId,
      generation: current.generation,
      activeRunId: current.activeRunId,
    };
    this.cancelling = true;
    this.error = null;
    this.emit();
    let receivedResponse = false;
    try {
      const payload = await this.api.cancel(request);
      receivedResponse = true;
      this.applyQualifiedResponse(payload, context);
    } catch (error) {
      if (this.isCurrent(context)) {
        this.error = safeUserFailure(error, "Transcription could not be cancelled.");
        this.emit();
      }
    } finally {
      if (this.isCurrent(context)) {
        this.cancelling = false;
        this.emit();
      }
    }
    if (receivedResponse && this.isCurrent(context)) await this.refreshAfterCurrent(context);
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.enabled = false;
    this.requestEpoch += 1;
    this.invalidateSubscription();
    this.listeners.clear();
  }

  private invalidateSubscription(): void {
    this.subscriptionToken += 1;
    this.subscription?.dispose();
    this.subscription = null;
    this.subscriptionReady = false;
  }

  private resetRequestEpoch(): void {
    this.payload = null;
    this.refreshing = false;
    this.starting = false;
    this.cancelling = false;
    this.error = null;
    this.stateVersion += 1;
    this.requestOrdinal = 0;
    this.lastAppliedResponseOrdinal = 0;
    this.establishedRuns = new Set<EvidenceRunId>();
    this.refreshEpoch = -1;
    this.refreshPromise = null;
    this.refreshAgain = false;
    this.unknownRefreshBudget = 2;
  }

  private canRequest(): boolean {
    return !this.disposed && this.enabled && this.subscriptionReady && this.target !== null;
  }

  private requestContext(): RequestContext | null {
    if (!this.target) return null;
    return {
      epoch: this.requestEpoch,
      targetKey: this.currentTargetKey,
      target: this.target,
      ordinal: ++this.requestOrdinal,
      baseVersion: this.stateVersion,
    };
  }

  private isCurrent(context: RequestContext): boolean {
    return (
      !this.disposed &&
      this.enabled &&
      this.requestEpoch === context.epoch &&
      this.currentTargetKey === context.targetKey
    );
  }

  private applyQualifiedResponse(payload: TranscriptUpdatedPayload, context: RequestContext): boolean {
    if (!this.isCurrent(context) || !validPayload(payload, context.target)) return false;
    if (context.ordinal < this.lastAppliedResponseOrdinal) return false;

    const generation = this.payload ? compareU64Decimal(payload.generation, this.payload.generation) : 1;
    if (generation === null || generation < 0) return false;
    if (context.baseVersion !== this.stateVersion && generation <= 0) return false;
    if (this.payload && payloadRegresses(this.payload, payload)) return false;

    if (payload.activeRunId) this.establishedRuns.add(payload.activeRunId);
    this.lastAppliedResponseOrdinal = context.ordinal;
    this.payload = payload;
    this.error = null;
    this.stateVersion += 1;
    this.emit();
    return true;
  }

  private acceptEvent(payload: TranscriptUpdatedPayload): void {
    const target = this.target;
    if (!this.canRequest() || !target || !validPayload(payload, target)) return;
    if (!payload.activeRunId || !this.establishedRuns.has(payload.activeRunId)) {
      this.scheduleUnknownRunRefresh();
      return;
    }
    if (this.payload && payloadRegresses(this.payload, payload)) return;

    this.payload = payload;
    this.error = null;
    this.stateVersion += 1;
    this.emit();
  }

  private scheduleUnknownRunRefresh(): void {
    if (this.unknownRefreshBudget <= 0) return;
    if (this.refreshPromise && this.refreshEpoch === this.requestEpoch) {
      this.refreshAgain = true;
      return;
    }
    this.unknownRefreshBudget -= 1;
    void this.refresh();
  }

  private async refreshAfterCurrent(context: RequestContext): Promise<void> {
    const existing = this.refreshEpoch === context.epoch ? this.refreshPromise : null;
    if (existing) await existing;
    if (this.isCurrent(context)) await this.refresh();
  }

  private emit(): void {
    const snapshot = this.snapshot();
    for (const listener of this.listeners) listener(snapshot);
  }
}

export type ProjectSourceStatus = "demo" | "loading" | "live" | "error";

export interface TranscriptAvailabilityContext {
  desktopAvailable: boolean;
  sourceStatus: ProjectSourceStatus;
  hasSelection: boolean;
  takeOwnershipId?: string;
  recordingTake: boolean;
  model: TranscriptionModelControllerSnapshot;
}

export function shouldAutomaticallyCheckModel(
  context: Pick<
    TranscriptAvailabilityContext,
    "desktopAvailable" | "sourceStatus" | "hasSelection" | "takeOwnershipId" | "recordingTake"
  >,
): boolean {
  return (
    context.desktopAvailable &&
    context.sourceStatus === "live" &&
    context.hasSelection &&
    isPersistedTakeOwnershipId(context.takeOwnershipId) &&
    !context.recordingTake
  );
}

export function transcriptDisabledReason(context: TranscriptAvailabilityContext): string | null {
  if (!context.desktopAvailable || context.sourceStatus === "demo") {
    return "Transcription is available only in the desktop app with a live project.";
  }
  if (context.sourceStatus === "loading") return "Wait for the project to finish loading.";
  if (context.sourceStatus === "error") return "The live project is unavailable. Reopen it before transcribing.";
  if (!context.hasSelection) return "Select a finished take to transcribe.";
  if (!isPersistedTakeOwnershipId(context.takeOwnershipId)) {
    return "This take has no persisted ownership identity. Reopen the project to normalize it, then try again.";
  }
  if (context.recordingTake) {
    return "A recording take cannot be transcribed, even while capture is paused. Finish the take first.";
  }
  if (context.model.importing) {
    return "The local model is being verified and imported. Closing model setup does not cancel it.";
  }
  if (context.model.loading) return "Checking the local transcription runtime and model.";
  if (!context.model.payload) {
    return context.model.error?.message ?? "The local transcription runtime has not been checked.";
  }

  switch (context.model.payload.runtimeStatus) {
    case "not-built":
      return "This RetakeForge build does not include native transcription.";
    case "unsupported-runtime":
      return "Native transcription is not supported on this platform.";
    case "sidecar-missing":
      return "The packaged transcription runtime is missing.";
    case "available":
      break;
  }

  if (context.model.payload.modelStatus === "not-installed") {
    return "Import the exact pinned local model before transcribing.";
  }
  if (context.model.payload.modelStatus === "invalid") {
    return "The installed model does not match the pinned verified package.";
  }
  return null;
}

export function transcriptActionLabel(status: TranscriptStatus | undefined): "Transcribe" | "Retry" | "Retranscribe" {
  if (status === "failed") return "Retry";
  if (status === "ok") return "Retranscribe";
  return "Transcribe";
}

const PHASE_LABEL: Record<TranscriptPhase, string> = {
  queued: "Queued",
  "waiting-for-capture": "Waiting for capture",
  "resolving-media": "Resolving take media",
  "decoding-audio": "Preparing audio",
  transcribing: "Transcribing",
  "writing-artifact": "Saving transcript",
};

export function transcriptStatusText(payload: TranscriptUpdatedPayload | null): string {
  if (!payload || payload.status === "none") {
    return payload?.staleArtifactAvailable ? "No transcript yet. The previous transcript was preserved." : "No transcript yet.";
  }
  if (payload.status === "ok") return "Transcript is ready.";
  if (payload.status === "failed") {
    const detail = safePayloadFailure(payload.error, "Transcription did not complete.")?.message
      ?? "Transcription did not complete.";
    return payload.staleArtifactAvailable ? `${detail} The previous transcript was preserved.` : detail;
  }

  const phase = payload.phase ? PHASE_LABEL[payload.phase] : "Transcription pending";
  if (payload.progress === null) return `${phase}.`;
  return `${phase} · ${Math.round(payload.progress * 100)}%`;
}

export interface TranscriptionModelApi {
  modelStatus: () => Promise<TranscriptionModelStatusPayload>;
  importModel: (sourcePath: string, attributionConfirmed: boolean) => Promise<TranscriptionModelImportPayload>;
}

export interface TranscriptionModelControllerSnapshot {
  platformAvailable: boolean;
  loading: boolean;
  importing: boolean;
  payload: TranscriptionModelStatusPayload | null;
  error: UserSafeFailure | null;
}

export class TranscriptionModelController {
  private platformAvailable = false;
  private loading = false;
  private importing = false;
  private payload: TranscriptionModelStatusPayload | null = null;
  private error: UserSafeFailure | null = null;
  private automaticCheckAttempted = false;
  private statusPromise: Promise<void> | null = null;
  private importPromise: Promise<boolean> | null = null;
  private listeners = new Set<Listener<TranscriptionModelControllerSnapshot>>();

  constructor(private readonly api: TranscriptionModelApi) {}

  snapshot(): TranscriptionModelControllerSnapshot {
    return {
      platformAvailable: this.platformAvailable,
      loading: this.loading,
      importing: this.importing,
      payload: this.payload,
      error: this.error,
    };
  }

  subscribe(listener: Listener<TranscriptionModelControllerSnapshot>): () => void {
    this.listeners.add(listener);
    listener(this.snapshot());
    return () => this.listeners.delete(listener);
  }

  /** App/platform availability only. Project loading, selection, and component lifetime do not call this false. */
  setPlatformAvailable(available: boolean): void {
    if (this.platformAvailable === available) return;
    this.platformAvailable = available;
    this.emit();
  }

  /** One automatic machine-global check. Failure is latched until the visible manual retry calls refresh. */
  async ensureLoaded(): Promise<void> {
    if (
      !this.platformAvailable ||
      this.payload ||
      this.automaticCheckAttempted ||
      this.statusPromise ||
      this.importPromise
    ) {
      return;
    }
    this.automaticCheckAttempted = true;
    await this.beginStatusCheck();
  }

  /** Explicit user-requested status check. Reuses any current global operation instead of duplicating it. */
  async refresh(): Promise<void> {
    if (!this.platformAvailable) return;
    if (this.importPromise) {
      await this.importPromise;
      return;
    }
    if (this.statusPromise) return this.statusPromise;
    await this.beginStatusCheck();
  }

  async importLocal(sourcePath: string, attributionConfirmed: boolean): Promise<boolean> {
    if (this.importPromise) return this.importPromise;
    if (!this.platformAvailable || this.statusPromise) return false;
    if (!sourcePath || !attributionConfirmed) {
      this.error = {
        code: "attribution-confirmation-required",
        message: "Select the local model file and confirm the required CC BY 4.0 attribution first.",
      };
      this.emit();
      return false;
    }

    this.importing = true;
    this.error = null;
    this.emit();
    const operation = this.api
      .importModel(sourcePath, true)
      .then((result) => {
        this.payload = result.model;
        this.error = safePayloadFailure(result.model.error, "The installed model could not be verified.");
        return result.model.modelStatus === "installed";
      })
      .catch((error: unknown) => {
        this.error = safeUserFailure(error, "The local model could not be verified and imported.");
        return false;
      })
      .finally(() => {
        this.importing = false;
        if (this.importPromise === operation) this.importPromise = null;
        this.emit();
      });
    this.importPromise = operation;
    return operation;
  }

  private async beginStatusCheck(): Promise<void> {
    if (this.statusPromise || this.importPromise) return;
    this.loading = true;
    this.error = null;
    this.emit();
    const operation = this.api
      .modelStatus()
      .then((payload) => {
        this.payload = payload;
        this.error = safePayloadFailure(payload.error, "The local transcription model could not be verified.");
      })
      .catch((error: unknown) => {
        this.error = safeUserFailure(error, "The local transcription model could not be checked.");
      })
      .finally(() => {
        this.loading = false;
        if (this.statusPromise === operation) this.statusPromise = null;
        this.emit();
      });
    this.statusPromise = operation;
    await operation;
  }

  private emit(): void {
    const snapshot = this.snapshot();
    for (const listener of this.listeners) listener(snapshot);
  }
}

export function runtimeSupportsModelSetup(runtime: RuntimeAvailability | undefined): boolean {
  return runtime === "available";
}

/** Pure wrap selection used by the dialog's dynamic focus trap and deterministic tests. */
export function wrappedDialogFocusIndex(count: number, currentIndex: number, backwards: boolean): number {
  if (!Number.isInteger(count) || count <= 0) return -1;
  if (currentIndex < 0 || currentIndex >= count) return backwards ? count - 1 : 0;
  return backwards ? (currentIndex - 1 + count) % count : (currentIndex + 1) % count;
}
