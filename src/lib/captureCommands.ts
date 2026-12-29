import type { CommandInvocation } from "./commands";
import type { ProjectActions, SourceStatus } from "../state/projectStore";
import type { MarkerBehavior, Project } from "../types/primitives";

export interface CaptureTarget {
  segmentId: number;
  takeId: number;
}

export interface CaptureAnnotationTarget extends CaptureTarget {
  positionMs: number;
}

/** Capture-Edit-owned state. The shell never guesses a preview or reuses ids across projects. */
export interface CapturePreviewContext {
  projectId: number;
  /** Another page covers Capture, and that page names other Takes. */
  hidden?: boolean;
  stateTarget?: CaptureTarget;
  /** A Take and the position of its player, or the picture that is being recorded. */
  annotationTarget?: CaptureAnnotationTarget | "recording";
  /** Why there is no Take to act on, in one sentence. */
  noTarget?: string;
  previewPlayback?: PreviewPlayback;
}

/** A playback surface that may claim the local Pause/Space press while it is showing. */
export interface PreviewPlayback {
  ownsPauseCommand: boolean;
  toggle: () => void;
}

export interface CaptureCommandState {
  project: () => Project;
  sourceStatus: () => SourceStatus;
  streaming: () => boolean;
  /** Whether footage goes into Takes right now, from the backend. Without it, the project decides. */
  armed?: () => boolean | undefined;
  paused: () => boolean;
  preview: () => CapturePreviewContext | undefined;
  /** Non-Capture-Edit playback (Export-Prep assembled preview). Checked before the capture
   *  preview so a hidden keep-alive Capture-Edit never owns the press in another mode. */
  modePlayback?: () => PreviewPlayback | undefined;
}

export interface CapturePauseOperations {
  set: (paused: boolean, currentPaused: boolean) => Promise<void>;
  toggle: (currentPaused: boolean) => Promise<void>;
}

export interface CaptureCommandDependencies {
  state: CaptureCommandState;
  actions: Pick<
    ProjectActions,
    "newSegment" | "startRecording" | "retry" | "newTake" | "abandonActive" | "setTakeState" | "addMarker" | "markRecording"
  >;
  pause: CapturePauseOperations;
}

export interface CaptureCommandStatus {
  available: boolean;
  reason?: string;
}

/** Keys that also work while another page is showing: they name nothing that is on a page. */
const WORKS_ON_EVERY_PAGE = new Set(["capture.start", "capture.pause", "capture.pause.on", "capture.pause.off"]);

const ok = (): CaptureCommandStatus => ({ available: true });
const unavailable = (reason: string): CaptureCommandStatus => ({ available: false, reason });

function findTake(project: Project, target: CaptureTarget | undefined) {
  if (!target) return undefined;
  const segment = project.segments.find((candidate) => candidate.id === target.segmentId);
  const take = segment?.takes.find((candidate) => candidate.id === target.takeId);
  return segment && take ? { segment, take } : undefined;
}

/** The Segment that the next pictures go into. */
export function recordingSegmentId(project: Project): number | undefined {
  if (project.recordingTakeId != null) {
    const segment = project.segments.find((candidate) =>
      candidate.takes.some((take) => take.id === project.recordingTakeId),
    );
    if (segment) return segment.id;
  }
  if (
    project.recordingSegmentId != null &&
    project.segments.some((segment) => segment.id === project.recordingSegmentId)
  ) {
    return project.recordingSegmentId;
  }
  return project.segments.at(-1)?.id;
}

function previewForProject(state: CaptureCommandState): CapturePreviewContext | undefined {
  const preview = state.preview();
  return preview?.projectId === state.project().id ? preview : undefined;
}

/** The playback surface that owns a local pause press, if any. Global presses always act on
 *  capture itself. */
/** Newest registered playback surface that currently claims the pause press, if any. */
export function claimingPlayback(reads: ReadonlyArray<() => PreviewPlayback>): PreviewPlayback | undefined {
  for (let i = reads.length - 1; i >= 0; i--) {
    const playback = reads[i]();
    if (playback.ownsPauseCommand) return playback;
  }
  return undefined;
}

function pausePlaybackOwner(
  state: CaptureCommandState,
  preview: CapturePreviewContext | undefined,
  invocation: CommandInvocation,
): PreviewPlayback | undefined {
  if (invocation.source !== "local") return undefined;
  const mode = state.modePlayback?.();
  if (mode?.ownsPauseCommand && typeof mode.toggle === "function") return mode;
  const capture = preview?.previewPlayback;
  return capture?.ownsPauseCommand && typeof capture.toggle === "function" ? capture : undefined;
}

const isRecording = (state: CaptureCommandState): boolean =>
  state.armed?.() ?? state.project().status === "recording";

function captureStateAvailable(state: CaptureCommandState): CaptureCommandStatus {
  if (state.paused() || isRecording(state)) return ok();
  return unavailable("Start capture before changing its pause state");
}

/**
 * Pure stateful facade over Project actions. Every execution recomputes and validates its
 * target, so a deleted take, mode unmount, or project switch cannot use stale ids.
 */
export class CaptureCommandController {
  constructor(private readonly deps: CaptureCommandDependencies) {}

  status(commandId: string, invocation: CommandInvocation): CaptureCommandStatus {
    const { state } = this.deps;
    const project = state.project();
    const preview = previewForProject(state);
    // A global hotkey is pressed without looking at the page, so it goes on acting on the recording.
    if (invocation.source === "local" && state.preview()?.hidden && !WORKS_ON_EVERY_PAGE.has(commandId)) {
      return unavailable("This key works in Capture.");
    }

    switch (commandId) {
      case "capture.segment":
        return ok();
      case "capture.start":
        if (state.sourceStatus() === "loading") return unavailable("Wait for the project to finish loading");
        if (state.sourceStatus() === "error") return unavailable("Reconnect the project before starting capture");
        if (!state.streaming()) return unavailable("Start the OBS stream before starting capture");
        return ok();
      case "capture.retry":
      case "capture.take":
      case "capture.rewind":
        if (!isRecording(state)) return unavailable("Start capture before using this action");
        return recordingSegmentId(project) == null
          ? unavailable("Capture has no valid segment target")
          : ok();
      case "capture.good":
      case "capture.discard":
        return findTake(project, preview?.stateTarget)
          ? ok()
          : unavailable(preview?.noTarget ?? "Open a take in Capture-Edit");
      case "capture.marker":
      case "capture.chapter":
        if (preview?.annotationTarget === "recording") return ok();
        return findTake(project, preview?.annotationTarget)
          ? ok()
          : unavailable(preview?.noTarget ?? "Open a take in Capture-Edit");
      case "capture.label":
        return unavailable("Labels are not available yet.");
      case "capture.pause":
        if (pausePlaybackOwner(state, preview, invocation)) return ok();
        return captureStateAvailable(state);
      case "capture.pause.on":
      case "capture.pause.off":
        return captureStateAvailable(state);
      default:
        return unavailable("This capture action is not supported");
    }
  }

  async run(commandId: string, invocation: CommandInvocation): Promise<void> {
    // Repeat all state/target checks at execution time. UI disabled state is not authority.
    const status = this.status(commandId, invocation);
    if (!status.available) throw new Error(status.reason ?? "Capture action unavailable");

    const { state, actions, pause } = this.deps;
    const project = state.project();
    const preview = previewForProject(state);
    const segmentId = recordingSegmentId(project);

    switch (commandId) {
      case "capture.segment":
        actions.newSegment();
        return;
      case "capture.start":
        if (!isRecording(state)) actions.startRecording();
        return;
      case "capture.retry":
        actions.retry(segmentId!);
        return;
      case "capture.take":
        actions.newTake(segmentId!);
        return;
      case "capture.rewind":
        actions.abandonActive(segmentId!);
        return;
      case "capture.good": {
        const target = preview!.stateTarget!;
        if (!findTake(state.project(), target)) throw new Error("Open a take in Capture-Edit");
        actions.setTakeState(target.segmentId, target.takeId, "active");
        return;
      }
      case "capture.discard": {
        const target = preview!.stateTarget!;
        if (!findTake(state.project(), target)) throw new Error("Open a take in Capture-Edit");
        actions.setTakeState(target.segmentId, target.takeId, "discarded");
        return;
      }
      case "capture.marker":
      case "capture.chapter": {
        const target = preview!.annotationTarget!;
        const behavior: MarkerBehavior | undefined =
          commandId === "capture.chapter" ? { kind: "promote-to-chapter" } : undefined;
        if (target === "recording") {
          actions.markRecording(behavior);
          return;
        }
        if (!findTake(state.project(), target)) throw new Error("Open a take in Capture-Edit");
        actions.addMarker(target.segmentId, target.takeId, target.positionMs, "", behavior);
        return;
      }
      case "capture.pause": {
        const owner = pausePlaybackOwner(state, preview, invocation);
        if (owner) {
          owner.toggle();
          return;
        }
        await pause.toggle(state.paused());
        return;
      }
      case "capture.pause.on":
        await pause.set(true, state.paused());
        return;
      case "capture.pause.off":
        await pause.set(false, state.paused());
        return;
      default:
        throw new Error("This capture action is not supported");
    }
  }
}
