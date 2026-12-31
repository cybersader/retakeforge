import { describe, expect, test } from "bun:test";
import {
  barePictureHint,
  clipScreenHint,
  justSavedHint,
  menuHint,
  remoteWayRules,
  resolveFullScreenClipButton,
  resolveMenuButton,
  resolveStageButton,
  stageDockHint,
  type FullScreenClipFocus,
  type NewRemoteWay,
  type RemoteWay,
  type SixButton,
  type StageButtonContext,
} from "../src/lib/remoteWays";
import { openStartSettings, parseStartSettingsReply, startSettingValues, type StartSettingsPort } from "../src/ipc/startSettings";
import { NativeStartSettings } from "./fixtures/start-settings-native";

const buttons: readonly SixButton[] = ["back", "up", "down", "left", "right", "ok"];

const base: StageButtonContext = {
  mode: "live",
  panelOpen: false,
  focus: "picture",
  justSaved: false,
};

function row(way: NewRemoteWay, ctx: Partial<StageButtonContext>) {
  const full: StageButtonContext = { ...base, ...ctx };
  return Object.fromEntries(buttons.map(b => [b, resolveStageButton(way, full, b)])) as Record<SixButton, ReturnType<typeof resolveStageButton>>;
}

function clipRow(way: RemoteWay, focus: FullScreenClipFocus) {
  return Object.fromEntries(buttons.map(b => [b, resolveFullScreenClipButton(way, focus, b)])) as Record<SixButton, ReturnType<typeof resolveFullScreenClipButton>>;
}

describe("remoteWays single source of truth", () => {
  test("rules flags separate As now from the two experimental ways", () => {
    expect(remoteWayRules("as_now")).toEqual({
      menuInLookBack: false,
      confirmStop: false,
      undoInMenu: false,
      compactDock: false,
      backUndoesOnStage: true,
    });
    for (const way of ["back_replays", "left_replays"] as const) {
      expect(remoteWayRules(way)).toEqual({
        menuInLookBack: true,
        confirmStop: true,
        undoInMenu: true,
        compactDock: true,
        backUndoesOnStage: false,
      });
    }
  });

  test("Back replays table covers every state cell that differs from As now", () => {
    const pictureExpected = {
      back: { kind: "rewind_10s", keepSpeed: true, keepHidden: true },
      up: { kind: "open_menu" },
      down: { kind: "focus_save" },
      left: { kind: "cycle_speed", keepHidden: true },
      right: { kind: "return_live", keepHidden: true },
      ok: { kind: "toggle_pause", keepHidden: true },
    };
    // Live clear, Controls picture focused, Look-Back, Oldest, Slow, and Playback Undo all share the same picture row.
    expect(row("back_replays", { mode: "live", panelOpen: false })).toEqual(pictureExpected);
    expect(row("back_replays", { mode: "live", panelOpen: true })).toEqual(pictureExpected);
    expect(row("back_replays", { mode: "lookback", panelOpen: false })).toEqual(pictureExpected);
    expect(row("back_replays", { mode: "lookback", panelOpen: true })).toEqual(pictureExpected);

    // Button row and Just saved: Back rewinds and leaves row, Up opens menu.
    const dockExpected = {
      back: { kind: "rewind_10s", keepSpeed: true, keepHidden: true },
      up: { kind: "open_menu" },
      down: { kind: "noop" },
      left: { kind: "move_button", direction: -1 },
      right: { kind: "move_button", direction: 1 },
      ok: { kind: "press_button" },
    };
    expect(row("back_replays", { mode: "lookback", panelOpen: true, focus: "dock" })).toEqual(dockExpected);
    expect(row("back_replays", { mode: "lookback", panelOpen: true, focus: "dock", justSaved: true })).toEqual(dockExpected);

    // Choose part: Back rewinds from preview, Up/Down/Left/Right/OK keep range editing.
    expect(row("back_replays", { mode: "lookback", panelOpen: true, focus: "edge" })).toEqual({
      back: { kind: "rewind_10s", keepSpeed: true, keepHidden: true },
      up: { kind: "next_edge" },
      down: { kind: "focus_save" },
      left: { kind: "nudge_edge", direction: -1 },
      right: { kind: "nudge_edge", direction: 1 },
      ok: { kind: "advance_edge" },
    });
  });

  test("Left replays table covers every state cell that differs from As now", () => {
    // Live clear: Back is a no-op, Up opens menu, Left rewinds 10 s, Right cycles speed.
    expect(row("left_replays", { mode: "live", panelOpen: false })).toEqual({
      back: { kind: "noop" },
      up: { kind: "open_menu" },
      down: { kind: "focus_save" },
      left: { kind: "rewind_10s", keepSpeed: true, keepHidden: true },
      right: { kind: "cycle_speed", keepHidden: true },
      ok: { kind: "toggle_pause", keepHidden: true },
    });

    // Controls open on Live, picture focused: Back hides controls.
    expect(row("left_replays", { mode: "live", panelOpen: true })).toEqual({
      back: { kind: "hide_controls" },
      up: { kind: "open_menu" },
      down: { kind: "focus_save" },
      left: { kind: "rewind_10s", keepSpeed: true, keepHidden: true },
      right: { kind: "cycle_speed", keepHidden: true },
      ok: { kind: "toggle_pause", keepHidden: true },
    });

    // Look-Back / Oldest / Slow, picture focused: Back returns to Live, Left rewinds keeping speed, Right cycles speed.
    expect(row("left_replays", { mode: "lookback", panelOpen: false })).toEqual({
      back: { kind: "return_live", keepHidden: true },
      up: { kind: "open_menu" },
      down: { kind: "focus_save" },
      left: { kind: "rewind_10s", keepSpeed: true, keepHidden: true },
      right: { kind: "cycle_speed", keepHidden: true },
      ok: { kind: "toggle_pause", keepHidden: true },
    });

    // Button row and Just saved: Back returns to bare picture (does not jump straight to Live), Up opens menu.
    const dockExpected = {
      back: { kind: "exit_to_picture" },
      up: { kind: "open_menu" },
      down: { kind: "noop" },
      left: { kind: "move_button", direction: -1 },
      right: { kind: "move_button", direction: 1 },
      ok: { kind: "press_button" },
    };
    expect(row("left_replays", { mode: "lookback", panelOpen: true, focus: "dock" })).toEqual(dockExpected);
    expect(row("left_replays", { mode: "lookback", panelOpen: true, focus: "dock", justSaved: true })).toEqual(dockExpected);

    // Choose part: Back exits range to picture without saving (second Back goes to Live).
    expect(row("left_replays", { mode: "lookback", panelOpen: true, focus: "edge" })).toEqual({
      back: { kind: "exit_range_to_picture" },
      up: { kind: "next_edge" },
      down: { kind: "focus_save" },
      left: { kind: "nudge_edge", direction: -1 },
      right: { kind: "nudge_edge", direction: 1 },
      ok: { kind: "advance_edge" },
    });
  });

  test("Menu and Stop confirmation keys are consistent across all ways", () => {
    for (const way of ["as_now", "back_replays", "left_replays"] as const) {
      for (const layer of ["menu", "confirm"] as const) {
        expect(resolveMenuButton(way, layer, "back")).toEqual({ kind: "close" });
        expect(resolveMenuButton(way, layer, "up")).toEqual({ kind: "prev" });
        expect(resolveMenuButton(way, layer, "left")).toEqual({ kind: "prev" });
        expect(resolveMenuButton(way, layer, "down")).toEqual({ kind: "next" });
        expect(resolveMenuButton(way, layer, "right")).toEqual({ kind: "next" });
        expect(resolveMenuButton(way, layer, "ok")).toEqual({ kind: "select" });
      }
    }
  });

  test("Full-screen saved clip differs only in Back replays (rewind on Back, Clip menu on Up)", () => {
    // As now and Left replays are identical on full-screen clips.
    for (const way of ["as_now", "left_replays"] as const) {
      expect(clipRow(way, "picture")).toEqual({
        back: { kind: "exit_full_screen" },
        up: { kind: "focus_buttons" },
        down: { kind: "focus_buttons" },
        left: { kind: "prev_clip" },
        right: { kind: "next_clip" },
        ok: { kind: "toggle_play" },
      });
      expect(clipRow(way, "buttons")).toEqual({
        back: { kind: "exit_full_screen" },
        up: { kind: "focus_picture" },
        down: { kind: "noop" },
        left: { kind: "move_button", direction: -1 },
        right: { kind: "move_button", direction: 1 },
        ok: { kind: "press_button" },
      });
    }

    // Back replays: Back rewinds 10 s inside clip, Up opens Clip menu, Down goes to buttons.
    expect(clipRow("back_replays", "picture")).toEqual({
      back: { kind: "rewind_clip_10s" },
      up: { kind: "open_clip_menu" },
      down: { kind: "focus_buttons" },
      left: { kind: "prev_clip" },
      right: { kind: "next_clip" },
      ok: { kind: "toggle_play" },
    });
    expect(clipRow("back_replays", "buttons")).toEqual({
      back: { kind: "rewind_clip_10s" },
      up: { kind: "open_clip_menu" },
      down: { kind: "noop" },
      left: { kind: "move_button", direction: -1 },
      right: { kind: "move_button", direction: 1 },
      ok: { kind: "press_button" },
    });
    expect(clipRow("back_replays", "clip_menu")).toEqual({
      back: { kind: "close_clip_menu" },
      up: { kind: "move_button", direction: -1 },
      down: { kind: "move_button", direction: 1 },
      left: { kind: "move_button", direction: -1 },
      right: { kind: "move_button", direction: 1 },
      ok: { kind: "press_button" },
    });
  });

  test("Hints name the active buttons for each way and stay unchanged for As now", () => {
    expect(barePictureHint("as_now", true)).toBe("");
    expect(barePictureHint("back_replays", true)).toContain("Back rewinds 10 s");
    expect(barePictureHint("back_replays", false)).toContain("Right returns to Live");
    expect(barePictureHint("left_replays", true)).toContain("Left rewinds 10 s");
    expect(barePictureHint("left_replays", false)).toContain("Back returns to Live");

    expect(stageDockHint("as_now", undefined, { paused: false, live: true, length: " 6s", canAdjust: true }))
      .toBe("OK pauses. Up changes the clip, down goes to Save. Back twice opens the menu.");
    expect(stageDockHint("back_replays", "save", { paused: false, live: false, length: " 6s", canAdjust: true }))
      .toContain("Left chooses the part");
    expect(stageDockHint("back_replays", "choose", { paused: false, live: false, length: " 6s", canAdjust: true }))
      .toContain("OK chooses a part");
    expect(stageDockHint("left_replays", "save", { paused: false, live: false, length: " 6s", canAdjust: false }))
      .not.toContain("Left chooses");

    expect(justSavedHint("as_now", true)).toBe("OK goes back to Live. Up changes the clip.");
    expect(justSavedHint("back_replays", true)).toBe("OK goes back to Live. Left chooses a part.");
    expect(justSavedHint("back_replays", true, true)).toBe("OK chooses a part. Right goes to Live, up opens the menu.");

    expect(clipScreenHint("as_now", { inButtons: false, inClipMenu: false, problem: false, ended: false, playing: true, fromPage: false }))
      .toContain("Back shows all clips");
    expect(clipScreenHint("back_replays", { inButtons: false, inClipMenu: false, problem: false, ended: false, playing: true, fromPage: false }))
      .toContain("Back rewinds 10 s");
    expect(clipScreenHint("back_replays", { inButtons: false, inClipMenu: false, problem: false, ended: false, playing: true, fromPage: false }))
      .toContain("Up, then OK, shows all clips.");
    expect(clipScreenHint("back_replays", { inButtons: false, inClipMenu: false, problem: false, ended: false, playing: true, fromPage: true }))
      .toContain("Up, then OK, returns to the page.");
    expect(clipScreenHint("back_replays", { inButtons: false, inClipMenu: false, problem: false, ended: false, playing: true, fromPage: true }))
      .not.toContain("Up returns to the page");

    expect(menuHint(false)).toBe("Up or down moves, OK chooses. Back closes this menu.");
    expect(menuHint(true)).toBe("Right selects Stop. OK chooses. Back cancels.");
  });

  test("remoteButtons persists all three values in replay-settings.json and defaults to as_now", async () => {
    expect(startSettingValues.remoteButtons).toEqual(["as_now", "back_replays", "left_replays"]);
    const native = new NativeStartSettings();
    const portOf = (n: NativeStartSettings): StartSettingsPort => ({
      read: async () => parseStartSettingsReply(n.read()),
      set: async (name, value) => parseStartSettingsReply(n.set(name, value)),
    });
    const first = await openStartSettings(portOf(native));
    expect(first.get("remoteButtons")).toBe("as_now");
    for (const choice of ["back_replays", "left_replays", "as_now"] as const) {
      first.set("remoteButtons", choice);
      await new Promise(r => setTimeout(r, 10));
      native.boot();
      const reloaded = await openStartSettings(portOf(native));
      expect(reloaded.get("remoteButtons")).toBe(choice);
    }
  });
});
