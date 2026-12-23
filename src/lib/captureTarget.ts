/**
 * Capture-Edit preview target resolution.
 *
 * Two separate questions used to be answered by one boolean. "Does this explicit selection
 * belong to the project on screen?" is about the id the user clicked. "Which take do the
 * preview-scoped commands act on?" also has a legitimate answer when nothing was clicked: the
 * selected segment's current take. Gating the whole result on project ownership conflated the
 * two, so an initial async project seed (a placeholder id replaced by the real one) left Marker
 * and Chapter unavailable until the user clicked a take.
 *
 * The rules, kept pure so they can be tested without a mode mount:
 *  - An explicit selection counts only while its owning project is still the current project.
 *    Numeric take ids are reused across projects, so a stale id must never match by number.
 *  - An explicit selection that is still owned but no longer exists anywhere in the current
 *    project is a hard stop, not a fallback. Deleting the chosen take must not quietly move a
 *    Good/Discard/Marker onto a different take.
 *  - Otherwise the selected segment's current take is a legitimate target, exactly as before.
 */

export interface CaptureTargetCandidate {
  takeId?: number;
  current?: boolean;
}

export type CaptureTargetResolution<T> =
  /** The user's explicit selection, owned by the current project and still present. */
  | { kind: "explicit"; take: T }
  /** No explicit selection in play; the selected segment's current take stands in. */
  | { kind: "current"; take: T }
  /** An owned explicit selection whose take is gone from the project. No substitute is valid. */
  | { kind: "deleted" }
  /** Nothing to act on. */
  | { kind: "none" };

export interface CaptureTargetInput<T> {
  /** Take tiles of the selected segment, in display order. */
  takes: readonly T[];
  /** The explicitly previewed take id, if any. */
  explicitTakeId?: number;
  /** The project id that established the explicit selection. */
  explicitProjectId?: number;
  /** The project currently open. */
  projectId: number;
  /** Whether `explicitTakeId` still names a take somewhere in the current project. */
  explicitExists: boolean;
}

export function resolveCaptureTargetTake<T extends CaptureTargetCandidate>(
  input: CaptureTargetInput<T>,
): CaptureTargetResolution<T> {
  const owned = input.explicitTakeId != null && input.explicitProjectId === input.projectId;
  if (owned) {
    const match = input.takes.find((take) => take.takeId === input.explicitTakeId);
    if (match) return { kind: "explicit", take: match };
    // Still owned but gone from the project: refuse rather than retarget. A selection that
    // merely lives in another segment is not deleted, so browsing keeps the current fallback.
    if (!input.explicitExists) return { kind: "deleted" };
  }
  const current = input.takes.find((take) => take.current);
  return current ? { kind: "current", take: current } : { kind: "none" };
}
