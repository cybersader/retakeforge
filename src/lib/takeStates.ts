import { createSignal, createRoot, createEffect } from "solid-js";
import type { TakeState } from "../types/primitives";

/**
 * Take-state registry: maps each stable backend `TakeState` key to a user-configurable
 * UI label and a fixed output projection (whether takes in that state ship in assembly).
 *
 * - `key`: stable identifier matching Rust `TakeState` (never changes).
 * - `label`: default UI name, user-customizable via `setStateLabel` (persisted).
 * - `short`: badge abbreviation.
 * - `projection`: fixed rule for how the state projects into exported output.
 * Presentation tokens (`dot`, `badge`, `text`, `glyph`) match the semantic design tokens.
 */
export type Projection = "ships" | "backup" | "excluded" | "scrapped";

export interface TakeStateDef {
  key: TakeState;
  label: string; // default UI name (configurable)
  short: string; // badge text
  glyph: string; // color-independent shape
  dot: string;
  badge: string;
  text: string;
  projection: Projection;
}

/** Ordered registry — defaults. Order is the canonical display order. */
export const TAKE_STATE_DEFS: TakeStateDef[] = [
  { key: "active", label: "Good", short: "GOOD", glyph: "✓", dot: "bg-take-active", badge: "bg-take-active text-black", text: "text-take-active", projection: "ships" },
  { key: "alternative", label: "Alternative", short: "ALT", glyph: "○", dot: "bg-take-alternative", badge: "bg-take-alternative text-black", text: "text-take-alternative", projection: "backup" },
  { key: "discarded", label: "Discarded", short: "DISC", glyph: "✕", dot: "bg-take-discarded", badge: "bg-take-discarded text-white", text: "text-take-discarded", projection: "excluded" },
  { key: "superseded", label: "Superseded", short: "SUP", glyph: "↩", dot: "bg-take-superseded", badge: "bg-take-superseded text-black", text: "text-take-superseded", projection: "excluded" },
  { key: "abandoned", label: "Abandoned", short: "ABD", glyph: "∅", dot: "bg-take-abandoned", badge: "bg-take-abandoned text-white", text: "text-take-abandoned", projection: "scrapped" },
];

const DEFAULTS: Record<string, TakeStateDef> = Object.fromEntries(TAKE_STATE_DEFS.map((d) => [d.key, d]));

export const PROJECTION_LABEL: Record<Projection, string> = {
  ships: "Ships in the output",
  backup: "Kept as a backup",
  excluded: "Excluded from the output",
  scrapped: "Scrapped (empty/abandoned)",
};

// Configurable label overrides (persisted). localStorage now; 3-tier settings scope later.
const STORE_KEY = "rf-take-state-labels";
const load = (): Record<string, string> => {
  try { const raw = localStorage.getItem(STORE_KEY); return raw ? JSON.parse(raw) : {}; } catch { return {}; }
};
const [labels, setLabels] = createSignal<Record<string, string>>(load());
createRoot(() => {
  createEffect(() => {
    try { localStorage.setItem(STORE_KEY, JSON.stringify(labels())); } catch { /* private mode */ }
  });
});

/** The configurable display name for a state (reactive). */
export function stateLabel(key: TakeState): string {
  return labels()[key] ?? DEFAULTS[key]?.label ?? key;
}
export function setStateLabel(key: TakeState, label: string) {
  const trimmed = label.trim();
  setLabels((s) => {
    const next = { ...s };
    if (!trimmed || trimmed === DEFAULTS[key]?.label) delete next[key];
    else next[key] = trimmed;
    return next;
  });
}
export function resetStateLabels() { setLabels({}); }

/** The fixed presentation/projection for a state (non-reactive). */
export function stateMeta(key: TakeState): TakeStateDef { return DEFAULTS[key] ?? DEFAULTS.active; }
export function projectionOf(key: TakeState): Projection { return DEFAULTS[key]?.projection ?? "excluded"; }
/** Does this state ship in the assembled output? (the projection the EDL cares about) */
export function shipsToOutput(key: TakeState): boolean { return projectionOf(key) === "ships"; }

export { labels as takeStateLabels };
