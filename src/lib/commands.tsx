import { createContext, useContext, createSignal, createEffect, onCleanup, type ParentProps } from "solid-js";
import { eventComboCandidates, normalize, isTypingTarget, numpadTokenForEvent } from "./useHotkey";
import { effectiveKeys } from "./keymap";
import { globalBindOwnsEvent, globalComboFor, hasTauri } from "./globalKeymap";
import { resolveCommand } from "./commandList";
import { log } from "../logger";

/**
 * Command registry and keymap layer. A Command is the unit of action; hotkeys, the help
 * overlay, and the rebinding editor all derive from this registry.
 *
 * Modes register commands via `useCommands([...])` on mount and remove them on unmount.
 * A single global keydown dispatcher matches pressed combos against each command's
 * effective keys (`override ?? default` from `lib/keymap`), with most-recently-registered
 * commands winning ties so mode-local keys take precedence over globals.
 */
export type CommandInvocationSource = "local" | "global" | "ui" | "settings";

export interface CommandInvocation {
  source: CommandInvocationSource;
  /** How long ago the press was. A busy page hears of it late. */
  ageMs?: number;
}

/** The age of a press, on the clock of the page, which neither a new time nor a sleep can move. */
export function pressAge(event: Pick<Event, "timeStamp">, now = performance.now()): number {
  const age = now - event.timeStamp;
  return Number.isFinite(age) ? Math.max(0, age) : 0;
}

export interface Command {
  id: string;
  title: string;
  group: string; // help grouping: "Global", "Cull", "Review", …
  keys?: string[]; // DEFAULT combos (useHotkey syntax). Effective = override ?? this.
  scope?: string; // focus-region scope — fires ONLY when that region is focused.
  // Eligible to be promoted to an OS-level GLOBAL hotkey (fires while another app is
  // focused). Settings → Hotkeys shows a "global" toggle on these. The actual global
  // bind lives in lib/globalKeymap; Rust registers it via set_global_shortcuts.
  globalEligible?: boolean;
  /** It cannot do anything yet, in no state. Help does not offer its key. */
  planned?: boolean;
  /** One press runs it once. A held key does not press it again. */
  oncePerPress?: boolean;
  /** Current state gate, evaluated at invocation time rather than only when UI renders. */
  availability?: (invocation: CommandInvocation) => boolean;
  /** Human-readable explanation paired with a false availability result. */
  disabledReason?: (invocation: CommandInvocation) => string | undefined;
  run: (invocation: CommandInvocation) => void | Promise<void>;
}

/** The keyboard repeats a held key. For most recording actions that would be one cut after the other. */
export function isHeldKey(command: Pick<Command, "oncePerPress">, e: Pick<KeyboardEvent, "repeat">): boolean {
  return e.repeat && command.oncePerPress === true;
}

export type CommandDispatchResult =
  | { status: "ran" }
  | { status: "missing"; reason: string }
  | { status: "unavailable"; reason: string }
  | { status: "failed"; reason: string };

/** Return the current reason a command cannot run, including global eligibility. */
export function commandUnavailableReason(
  command: Command,
  invocation: CommandInvocation,
): string | undefined {
  if (invocation.source === "global" && command.globalEligible !== true) {
    return "This action is not eligible for a global shortcut";
  }
  if (command.availability && !command.availability(invocation)) {
    return command.disabledReason?.(invocation) ?? "This action is currently unavailable";
  }
  return undefined;
}

/** The last command that was not possible, for the page to say. A new object for every press. */
const [refusedCommand, setRefusedCommand] = createSignal<{ command: string; reason: string }>();
export { refusedCommand };

/** Invoke a resolved command with one availability/failure-reporting path. */
export async function dispatchCommand(
  command: Command,
  invocation: CommandInvocation,
): Promise<CommandDispatchResult> {
  const unavailable = commandUnavailableReason(command, invocation);
  if (unavailable) {
    log.warn("command", `${command.title}: ${unavailable}`, {
      command: command.id,
      source: invocation.source,
    });
    setRefusedCommand({ command: command.id, reason: unavailable });
    return { status: "unavailable", reason: unavailable };
  }
  try {
    await command.run(invocation);
    return { status: "ran" };
  } catch (error) {
    const reason = String(error);
    log.warn("command", `${command.title} failed`, {
      command: command.id,
      source: invocation.source,
      error: reason,
    });
    return { status: "failed", reason };
  }
}

/** Resolve by id using strict last-registration ownership, then invoke that handler only. */
export async function dispatchCommandById(
  commands: readonly Command[],
  id: string,
  invocation: CommandInvocation,
): Promise<CommandDispatchResult> {
  const command = resolveCommand(commands, id);
  if (!command) {
    const reason = `No registered command owns ${id}`;
    log.warn("command", reason, { command: id, source: invocation.source });
    return { status: "missing", reason };
  }
  return dispatchCommand(command, invocation);
}

interface Registry {
  commands: () => Command[];
  add: (cmds: Command[]) => void;
  // Focus model: tracks which panel/region currently owns scoped keyboard shortcuts.
  focusedRegion: () => string | undefined;
  setFocus: (id?: string) => void;
  // Module-labels overlay: when on, each module shows its formal (backend-matching) name.
  moduleLabels: () => boolean;
  setModuleLabels: (v: boolean | ((p: boolean) => boolean)) => void;
}

const Ctx = createContext<Registry>();

export interface KeyCommandMatch {
  command: Command;
  combo: string;
  candidateIndex: number;
}

/**
 * Resolve ordered event candidates without falling through after a more-specific binding owns
 * the press. This gives explicit numpad bindings priority even when that command is unavailable.
 */
export function commandForKeyCandidates(
  all: readonly Command[],
  candidates: readonly string[],
  region?: string,
  overlayScope?: string | null,
): KeyCommandMatch | undefined {
  for (let candidateIndex = 0; candidateIndex < candidates.length; candidateIndex++) {
    const combo = candidates[candidateIndex];
    const seenIds = new Set<string>();
    for (let i = all.length - 1; i >= 0; i--) {
      const registration = all[i];
      if (seenIds.has(registration.id)) continue;
      seenIds.add(registration.id);
      const command = resolveCommand(all, registration.id)!;
      if (overlayScope) {
        if (command.group !== overlayScope) continue;
      } else if (command.scope && command.scope !== region) {
        continue;
      }
      if (effectiveKeys(command.id, command.keys ?? []).some((key) => normalize(key) === combo)) {
        return { command, combo, candidateIndex };
      }
    }
  }
  return undefined;
}

/** Injection seam so the dispatcher's suppression decision is testable without a mount. */
export interface GlobalSuppressionDeps {
  hasTauri?: () => boolean;
  globalComboFor?: (id: string) => string | undefined;
  isMac?: boolean;
}

/**
 * The exactly-once decision the keydown dispatcher makes: if this exact physical press is
 * ALSO the matched command's OS-global bind, the OS hotkey delivers it through
 * `forge-command`, so the focused-app copy is swallowed to avoid a double-fire.
 *
 * Outside Tauri there is no OS route, so nothing is ever suppressed. A legacy plain-key
 * fallback from a numpad press is different physical hardware and stays local, because a
 * top-row OS registration does not own the numpad key. Modifier comparison is physical
 * (`globalBindOwnsEvent`); registration success/failure is deliberately NOT consulted here,
 * exactly as before.
 */
export function suppressLocalForGlobal(
  match: KeyCommandMatch,
  e: KeyboardEvent,
  deps: GlobalSuppressionDeps = {},
): boolean {
  const tauri = deps.hasTauri ?? hasTauri;
  const globalFor = deps.globalComboFor ?? globalComboFor;
  const isMac = deps.isMac ?? IS_MAC;
  if (!tauri()) return false;
  if (numpadTokenForEvent(e) && match.candidateIndex > 0) return false;
  const global = globalFor(match.command.id);
  if (!global) return false;
  return globalBindOwnsEvent(global, match.combo, e, isMac);
}

export function CommandRegistryProvider(props: ParentProps) {
  const [sets, setSets] = createSignal<Command[][]>([]);
  const commands = () => sets().flat();
  const add = (cmds: Command[]) => {
    setSets((s) => [...s, cmds]);
    onCleanup(() => setSets((s) => s.filter((x) => x !== cmds)));
  };

  // Which region/panel owns the keyboard (Resolve/Premiere "active panel" model).
  const [focusedRegion, setFocusedRegion] = createSignal<string | undefined>();
  const setFocus = (id?: string) => setFocusedRegion(id);
  const [moduleLabels, setModuleLabels] = createSignal(false);

  // single dispatcher: effective-key lookup per keypress (rebind-aware).
  const onKey = (e: KeyboardEvent) => {
    if (isTypingTarget(e.target)) return;
    // An open overlay owns the keyboard. A BARE `data-overlay` (Settings, Help) fully
    // captures — suppress every command. A SCOPED overlay `data-overlay="<Group>"`
    // (e.g. Compare launched inside Review) lets ONLY that group's commands through,
    // so its own a/b/Esc still fire while the parent mode's keys stay suppressed
    // behind it. getAttribute returns "" for a bare attribute → falsy → full capture.
    const overlay = document.querySelector("[data-overlay]");
    const scope = overlay?.getAttribute("data-overlay") || null;
    if (overlay && !scope) return; // full capture
    const candidates = eventComboCandidates(e);
    const match = commandForKeyCandidates(commands(), candidates, focusedRegion(), scope);
    if (!match) return;

    if (isHeldKey(match.command, e)) {
      e.preventDefault();
      return;
    }
    // The OS-global route owns this exact press: swallow the focused-app copy (see
    // `suppressLocalForGlobal`, which holds the whole decision so it can be tested).
    if (suppressLocalForGlobal(match, e)) {
      e.preventDefault();
      return;
    }
    e.preventDefault();
    void dispatchCommand(match.command, { source: "local", ageMs: pressAge(e) });
  };
  createEffect(() => {
    document.addEventListener("keydown", onKey);
    onCleanup(() => document.removeEventListener("keydown", onKey));
  });

  return (
    <Ctx.Provider value={{ commands, add, focusedRegion, setFocus, moduleLabels, setModuleLabels }}>
      {props.children}
    </Ctx.Provider>
  );
}

export function useCommandRegistry() {
  return useContext(Ctx);
}

/** Register commands for the caller's lifetime (binding is handled by the dispatcher). */
export function useCommands(cmds: Command[]) {
  useContext(Ctx)?.add(cmds);
}

/** Read/set which region owns the keyboard. */
export function useFocus() {
  const ctx = useContext(Ctx);
  return {
    focusedRegion: () => ctx?.focusedRegion(),
    setFocus: (id?: string) => ctx?.setFocus(id),
  };
}

/** Module-labels overlay state: `on()` (reactive) + `toggle()`. */
export function useModuleLabels() {
  const ctx = useContext(Ctx);
  return {
    on: () => ctx?.moduleLabels() ?? false,
    set: (v: boolean) => ctx?.setModuleLabels(v),
    toggle: () => ctx?.setModuleLabels((p) => !p),
  };
}

/**
 * Make a panel a keyboard-focus region (Resolve/Premiere "active panel"). Spread/use
 * the returned `activate` on the region root (click → focus) and `focused()` to draw a
 * focus ring. Region-scoped commands (`scope: id`) then fire only while this region is
 * focused — same key can mean different things in different panels.
 */
export function useFocusRegion(id: string) {
  const ctx = useContext(Ctx);
  return {
    focused: () => ctx?.focusedRegion() === id,
    activate: () => ctx?.setFocus(id),
  };
}

// Platform-correct modifier label — "mod" is Cmd on macOS, Ctrl everywhere else.
export const IS_MAC =
  typeof navigator !== "undefined" && /mac/i.test(navigator.platform || navigator.userAgent || "");
export const MOD_LABEL = IS_MAC ? "⌘" : "Ctrl";

const SYMBOL: Record<string, string> = {
  arrowleft: "←", arrowright: "→", arrowup: "↑", arrowdown: "↓", " ": "Space", space: "Space", escape: "Esc",
  numpad0: "Numpad 0", numpad1: "Numpad 1", numpad2: "Numpad 2", numpad3: "Numpad 3", numpad4: "Numpad 4",
  numpad5: "Numpad 5", numpad6: "Numpad 6", numpad7: "Numpad 7", numpad8: "Numpad 8", numpad9: "Numpad 9",
  numpadadd: "Numpad +", numpaddecimal: "Numpad .", numpaddivide: "Numpad /", numpadenter: "Numpad Enter",
  numpadequal: "Numpad =", numpadmultiply: "Numpad *", numpadsubtract: "Numpad -",
};

/**
 * Pretty-print a combo for display. macOS uses concatenated symbols (⌘⇧A); other
 * platforms use the conventional "Ctrl+Shift+A" word form so Windows users aren't
 * shown a ⌘ key that isn't on their keyboard.
 *
 * Literal `meta` / `super` are labelled too, because OS-global capture keeps physical
 * Control and Meta apart instead of collapsing them to `mod`. Off macOS they read as
 * "Meta" (the key the accelerator layer registers as Super); on macOS they are ⌘.
 * `fmtKeysFor` takes the platform explicitly so both branches are testable; `fmtKeys` is
 * the single-argument display helper (it stays arity-1 so `.map(fmtKeys)` call sites keep
 * passing only the value, never the array index).
 */
export function fmtKeysFor(combo: string, isMac: boolean): string {
  const tokens = combo.split("+").map((t) => {
    const k = t.trim().toLowerCase();
    if (k === "mod") return isMac ? "⌘" : "Ctrl";
    if (k === "ctrl") return isMac ? "⌃" : "Ctrl";
    if (k === "meta" || k === "super") return isMac ? "⌘" : "Meta";
    if (k === "shift") return isMac ? "⇧" : "Shift";
    if (k === "alt") return isMac ? "⌥" : "Alt";
    return SYMBOL[k] ?? (/^f\d{1,2}$/.test(k) || k.length === 1 ? k.toUpperCase() : k);
  });
  return isMac ? tokens.join("") : tokens.join("+");
}

export function fmtKeys(combo: string): string {
  return fmtKeysFor(combo, IS_MAC);
}
