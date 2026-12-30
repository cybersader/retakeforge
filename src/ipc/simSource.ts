/**
 * simSource provides a simulated live capture source (`?data=sim`) without Tauri or OBS:
 * a synthetic stream grows a take every second and capture verbs mutate an in-memory project
 * through the same `ProjectSource` seam the live backend uses, enabling browser-based UI
 * testing and rapid iteration.
 *
 * The growth, retry, and new-segment logic mirrors Rust `live_ensure_recording_take`,
 * `live_extend_take`, and `retry_impl` in `project_commands.rs`; keep them in sync when
 * recording invariants change.
 *
 * Boot: /?ui=forge&data=sim
 */
import type { MarkerBehavior, Project, Segment, Take, TakeState } from "../types/primitives";
import type { ProjectSource } from "../state/projectStore";
import { demoProject } from "../demo/sampleProject";

export interface SimProjectSource extends ProjectSource {
  /** Deterministic one-GOP step for focused tests and preview harnesses. */
  tick: () => void;
  dispose: () => void;
}

export function makeSimSource(tickMs = 1000): SimProjectSource {
  // Reuse demoProject's valid shape (settings/exportTargets) but start empty. Status is `draft`
  // (a stream is INGESTING but recording hasn't been started) until startRecording arms assignment.
  let project: Project = { ...structuredClone(demoProject), name: "Sim capture", status: "draft", segments: [] };
  let subs: ((p: Project) => void)[] = [];
  let armed = false; // has the user pressed Start Recording? (assignment gate)
  let seq = 0;
  let pts = 0;

  const now = () => new Date().toISOString();
  const snapshot = () => structuredClone(project);
  const emit = () => { const s = snapshot(); subs.forEach((fn) => fn(s)); };

  const nextSegId = () => (project.segments.length ? Math.max(...project.segments.map((s) => s.id)) : 0) + 1;
  const nextOrder = () => (project.segments.length ? Math.max(...project.segments.map((s) => s.order)) : 0) + 1;
  const nextTakeId = () => {
    const ids = project.segments.flatMap((s) => s.takes).map((t) => t.id);
    return (ids.length ? Math.max(...ids) : 0) + 1;
  };
  const mkTake = (segId: number, atSeq: number, atPts: number): Take => ({
    id: nextTakeId(),
    segmentId: segId,
    state: "active",
    durationMs: 0,
    bufferRange: { firstGopIndex: atSeq, lastGopIndex: atSeq, startTimestampMs: atPts, endTimestampMs: atPts },
    markers: [],
    notes: [],
    tags: [],
    recordedAt: now(),
    modifiedAt: now(),
  });
  const mkSegment = (): Segment => ({
    id: nextSegId(),
    takes: [],
    notes: [],
    tags: [],
    order: nextOrder(),
    createdAt: now(),
    modifiedAt: now(),
  });

  const findTake = (id?: number) =>
    id == null ? undefined : project.segments.flatMap((s) => s.takes).find((t) => t.id === id);

  // Mirrors remove_empty_recording_take: when a verb moves recording elsewhere, drop any
  // zero-length recording take so it does not clutter the list or block repositioning.
  const removeEmptyRecordingTake = () => {
    const rec = findTake(project.recordingTakeId);
    if (rec && rec.durationMs === 0) {
      const seg = project.segments.find((s) => s.id === rec.segmentId);
      if (seg) seg.takes = seg.takes.filter((t) => t.id !== rec.id);
      if (project.recordingInsertAfter === rec.id) project.recordingInsertAfter = undefined;
      project.recordingTakeId = undefined;
    }
  };

  // Mirrors insert_take_at_anchor: insert after the anchored take when present in this
  // segment and chain the anchor forward, otherwise append.
  const placeTake = (seg: Segment, t: Take) => {
    const at = project.recordingInsertAfter != null
      ? seg.takes.findIndex((x) => x.id === project.recordingInsertAfter)
      : -1;
    if (at >= 0) {
      seg.takes.splice(at + 1, 0, t);
      project.recordingInsertAfter = t.id;
    } else {
      seg.takes.push(t);
      if (project.recordingInsertAfter != null) project.recordingInsertAfter = undefined;
    }
  };

  // mirror live_start_segment: a PRE-ARM anchor (segment ± take) is honored — no fresh segment,
  // the first GOP creates the take at the anchor. Otherwise: fresh segment, anchors cleared.
  const startSegment = () => {
    const anchored =
      project.recordingSegmentId != null &&
      project.segments.some((s) => s.id === project.recordingSegmentId);
    if (!anchored) {
      project.segments.push(mkSegment());
      project.recordingSegmentId = undefined;
      project.recordingInsertAfter = undefined;
    }
    project.recordingTakeId = undefined;
    project.status = "recording";
    project.modifiedAt = now();
  };

  // mirror live_ensure_recording_take + live_extend_take (one GOP). Capture grows the take named by
  // recordingTakeId (the TRANSIENT recording pointer) — NOT "the first Active take" — so many Good
  // takes coexist and +Take/Retry correctly steer growth to the new take. Streaming alone is INGEST
  // ONLY: until `armed` (Start Recording), a GOP just advances the clock — no take is created/grown.
  const applyGop = () => {
    seq += 1;
    pts += tickMs;
    if (!armed) return; // ingest only — assignment not started
    let take = findTake(project.recordingTakeId);
    if (!take) {
      let seg =
        (project.recordingSegmentId != null
          ? project.segments.find((s) => s.id === project.recordingSegmentId)
          : undefined) ?? project.segments[project.segments.length - 1];
      if (!seg) { startSegment(); seg = project.segments[project.segments.length - 1]; }
      take = mkTake(seg.id, seq, pts);
      placeTake(seg, take);
      project.recordingTakeId = take.id;
      project.status = "recording";
    } else {
      take.bufferRange.lastGopIndex = seq;
      take.bufferRange.endTimestampMs = pts;
      take.durationMs = pts - take.bufferRange.startTimestampMs;
      take.modifiedAt = now();
    }
    project.modifiedAt = now();
    emit();
  };

  // Mirrors start_new_take_impl: start a fresh recording take and steer recordingTakeId.
  // demotePrior controls the prior take's state (Retry -> "alternative", +Take -> unchanged).
  // Honors recordingInsertAfter and chains the anchor forward when armed in this segment.
  const startNewTake = (segId: number, demotePrior?: TakeState) => {
    const seg = project.segments.find((s) => s.id === segId) ?? project.segments[project.segments.length - 1];
    if (!seg) return;
    // IDEMPOTENT on an empty recording take (mirrors start_new_take_impl).
    const rec = findTake(project.recordingTakeId);
    if (rec && rec.segmentId === seg.id && rec.durationMs === 0) return;
    if (demotePrior) {
      const prior = findTake(project.recordingTakeId);
      if (prior) { prior.state = demotePrior; prior.modifiedAt = now(); }
    }
    const t = mkTake(seg.id, seq, pts);
    placeTake(seg, t);
    project.recordingTakeId = t.id;
    project.modifiedAt = now();
  };

  // Start the synthetic stream: a GOP arrives every tick (INGEST). It only grows takes once
  // `armed` (Start Recording) — mirroring the real pipeline where streaming ≠ recording.
  const timer = setInterval(applyGop, tickMs);

  const ret = () => Promise.resolve(snapshot());
  const editTake = (segId: number, takeId: number, fn: (t: Take) => void) => {
    const t = project.segments.find((s) => s.id === segId)?.takes.find((x) => x.id === takeId);
    if (t) fn(t);
    project.modifiedAt = now();
  };

  return {
    tick: applyGop,
    dispose: () => clearInterval(timer),
    load: ret,
    subscribe: (cb) => { subs.push(cb); cb(snapshot()); return () => { subs = subs.filter((x) => x !== cb); }; },
    // Start Recording — arm assignment + open the first segment (mirror project_start_recording +
    // live_start_segment). Idempotent. Until this, ingest only (no takes grow).
    startRecording: () => {
      if (!armed) { armed = true; startSegment(); }
      emit();
      return ret();
    },
    // Retry keeps the prior recording take as an Alternative (backup); +Take keeps it Good.
    retry: (segId) => { startNewTake(segId, "alternative"); emit(); return ret(); },
    newTake: (segId) => { startNewTake(segId, undefined); emit(); return ret(); },
    // Mirrors set_anchor_impl and live_record_into_segment; segment-level verbs clear any
    // finer-grained take-level anchor.
    setAnchor: (segId) => {
      if (project.segments.some((s) => s.id === segId)) {
        project.recordingSegmentId = segId;
        project.recordingInsertAfter = undefined;
      }
      emit();
      return ret();
    },
    recordHere: (segId) => {
      removeEmptyRecordingTake();
      project.recordingSegmentId = segId;
      project.recordingInsertAfter = undefined;
      startNewTake(segId, undefined); // anchor + fresh take immediately (prior stays Good)
      emit();
      return ret();
    },
    // Mirrors set_anchor_take_impl and record_after_take_impl for take-level anchoring.
    setAnchorTake: (segId, takeId) => {
      const seg = project.segments.find((s) => s.id === segId);
      if (seg?.takes.some((t) => t.id === takeId)) {
        project.recordingSegmentId = segId;
        project.recordingInsertAfter = takeId;
      }
      emit();
      return ret();
    },
    recordAfterTake: (segId, takeId) => {
      const seg = project.segments.find((s) => s.id === segId);
      if (seg?.takes.some((t) => t.id === takeId)) {
        removeEmptyRecordingTake();
        project.recordingSegmentId = segId;
        project.recordingInsertAfter = takeId;
        startNewTake(segId, undefined); // inserts after the anchor + chains (placeTake)
      }
      emit();
      return ret();
    },
    // New Segment re-anchors recording into the new segment (mirror create_segment_impl).
    createSegment: () => {
      const seg = mkSegment();
      project.segments.push(seg);
      project.recordingSegmentId = seg.id;
      project.recordingInsertAfter = undefined;
      project.recordingTakeId = undefined;
      project.modifiedAt = now();
      emit();
      return ret();
    },
    markRecording: (behavior) => {
      const take = findTake(project.recordingTakeId);
      if (take) {
        const ids = project.segments.flatMap((s) => s.takes).flatMap((t) => t.markers).map((m) => m.id);
        take.markers.push({
          id: Math.max(100, ...ids) + 1, takeId: take.id, positionMs: take.durationMs, type: "flag", label: "",
          behavior, createdAt: now(), modifiedAt: now(),
        });
      }
      emit();
      return ret();
    },
    setTakeState: (segId, takeId, state: TakeState) => {
      // Corrected model: setting one take's keep-status does NOT demote the others (many Good
      // takes coexist — a segment is a sequence of good parts).
      const t = project.segments.find((s) => s.id === segId)?.takes.find((x) => x.id === takeId);
      if (t) { t.state = state; t.modifiedAt = now(); }
      // Discard (or any non-Good keep-status) on the RECORDING take stops recording into it → the
      // next GOP starts a fresh take. Marking Good keeps recording (good-so-far).
      if (project.recordingTakeId === takeId && state !== "active") {
        project.recordingTakeId = undefined;
        project.recordingSegmentId = segId;
      }
      emit();
      return ret();
    },
    abandonActive: (segId) => {
      // Scrap the take that's recording (Rewind) — then clear the pointer so the next GOP starts
      // a fresh recording take.
      const t = findTake(project.recordingTakeId)
        ?? project.segments.find((s) => s.id === segId)?.takes.find((x) => x.state === "active");
      if (t) t.state = "abandoned";
      project.recordingTakeId = undefined;
      emit();
      return ret();
    },
    // Delete an empty segment (mirrors delete_segment_impl): refuse when it holds takes
    // or is the recording anchor, and clear a stale non-recording anchor.
    deleteSegment: (segId) => {
      const seg = project.segments.find((s) => s.id === segId);
      if (!seg || seg.takes.length > 0) return ret();
      if (project.status === "recording" && project.recordingSegmentId === segId) return ret();
      project.segments = project.segments.filter((s) => s.id !== segId);
      if (project.recordingSegmentId === segId) project.recordingSegmentId = undefined;
      project.modifiedAt = now();
      emit();
      return ret();
    },
    togglePromote: (segId, takeId, markerId) => {
      editTake(segId, takeId, (t) => {
        const m = t.markers.find((mk) => mk.id === markerId);
        if (m) m.behavior = m.behavior?.kind === "promote-to-chapter" ? undefined : { kind: "promote-to-chapter" };
      });
      emit();
      return ret();
    },
    setTakeNote: (segment, take, text) => {
      editTake(segment, take, (t) => {
        const target = { kind: "take" as const, ref: { project: project.id, segment, take } };
        t.notes = text ? [{ id: 1, target, body: text, includeInOutput: false, createdAt: now(), modifiedAt: now() }] : [];
      });
      emit();
      return ret();
    },
    setMarkerLabel: (segId, takeId, markerId, label) => {
      editTake(segId, takeId, (t) => {
        const m = t.markers.find((mk) => mk.id === markerId);
        if (m) m.label = label.trim();
      });
      emit();
      return ret();
    },
    moveTakeTo: (segId, takeId, toSegId, toIndex) => {
      if (project.recordingTakeId === takeId) return ret();
      const from = project.segments.find((s) => s.id === segId);
      const dest = project.segments.find((s) => s.id === toSegId);
      if (from && dest) {
        const i = from.takes.findIndex((t) => t.id === takeId);
        if (i >= 0) {
          const [t] = from.takes.splice(i, 1);
          t.segmentId = toSegId;
          dest.takes.splice(Math.min(toIndex, dest.takes.length), 0, t);
        }
      }
      emit();
      return ret();
    },
    moveSegmentTo: (segId, toIndex) => {
      const i = project.segments.findIndex((s) => s.id === segId);
      if (i >= 0) {
        const to = Math.min(toIndex, project.segments.length - 1);
        const [seg] = project.segments.splice(i, 1);
        project.segments.splice(to, 0, seg);
        project.segments.forEach((s, k) => (s.order = k + 1));
      }
      emit();
      return ret();
    },
    moveSegment: (segId, delta) => {
      const i = project.segments.findIndex((s) => s.id === segId);
      const j = i + delta;
      if (i >= 0 && j >= 0 && j < project.segments.length) {
        [project.segments[i], project.segments[j]] = [project.segments[j], project.segments[i]];
        project.segments.forEach((s, k) => (s.order = k + 1));
      }
      emit();
      return ret();
    },
    renameSegment: (segId, label) => {
      const s = project.segments.find((x) => x.id === segId);
      if (s) s.label = label.trim() || undefined;
      emit();
      return ret();
    },
    addMarker: (segId, takeId, positionMs, label, behavior?: MarkerBehavior) => {
      editTake(segId, takeId, (t) => {
        const ids = project.segments.flatMap((s) => s.takes).flatMap((x) => x.markers).map((m) => m.id);
        t.markers.push({ id: (ids.length ? Math.max(...ids) : 100) + 1, takeId, positionMs, type: "flag", label, behavior, createdAt: now(), modifiedAt: now() });
      });
      emit();
      return ret();
    },
  };
}
