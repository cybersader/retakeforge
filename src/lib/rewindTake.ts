import type { Project, Take } from "../types/primitives";

/**
 * Rewind for the demo and the simulated source, where every group is `groupMs` long. Mirrors the main
 * case of `rewind.rs`: the part before the cut stays Good, the rest becomes an abandoned take behind it,
 * and a new take goes on. If the take is shorter than that, it begins again.
 */
export function rewindTake(project: Project, backMs: number, groupMs: number): void {
  const segment = project.segments.find((s) => s.takes.some((t) => t.id === project.recordingTakeId));
  const at = segment?.takes.findIndex((t) => t.id === project.recordingTakeId) ?? -1;
  const running = segment?.takes[at];
  if (!segment || !running || running.durationMs === 0) return;
  const now = new Date().toISOString();
  let id = Math.max(...project.segments.flatMap((s) => s.takes).map((t) => t.id));
  const out = Math.ceil(backMs / groupMs) * groupMs;
  const end = { ...running.bufferRange };
  const keptMs = running.durationMs - out;
  const behind: Take[] = [];
  const next = (state: Take["state"]): Take => ({
    id: ++id, segmentId: segment.id, state, durationMs: 0,
    bufferRange: { firstGopIndex: 0, lastGopIndex: 0, startTimestampMs: 0, endTimestampMs: 0 },
    markers: [], notes: [], tags: [], recordedAt: now, modifiedAt: now,
  });
  if (keptMs <= 0) {
    running.state = "abandoned";
  } else {
    const rest = next("abandoned");
    const groups = out / groupMs;
    const range = running.bufferRange;
    rest.durationMs = out;
    rest.bufferRange = {
      ...range,
      firstGopIndex: range.lastGopIndex - groups + 1,
      startTimestampMs: range.endTimestampMs - out + groupMs,
    };
    rest.markers = running.markers
      .filter((m) => m.positionMs >= keptMs)
      .map((m) => ({ ...m, takeId: rest.id, positionMs: m.positionMs - keptMs }));
    running.markers = running.markers.filter((m) => m.positionMs < keptMs);
    running.bufferRange = { ...range, lastGopIndex: range.lastGopIndex - groups, endTimestampMs: range.endTimestampMs - out };
    running.durationMs = keptMs;
    behind.push(rest);
  }
  running.modifiedAt = now;
  const fresh = next("active");
  fresh.bufferRange = { firstGopIndex: end.lastGopIndex + 1, lastGopIndex: end.lastGopIndex + 1, startTimestampMs: end.endTimestampMs, endTimestampMs: end.endTimestampMs };
  behind.push(fresh);
  segment.takes.splice(at + 1, 0, ...behind);
  if (project.recordingInsertAfter === running.id) project.recordingInsertAfter = fresh.id;
  project.recordingTakeId = fresh.id;
  project.modifiedAt = now;
}
