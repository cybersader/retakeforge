/**
 * Session Store — Reactive segment/take state management
 *
 * Wraps all Tauri IPC calls for segment/take operations.
 * Uses SolidJS createStore for fine-grained reactivity on nested data.
 */

import { createSignal } from "solid-js";
import { createStore } from "solid-js/store";
import { invoke } from "@tauri-apps/api/core";
import { log } from "../logger";
import type {
  SessionMetadata,
  Segment,
  Take,
  TakeState,
  ExportSegmentInfo,
  SessionSummary,
} from "../types";

const EMPTY_SESSION: SessionMetadata = { segments: [] };

// Reactive store for session data
const [session, setSession] = createStore<SessionMetadata>(EMPTY_SESSION);
const [sessionError, setSessionError] = createSignal<string | null>(null);

/** Fetch the full session from the backend */
async function fetchSession(): Promise<void> {
  try {
    const data = await invoke<SessionMetadata>("get_session");
    setSession(data);
    setSessionError(null);
  } catch (e) {
    setSessionError(`Failed to fetch session: ${e}`);
    log.error("session", `fetch failed: ${e}`);
  }
}

/** Create a new segment with optional label */
async function createSegment(label?: string): Promise<Segment | null> {
  try {
    log.action("create_segment", { label });
    const segment = await invoke<Segment>("create_segment", { label: label || null });
    await fetchSession(); // Refresh full state
    return segment;
  } catch (e) {
    setSessionError(`Failed to create segment: ${e}`);
    log.error("session", `create_segment failed: ${e}`);
    return null;
  }
}

/** Retry: supersede active take and create new one */
async function retryTake(segmentId: number): Promise<Take | null> {
  try {
    log.action("retry_take", { segmentId });
    const take = await invoke<Take>("retry_take", { segmentId });
    await fetchSession();
    return take;
  } catch (e) {
    setSessionError(`Failed to retry take: ${e}`);
    log.error("session", `retry_take failed: ${e}`);
    return null;
  }
}

/** Change a take's state */
async function setTakeState(takeId: number, state: TakeState): Promise<Take | null> {
  try {
    log.action("set_take_state", { takeId, state });
    const take = await invoke<Take>("set_take_state", { takeId, takeState: state });
    await fetchSession();
    return take;
  } catch (e) {
    setSessionError(`Failed to set take state: ${e}`);
    log.error("session", `set_take_state failed: ${e}`);
    return null;
  }
}

/** Reorder segments */
async function reorderSegments(segmentIds: number[]): Promise<void> {
  try {
    log.action("reorder_segments", { segmentIds });
    await invoke<SessionMetadata>("reorder_segments", { segmentIds });
    await fetchSession();
  } catch (e) {
    setSessionError(`Failed to reorder: ${e}`);
    log.error("session", `reorder_segments failed: ${e}`);
  }
}

/** Move a take to another segment */
async function moveTake(takeId: number, targetSegmentId: number): Promise<void> {
  try {
    log.action("move_take", { takeId, targetSegmentId });
    await invoke<SessionMetadata>("move_take", { takeId, targetSegmentId });
    await fetchSession();
  } catch (e) {
    setSessionError(`Failed to move take: ${e}`);
    log.error("session", `move_take failed: ${e}`);
  }
}

/** Rename a segment */
async function renameSegment(segmentId: number, label: string | null): Promise<void> {
  try {
    log.action("rename_segment", { segmentId, label });
    await invoke<Segment>("rename_segment", { segmentId, label });
    await fetchSession();
  } catch (e) {
    setSessionError(`Failed to rename: ${e}`);
    log.error("session", `rename_segment failed: ${e}`);
  }
}

/** Get export preview */
async function getExportPreview(): Promise<ExportSegmentInfo[]> {
  try {
    return await invoke<ExportSegmentInfo[]>("get_export_preview");
  } catch (e) {
    log.error("session", `export_preview failed: ${e}`);
    return [];
  }
}

/** Save session to disk */
async function saveSession(): Promise<string | null> {
  try {
    log.action("save_session");
    const path = await invoke<string>("save_session");
    log.info("session", `saved to ${path}`);
    return path;
  } catch (e) {
    log.error("session", `save failed: ${e}`);
    return null;
  }
}

/** List saved sessions */
async function listSessions(): Promise<SessionSummary[]> {
  try {
    return await invoke<SessionSummary[]>("list_sessions");
  } catch (e) {
    log.error("session", `list failed: ${e}`);
    return [];
  }
}

/** Load a saved session */
async function loadSession(sessionName: string): Promise<void> {
  try {
    log.action("load_session", { sessionName });
    const metadata = await invoke<SessionMetadata>("load_session", { sessionName });
    setSession(metadata);
  } catch (e) {
    setSessionError(`Failed to load session: ${e}`);
    log.error("session", `load failed: ${e}`);
  }
}

/** Get display label for a segment */
function segmentLabel(segment: Segment): string {
  return segment.label || `Segment ${segment.order + 1}`;
}

/** Get the active take for a segment */
function activeTake(segment: Segment): Take | undefined {
  return segment.takes.find((t) => t.state === "Active");
}

/** Export the session store and actions */
export function useSession() {
  return {
    session,
    sessionError,
    fetchSession,
    createSegment,
    retryTake,
    setTakeState,
    reorderSegments,
    moveTake,
    renameSegment,
    getExportPreview,
    saveSession,
    listSessions,
    loadSession,
    segmentLabel,
    activeTake,
  };
}
