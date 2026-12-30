import { markerTypes, feedsFor, type MarkerBehaviorKind, type MarkerTypeDef, type WorkflowStage } from "./markerTypes";
import { isActionVisible } from "./actions";
import { effectiveKeys } from "./keymap";
import type { TakeState } from "../types/primitives";

/**
 * ACTION CATALOG joins the four settings surfaces (markers, action-bar buttons, take states,
 * and hotkeys) into one lookup table. Each surface keeps its own namespace (`actionBarId`,
 * `markerBehavior`, `commandId`, `setsState`), and each row here connects those ids around
 * a single primitive command without renaming existing keys or duplicating stored state.
 */
export interface CatalogEntry {
  key: string; // canonical, stable primitive key (the spine identity)
  label: string;
  icon: string;
  group: CatalogGroup;
  commandId: string; // hotkey surface — id in the command registry + keymap
  defaultKeys: string[]; // default hotkey combo(s); user overrides via keymap
  actionBarId?: string; // click surface — ACTION_DEFS id (undefined = not a bar button)
  markerBehavior?: MarkerBehaviorKind; // marker surface — the behavior a marker fires to invoke this
  planned?: boolean; // cannot do anything yet, so Help does not offer its key
  setsState?: TakeState; // take-state surface — the keep-status value this writes (good/discard)
}

export type CatalogGroup = "Structure" | "Keep-status" | "Annotate" | "Capture control";
export const CATALOG_GROUPS: CatalogGroup[] = ["Structure", "Keep-status", "Annotate", "Capture control"];

/**
 * The catalog. One entry per primitive command. `commandId`/`defaultKeys` are the single source of
 * truth for the action hotkeys (CaptureEdit registers commands from these, so a key here is real).
 */
export const ACTION_CATALOG: CatalogEntry[] = [
  { key: "new-segment", label: "New segment", icon: "＋", group: "Structure", commandId: "capture.segment", defaultKeys: ["n"], actionBarId: "segment", markerBehavior: "create-segment" },
  { key: "new-take", label: "New take", icon: "＋", group: "Structure", commandId: "capture.take", defaultKeys: ["t"], actionBarId: "take", markerBehavior: "new-take" },
  { key: "retry", label: "Retry", icon: "↺", group: "Structure", commandId: "capture.retry", defaultKeys: ["r", "mod+shift+t"], actionBarId: "retry", markerBehavior: "retry-take" },
  { key: "rewind", label: "Rewind (leave out the last seconds)", icon: "⏪", group: "Structure", commandId: "capture.rewind", defaultKeys: ["shift+r", "mod+shift+r"], actionBarId: "rewind" },
  { key: "good", label: "Mark Good", icon: "★", group: "Keep-status", commandId: "capture.good", defaultKeys: ["g"], actionBarId: "good", markerBehavior: "mark-good", setsState: "active" },
  { key: "discard", label: "Discard", icon: "✕", group: "Keep-status", commandId: "capture.discard", defaultKeys: ["x"], actionBarId: "discard", markerBehavior: "mark-discard", setsState: "discarded" },
  { key: "marker", label: "Drop marker", icon: "⚐", group: "Annotate", commandId: "capture.marker", defaultKeys: ["m", "mod+shift+m"], actionBarId: "marker" },
  { key: "chapter", label: "Chapter", icon: "◆", group: "Annotate", commandId: "capture.chapter", defaultKeys: ["c"], actionBarId: "chapter", markerBehavior: "promote-to-chapter" },
  { key: "label", label: "Label moment", icon: "✎", group: "Annotate", commandId: "capture.label", defaultKeys: ["l"], actionBarId: "label", planned: true },
  { key: "start", label: "Start capture", icon: "●", group: "Capture control", commandId: "capture.start", defaultKeys: [] },
  { key: "pause", label: "Pause / resume capture", icon: "⏸", group: "Capture control", commandId: "capture.pause", defaultKeys: ["space", "mod+shift+p"], actionBarId: "pause" },
  { key: "pause-on", label: "Pause capture", icon: "⏸", group: "Capture control", commandId: "capture.pause.on", defaultKeys: [] },
  { key: "pause-off", label: "Resume capture", icon: "▶", group: "Capture control", commandId: "capture.pause.off", defaultKeys: [] },
];

/** Catalog entries grouped by their CatalogGroup, in canonical order. */
export function catalogByGroup(): Array<{ group: CatalogGroup; entries: CatalogEntry[] }> {
  return CATALOG_GROUPS.map((group) => ({ group, entries: ACTION_CATALOG.filter((e) => e.group === group) })).filter(
    (g) => g.entries.length > 0,
  );
}

/** Marker TYPES whose behavior fires this entry (reactive — reads the marker registry). */
export function markersForEntry(e: CatalogEntry): MarkerTypeDef[] {
  if (!e.markerBehavior) return [];
  return markerTypes().filter((m) => m.behavior === e.markerBehavior);
}

/** The effective (override ?? default) hotkey combos for this entry (reactive via keymap). */
export function keysForEntry(e: CatalogEntry): string[] {
  return effectiveKeys(e.commandId, e.defaultKeys);
}

/** Whether this entry's action-bar button is currently shown (reactive). */
export function barVisibleForEntry(e: CatalogEntry): boolean {
  return !!e.actionBarId && isActionVisible(e.actionBarId);
}

/** Workflow stages this entry feeds, derived read-only from its marker behavior. */
export function feedsForEntry(e: CatalogEntry): WorkflowStage[] {
  return e.markerBehavior ? feedsFor(e.markerBehavior) : [];
}

/** Every capture command in the command spine, independent of ActionBar visibility. */
export function captureCommandEntries(): CatalogEntry[] {
  return ACTION_CATALOG;
}
