import { createSignal } from "solid-js";

/**
 * Global (OS-level) keymap: maps commands promoted to system-wide hotkeys to their key
 * combos. Unlike `lib/keymap` (in-app bindings active only while RetakeForge is focused),
 * global bindings fire while another app such as OBS is focused. Any eligible capture,
 * automation, or marker command can be promoted and persisted to localStorage.
 *
 * Combo syntax matches `useHotkey` ("mod+shift+r", "f13", "alt+f10"); `toAccelerator`
 * converts to the Tauri accelerator parsed by Rust `set_global_shortcuts`. F13-F24 are
 * supported for macro pads and Stream Decks to avoid keyboard conflicts.
 */
/** Are we running inside the Tauri webview (vs the vite/demo browser)? */
export const hasTauri = () =>
  typeof window !== "undefined" && "__TAURI_INTERNALS__" in (window as object);

const KEY = "rf-global-keymap";

/** Sensible starting set — all user-changeable / removable. */
const DEFAULTS: Record<string, string> = {
  "capture.rewind": "mod+shift+r",
  "capture.marker": "mod+shift+m",
  "capture.retry": "mod+shift+t",
  "capture.pause": "mod+shift+p",
  // Default global hotkey to toggle monitor following on/off mid-recording without switching windows.
  "automation.monitor-follow.toggle": "meta+shift+f",
};

/**
 * Modifier tokens for combo validation (validation runs at module load, before the full
 * MODIFIER_ROLE map below initializes — keep this list in sync with it).
 */
const MODIFIER_TOKENS = new Set(["mod", "ctrl", "control", "meta", "super", "cmd", "command", "alt", "option", "shift"]);

/**
 * A combo is registrable only with exactly one non-modifier key. A modifier-only value
 * ("super", "meta+ctrl") cannot fire as intended and causes desktop portals to assign an
 * arbitrary key to the slot. Sanitize on load so invalid combos never re-register.
 */
export function isRegistrableCombo(combo: unknown): combo is string {
  if (typeof combo !== "string" || !combo.trim()) return false;
  const tokens = combo.split("+").map((t) => t.trim().toLowerCase()).filter(Boolean);
  if (tokens.length === 0) return false;
  const keys = tokens.filter((t) => !MODIFIER_TOKENS.has(t));
  return keys.length === 1;
}

/**
 * Canonical token order for a stored global combo: modifiers first (ctrl, meta, alt,
 * shift) and the key last. Key capture unions can produce unordered tokens like
 * "shift+f+meta", which the backend would reject as modifier-only since it checks the
 * final token for the non-modifier key.
 */
const CANONICAL_MODIFIER_ORDER = ["ctrl", "meta", "alt", "shift"];
export function normalizeCombo(combo: string): string {
  const tokens = combo.split("+").map((t) => t.trim().toLowerCase()).filter(Boolean);
  const modifiers = CANONICAL_MODIFIER_ORDER.filter((m) => tokens.includes(m));
  const key = tokens.filter((t) => !CANONICAL_MODIFIER_ORDER.includes(t));
  return [...modifiers, ...key].join("+");
}

/** Known defaults that were later changed: an unedited stored copy migrates once. */
const DEFAULT_MIGRATIONS: Record<string, { from: string; to: string }> = {
  // Persist migrated defaults rather than overriding only in memory, since desktop portals
  // retain previously registered keys until the stored combo updates.
  "automation.monitor-follow.toggle": { from: "mod+shift+o", to: "meta+shift+f" },
};

/** Validate one loaded entry: registrable, or dropped. */
function sanitizeEntry(combo: unknown): combo is string {
  return isRegistrableCombo(combo);
}

function load(): Record<string, string> {
  try {
    const raw = typeof localStorage !== "undefined" && localStorage.getItem(KEY);
    if (raw) {
      const parsed = JSON.parse(raw) as Record<string, unknown>;
      const cleaned: Record<string, string> = {};
      let dirty = false;
      for (const [id, combo] of Object.entries(parsed)) {
        const migration = DEFAULT_MIGRATIONS[id];
        if (migration && combo === migration.from) {
          cleaned[id] = migration.to;
          dirty = true;
          continue;
        }
        if (sanitizeEntry(combo)) {
          // Canonicalize on load too: a pre-fix capture could have stored "shift+f+meta".
          const canonical = normalizeCombo(combo);
          if (canonical !== combo) dirty = true;
          cleaned[id] = canonical;
        } else dirty = true; // garbage (modifier-only, wrong type) — drop and rewrite
      }
      if (dirty) {
        setGlobals(cleaned);
        try {
          localStorage.setItem(KEY, JSON.stringify(cleaned));
        } catch {
          /* ignore */
        }
      }
      return cleaned;
    }
  } catch {
    /* ignore */
  }
  return { ...DEFAULTS };
}

const [globals, setGlobals] = createSignal<Record<string, string>>(load());

function persist(next: Record<string, string>) {
  setGlobals(next);
  try {
    localStorage.setItem(KEY, JSON.stringify(next));
  } catch {
    /* ignore */
  }
}

/** Reactive map of command id → global combo. */
export { globals as globalBindings };
export function isGlobal(id: string): boolean {
  return id in globals();
}
export function globalComboFor(id: string): string | undefined {
  return globals()[id];
}
/** Promote a command to global (or change its combo). */
export function setGlobal(id: string, combo: string) {
  persist({ ...globals(), [id]: normalizeCombo(combo) });
}
/** Demote a command back to in-app-only. */
export function clearGlobal(id: string) {
  const next = { ...globals() };
  delete next[id];
  persist(next);
}

/**
 * Per-binding registration results from the last `set_global_shortcuts` apply, keyed
 * by command id. `ok:false` means the OS refused the combo (already owned by another
 * app) — the UI shows a conflict + rebind affordance (graceful-fail).
 *
 * `backend` says WHO owns the bind. `native` = the OS grab we asked for (Windows,
 * macOS, X11) — the accelerator we sent is the accelerator that fires. `portal` = the
 * XDG GlobalShortcuts portal (Wayland): the desktop owns the key, our accelerator is
 * only the seed for its approval dialog, and the real key comes back as
 * `triggerDescription` (human text, e.g. "Ctrl+Shift+R"; empty/denied → `ok:false`).
 * `configurable` = the portal can open the desktop's own shortcut settings for us
 * (portal version >= 2), so a portal row's key is rebound THERE, not in-app.
 */
export interface GlobalBindResult {
  id: string;
  accelerator: string;
  ok: boolean;
  error?: string | null;
  backend: "native" | "portal";
  triggerDescription?: string | null;
  configurable?: boolean;
}
const [bindResults, setBindResults] = createSignal<Record<string, GlobalBindResult>>({});
export { bindResults, setBindResults };

/**
 * Which backend owns the current global set. One apply uses one backend, but this
 * reads "any portal result" so a mixed/partial set still surfaces the Wayland copy
 * rather than silently claiming native ownership. Defaults to `native` when nothing
 * has been applied yet (no portal-specific UI before we know).
 */
export const globalBackend = (): "native" | "portal" =>
  Object.values(bindResults()).some((r) => r?.backend === "portal") ? "portal" : "native";

const NUMPAD_ACCELERATOR: Record<string, string> = {
  numpad0: "Numpad0",
  numpad1: "Numpad1",
  numpad2: "Numpad2",
  numpad3: "Numpad3",
  numpad4: "Numpad4",
  numpad5: "Numpad5",
  numpad6: "Numpad6",
  numpad7: "Numpad7",
  numpad8: "Numpad8",
  numpad9: "Numpad9",
  numpadadd: "NumpadAdd",
  numpaddecimal: "NumpadDecimal",
  numpaddivide: "NumpadDivide",
  numpadenter: "NumpadEnter",
  numpadequal: "NumpadEqual",
  numpadmultiply: "NumpadMultiply",
  numpadsubtract: "NumpadSubtract",
};

/**
 * The one modifier vocabulary shared by accelerator conversion and by the dispatcher's
 * exactly-once suppression check, so an alias can never be understood by one and not the
 * other. `mod` stays a distinct role: it is CommandOrControl, which resolves to a
 * DIFFERENT physical key per platform, and only the OS knows which.
 */
type ModifierRole = "mod" | "ctrl" | "meta" | "alt" | "shift";
const MODIFIER_ROLE: Record<string, ModifierRole> = {
  mod: "mod",
  ctrl: "ctrl",
  control: "ctrl",
  meta: "meta",
  super: "meta",
  cmd: "meta",
  command: "meta",
  alt: "alt",
  option: "alt",
  shift: "shift",
};
const MODIFIER_ACCELERATOR: Record<ModifierRole, string> = {
  mod: "CommandOrControl",
  ctrl: "Control",
  meta: "Super",
  alt: "Alt",
  shift: "Shift",
};

/** Split a combo into its modifier roles and its single key token (if it has exactly one). */
function splitCombo(combo: string): { roles: Set<ModifierRole>; key?: string } {
  const roles = new Set<ModifierRole>();
  const keys: string[] = [];
  for (const token of combo.split("+")) {
    const part = token.trim().toLowerCase();
    if (!part) continue;
    const role = MODIFIER_ROLE[part];
    if (role) roles.add(role);
    else keys.push(part);
  }
  // Zero keys (modifier-only) or several keys is not a combo the OS can own on our behalf.
  return { roles, key: keys.length === 1 ? keys[0] : undefined };
}

/**
 * Does the OS-global binding `globalCombo` own the exact physical event that just matched
 * the local binding `localCombo`? Used ONLY to suppress the focused-app copy of a key the
 * OS also delivers through `forge-command`, preserving exactly-once. It is not conflict
 * detection: it says nothing about any other application.
 *
 * Control and Meta are compared against the PHYSICAL event, because global capture keeps
 * them apart (`globalEventCombo`) while local matching folds both into `mod` — a plain
 * string comparison against the local combo can never match a captured `meta+r`, which
 * would let the local copy and the OS copy both fire. A legacy saved `mod` resolves the
 * way the OS resolves CommandOrControl (Command on macOS, Control elsewhere), so a Meta
 * press never swallows a Control-registered bind, nor the reverse.
 *
 * Key, Alt, and Shift keep the existing local-combo comparison unchanged: Alt is never
 * folded, and Shift is deliberately dropped by the shifted-punctuation fallback, which
 * must keep behaving exactly as it did.
 */
export function globalBindOwnsEvent(
  globalCombo: string,
  localCombo: string,
  event: Pick<KeyboardEvent, "ctrlKey" | "metaKey">,
  isMac: boolean,
): boolean {
  const bound = splitCombo(globalCombo);
  const local = splitCombo(localCombo);
  if (!bound.key || !local.key || bound.key !== local.key) return false;
  if (bound.roles.has("alt") !== local.roles.has("alt")) return false;
  if (bound.roles.has("shift") !== local.roles.has("shift")) return false;
  const wantsCtrl = bound.roles.has("ctrl") || (bound.roles.has("mod") && !isMac);
  const wantsMeta = bound.roles.has("meta") || (bound.roles.has("mod") && isMac);
  return wantsCtrl === event.ctrlKey && wantsMeta === event.metaKey;
}

/** Convert an internal combo ("mod+shift+r", "numpad1", "f13") to a Tauri accelerator. */
export function toAccelerator(combo: string): string {
  return combo
    .split("+")
    .map((token) => {
      const key = token.trim().toLowerCase();
      const role = MODIFIER_ROLE[key];
      if (role) return MODIFIER_ACCELERATOR[role];
      if (NUMPAD_ACCELERATOR[key]) return NUMPAD_ACCELERATOR[key];
      if (/^f\d{1,2}$/.test(key)) return key.toUpperCase();
      if (/^[a-z]$/.test(key)) return key.toUpperCase();
      if (/^\d$/.test(key)) return key;
      if (key === "space" || key === " ") return "Space";
      // Native parsing already accepts supported raw punctuation. Preserve it verbatim.
      if (key.length === 1) return key;
      return key.charAt(0).toUpperCase() + key.slice(1);
    })
    .join("+");
}
