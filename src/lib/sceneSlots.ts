import { createSignal } from "solid-js";

/**
 * Scene-slot resolution mode: configures how fixed scene hotkey slots (`obs.scene.slot.N`)
 * map to OBS scenes while keeping global shortcut command ids stable.
 *
 *  - `name` (default): resolves to the remembered scene name for that slot, surviving OBS
 *    scene reorders and reporting an explicit error if the scene is removed.
 *  - `position`: resolves to whichever scene sits at position N in OBS's current scene list.
 *
 * Persisted to localStorage as desktop-session UI configuration (like `lib/globalKeymap`).
 */

const KEY = "rf-scene-slots";
export const SCENE_SLOT_COUNT = 8;

export type SceneSlotMode = "position" | "name";

export interface SceneSlotConfig {
  mode: SceneSlotMode;
  /** Remembered scene names, index = slot - 1; null = unassigned. */
  names: Array<string | null>;
}

const DEFAULTS: SceneSlotConfig = { mode: "name", names: Array(SCENE_SLOT_COUNT).fill(null) };

function load(): SceneSlotConfig {
  try {
    const raw = typeof localStorage !== "undefined" && localStorage.getItem(KEY);
    if (raw) {
      const parsed = JSON.parse(raw) as Partial<SceneSlotConfig>;
      const names = Array.from({ length: SCENE_SLOT_COUNT }, (_, i) =>
        typeof parsed.names?.[i] === "string" ? (parsed.names as string[])[i] : null,
      );
      // Default to name-based resolution so slots keep their target scene across OBS reorders.
      return { mode: parsed.mode === "position" ? "position" : "name", names };
    }
  } catch {
    /* ignore corrupt storage */
  }
  return { ...DEFAULTS, names: [...DEFAULTS.names] };
}

const [config, setConfig] = createSignal<SceneSlotConfig>(load());

function persist(next: SceneSlotConfig) {
  setConfig(next);
  try {
    localStorage.setItem(KEY, JSON.stringify(next));
  } catch {
    /* storage optional in restricted webviews and tests */
  }
}

/** Reactive slot configuration (mode + remembered names). */
export const sceneSlotConfig = config;

export function setSceneSlotMode(mode: SceneSlotMode) {
  persist({ ...config(), mode });
}

export function assignSceneSlot(slot: number, name: string | null) {
  const names = [...config().names];
  names[slot - 1] = name;
  persist({ ...config(), names });
}

/** What a slot would fire at right now, given the live OBS scene list. Pure and unit-testable.
 *  Discriminated on `ok` so JSX callbacks keep the narrowing (inferred unions do not narrow
 *  on `"scene" in r` inside Solid's closures). */
export type SceneSlotResolution =
  | { ok: true; scene: string }
  | { ok: false; error: string };

export function resolveSceneSlot(
  cfg: SceneSlotConfig,
  slot: number,
  scenes: readonly string[],
): SceneSlotResolution {
  if (slot < 1 || slot > SCENE_SLOT_COUNT) return { ok: false, error: `Unknown scene slot ${slot}` };
  if (cfg.mode === "name") {
    const remembered = cfg.names[slot - 1];
    if (!remembered) return { ok: false, error: "Slot has no scene assigned" };
    if (!scenes.includes(remembered)) {
      return {
        ok: false,
        error: `Remembered scene "${remembered}" is not in OBS's current scene list`,
      };
    }
    return { ok: true, scene: remembered };
  }
  const at = scenes[slot - 1];
  if (!at) {
    return {
      ok: false,
      error:
        scenes.length === 0
          ? "OBS scene list is not loaded yet"
          : `OBS has only ${scenes.length} scene${scenes.length === 1 ? "" : "s"}`,
    };
  }
  return { ok: true, scene: at };
}
