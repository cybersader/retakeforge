import { createSignal } from "solid-js";
import { normalize } from "./useHotkey";

/**
 * Keymap override layer. Commands ship with default keys that users can override per
 * command (`override ?? default`), persisted to localStorage. The command dispatcher,
 * help overlay, and settings editor all read `effectiveKeys` so rebinds apply everywhere.
 *
 * An override of `[]` means unbound; reset removes the override entirely.
 */
const KEY = "rf-keymap";

function load(): Record<string, string[]> {
  try {
    const raw = typeof localStorage !== "undefined" && localStorage.getItem(KEY);
    return raw ? JSON.parse(raw) : {};
  } catch {
    return {};
  }
}

const [overrides, setOverrides] = createSignal<Record<string, string[]>>(load());

function persist(next: Record<string, string[]>) {
  setOverrides(next);
  try {
    localStorage.setItem(KEY, JSON.stringify(next));
  } catch {
    /* ignore */
  }
}

/** Effective keys for a command id, given its default keys. */
export function effectiveKeys(id: string, defaults: string[] = []): string[] {
  const o = overrides()[id];
  return o ?? defaults;
}

export function hasOverride(id: string): boolean {
  return id in overrides();
}

/** Set the override for a command (`[]` = unbound). */
export function setBinding(id: string, keys: string[]) {
  persist({ ...overrides(), [id]: keys });
}

/** Remove the override → command falls back to its default keys. */
export function resetBinding(id: string) {
  const next = { ...overrides() };
  delete next[id];
  persist(next);
}

export function resetAll() {
  persist({});
}

/** Reactive accessor (subscribe to override changes). */
export { overrides };

/**
 * Which OTHER command ids currently bind `combo` (normalized), given the active set.
 * Used to flag conflicts in the rebinding editor.
 */
export function conflictsFor(
  combo: string,
  selfId: string,
  active: Array<{ id: string; keys?: string[] }>,
): string[] {
  const target = normalize(combo);
  return active
    .filter((c) => c.id !== selfId && effectiveKeys(c.id, c.keys).some((k) => normalize(k) === target))
    .map((c) => c.id);
}
