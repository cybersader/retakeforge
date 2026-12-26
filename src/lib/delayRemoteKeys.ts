import type { ReplayRate } from "../types/delayLoop";
import type { GlobalBindResult } from "./globalKeymap";

export const DELAY_REPLAY_SPEEDS: readonly ReplayRate[] = [1, 0.5, 0.25];

export type DelayRemoteAction =
  | { kind: "toggle_pause" }
  | { kind: "play" }
  | { kind: "pause" }
  | { kind: "rewind_10s" }
  | { kind: "scrub"; deltaMs: number }
  | { kind: "jump_oldest" }
  | { kind: "return_live" }
  /** Goes to the handlers in `backNav`: Look-Back returns to Live, then the controls hide, then the menu opens. */
  | { kind: "back" }
  | { kind: "set_frames"; open: boolean }
  | { kind: "cycle_speed" }
  | { kind: "save" };

export interface DelayRemoteKeyEvent {
  key: string;
  code: string;
  shiftKey?: boolean;
  ctrlKey?: boolean;
  altKey?: boolean;
  metaKey?: boolean;
  repeat?: boolean;
  defaultPrevented?: boolean;
}

export interface DelayRemoteKeyContext {
  hudHidden: boolean;
  overlayOpen: boolean;
  targetEditable: boolean;
  targetInteractive: boolean;
  suppressedCodes?: ReadonlySet<string>;
}

export function suppressedRemoteCodes(results: readonly GlobalBindResult[]): ReadonlySet<string> {
  return new Set(results.filter(result => result.ok === true).map(result => result.accelerator));
}

export function canControlPublicStage(
  status: string, player: { shield(): boolean; choosing?(): boolean } | undefined, reviewing: boolean, overlayOpen = false,
): boolean {
  return status === "playing" && !!player && (!player.shield() || !!player.choosing?.()) && !reviewing && !overlayOpen;
}

export type RemoteInputSource = "dom" | "global_shortcut";

export function createRemoteActionDeduper(windowMs = 120) {
  const last = new Map<DelayRemoteAction["kind"], { source: RemoteInputSource; at: number }>();
  return (action: DelayRemoteAction, source: RemoteInputSource, now = performance.now()): boolean => {
    if (action.kind === "scrub") return true;
    const previous = last.get(action.kind);
    if (previous && previous.source !== source && now - previous.at <= windowMs) {
      last.delete(action.kind);
      return false;
    }
    last.set(action.kind, { source, at: now });
    return true;
  };
}

export interface DelayRemotePlayer {
  paused(): boolean;
  speed(): ReplayRate;
  frames(): boolean;
  rewind10s(): void;
  togglePause(): void;
  setSpeed(rate: ReplayRate): void;
  toggleFrames(): void;
}

export interface DelayRemoteActionHandlers {
  player: DelayRemotePlayer;
  move(deltaMs: number, immediate: boolean): void;
  backToLive(): void;
  back(): void;
  triggerSave(): boolean | Promise<boolean>;
  showHud(): void;
}

export function nextReplaySpeed(current: ReplayRate): ReplayRate {
  const index = DELAY_REPLAY_SPEEDS.indexOf(current);
  return DELAY_REPLAY_SPEEDS[(index + 1) % DELAY_REPLAY_SPEEDS.length];
}

export function isEditableElement(target: EventTarget | null): boolean {
  if (!target || typeof (target as Element).closest !== "function") return false;
  const el = target as Element;
  if (el.closest('input, textarea, select, [contenteditable=""], [contenteditable="true"], [contenteditable="plaintext-only"]')) {
    return true;
  }
  return (el as HTMLElement).isContentEditable === true;
}

export function isInteractiveElement(target: EventTarget | null): boolean {
  if (!target || typeof (target as Element).closest !== "function") return false;
  const el = target as Element;
  return Boolean(
    el.closest('button, a[href], input, textarea, select, summary, [role="button"], [role="menuitem"], [role="link"]'),
  );
}

export function readDelayRemoteKeyContext(
  event: Pick<KeyboardEvent, "target">,
  hudHidden: boolean,
  doc: Pick<Document, "activeElement" | "querySelector"> | undefined = typeof document !== "undefined" ? document : undefined,
): DelayRemoteKeyContext {
  const active = doc?.activeElement ?? null;
  const target = event.target ?? active;
  return {
    hudHidden,
    overlayOpen: Boolean(doc?.querySelector("[data-overlay], dialog[open]")),
    targetEditable: isEditableElement(target) || isEditableElement(active),
    targetInteractive: isInteractiveElement(target) || isInteractiveElement(active),
  };
}

export function resolveDelayRemoteKey(
  event: DelayRemoteKeyEvent,
  context: DelayRemoteKeyContext,
): DelayRemoteAction | null {
  if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey) return null;
  if (context.overlayOpen || context.targetEditable) return null;

  const { key, code } = event;
  if (context.suppressedCodes?.has(key) || context.suppressedCodes?.has(code)) return null;

  if (key === "MediaPlayPause" || code === "MediaPlayPause") {
    return { kind: "toggle_pause" };
  }
  if (key === "MediaPlay" || code === "MediaPlay") {
    return { kind: "play" };
  }
  if (key === "MediaPause" || code === "MediaPause") {
    return { kind: "pause" };
  }
  if (code === "Space" || key === " ") {
    return context.targetInteractive ? null : { kind: "toggle_pause" };
  }
  if (key === "Enter" || code === "Enter" || code === "NumpadEnter") {
    return context.targetInteractive ? null : { kind: "toggle_pause" };
  }
  if (key === "MediaRewind" || code === "MediaRewind" || code === "KeyJ") {
    return { kind: "rewind_10s" };
  }
  if (key === "ArrowLeft" || key === "ArrowRight") {
    const step = event.shiftKey ? 5000 : 1000;
    return { kind: "scrub", deltaMs: key === "ArrowLeft" ? -step : step };
  }
  if (key === "ArrowUp" || key === "ArrowDown") {
    return { kind: "set_frames", open: key === "ArrowUp" };
  }
  if (key === "MediaFastForward" || code === "MediaFastForward" || code === "KeyV") {
    return { kind: "cycle_speed" };
  }
  if (key === "End") {
    return { kind: "return_live" };
  }
  if (key === "Escape" || key === "BrowserBack" || code === "BrowserBack" || key === "GoBack" || key === "Backspace") {
    return { kind: "back" };
  }
  if (key === "Home") {
    return { kind: "jump_oldest" };
  }
  if (key === "MediaRecord" || code === "MediaRecord" || code === "KeyS" || key === "F13" || code === "F13") {
    return { kind: "save" };
  }
  return null;
}

export function executeDelayRemoteAction(
  action: DelayRemoteAction,
  handlers: DelayRemoteActionHandlers,
  options: { repeat?: boolean } = {},
): boolean {
  const { player, move, backToLive, triggerSave, showHud } = handlers;

  if (action.kind === "save") {
    if (options.repeat) return false;
    const started = triggerSave();
    if (typeof started === "boolean") {
      if (!started) showHud();
      return started;
    }
    void started.then(ok => {
      if (!ok) showHud();
    }, () => {
      showHud();
    });
    return true;
  }

  if (action.kind === "back") {
    if (options.repeat) return false;
    handlers.back();
    return true;
  }

  showHud();
  if (options.repeat && action.kind !== "scrub") return false;

  switch (action.kind) {
    case "toggle_pause":
      player.togglePause();
      return true;
    case "play":
      if (!player.paused()) return false;
      player.togglePause();
      return true;
    case "pause":
      if (player.paused()) return false;
      player.togglePause();
      return true;
    case "rewind_10s":
      player.rewind10s();
      return true;
    case "scrub":
      move(action.deltaMs, true);
      return true;
    case "jump_oldest":
      move(-Number.MAX_SAFE_INTEGER, true);
      return true;
    case "return_live":
      backToLive();
      return true;
    case "set_frames":
      if (player.frames() !== action.open) player.toggleFrames();
      return true;
    case "cycle_speed":
      player.setSpeed(nextReplaySpeed(player.speed()));
      return true;
  }
}
