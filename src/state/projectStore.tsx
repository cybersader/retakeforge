import { createContext, useContext, createSignal, onCleanup, type ParentProps } from "solid-js";
import { createStore, produce, reconcile } from "solid-js/store";
import { log } from "../logger";
import { projectSyncError, sanitizeLogError } from "../lib/failureMessages";
import type { MarkerBehavior, Project, TakeState } from "../types/primitives";
import {
  demoProject, segmentRows, takeTiles, cullGroups, exportLanes,
  chapterCount, totalOutputMs, takeDisplayDurationMs,
  type CullGroupView, type LaneView, type TakeDurationInfo, type TakeDurations,
} from "../demo/sampleProject";
import type { PlaybackItem } from "../lib/playbackBuffer";
import { rewindTake } from "../lib/rewindTake";
import { rewindSeconds } from "../lib/rewindSeconds";
import type { SegmentRowData } from "../components/shared/SegmentBrowser";
import type { TakeTileData } from "../components/shared/TakeTile";

/**
 * ProjectStore — the single reactive seam between the UI and the project data.
 *
 * Modes read view-models through this store and mutate via `actions`; they never
 * touch the data source directly. Today it wraps the in-memory demoProject; when
 * the backend lands, ONLY this file changes (seed from a Tauri command, make
 * actions call IPC) — no mode is rewritten. That swappability is the point.
 *
 * `actions` mirror src-tauri/src/project_ops.rs so the optimistic frontend update
 * and the authoritative Rust state machine stay semantically identical:
 *  - setTakeState(…, "active")  → demotes the prior active take to "alternative"
 *    (manual re-pick; distinct from retry-supersede). FLAGGED product decision.
 *  - rewind → the last seconds of the running take become an "abandoned" take of their own.
 *  - togglePromote  → flip a marker's promote-to-chapter behavior.
 */

export interface ProjectActions {
  setTakeState: (segmentId: number, takeId: number, state: TakeState) => void;
  /** Leave out the last seconds of the running take and go on in a new one. */
  rewind: (ageMs?: number) => void;
  togglePromote: (segmentId: number, takeId: number, markerId: number) => void;
  moveSegment: (segmentId: number, delta: number) => void;
  /** Drag-to-move: drop a segment at an explicit index. */
  moveSegmentTo: (segmentId: number, toIndex: number) => void;
  /** Rename a marker. Optimistic-only for now (no backend command yet). */
  setMarkerLabel: (segmentId: number, takeId: number, markerId: number, label: string) => void;
  /** Write the note of a Take. An empty text removes it. */
  setTakeNote: (segmentId: number, takeId: number, text: string) => void;
  /** Rename the project / a segment. Optimistic-only for now (CRUD backend is the next chunk). */
  renameProject: (name: string) => void;
  renameSegment: (segmentId: number, name: string) => void;
  moveTakeTo: (segmentId: number, takeId: number, toSegmentId: number, toIndex: number) => void;
  /** Delete a take — remove it from the project (distinct from Discard, which only marks it). */
  deleteTake: (segmentId: number, takeId: number) => void;
  /** Delete an EMPTY segment (hover trash on the segment header); the backend refuses non-empty. */
  deleteSegment: (segmentId: number) => void;
  /** Capture verbs — optimistic + reconcile via the ProjectSource (project_commands). */
  newSegment: () => void;
  /** Begin RECORDING (assignment): streaming alone is ingest-only; this arms take growth. */
  startRecording: () => void;
  retry: (segmentId: number) => void;
  /** +Take — a new PART: keep the prior take as Good, start a fresh recording take. */
  newTake: (segmentId: number) => void;
  addMarker: (segmentId: number, takeId: number, positionMs: number, label: string, behavior?: MarkerBehavior) => void;
  /** Set a mark in the running Take. The backend knows which picture is there at this moment. */
  markRecording: (behavior?: MarkerBehavior) => void;
  /** Pre-arm anchor: "new takes land here" — Start Recording honors it (no take created yet). */
  setAnchor: (segmentId: number) => void;
  /** While recording: move the anchor AND start a fresh take there immediately (record here). */
  recordHere: (segmentId: number) => void;
  /** Pre-arm take-level anchor: new takes insert right after this take. */
  setAnchorTake: (segmentId: number, takeId: number) => void;
  /** While recording: anchor after the take and start a fresh take inserted there. */
  recordAfterTake: (segmentId: number, takeId: number) => void;
  /** Backend-authoritative undo/redo of the last user verb; no-op in demo mode. */
  undo: (onBlocked?: () => void) => void;
  redo: (onBlocked?: () => void) => void;
  /** Read the project again. Does nothing in demo mode. */
  refresh: () => void;
  /** Run a marker's bound behavior on the backend Project model. Backend-authoritative
   *  (no optimistic local mutation for structural verbs); no-op without a source method. */
  executeMarker: (segmentId: number, takeId: number, markerId: number, behavior: MarkerBehavior) => void;
}

/**
 * ProjectSource — the swappable backend. Each mutation returns the authoritative
 * Project; the store reconciles to it. `projectIpc` (src/ipc/project.ts) implements
 * this over Tauri. Omit the source → pure in-memory demo (current default).
 */
export interface TakeDurationWire {
  durationMs: number;
  firstGopIndex: number;
  lastGopIndex: number;
  storedDurationMs: number;
  gops?: [number, number][];
}

export interface ProjectSource {
  load: () => Promise<Project>;
  /** Read-only real Take lengths from recorded GOP headers (matches playback and export). */
  takeDurations?: (
    takeIds?: number[],
  ) => Promise<{ projectId: number; durations: Record<string, TakeDurationWire> }>;
  setTakeState: (segmentId: number, takeId: number, state: TakeState) => Promise<Project>;
  rewind: (ageMs?: number) => Promise<Project>;
  togglePromote: (segmentId: number, takeId: number, markerId: number) => Promise<Project>;
  /** Persist a marker's label (Export-Prep chapter editing). Optimistic-only without it. */
  setTakeNote?: (segmentId: number, takeId: number, text: string) => Promise<Project>;
  setMarkerLabel?: (segmentId: number, takeId: number, markerId: number, label: string) => Promise<Project>;
  moveSegment: (segmentId: number, delta: number) => Promise<Project>;
  /** Drag-to-move a segment to an explicit index. */
  moveSegmentTo?: (segmentId: number, toIndex: number) => Promise<Project>;
  /** Drag-to-move a take within or across segments. */
  moveTakeTo?: (segmentId: number, takeId: number, toSegmentId: number, toIndex: number) => Promise<Project>;
  /** Delete a take from the project (non-destructive at the footage layer). */
  deleteTake?: (segmentId: number, takeId: number) => Promise<Project>;
  /** Delete an empty segment (the backend refuses a segment that still holds takes). */
  deleteSegment?: (segmentId: number) => Promise<Project>;
  /** Persist a segment's custom label — without this, the next backend snapshot (move,
   *  live capture push) wiped an optimistic-only rename back to "Segment N". */
  renameSegment?: (segmentId: number, label: string) => Promise<Project>;
  /** Persist the PROJECT's name (in-project rename). Without this the rename was
   *  in-memory only — never written to the project file (the "renamed but nothing
   *  actually renamed" bug). Backend `project_rename_file` updates the open project
   *  in place (no dir rename) when the id is current. */
  renameProject?: (id: number, name: string) => Promise<Project>;
  /** Run a marker's bound behavior on the Project model. */
  executeMarker?: (segmentId: number, takeId: number, markerId: number, behavior: MarkerBehavior) => Promise<Project>;
  /** Pre-arm segment anchor: set recording_segment_id only; Start Recording honors it. */
  setAnchor?: (segmentId: number) => Promise<Project>;
  /** Record here: anchor and start a fresh take there immediately while recording. */
  recordHere?: (segmentId: number) => Promise<Project>;
  /** Pre-arm take-level anchor: insert the next take right after this take. */
  setAnchorTake?: (segmentId: number, takeId: number) => Promise<Project>;
  /** Take-level record-here: anchor after the take and insert a fresh take immediately. */
  recordAfterTake?: (segmentId: number, takeId: number) => Promise<Project>;
  /** Authoritative backend undo/redo snapshot stacks. Benign no-ops while recording or empty. */
  undo?: () => Promise<Project>;
  redo?: () => Promise<Project>;
  createSegment: () => Promise<Project>;
  /** Begin recording/assignment (explicit Start Recording). Live + sim only. */
  startRecording?: () => Promise<Project>;
  retry: (segmentId: number) => Promise<Project>;
  newTake: (segmentId: number) => Promise<Project>;
  addMarker: (segmentId: number, takeId: number, positionMs: number, label: string, behavior?: MarkerBehavior) => Promise<Project>;
  markRecording?: (behavior?: MarkerBehavior) => Promise<Project>;
  /** Optional push channel: backend-driven Project updates (live capture). The store
   *  reconciles each pushed Project. Returns an unsubscribe fn. Live source only. */
  subscribe?: (onUpdate: (p: Project) => void) => () => void;
}

export type SourceStatus = "demo" | "loading" | "live" | "error";

export interface ProjectApi {
  project: Project;
  actions: ProjectActions;
  /** Where the data is coming from — "live"/"error" only when a ProjectSource is set. */
  sourceStatus: () => SourceStatus;
  sourceError: () => string | undefined;
  // reactive view-model accessors (read `project` → recompute on change)
  segmentRows: () => SegmentRowData[];
  takeTiles: (segmentId: number) => TakeTileData[];
  takeDurationMs: (take: { id: number; durationMs: number; bufferRange?: { firstGopIndex: number; lastGopIndex: number } }) => number;
  cullGroups: () => CullGroupView[];
  exportLanes: () => LaneView[];
  chapterCount: () => number;
  totalOutputMs: () => number;
}

export function makeProjectStore(seed: Project, source?: ProjectSource): ProjectApi {
  const [project, setProject] = createStore<Project>(structuredClone(seed));
  const [sourceStatus, setSourceStatus] = createSignal<SourceStatus>(source ? "loading" : "demo");
  const [sourceError, setSourceError] = createSignal<string>();
  const [realDurations, setRealDurations] = createSignal<{
    projectId: number;
    map: Record<number, TakeDurationInfo>;
  }>({
    projectId: -1,
    map: {},
  });
  let resolvedSigs = new Map<number, string>();
  let inFlightSigs = new Map<number, string>();

  const takeSig = (t: Project["segments"][number]["takes"][number]) =>
    `${t.bufferRange.firstGopIndex}:${t.bufferRange.lastGopIndex}:${t.durationMs}:${t.mediaGeneration ?? 0}:${t.markers.length > 0 ? 1 : 0}`;

  const toItems = (gops?: [number, number][]): PlaybackItem[] | undefined => {
    if (!gops?.length) return undefined;
    let baseMs = 0;
    return gops.map(([durationMs, storedDurationMs], seq) => {
      const item: PlaybackItem = { seq, baseMs, durationMs, storedDurationMs };
      baseMs += durationMs;
      return item;
    });
  };

  const refreshDurations = (p: Project) => {
    if (!source?.takeDurations) return;
    if (realDurations().projectId !== p.id) {
      resolvedSigs = new Map();
      inFlightSigs = new Map();
      setRealDurations({ projectId: p.id, map: {} });
    }
    const requested = new Map<number, string>();
    for (const s of p.segments) {
      for (const t of s.takes) {
        if (t.durationMs <= 0 || t.id === p.recordingTakeId) continue;
        const sig = takeSig(t);
        if (resolvedSigs.get(t.id) === sig || inFlightSigs.get(t.id) === sig) continue;
        requested.set(t.id, sig);
      }
    }
    if (requested.size === 0) return;
    const targetId = p.id;
    for (const [id, sig] of requested) inFlightSigs.set(id, sig);
    const takeIds = Array.from(requested.keys());
    void source
      .takeDurations(takeIds)
      .then((res) => {
        for (const [id, sig] of requested) {
          if (inFlightSigs.get(id) === sig) inFlightSigs.delete(id);
        }
        if (project.id !== targetId || res.projectId !== targetId) return;
        const liveTakes = new Map<number, Project["segments"][number]["takes"][number]>();
        for (const s of project.segments) {
          for (const t of s.takes) liveTakes.set(t.id, t);
        }
        const nextMap: Record<number, TakeDurationInfo> = { ...realDurations().map };
        let changed = false;
        for (const [id, sig] of requested) {
          const live = liveTakes.get(id);
          if (!live || live.id === project.recordingTakeId || takeSig(live) !== sig) continue;
          const wire = res.durations[String(id)];
          if (
            wire &&
            wire.durationMs > 0 &&
            wire.firstGopIndex === live.bufferRange.firstGopIndex &&
            wire.lastGopIndex === live.bufferRange.lastGopIndex &&
            wire.storedDurationMs === live.durationMs
          ) {
            nextMap[id] = {
              durationMs: wire.durationMs,
              firstGopIndex: wire.firstGopIndex,
              lastGopIndex: wire.lastGopIndex,
              storedDurationMs: wire.storedDurationMs,
              items: toItems(wire.gops),
            };
            resolvedSigs.set(id, sig);
            changed = true;
          } else if (!wire) {
            resolvedSigs.set(id, sig);
          }
        }
        if (changed) setRealDurations({ projectId: targetId, map: nextMap });
      })
      .catch(() => {
        for (const [id, sig] of requested) {
          if (inFlightSigs.get(id) === sig) inFlightSigs.delete(id);
        }
      });
  };

  const currentDurations = (): TakeDurations | undefined => {
    const cur = realDurations();
    return cur.projectId === project.id ? cur.map : undefined;
  };

  // Reconcile the store to the backend's authoritative Project (keyed by id, so
  // it surgically patches rather than replacing — preserves fine-grained reactivity).
  // Tracks whether the backend round-trip actually succeeded (→ live) or failed (→ error).
  const sync = (p: Promise<Project> | undefined, command = "project_sync") =>
    p
      ?.then((auth) => {
        setProject(reconcile(auth));
        setSourceError(undefined);
        setSourceStatus("live");
        refreshDurations(auth);
      })
      .catch((e) => {
        log.warn("project", "Project change not synced", {
          command,
          project: project.id,
          error: sanitizeLogError(e),
        });
        setSourceError(projectSyncError(e, command === "project_load"));
        setSourceStatus("error");
      });

  // Seed from the backend if a source is provided (demo seed shows instantly meanwhile).
  if (source) sync(source.load(), "project_load");

  // Live push channel (capture): reconcile each backend-pushed Project. Keeps the UI in
  // lockstep with live recording without polling. Unsubscribed when the provider unmounts.
  if (source?.subscribe) {
    const unsub = source.subscribe((p) => {
      setProject(reconcile(p));
      setSourceStatus("live");
      refreshDurations(p);
    });
    onCleanup(unsub);
  }

  const editTakes = (segmentId: number, fn: (takes: Project["segments"][number]["takes"]) => void) =>
    setProject("segments", (s) => s.id === segmentId, "takes", produce(fn));

  // Each action: optimistic local mutation, then reconcile to the source's result.
  const setTakeState: ProjectActions["setTakeState"] = (segmentId, takeId, state) => {
    log.info("action", `set-take-state segment=${segmentId} take=${takeId} → ${state}`);
    // Corrected model: setting one take's keep-status does NOT demote the others (many Good takes
    // coexist). Discarding the RECORDING take stops recording into it (clear recordingTakeId).
    editTakes(segmentId, (takes) => {
      const t = takes.find((x) => x.id === takeId);
      if (t) t.state = state;
    });
    if (project.recordingTakeId === takeId && state !== "active") {
      setProject({ recordingTakeId: undefined, recordingSegmentId: segmentId });
    }
    sync(source?.setTakeState(segmentId, takeId, state));
  };

  // Only the backend knows the groups, and with them the cut. The demo has a rule of its own.
  const rewind: ProjectActions["rewind"] = (ageMs = 0) => {
    log.info("action", "rewind");
    if (source) sync(source.rewind(ageMs));
    else setProject(produce((p) => rewindTake(p, rewindSeconds() * 1000, 1000)));
  };

  const togglePromote: ProjectActions["togglePromote"] = (segmentId, takeId, markerId) => {
    editTakes(segmentId, (takes) => {
      const m = takes.find((x) => x.id === takeId)?.markers.find((mk) => mk.id === markerId);
      if (!m) return;
      m.behavior = m.behavior?.kind === "promote-to-chapter" ? undefined : { kind: "promote-to-chapter" };
    });
    sync(source?.togglePromote(segmentId, takeId, markerId));
  };

  // Backend-authoritative so structural marker behaviors reconcile from the returned
  // Project without duplicating verb logic optimistically in the store.
  const executeMarker: ProjectActions["executeMarker"] = (segmentId, takeId, markerId, behavior) => {
    sync(source?.executeMarker?.(segmentId, takeId, markerId, behavior));
  };

  const setMarkerLabel: ProjectActions["setMarkerLabel"] = (segmentId, takeId, markerId, label) => {
    editTakes(segmentId, (takes) => {
      const m = takes.find((x) => x.id === takeId)?.markers.find((mk) => mk.id === markerId);
      if (m) m.label = label;
    });
    // Persist (Export-Prep chapter editing) — optimistic-only edits were reverted by the
    // next backend push.
    sync(source?.setMarkerLabel?.(segmentId, takeId, markerId, label));
  };

  const setTakeNote: ProjectActions["setTakeNote"] = (segmentId, takeId, text) => {
    log.info("action", `note segment=${segmentId} take=${takeId}`);
    sync(source?.setTakeNote?.(segmentId, takeId, text));
  };

  // Take drag-to-move: optimistic re-sequence followed by backend reconciliation.
  // Safe because takes carry no cross-links; the active recording take is excluded.
  const moveTakeTo: ProjectActions["moveTakeTo"] = (segmentId, takeId, toSegmentId, toIndex) => {
    if (project.recordingTakeId === takeId) return;
    let moved: Project["segments"][number]["takes"][number] | undefined;
    setProject("segments", (s) => s.id === segmentId, "takes", produce((takes) => {
      const i = takes.findIndex((t) => t.id === takeId);
      if (i >= 0) moved = takes.splice(i, 1)[0];
    }));
    if (!moved) return;
    setProject("segments", (s) => s.id === toSegmentId, "takes", produce((takes) => {
      takes.splice(Math.min(toIndex, takes.length), 0, { ...moved!, segmentId: toSegmentId });
    }));
    log.info("action", `move-take take=${takeId} ${segmentId}→${toSegmentId}@${toIndex}`);
    sync(source?.moveTakeTo?.(segmentId, takeId, toSegmentId, toIndex));
  };

  // Delete a take — remove it from the project (distinct from Discard, which only marks it).
  // The RECORDING take is guarded out (the backend rejects it too). Optimistic, then reconcile.
  const deleteTake: ProjectActions["deleteTake"] = (segmentId, takeId) => {
    if (project.recordingTakeId === takeId) return;
    setProject("segments", (s) => s.id === segmentId, "takes", (takes) => takes.filter((t) => t.id !== takeId));
    log.info("action", `delete-take take=${takeId} seg=${segmentId}`);
    sync(source?.deleteTake?.(segmentId, takeId));
  };

  // Delete an empty segment optimistically when it has zero takes, then reconcile.
  const deleteSegment: ProjectActions["deleteSegment"] = (segmentId) => {
    const seg = project.segments.find((s) => s.id === segmentId);
    if (!seg || seg.takes.length > 0) return;
    setProject("segments", (segs) => segs.filter((s) => s.id !== segmentId));
    log.info("action", `delete-segment seg=${segmentId}`);
    sync(source?.deleteSegment?.(segmentId));
  };

  const renameProject: ProjectActions["renameProject"] = (name) => {
    setProject("name", name);
    // Persist! In-project rename used to be in-memory only, so reopening showed the old
    // name and the project file never changed ("renamed but nothing renamed"). Route through
    // the backend (renames the OPEN project in place — no dir move) so autosave writes it.
    sync(source?.renameProject?.(project.id, name));
  };
  const renameSegment: ProjectActions["renameSegment"] = (segmentId, name) => {
    setProject("segments", (s) => s.id === segmentId, "label", name);
    // Persist! Optimistic-only renames were wiped by the NEXT backend snapshot (move, live
    // capture push) — "moving segments invalidates the name" bug.
    sync(source?.renameSegment?.(segmentId, name));
  };

  // Capture verbs — optimistic (ids computed to MATCH the backend's max+1 so reconcile is
  // seamless) + sync to project_commands. Buffer ranges are placeholders (capture fills them).
  const newSegment: ProjectActions["newSegment"] = () => {
    log.info("action", "new-segment");
    const ids = project.segments.map((s) => s.id);
    const orders = project.segments.map((s) => s.order);
    const ts = new Date().toISOString();
    setProject(
      "segments",
      produce((segs) => {
        segs.push({
          id: (ids.length ? Math.max(...ids) : 0) + 1,
          takes: [],
          notes: [],
          tags: [],
          order: (orders.length ? Math.max(...orders) : 0) + 1,
          createdAt: ts,
          modifiedAt: ts,
        });
      }),
    );
    void sync(source?.createSegment());
  };
  // The backend may refuse a start, so the page shows nothing before its answer. Only the demo, which
  // has no backend, adds the first empty segment itself.
  const startRecording: ProjectActions["startRecording"] = () => {
    log.info("action", "start-recording");
    if (source?.startRecording) {
      void sync(source.startRecording());
      return;
    }
    if (project.status === "recording") return; // idempotent (matches the backend)
    const ids = project.segments.map((s) => s.id);
    const orders = project.segments.map((s) => s.order);
    const ts = new Date().toISOString();
    setProject(
      produce((p) => {
        p.status = "recording";
        p.recordingSegmentId = undefined;
        p.recordingTakeId = undefined;
        p.segments.push({
          id: (ids.length ? Math.max(...ids) : 0) + 1,
          takes: [],
          notes: [],
          tags: [],
          order: (orders.length ? Math.max(...orders) : 0) + 1,
          createdAt: ts,
          modifiedAt: ts,
        });
      }),
    );
  };
  // Shared optimistic handler for Retry and +Take without superseding other takes:
  // demotePrior sets the prior recording take's state (Retry -> "alternative", +Take -> unchanged)
  // and points recordingTakeId at the newly created take with matching max+1 id.
  const startNewTake = (segmentId: number, demotePrior: TakeState | undefined) => {
    // IDEMPOTENT on an empty recording take (mirrors start_new_take_impl): rapid clicks before
    // the fresh take has footage must not stack zero-length takes.
    const rec = project.recordingTakeId;
    if (
      rec != null &&
      project.segments.some((s) => s.id === segmentId && s.takes.some((t) => t.id === rec && t.durationMs === 0))
    )
      return;
    const takeIds = project.segments.flatMap((s) => s.takes).map((t) => t.id);
    const newId = (takeIds.length ? Math.max(...takeIds) : 0) + 1;
    const recId = project.recordingTakeId;
    const ts = new Date().toISOString();
    if (demotePrior && recId != null) {
      setProject(
        "segments",
        (s) => s.takes.some((t) => t.id === recId),
        "takes",
        (t) => t.id === recId,
        "state",
        demotePrior,
      );
    }
    // Take-level anchor: when armed, insert the fresh take after the anchor take
    // (mirroring insert_take_at_anchor) and chain the anchor forward.
    const insertAfter = project.recordingInsertAfter;
    let positioned = false;
    setProject(
      "segments",
      (s) => s.id === segmentId,
      "takes",
      produce((takes) => {
        const fresh = {
          id: newId,
          segmentId,
          state: "active" as TakeState,
          durationMs: 0,
          bufferRange: { firstGopIndex: 0, lastGopIndex: 0, startTimestampMs: 0, endTimestampMs: 0 },
          markers: [],
          notes: [],
          tags: [],
          recordedAt: ts,
          modifiedAt: ts,
        };
        const at = insertAfter != null ? takes.findIndex((t) => t.id === insertAfter) : -1;
        if (at >= 0) {
          takes.splice(at + 1, 0, fresh);
          positioned = true;
        } else {
          takes.push(fresh);
        }
      }),
    );
    setProject("recordingTakeId", newId);
    if (positioned) setProject("recordingInsertAfter", newId);
    else if (insertAfter != null) setProject("recordingInsertAfter", undefined);
  };
  const retry: ProjectActions["retry"] = (segmentId) => {
    log.info("action", `retry segment=${segmentId}`);
    startNewTake(segmentId, "alternative");
    void sync(source?.retry(segmentId));
  };
  const newTake: ProjectActions["newTake"] = (segmentId) => {
    log.info("action", `+take segment=${segmentId}`);
    startNewTake(segmentId, undefined);
    void sync(source?.newTake(segmentId));
  };
  // Segment anchor actions: setAnchor points the pre-arm target; recordHere also starts
  // a fresh take immediately while recording.
  const setAnchor: ProjectActions["setAnchor"] = (segmentId) => {
    log.info("action", `set-anchor segment=${segmentId}`);
    setProject("recordingSegmentId", segmentId);
    void sync(source?.setAnchor?.(segmentId));
  };
  const recordHere: ProjectActions["recordHere"] = (segmentId) => {
    log.info("action", `record-here segment=${segmentId}`);
    setProject("recordingSegmentId", segmentId);
    setProject("recordingInsertAfter", undefined); // segment-level verb releases the take anchor
    startNewTake(segmentId, undefined); // prior recording take stays Good (no supersede)
    void sync(source?.recordHere?.(segmentId));
  };
  // Take-level anchor actions: pre-arm updates both anchors; recordAfterTake also inserts
  // a fresh take right after the target take while recording.
  const setAnchorTake: ProjectActions["setAnchorTake"] = (segmentId, takeId) => {
    log.info("action", `set-anchor-take segment=${segmentId} take=${takeId}`);
    setProject("recordingSegmentId", segmentId);
    setProject("recordingInsertAfter", takeId);
    void sync(source?.setAnchorTake?.(segmentId, takeId));
  };
  // Backend-authoritative undo/redo (no optimistic local edit). While actively recording into a
  // Take, the app bar blocks both; if a race still hits the backend refusal, surface the same
  // gentle status message instead of flipping the project store into a backend error state.
  const isUndoBlockedError = (error: unknown): boolean =>
    String(error).includes("Undo and Redo work while recording is paused");
  const syncHistory = (p: Promise<Project> | undefined, command: string, onBlocked?: () => void) =>
    p
      ?.then((auth) => {
        setProject(reconcile(auth));
        setSourceError(undefined);
        setSourceStatus("live");
        refreshDurations(auth);
      })
      .catch((e) => {
        if (isUndoBlockedError(e)) {
          onBlocked?.();
          return;
        }
        log.warn("project", "Project change not synced", {
          command,
          project: project.id,
          error: sanitizeLogError(e),
        });
        setSourceError(projectSyncError(e, false));
        setSourceStatus("error");
      });
  const undo: ProjectActions["undo"] = (onBlocked) => {
    log.info("action", "undo");
    void syncHistory(source?.undo?.(), "project_undo", onBlocked);
  };
  const refresh: ProjectActions["refresh"] = () => {
    log.info("action", "refresh project");
    void sync(source?.load());
  };
  const redo: ProjectActions["redo"] = (onBlocked) => {
    log.info("action", "redo");
    void syncHistory(source?.redo?.(), "project_redo", onBlocked);
  };
  const recordAfterTake: ProjectActions["recordAfterTake"] = (segmentId, takeId) => {
    log.info("action", `record-after-take segment=${segmentId} take=${takeId}`);
    setProject("recordingSegmentId", segmentId);
    setProject("recordingInsertAfter", takeId);
    startNewTake(segmentId, undefined); // inserts after the anchor + chains (see startNewTake)
    void sync(source?.recordAfterTake?.(segmentId, takeId));
  };
  const addMarker: ProjectActions["addMarker"] = (segmentId, takeId, positionMs, label, behavior) => {
    log.info("action", `${behavior?.kind === "promote-to-chapter" ? "chapter" : "marker"} segment=${segmentId} take=${takeId} pos=${positionMs}ms`);
    const mIds = project.segments.flatMap((s) => s.takes).flatMap((t) => t.markers).map((m) => m.id);
    const ts = new Date().toISOString();
    editTakes(segmentId, (takes) => {
      const t = takes.find((x) => x.id === takeId);
      if (t)
        t.markers.push({
          id: (mIds.length ? Math.max(...mIds) : 100) + 1,
          takeId,
          positionMs,
          type: "flag",
          label,
          behavior,
          createdAt: ts,
          modifiedAt: ts,
        });
    });
    void sync(source?.addMarker(segmentId, takeId, positionMs, label, behavior));
  };

  const markRecording: ProjectActions["markRecording"] = (behavior) => {
    log.info("action", `${behavior?.kind === "promote-to-chapter" ? "chapter" : "marker"} in the running take`);
    void sync(source?.markRecording?.(behavior));
  };

  const moveSegmentTo: ProjectActions["moveSegmentTo"] = (segmentId, toIndex) => {
    log.info("action", `move-segment-to segment=${segmentId} index=${toIndex}`);
    setProject(
      "segments",
      produce((segs) => {
        const i = segs.findIndex((s) => s.id === segmentId);
        if (i < 0) return;
        const to = Math.min(toIndex, segs.length - 1);
        if (to === i) return;
        const [seg] = segs.splice(i, 1);
        segs.splice(to, 0, seg);
        segs.forEach((s, k) => (s.order = k + 1));
      }),
    );
    void sync(source?.moveSegmentTo?.(segmentId, toIndex));
  };

  const moveSegment: ProjectActions["moveSegment"] = (segmentId, delta) => {
    setProject(
      "segments",
      produce((segs) => {
        const i = segs.findIndex((s) => s.id === segmentId);
        if (i < 0) return;
        const j = i + delta;
        if (j < 0 || j >= segs.length) return;
        [segs[i], segs[j]] = [segs[j], segs[i]];
        segs.forEach((s, k) => (s.order = k + 1));
      }),
    );
    sync(source?.moveSegment(segmentId, delta));
  };

  return {
    project,
    sourceStatus,
    sourceError,
    actions: { setTakeState, rewind, togglePromote, moveSegment, setMarkerLabel, setTakeNote, executeMarker, renameProject, renameSegment, moveTakeTo, deleteTake, deleteSegment, newSegment, startRecording, retry, newTake, addMarker, markRecording, setAnchor, recordHere, setAnchorTake, recordAfterTake, undo, redo, refresh, moveSegmentTo },
    segmentRows: () => segmentRows(project),
    takeTiles: (segmentId) => takeTiles(project, segmentId, currentDurations()),
    takeDurationMs: (take) => takeDisplayDurationMs(take, currentDurations(), project.recordingTakeId),
    cullGroups: () => cullGroups(project, currentDurations()),
    exportLanes: () => exportLanes(project, currentDurations()),
    chapterCount: () => chapterCount(project),
    totalOutputMs: () => totalOutputMs(project, currentDurations()),
  };
}

const ProjectContext = createContext<ProjectApi>();

// Live mode seeds an EMPTY project (the real one loads from the backend a tick later, and a
// stream populates it) — so no demo data ever flashes in the real app. Demo/preview mode (no
// source) keeps the rich demoProject so component/render verification still has content.
const emptySeed = (): Project => ({ ...structuredClone(demoProject), segments: [], name: "Untitled" });

export function ProjectProvider(props: ParentProps<{ source?: ProjectSource }>) {
  return (
    <ProjectContext.Provider value={makeProjectStore(props.source ? emptySeed() : demoProject, props.source)}>
      {props.children}
    </ProjectContext.Provider>
  );
}

/**
 * useProject — access the reactive project store. Falls back to a standalone
 * store if no provider is mounted (so a single mode renders in isolation, e.g.
 * the component preview harness, without an app shell).
 */
let _fallback: ProjectApi | undefined;
export function useProject(): ProjectApi {
  const ctx = useContext(ProjectContext);
  if (ctx) return ctx;
  return (_fallback ??= makeProjectStore(demoProject));
}
