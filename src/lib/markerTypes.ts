import { createSignal, createRoot, createEffect } from "solid-js";
import type { MarkerBehavior } from "../types/primitives";

/**
 * Marker-type registry: each marker type pairs a stable id with configurable presentation
 * (label, glyph, color) and one optional core behavior (`none` to mark only, or a single
 * action primitive; behavior chains are intentionally not modelled).
 */
export interface MarkerTypeDef {
  id: string; // stable key
  label: string; // configurable name
  glyph: string;
  color: string; // hex
  behavior: MarkerBehaviorKind; // "none" or a fixed primitive — the ONE action it fires (lens 1)
  custom?: boolean; // user-added
  // NOTE: which stages this marker FEEDS is NOT stored here — it's DERIVED from `behavior`
  // (see BEHAVIOR_FEEDS / feedsFor). You pick the behavior; the stages light up read-only.
}

/**
 * Workflow stages that consume a marker, derived read-only from its bound `behavior`
 * (not an independent user-editable setting). A behavior can feed multiple stages at once
 * (for example, keep-status markers feed Cull/Review and Export). See BEHAVIOR_FEEDS.
 */
export type WorkflowStage = "capture" | "cull-review" | "export" | "find";
export const STAGE_LABEL: Record<WorkflowStage, string> = {
  capture: "Capture",
  "cull-review": "Cull / Review",
  export: "Export",
  find: "Find (navigate)",
};
export const STAGE_SHORT: Record<WorkflowStage, string> = {
  capture: "Cap",
  "cull-review": "Cull",
  export: "Exp",
  find: "Find",
};
export const WORKFLOW_STAGES: WorkflowStage[] = ["capture", "cull-review", "export", "find"];

/** The behaviors a marker type can fire (kinds of the canonical MarkerBehavior; "none" = just marks). */
export type MarkerBehaviorKind =
  | "none"
  | "promote-to-chapter"
  | "new-take"
  | "retry-take"
  | "create-segment"
  | "mark-good"
  | "mark-discard";

export const MARKER_BEHAVIOR_LABEL: Record<MarkerBehaviorKind, string> = {
  none: "— just marks the spot",
  "promote-to-chapter": "Chapter (export)",
  "new-take": "New take (+Take)",
  "retry-take": "Retry from here",
  "create-segment": "New segment",
  "mark-good": "Mark take Good",
  "mark-discard": "Discard take",
};

/**
 * Maps a registry behavior kind to the wire `MarkerBehavior` executed by backend
 * `project_execute_marker`. Keep-status kinds map to `set-take-state`; `none` returns
 * undefined (no run affordance). `retry-take` carries the marker id for future
 * marker-targeted rewind support.
 */
export function behaviorForKind(kind: MarkerBehaviorKind, markerId: number): MarkerBehavior | undefined {
  switch (kind) {
    case "none": return undefined;
    case "promote-to-chapter": return { kind: "promote-to-chapter" };
    case "new-take": return { kind: "new-take" };
    case "retry-take": return { kind: "retry-take", rewindToMarker: markerId };
    case "create-segment": return { kind: "create-segment", insertAt: "after" };
    case "mark-good": return { kind: "set-take-state", state: "active" };
    case "mark-discard": return { kind: "set-take-state", state: "discarded" };
  }
}

/**
 * Maps each marker behavior to the workflow stages it feeds (read-only projection derived
 * from the functional behavior rather than edited separately).
 */
export const BEHAVIOR_FEEDS: Record<MarkerBehaviorKind, WorkflowStage[]> = {
  none: ["find"], // a bare flag's only function is to be navigated to
  "promote-to-chapter": ["export", "find"], // chapter → export TOC + a navigation anchor
  "new-take": ["capture"], // structural capture verb
  "retry-take": ["capture"], // structural capture verb
  "create-segment": ["capture"], // structural capture verb
  "mark-good": ["cull-review", "export"], // keep-status → cull/review filter + ships to output
  "mark-discard": ["cull-review", "export"], // keep-status → cull/review filter + excluded from output
};
/** The stages a marker FEEDS, derived from its behavior primitive (read-only). */
export function feedsFor(behavior: MarkerBehaviorKind): WorkflowStage[] { return BEHAVIOR_FEEDS[behavior] ?? []; }

export const DEFAULT_MARKER_TYPES: MarkerTypeDef[] = [
  // No `feeds` here — stages are DERIVED from `behavior` via BEHAVIOR_FEEDS (read-only).
  { id: "flag", label: "Note", glyph: "⚐", color: "#868e96", behavior: "none" },
  { id: "star", label: "Highlight", glyph: "★", color: "#f59f00", behavior: "none" },
  { id: "chapter", label: "Chapter", glyph: "◆", color: "#1971c2", behavior: "promote-to-chapter" },
  { id: "retry-from", label: "Retry from here", glyph: "↺", color: "#e03131", behavior: "retry-take" },
  { id: "cut-point", label: "Cut here", glyph: "✂", color: "#f59f00", behavior: "none" },
];

const KEY = "rf-marker-types";
const load = (): MarkerTypeDef[] => {
  try {
    const r = localStorage.getItem(KEY);
    if (!r) return structuredClone(DEFAULT_MARKER_TYPES);
    // Drop any stored `feeds` from older builds — stages are now DERIVED from behavior, not stored.
    return (JSON.parse(r) as Array<MarkerTypeDef & { feeds?: unknown }>).map(({ feeds: _drop, ...t }) => t);
  } catch { return structuredClone(DEFAULT_MARKER_TYPES); }
};
const [types, setTypes] = createSignal<MarkerTypeDef[]>(load());
createRoot(() => {
  createEffect(() => { try { localStorage.setItem(KEY, JSON.stringify(types())); } catch { /* private mode */ } });
});

export function markerTypes(): MarkerTypeDef[] { return types(); }
export function updateMarkerType(id: string, patch: Partial<MarkerTypeDef>) {
  setTypes((ts) => ts.map((t) => (t.id === id ? { ...t, ...patch } : t)));
}
export function addMarkerType() {
  const id = "custom-" + Math.random().toString(36).slice(2, 8);
  setTypes((ts) => [...ts, { id, label: "New flag", glyph: "⚑", color: "#7048e8", behavior: "none", custom: true }]);
  return id;
}
export function removeMarkerType(id: string) { setTypes((ts) => ts.filter((t) => t.id !== id)); }
export function resetMarkerTypes() { setTypes(structuredClone(DEFAULT_MARKER_TYPES)); }
