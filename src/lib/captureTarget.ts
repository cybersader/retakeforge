/**
 * Which Take the page shows, and so the one that every command without a row of its own acts on.
 *
 * There are three answers, and none of them is a guess:
 *  - the Take that the person opened. It counts only in the project where it was opened, because numbers
 *    come back in other projects. If it was deleted, nothing takes its place.
 *  - else the Take that is being recorded.
 *  - else none.
 *
 * A selected Segment is a place in the list. It never stands for one of its Takes.
 */

import { takeKey } from "../demo/sampleProject";

export interface TakeOnPage {
  segmentId: number;
  takeId: number;
}

export type TakeOnPageResolution =
  | ({ kind: "opened" } & TakeOnPage)
  | ({ kind: "recording" } & TakeOnPage)
  /** The opened Take is gone from the project. */
  | { kind: "deleted" }
  | { kind: "none" };

export interface TakeOnPageInput {
  project: {
    id: number;
    recordingTakeId?: number;
    segments: ReadonlyArray<{ id: number; takes: ReadonlyArray<{ id: number }> }>;
  };
  /** The Take that the person opened, if any. */
  openedTakeId?: number;
  /** The project in which it was opened. */
  openedProjectId?: number;
  /** Whether footage goes into Takes right now. */
  recording: boolean;
}

/** No Take has this number. */
export const GONE = -1;

/** The number that an opened Take has now. Undo can have given its number to another Take. */
export function numberOf(
  project: { segments: ReadonlyArray<{ takes: ReadonlyArray<{ id: number; takeOwnershipId?: string }> }> },
  key: string,
): number {
  return project.segments.flatMap((s) => s.takes).find((t) => takeKey(t) === key)?.id ?? GONE;
}

/**
 * Where the opened Take stands. The video element on Linux goes back to 0 by itself when it has played to
 * the end, while its last picture stays. A mark set then belongs to that picture. Whoever goes back to the
 * beginning passes through the first moments, so only a jump from the end to the very start counts.
 */
export function shownPosition(beforeMs: number, reportedMs: number, lengthMs: number): number {
  const fellBack = lengthMs > 2_000 && beforeMs >= lengthMs - 1_000 && reportedMs < 100;
  return fellBack ? lengthMs : reportedMs;
}

export function resolveTakeOnPage(input: TakeOnPageInput): TakeOnPageResolution {
  const { project, openedTakeId } = input;
  const find = (takeId: number): TakeOnPage | undefined => {
    const segment = project.segments.find((s) => s.takes.some((t) => t.id === takeId));
    return segment && { segmentId: segment.id, takeId };
  };
  if (openedTakeId != null && input.openedProjectId === project.id) {
    const opened = find(openedTakeId);
    return opened ? { kind: "opened", ...opened } : { kind: "deleted" };
  }
  const running = input.recording && project.recordingTakeId != null ? find(project.recordingTakeId) : undefined;
  return running ? { kind: "recording", ...running } : { kind: "none" };
}
