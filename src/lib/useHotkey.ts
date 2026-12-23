import { createEffect, onCleanup } from "solid-js";

/**
 * useHotkey is the in-app keyboard spine. Bindings are active only while their owner is
 * mounted, and the shared event normalizer is also used by Settings capture.
 */
export type HotkeyHandler = (e: KeyboardEvent) => void;

export interface HotkeyOptions {
  enabled?: () => boolean;
  allowInInput?: boolean;
  target?: Document | HTMLElement;
}

const NUMPAD_CODE_TOKEN: Record<string, string> = {
  Numpad0: "numpad0",
  Numpad1: "numpad1",
  Numpad2: "numpad2",
  Numpad3: "numpad3",
  Numpad4: "numpad4",
  Numpad5: "numpad5",
  Numpad6: "numpad6",
  Numpad7: "numpad7",
  Numpad8: "numpad8",
  Numpad9: "numpad9",
  NumpadAdd: "numpadadd",
  NumpadDecimal: "numpaddecimal",
  NumpadDivide: "numpaddivide",
  NumpadEnter: "numpadenter",
  NumpadEqual: "numpadequal",
  NumpadMultiply: "numpadmultiply",
  NumpadSubtract: "numpadsubtract",
};

/** Canonicalize a combo string ("Mod+Shift+A" becomes "a+mod+shift"). */
export function normalize(combo: string): string {
  return combo
    .toLowerCase()
    .split("+")
    .map((token) => token.trim())
    .filter(Boolean)
    .sort()
    .join("+");
}

function eventModifiers(e: KeyboardEvent, includeShift = true): string[] {
  const parts: string[] = [];
  if (e.ctrlKey || e.metaKey) parts.push("mod");
  if (e.altKey) parts.push("alt");
  if (includeShift && e.shiftKey) parts.push("shift");
  return parts;
}

/**
 * True when `e.key` names a modifier (or lock key that must never become a shortcut key).
 * Key capture waits for a non-modifier key. Includes KDE/xkb names ("Super", "OS") that
 * WebKitGTK emits for the Meta key so pressing Meta alone cannot lock in a modifier-only bind.
 */
export function isModifierKey(key: string): boolean {
  return ["control", "shift", "alt", "meta", "super", "os", "hyper", "altgraph", "capslock", "fn", "fnlock"].includes(
    key.toLowerCase(),
  );
}

function plainEventKey(e: KeyboardEvent): string {
  if (e.key === " " || e.key === "Spacebar") return "space";
  return e.key.toLowerCase();
}

function bindingComboWithKey(e: KeyboardEvent, key: string, includeShift = true): string {
  return [...eventModifiers(e, includeShift), key].join("+");
}

function comboWithKey(e: KeyboardEvent, key: string, includeShift = true): string {
  return normalize(bindingComboWithKey(e, key, includeShift));
}

/** The explicit numpad token for a keyboard event, when its physical code is supported. */
export function numpadTokenForEvent(e: Pick<KeyboardEvent, "code">): string | undefined {
  return NUMPAD_CODE_TOKEN[e.code];
}

/**
 * Ordered runtime candidates. Numpad identity always comes first, followed by the legacy
 * logical-key candidate so existing top-row bindings continue to work from a numpad. A
 * shifted printable symbol also retains its older literal-symbol fallback.
 */
export function eventComboCandidates(e: KeyboardEvent): string[] {
  const candidates: string[] = [];
  const numpad = numpadTokenForEvent(e);
  if (numpad) candidates.push(comboWithKey(e, numpad));

  const plain = plainEventKey(e);
  candidates.push(comboWithKey(e, plain));
  if (
    e.shiftKey &&
    plain.length === 1 &&
    !/[a-z0-9]/i.test(plain)
  ) {
    candidates.push(comboWithKey(e, plain, false));
  }
  return [...new Set(candidates)];
}

/** Canonical combo captured by Settings. Numpad presses retain physical numpad identity. */
export function eventCombo(e: KeyboardEvent): string {
  const key = numpadTokenForEvent(e) ?? plainEventKey(e);
  return bindingComboWithKey(e, key);
}

/**
 * Physical modifier tokens: Control and Meta stay distinct, and BOTH appear when both are
 * held. The in-app `mod` shorthand is deliberately absent here — see `globalEventCombo`.
 */
function physicalEventModifiers(e: KeyboardEvent): string[] {
  const parts: string[] = [];
  if (e.ctrlKey) parts.push("ctrl");
  if (e.metaKey) parts.push("meta");
  if (e.altKey) parts.push("alt");
  if (e.shiftKey) parts.push("shift");
  return parts;
}

/**
 * Canonical combo captured for an OS-global binding. Uses the same key and numpad
 * derivation as `eventCombo`, but keeps Control and Meta separate instead of collapsing
 * them into `mod`, because OS shortcut APIs distinguish physical Control from Meta/Super.
 * Platform-independent; local in-app bindings continue using `eventCombo`.
 */
export function globalEventCombo(e: KeyboardEvent): string {
  const key = numpadTokenForEvent(e) ?? plainEventKey(e);
  return [...physicalEventModifiers(e), key].join("+");
}

/** True if the event target is a text-input surface (ignore hotkeys there). */
export function isTypingTarget(target: EventTarget | null): boolean {
  const element = target as HTMLElement | null;
  return !!element && (
    element.tagName === "INPUT" ||
    element.tagName === "TEXTAREA" ||
    element.isContentEditable
  );
}

export function useHotkey(
  bindings: Record<string, HotkeyHandler>,
  opts: HotkeyOptions = {},
) {
  const map = new Map<string, HotkeyHandler>();
  for (const [combo, fn] of Object.entries(bindings)) map.set(normalize(combo), fn);

  const handler = (e: KeyboardEvent) => {
    if (opts.enabled && !opts.enabled()) return;
    if (!opts.allowInInput && isTypingTarget(e.target)) return;
    for (const combo of eventComboCandidates(e)) {
      const fn = map.get(combo);
      if (!fn) continue;
      e.preventDefault();
      fn(e);
      return;
    }
  };

  createEffect(() => {
    const target = opts.target ?? document;
    target.addEventListener("keydown", handler as EventListener);
    onCleanup(() => target.removeEventListener("keydown", handler as EventListener));
  });
}
