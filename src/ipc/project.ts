/**
 * project IPC — typed wrappers over the Rust `project_*` Tauri commands
 * (src-tauri/src/project_commands.rs). Each mutation returns the authoritative
 * `Project` so the store reconciles to backend truth. Wire format is camelCase on
 * both sides (serde `rename_all` ↔ the TS primitives), so no field mapping.
 */
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { MarkerBehavior, Project, TakeState } from "../types/primitives";
import type { ProjectSource, TakeDurationWire } from "../state/projectStore";

export const projectIpc = {
  load: () => invoke<Project>("project_get"),
  takeDurations: (takeIds?: number[]) =>
    invoke<{ projectId: number; durations: Record<string, TakeDurationWire> }>(
      "project_take_durations",
      takeIds ? { takeIds } : {},
    ),
  setTakeState: (segmentId: number, takeId: number, state: TakeState) =>
    invoke<Project>("project_set_take_state", { segmentId, takeId, state }),
  rewind: (ageMs = 0) => invoke<Project>("project_rewind", { ageMs: Math.round(ageMs) }),
  togglePromote: (segmentId: number, takeId: number, markerId: number) =>
    invoke<Project>("project_toggle_promote", { segmentId, takeId, markerId }),
  setMarkerLabel: (segmentId: number, takeId: number, markerId: number, label: string) =>
    invoke<Project>("project_set_marker_label", { segmentId, takeId, markerId, label }),
  setTakeNote: (segmentId: number, takeId: number, text: string) =>
    invoke<Project>("project_set_take_note", { segmentId, takeId, text }),
  moveSegment: (segmentId: number, delta: number) =>
    invoke<Project>("project_move_segment", { segmentId, delta }),
  moveSegmentTo: (segmentId: number, toIndex: number) =>
    invoke<Project>("project_move_segment_to", { segmentId, toIndex }),
  moveTakeTo: (segmentId: number, takeId: number, toSegmentId: number, toIndex: number) =>
    invoke<Project>("project_move_take_to", { segmentId, takeId, toSegmentId, toIndex }),
  deleteTake: (segmentId: number, takeId: number) =>
    invoke<Project>("project_delete_take", { segmentId, takeId }),
  deleteSegment: (segmentId: number) =>
    invoke<Project>("project_delete_segment", { segmentId }),
  renameSegment: (segmentId: number, label: string) =>
    invoke<Project>("project_rename_segment", { segmentId, label }),
  // project_rename_file returns (), so persist then re-read the authoritative project so the
  // store reconciles modified_at too. is_current path updates the open project in place.
  renameProject: async (id: number, name: string): Promise<Project> => {
    await invoke("project_rename_file", { id, name });
    return invoke<Project>("project_get");
  },
  setAnchor: (segmentId: number) =>
    invoke<Project>("project_set_anchor", { segmentId }),
  recordHere: (segmentId: number) =>
    invoke<Project>("project_record_into_segment", { segmentId }),
  setAnchorTake: (segmentId: number, takeId: number) =>
    invoke<Project>("project_set_anchor_take", { segmentId, takeId }),
  recordAfterTake: (segmentId: number, takeId: number) =>
    invoke<Project>("project_record_after_take", { segmentId, takeId }),
  undo: () => invoke<Project>("project_undo"),
  redo: () => invoke<Project>("project_redo"),
  createSegment: () => invoke<Project>("project_create_segment"),
  startRecording: () => invoke<Project>("project_start_recording"),
  retry: (segmentId: number) => invoke<Project>("project_retry", { segmentId }),
  newTake: (segmentId: number) => invoke<Project>("project_new_take", { segmentId }),
  addMarker: (segmentId: number, takeId: number, positionMs: number, label: string, behavior?: MarkerBehavior) =>
    invoke<Project>("project_add_marker", { segmentId, takeId, positionMs, label, behavior }),
  markRecording: (behavior?: MarkerBehavior) => invoke<Project>("project_mark_recording", { behavior }),
  // Execute a marker's bound behavior on the backend Project model; press-stamping,
  // undo snapshots, and autosave run through mutated_stamped.
  executeMarker: (segmentId: number, takeId: number, markerId: number, behavior: MarkerBehavior) =>
    invoke<Project>("project_execute_marker", { segmentId, takeId, markerId, behavior }),
} satisfies ProjectSource;

/** Seed the demo project into AppState (kept for a manual demo smoke test). */
export const seedDemo = () => invoke<Project>("project_seed_demo");

/**
 * Live source: loads the REAL (initially empty) project from the backend, then a live
 * OBS stream populates it — the RTMP/GOP handler writes segments/takes into AppState.project
 * and emits "project-updated", which `subscribe` reconciles into the store in real time
 * (the live-data unification). Previously `load` seeded demo data, which is why a live
 * stream showed demo timestamps and never reflected capture.
 */
export const projectIpcLive: ProjectSource = {
  ...projectIpc,
  load: () => invoke<Project>("project_get"),
  subscribe: (onUpdate) => {
    const un = listen<Project>("project-updated", (e) => onUpdate(e.payload));
    return () => { void un.then((f) => f()); };
  },
};
