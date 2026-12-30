import type { SpanPart } from "./saveSpan";

/**
 * Single source of truth for Replay's six-button remote layouts ("Remote buttons" setting).
 * Every stage, menu, and full-screen clip key handler asks these functions instead of keeping
 * its own copy of the rules.
 */
export type RemoteWay = "as_now" | "back_replays" | "left_replays";

export type SixButton = "back" | "up" | "down" | "left" | "right" | "ok";

export type StageFocus = "picture" | "dock" | "edge";

export interface StageButtonContext {
  mode: "live" | "lookback";
  panelOpen: boolean;
  /** True when the panel was opened or touched by keys (not just hovered with a mouse). */
  panelByKeys: boolean;
  focus: StageFocus;
  /** True when the Save button is disabled because the current range was just saved. */
  justSaved: boolean;
  /** True when Playback Undo is currently offered on stage (within its 10 s window). */
  playbackUndo: boolean;
  /** True when the filmstrip range chooser is available (`adjustOnTv === "on"` and Save enabled). */
  canAdjust: boolean;
  /** True when the screen has settled past the 1 s OK/Back guard (used by `as_now` Back -> Menu). */
  settled: boolean;
}

export type StageWayAction =
  | { kind: "open_menu" }
  | { kind: "rewind_10s"; keepSpeed: boolean; keepHidden: boolean }
  | { kind: "cycle_speed"; keepHidden: boolean }
  | { kind: "return_live"; keepHidden: boolean }
  | { kind: "toggle_pause"; keepHidden: boolean }
  | { kind: "focus_save" }
  | { kind: "focus_edge" }
  | { kind: "next_edge" }
  | { kind: "nudge_edge"; direction: -1 | 1 }
  | { kind: "advance_edge" }
  | { kind: "move_button"; direction: -1 | 1 }
  | { kind: "press_button" }
  | { kind: "scrub"; deltaMs: number }
  | { kind: "show_controls" }
  | { kind: "hide_controls" }
  | { kind: "exit_to_picture" }
  | { kind: "exit_range_to_picture" }
  | { kind: "exit_range_to_live" }
  | { kind: "set_frames"; open: boolean }
  | { kind: "undo_unless_burst" }
  | { kind: "noop" };

export interface MenuWayRules {
  /** Whether Up can open the Live Delay menu during Look-Back as well as Live Delay. */
  menuInLookBack: boolean;
  /** Whether Stop Live Delay asks for a second confirmation with Keep watching selected first. */
  confirmStop: boolean;
  /** Whether Playback Undo appears as the top item of the Live Delay menu (above Keep watching). */
  undoInMenu: boolean;
  /** Whether the button row uses the compact [Choose part, Save, Live] layout. */
  compactDock: boolean;
  /** Whether Back on stage (not Start/Held) triggers Playback Undo. */
  backUndoesOnStage: boolean;
}

export function remoteWayRules(way: RemoteWay): MenuWayRules {
  if (way === "as_now") {
    return {
      menuInLookBack: false,
      confirmStop: false,
      undoInMenu: false,
      compactDock: false,
      backUndoesOnStage: true,
    };
  }
  return {
    menuInLookBack: true,
    confirmStop: true,
    undoInMenu: true,
    compactDock: true,
    backUndoesOnStage: false,
  };
}

/**
 * Resolves an unmodified six-button remote press on the playing stage (Live Delay, Look-Back,
 * Oldest, Slow, Button row, Choose part, Just saved, or Playback Undo).
 *
 * Dedicated keys (J, S, V, Space, End, Home, F13..F16, media keys, Shift+Arrows, phone page)
 * are outside this table and always keep their dedicated meaning.
 */
export function resolveStageButton(
  way: RemoteWay,
  ctx: StageButtonContext,
  button: SixButton,
): StageWayAction {
  if (way === "as_now") return resolveAsNow(ctx, button);
  if (way === "back_replays") return resolveBackReplays(ctx, button);
  return resolveLeftReplays(ctx, button);
}

function resolveAsNow(ctx: StageButtonContext, button: SixButton): StageWayAction {
  if (button === "back") {
    if (ctx.playbackUndo) return { kind: "undo_unless_burst" };
    if (ctx.focus === "edge") return { kind: "exit_range_to_live" };
    if (ctx.mode === "lookback") return { kind: "return_live", keepHidden: false };
    if (ctx.panelOpen) {
      if (ctx.panelByKeys) return { kind: "hide_controls" };
      return ctx.settled ? { kind: "open_menu" } : { kind: "hide_controls" };
    }
    return ctx.settled ? { kind: "open_menu" } : { kind: "noop" };
  }

  if (ctx.focus === "edge") {
    switch (button) {
      case "up": return { kind: "next_edge" };
      case "down": return { kind: "focus_save" };
      case "left": return { kind: "nudge_edge", direction: -1 };
      case "right": return { kind: "nudge_edge", direction: 1 };
      case "ok": return { kind: "advance_edge" };
    }
  }

  if (ctx.focus === "dock") {
    switch (button) {
      case "up": return ctx.canAdjust ? { kind: "focus_edge" } : { kind: "set_frames", open: true };
      case "down": return { kind: "noop" };
      case "left": return { kind: "move_button", direction: -1 };
      case "right": return { kind: "move_button", direction: 1 };
      case "ok": return { kind: "press_button" };
    }
  }

  // Picture focused (Live clear, Controls picture focused, Look-Back, Oldest, Slow)
  switch (button) {
    case "up": return ctx.canAdjust ? { kind: "focus_edge" } : { kind: "set_frames", open: true };
    case "down": return ctx.canAdjust ? { kind: "focus_save" } : { kind: "set_frames", open: false };
    case "left": return { kind: "scrub", deltaMs: -1000 };
    case "right": return ctx.mode === "live" && !ctx.panelOpen ? { kind: "show_controls" } : { kind: "scrub", deltaMs: 1000 };
    case "ok": return { kind: "toggle_pause", keepHidden: false };
  }
}

function resolveBackReplays(ctx: StageButtonContext, button: SixButton): StageWayAction {
  if (button === "back") {
    return { kind: "rewind_10s", keepSpeed: true, keepHidden: true };
  }

  if (ctx.focus === "edge") {
    switch (button) {
      case "up": return { kind: "next_edge" };
      case "down": return { kind: "focus_save" };
      case "left": return { kind: "nudge_edge", direction: -1 };
      case "right": return { kind: "nudge_edge", direction: 1 };
      case "ok": return { kind: "advance_edge" };
    }
  }

  if (ctx.focus === "dock") {
    switch (button) {
      case "up": return { kind: "open_menu" };
      case "down": return { kind: "noop" };
      case "left": return { kind: "move_button", direction: -1 };
      case "right": return { kind: "move_button", direction: 1 };
      case "ok": return { kind: "press_button" };
    }
  }

  // Picture focused (Live clear, Controls picture focused, Look-Back, Oldest, Slow, Playback Undo)
  switch (button) {
    case "up": return { kind: "open_menu" };
    case "down": return { kind: "focus_save" };
    case "left": return { kind: "cycle_speed", keepHidden: true };
    case "right": return { kind: "return_live", keepHidden: true };
    case "ok": return { kind: "toggle_pause", keepHidden: true };
  }
}

function resolveLeftReplays(ctx: StageButtonContext, button: SixButton): StageWayAction {
  if (button === "back") {
    if (ctx.focus === "edge") return { kind: "exit_range_to_picture" };
    if (ctx.focus === "dock" || ctx.justSaved) return { kind: "exit_to_picture" };
    if (ctx.mode === "lookback") return { kind: "return_live", keepHidden: true };
    if (ctx.panelOpen) return { kind: "hide_controls" };
    return { kind: "noop" };
  }

  if (ctx.focus === "edge") {
    switch (button) {
      case "up": return { kind: "next_edge" };
      case "down": return { kind: "focus_save" };
      case "left": return { kind: "nudge_edge", direction: -1 };
      case "right": return { kind: "nudge_edge", direction: 1 };
      case "ok": return { kind: "advance_edge" };
    }
  }

  if (ctx.focus === "dock") {
    switch (button) {
      case "up": return { kind: "open_menu" };
      case "down": return { kind: "noop" };
      case "left": return { kind: "move_button", direction: -1 };
      case "right": return { kind: "move_button", direction: 1 };
      case "ok": return { kind: "press_button" };
    }
  }

  // Picture focused (Live clear, Controls picture focused, Look-Back, Oldest, Slow, Playback Undo)
  switch (button) {
    case "up": return { kind: "open_menu" };
    case "down": return { kind: "focus_save" };
    case "left": return { kind: "rewind_10s", keepSpeed: true, keepHidden: true };
    case "right": return { kind: "cycle_speed", keepHidden: true };
    case "ok": return { kind: "toggle_pause", keepHidden: true };
  }
}

export type MenuLayer = "menu" | "confirm";

export type MenuWayAction =
  | { kind: "close" }
  | { kind: "prev" }
  | { kind: "next" }
  | { kind: "select" };

export function resolveMenuButton(_way: RemoteWay, _layer: MenuLayer, button: SixButton): MenuWayAction {
  switch (button) {
    case "back": return { kind: "close" };
    case "up":
    case "left": return { kind: "prev" };
    case "down":
    case "right": return { kind: "next" };
    case "ok": return { kind: "select" };
  }
}

export type FullScreenClipFocus = "picture" | "buttons" | "clip_menu";

export type FullScreenClipAction =
  | { kind: "exit_full_screen" }
  | { kind: "rewind_clip_10s" }
  | { kind: "open_clip_menu" }
  | { kind: "close_clip_menu" }
  | { kind: "focus_buttons" }
  | { kind: "focus_picture" }
  | { kind: "prev_clip" }
  | { kind: "next_clip" }
  | { kind: "move_button"; direction: -1 | 1 }
  | { kind: "toggle_play" }
  | { kind: "press_button" }
  | { kind: "noop" };

/**
 * Resolves a six-button remote press while watching a full-screen saved clip in Replay.
 * `as_now` and `left_replays` share today's rules; `back_replays` uses Back for -10 s inside the
 * clip and Up for the two-item Clip menu (All clips / Keep watching).
 */
export function resolveFullScreenClipButton(
  way: RemoteWay,
  focus: FullScreenClipFocus,
  button: SixButton,
): FullScreenClipAction {
  if (focus === "clip_menu") {
    switch (button) {
      case "back": return { kind: "close_clip_menu" };
      case "up":
      case "left": return { kind: "move_button", direction: -1 };
      case "down":
      case "right": return { kind: "move_button", direction: 1 };
      case "ok": return { kind: "press_button" };
    }
  }

  if (way === "back_replays") {
    if (button === "back") return { kind: "rewind_clip_10s" };
    if (button === "up") return { kind: "open_clip_menu" };
    if (focus === "buttons") {
      switch (button) {
        case "down": return { kind: "noop" };
        case "left": return { kind: "move_button", direction: -1 };
        case "right": return { kind: "move_button", direction: 1 };
        case "ok": return { kind: "press_button" };
      }
    }
    switch (button) {
      case "down": return { kind: "focus_buttons" };
      case "left": return { kind: "prev_clip" };
      case "right": return { kind: "next_clip" };
      case "ok": return { kind: "toggle_play" };
    }
  }

  // `as_now` and `left_replays` keep today's full-screen clip rules.
  if (button === "back") return { kind: "exit_full_screen" };
  if (focus === "buttons") {
    switch (button) {
      case "up": return { kind: "focus_picture" };
      case "down": return { kind: "noop" };
      case "left": return { kind: "move_button", direction: -1 };
      case "right": return { kind: "move_button", direction: 1 };
      case "ok": return { kind: "press_button" };
    }
  }
  switch (button) {
    case "up":
    case "down": return { kind: "focus_buttons" };
    case "left": return { kind: "prev_clip" };
    case "right": return { kind: "next_clip" };
    case "ok": return { kind: "toggle_play" };
  }
}

export function stageDockHint(
  way: RemoteWay,
  focus: SpanPart | "save" | "other" | undefined,
  opts: { paused: boolean; live: boolean; length: string; canAdjust: boolean },
): string {
  switch (focus) {
    case "start": return "Left or right moves the start, OK goes to the end, down goes to Save.";
    case "end": return "Left or right moves the end, OK goes to Save.";
    case "whole": return "Left or right moves the whole clip, OK goes to Save.";
    case "save":
      if (way === "as_now") return `OK saves this${opts.length}. Up changes it.`;
      return opts.canAdjust
        ? `OK saves this${opts.length}. Left chooses the part, up opens the menu.`
        : `OK saves this${opts.length}. Up opens the menu.`;
    case "other":
      if (way === "as_now") return "OK presses the outlined button. Left or right picks another.";
      return "OK presses the outlined button. Left or right picks another, up opens the menu.";
    default:
      if (way === "back_replays") {
        return opts.live
          ? "Back rewinds 10 s. Left changes speed. Up opens the menu. Down goes to Save."
          : "Back rewinds 10 s. Right returns to Live. Up opens the menu. Down goes to Save.";
      }
      if (way === "left_replays") {
        return opts.live
          ? "Left rewinds 10 s. Right changes speed. Up opens the menu. Down goes to Save."
          : "Left rewinds 10 s. Back returns to Live. Up opens the menu. Down goes to Save.";
      }
      return `OK ${opts.paused ? "plays" : "pauses"}. Up changes the clip, down goes to Save. ${opts.live ? "Back twice opens the menu." : "Back returns to Live."}`;
  }
}

export function barePictureHint(way: RemoteWay, live: boolean): string {
  if (way === "back_replays") {
    return live
      ? "Back rewinds 10 s. Left changes speed. Up opens the menu. Down goes to Save."
      : "Back rewinds 10 s. Right returns to Live. Down goes to Save.";
  }
  if (way === "left_replays") {
    return live
      ? "Left rewinds 10 s. Right changes speed. Up opens the menu. Down goes to Save."
      : "Left rewinds 10 s. Back returns to Live. Down goes to Save.";
  }
  return "";
}

export function justSavedHint(way: RemoteWay, canAdjust: boolean): string {
  if (way === "as_now") return "OK goes back to Live. Up changes the clip.";
  return canAdjust ? "OK goes back to Live. Left chooses a part." : "OK goes back to Live.";
}

export function clipScreenHint(
  way: RemoteWay,
  opts: { inButtons: boolean; inClipMenu: boolean; problem: boolean; ended: boolean; playing: boolean; fromPage: boolean },
): string {
  if (opts.inClipMenu) return "Up or down moves, OK chooses. Back closes this menu.";
  if (way === "back_replays") {
    const leave = opts.fromPage ? "Up returns to the page." : "Up opens the clip menu.";
    if (opts.inButtons) return `Left or right moves, OK chooses. Back rewinds 10 s. ${leave}`;
    if (opts.problem) return `OK tries again. Left or right changes the clip. ${leave}`;
    if (opts.ended) return `OK plays it again. Back rewinds 10 s. ${leave}`;
    return `OK ${opts.playing ? "pauses" : "plays"}. Back rewinds 10 s. Down goes to the buttons. ${leave}`;
  }
  const back = opts.fromPage ? "Back returns to the page." : "Back shows all clips.";
  if (opts.inButtons) return "Left or right moves, OK chooses. Up returns to the picture.";
  if (opts.problem) return `OK tries again. Left or right changes the clip. ${back}`;
  if (opts.ended) return `OK plays it again. ${back}`;
  return `OK ${opts.playing ? "pauses" : "plays"}. Left or right changes the clip. Down goes to the buttons. ${back}`;
}

export function menuHint(confirmStop: boolean): string {
  return confirmStop
    ? "Right selects Stop. OK chooses. Back cancels."
    : "Up or down moves, OK chooses. Back closes this menu.";
}
