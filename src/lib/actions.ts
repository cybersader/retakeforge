import { createSignal, createRoot, createEffect } from "solid-js";

/**
 * Action-bar registry: named entries with a stable `id` (the handler/behavior key) and
 * presentation metadata that users can show, hide, and reorder. The ActionBar renders from
 * this registry while each mode binds each `id` to its runtime handler.
 */
export interface ActionDef {
  id: string; // stable key — also the handler key
  icon: string;
  label: string;
  /** Lucide icon name (Icon.tsx) — preferred over the legacy unicode `icon`. */
  lucide?: string;
  title: string;
  group: number; // divider grouping in the bar
  variant?: "good" | "danger";
}

export const ACTION_DEFS: ActionDef[] = [
  { id: "rewind", icon: "⏪", lucide: "replay", label: "Rewind", title: "Leave out the last seconds and go on recording", group: 1 },
  { id: "segment", icon: "＋", lucide: "plus", label: "Segment", title: "Start a new segment", group: 1 },
  { id: "take", icon: "＋", lucide: "plus", label: "Take", title: "Keep this take as Good and start a fresh take in this segment", group: 1 },
  { id: "retry", icon: "↺", lucide: "refresh", label: "Retry", title: "Keep this take as an Alternative backup and start a fresh take", group: 1 },
  { id: "good", icon: "★", lucide: "star", label: "Good", title: "Mark this take as the keeper", group: 2, variant: "good" },
  { id: "discard", icon: "✕", lucide: "x", label: "Discard", title: "Discard this take", group: 2, variant: "danger" },
  { id: "marker", icon: "⚐", lucide: "flag", label: "Marker", title: "Drop a marker on this take", group: 2 },
  { id: "chapter", icon: "◆", lucide: "bookmark", label: "Chapter", title: "Drop a chapter marker on this take", group: 2 },
  { id: "label", icon: "✎", lucide: "pencil", label: "Label", title: "Label this moment (coming soon)", group: 2 },
  { id: "pause", icon: "⏸", lucide: "pause", label: "Pause", title: "Pause or resume organizing capture into takes", group: 3 },
];

/** Build the Action Bar hover title with the shortcut shown once and no middle dots. */
export function actionButtonTitle(item: {
  title: string;
  keys?: string;
  disabled?: boolean;
  disabledReason?: string;
}): string {
  const keyPart = item.keys ? ` (${item.keys})` : "";
  const disabledPart = item.disabled ? `, ${item.disabledReason ?? "nothing to act on right now"}` : "";
  return `${item.title}${keyPart}${disabledPart}`;
}
const DEFAULT_ORDER = ACTION_DEFS.map((d) => d.id);
const DEFS: Record<string, ActionDef> = Object.fromEntries(ACTION_DEFS.map((d) => [d.id, d]));

// Hidden from the action bar by default (hotkey still works; can be re-enabled in Settings).
// "good" is omitted by default because new takes start as Good, so the button only promotes
// Alternative or Discarded takes back.
const DEFAULT_HIDDEN = ["good", "chapter"];

// Config (persisted): hidden/shown overrides + the user's order. `shown` lets a user re-enable a
// default-hidden action (an absent id falls back to the default). localStorage now; 3-tier scope later.
const KEY = "rf-actionbar";
interface Cfg { hidden: string[]; shown: string[]; order: string[] }
const load = (): Cfg => {
  try { const r = localStorage.getItem(KEY); return r ? { hidden: [], shown: [], order: [], ...JSON.parse(r) } : { hidden: [], shown: [], order: [] }; }
  catch { return { hidden: [], shown: [], order: [] }; }
};
const [cfg, setCfg] = createSignal<Cfg>(load());
createRoot(() => {
  createEffect(() => { try { localStorage.setItem(KEY, JSON.stringify(cfg())); } catch { /* private mode */ } });
});

/** Stored order (known ids) then any new defaults not yet in the stored order. */
function orderedIds(): string[] {
  const stored = cfg().order.filter((id) => DEFS[id]);
  const missing = DEFAULT_ORDER.filter((id) => !stored.includes(id));
  return [...stored, ...missing];
}
/** All actions in display order (incl. hidden) — for the Settings editor. */
export function actionDefsOrdered(): ActionDef[] { return orderedIds().map((id) => DEFS[id]); }
/** Visible actions in order — for the ActionBar. */
export function visibleActionDefs(): ActionDef[] {
  return actionDefsOrdered().filter((d) => isActionVisible(d.id));
}
/** Visible = explicit user override (shown/hidden) if any, else the default (DEFAULT_HIDDEN). */
export function isActionVisible(id: string): boolean {
  const c = cfg();
  if (c.shown.includes(id)) return true;
  if (c.hidden.includes(id)) return false;
  return !DEFAULT_HIDDEN.includes(id);
}
export function setActionVisible(id: string, visible: boolean) {
  setCfg((c) => ({
    ...c,
    shown: visible ? [...new Set([...c.shown, id])] : c.shown.filter((x) => x !== id),
    hidden: visible ? c.hidden.filter((x) => x !== id) : [...new Set([...c.hidden, id])],
  }));
}
export function moveAction(id: string, delta: number) {
  setCfg((c) => {
    const ord = orderedIds();
    const i = ord.indexOf(id), j = i + delta;
    if (i < 0 || j < 0 || j >= ord.length) return c;
    [ord[i], ord[j]] = [ord[j], ord[i]];
    return { ...c, order: ord };
  });
}
/** Drag-to-reorder: place `id` at an explicit index (arrow buttons use moveAction). */
export function moveActionTo(id: string, toIndex: number) {
  setCfg((c) => {
    const ord = orderedIds();
    const i = ord.indexOf(id);
    if (i < 0) return c;
    ord.splice(i, 1);
    ord.splice(Math.max(0, Math.min(toIndex, ord.length)), 0, id);
    return { ...c, order: ord };
  });
}
export function resetActions() { setCfg({ hidden: [], shown: [], order: [] }); }

/**
 * Keep the object of every item that says the same as before. The bar builds a button anew for a new
 * object, and a recording updates it every second. A button that is replaced between pressing and
 * releasing the mouse loses the click. Handlers do not count: they only depend on the id.
 */
export function keepUnchanged<T extends { id: string }>(before: T[], next: T[]): T[] {
  return next.map((item) => {
    const old = before.find((candidate) => candidate.id === item.id);
    const keys = Object.keys(item) as (keyof T)[];
    return old && keys.every((key) => typeof item[key] === "function" || old[key] === item[key]) ? old : item;
  });
}
