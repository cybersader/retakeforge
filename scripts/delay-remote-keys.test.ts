import { describe, expect, test } from "bun:test";
import { createRoot } from "solid-js";
import saveGolden from "./fixtures/delay-save.json";
import playbackGolden from "./fixtures/delay-lookback.json";
import {
  canControlPublicStage,
  createRemoteActionDeduper,
  suppressedRemoteCodes,
  executeDelayRemoteAction,
  isEditableElement,
  isInteractiveElement,
  nextReplaySpeed,
  readDelayRemoteKeyContext,
  resolveDelayRemoteKey,
  type DelayRemoteKeyContext,
  type DelayRemoteKeyEvent,
  type DelayRemotePlayer,
} from "../src/lib/delayRemoteKeys";
import {
  createRoomSave,
  currentSaveRange,
  receiptMessage,
  shouldWatchSave,
  triggerRoomSave,
} from "../src/components/delay/SaveControl";
import { parseReply, type Reply, type ReplayRate, type Request } from "../src/types/delayLoop";
import type { SaveRequest } from "../src/types/save";
import {
  configurePhysicalRemoteGlobalShortcuts, getPhysicalRemoteGlobalPreference, listenPhysicalRemote, parsePhysicalRemoteEvent,
  parsePhysicalRemoteGlobalPreference, parsePhysicalRemoteGlobalReply, setPhysicalRemoteGlobalBindings,
} from "../src/ipc/physicalRemote";

const baseCtx: DelayRemoteKeyContext = {
  hudHidden: false,
  overlayOpen: false,
  targetEditable: false,
  targetInteractive: false,
};

const settle = () => new Promise<void>(resolve => setImmediate(resolve));

function makeElement(matchedSelectors: string[], isContentEditable = false): EventTarget {
  return {
    isContentEditable,
    closest(selector: string) {
      const parts = selector.split(",").map(s => s.trim());
      return parts.some(p => matchedSelectors.includes(p)) ? this : null;
    },
  } as unknown as EventTarget;
}

function makeFakeHandlers(initial?: {
  paused?: boolean;
  speed?: ReplayRate;
  frames?: boolean;
  saveResult?: boolean | Promise<boolean>;
}) {
  let paused = initial?.paused ?? false;
  let speed: ReplayRate = initial?.speed ?? 1;
  let frames = initial?.frames ?? false;
  const log: string[] = [];

  const player: DelayRemotePlayer = {
    paused: () => paused,
    speed: () => speed,
    frames: () => frames,
    rewind10s() { log.push("rewind_10s"); },
    togglePause() {
      paused = !paused;
      log.push(paused ? "pause" : "play");
    },
    setSpeed(rate) {
      speed = rate;
      log.push(`speed:${rate}`);
    },
    toggleFrames() {
      frames = !frames;
      log.push(frames ? "frames:open" : "frames:close");
    },
  };

  return {
    log,
    player,
    handlers: {
      player,
      move(deltaMs: number, immediate: boolean) { log.push(`move:${deltaMs}:${immediate}`); },
      backToLive() { log.push("return_live"); },
      back() { log.push("back"); },
      triggerSave() {
        log.push("save");
        return initial?.saveResult ?? true;
      },
      showHud() { log.push("show_hud"); },
    },
  };
}

describe("delayRemoteKeys pure key resolver", () => {
  test("maps all HID media, D-pad, keyboard, and waterproof clicker keys to Room TV actions", () => {
    const cases: [DelayRemoteKeyEvent, ReturnType<typeof resolveDelayRemoteKey>][] = [
      [{ key: "MediaPlayPause", code: "MediaPlayPause" }, { kind: "toggle_pause" }],
      [{ key: "MediaPlay", code: "MediaPlay" }, { kind: "play" }],
      [{ key: "MediaPause", code: "MediaPause" }, { kind: "pause" }],
      [{ key: " ", code: "Space" }, { kind: "toggle_pause" }],
      [{ key: "Enter", code: "Enter" }, { kind: "toggle_pause" }],
      [{ key: "Enter", code: "NumpadEnter" }, { kind: "toggle_pause" }],
      [{ key: "MediaRewind", code: "MediaRewind" }, { kind: "rewind_10s" }],
      [{ key: "j", code: "KeyJ" }, { kind: "rewind_10s" }],
      [{ key: "ArrowLeft", code: "ArrowLeft" }, { kind: "scrub", deltaMs: -1000 }],
      [{ key: "ArrowRight", code: "ArrowRight" }, { kind: "scrub", deltaMs: 1000 }],
      [{ key: "ArrowLeft", code: "ArrowLeft", shiftKey: true }, { kind: "scrub", deltaMs: -5000 }],
      [{ key: "ArrowRight", code: "ArrowRight", shiftKey: true }, { kind: "scrub", deltaMs: 5000 }],
      [{ key: "ArrowUp", code: "ArrowUp" }, { kind: "set_frames", open: true }],
      [{ key: "ArrowDown", code: "ArrowDown" }, { kind: "set_frames", open: false }],
      [{ key: "MediaFastForward", code: "MediaFastForward" }, { kind: "cycle_speed" }],
      [{ key: "v", code: "KeyV" }, { kind: "cycle_speed" }],
      [{ key: "End", code: "End" }, { kind: "return_live" }],
      [{ key: "Escape", code: "Escape" }, { kind: "back" }],
      [{ key: "BrowserBack", code: "BrowserBack" }, { kind: "back" }],
      [{ key: "GoBack", code: "" }, { kind: "back" }],
      [{ key: "Backspace", code: "Backspace" }, { kind: "back" }],
      [{ key: "Home", code: "Home" }, { kind: "jump_oldest" }],
      [{ key: "MediaRecord", code: "MediaRecord" }, { kind: "save" }],
      [{ key: "s", code: "KeyS" }, { kind: "save" }],
      [{ key: "F13", code: "F13" }, { kind: "save" }],
    ];
    for (const [event, expected] of cases) {
      expect(resolveDelayRemoteKey(event, baseCtx)).toEqual(expected);
    }
    expect(resolveDelayRemoteKey({ key: "F11", code: "F11" }, baseCtx)).toBeNull();
    expect(resolveDelayRemoteKey({ key: "Tab", code: "Tab" }, baseCtx)).toBeNull();
    expect(resolveDelayRemoteKey({ key: "a", code: "KeyA" }, baseCtx)).toBeNull();
  });

  test("Enter and Space yield to focused interactive controls (including Check / Retry while HUD is tucked) and toggle pause otherwise", () => {
    const enter: DelayRemoteKeyEvent = { key: "Enter", code: "Enter" };
    const space: DelayRemoteKeyEvent = { key: " ", code: "Space" };
    const mediaToggle: DelayRemoteKeyEvent = { key: "MediaPlayPause", code: "MediaPlayPause" };

    expect(resolveDelayRemoteKey(enter, { ...baseCtx, hudHidden: false, targetInteractive: true })).toBeNull();
    expect(resolveDelayRemoteKey(enter, { ...baseCtx, hudHidden: true, targetInteractive: true })).toBeNull();
    expect(resolveDelayRemoteKey(enter, { ...baseCtx, hudHidden: false, targetInteractive: false })).toEqual({ kind: "toggle_pause" });
    expect(resolveDelayRemoteKey(enter, { ...baseCtx, hudHidden: true, targetInteractive: false })).toEqual({ kind: "toggle_pause" });
    expect(resolveDelayRemoteKey(enter, { ...baseCtx, hudHidden: true, targetEditable: true })).toBeNull();

    expect(resolveDelayRemoteKey(space, { ...baseCtx, hudHidden: true, targetInteractive: true })).toBeNull();
    expect(resolveDelayRemoteKey(space, { ...baseCtx, targetInteractive: false })).toEqual({ kind: "toggle_pause" });
    expect(resolveDelayRemoteKey(mediaToggle, { ...baseCtx, targetInteractive: true })).toEqual({ kind: "toggle_pause" });
  });

  test("ignores modifier chords, defaultPrevented events, open overlays, and editable inputs", () => {
    const sampleEvents: DelayRemoteKeyEvent[] = [
      { key: "s", code: "KeyS" },
      { key: "MediaRecord", code: "MediaRecord" },
      { key: "F13", code: "F13" },
      { key: "Backspace", code: "Backspace" },
      { key: "BrowserBack", code: "BrowserBack" },
      { key: "Escape", code: "Escape" },
      { key: "Enter", code: "Enter" },
      { key: " ", code: "Space" },
      { key: "ArrowLeft", code: "ArrowLeft" },
    ];
    for (const event of sampleEvents) {
      expect(resolveDelayRemoteKey({ ...event, ctrlKey: true }, baseCtx)).toBeNull();
      expect(resolveDelayRemoteKey({ ...event, metaKey: true }, baseCtx)).toBeNull();
      expect(resolveDelayRemoteKey({ ...event, altKey: true }, baseCtx)).toBeNull();
      expect(resolveDelayRemoteKey({ ...event, defaultPrevented: true }, baseCtx)).toBeNull();
      expect(resolveDelayRemoteKey(event, { ...baseCtx, overlayOpen: true })).toBeNull();
      expect(resolveDelayRemoteKey(event, { ...baseCtx, targetEditable: true })).toBeNull();
    }
  });

  test("DOM context helpers classify editable, interactive, slider, data-overlay, and dialog[open] states", () => {
    expect(isEditableElement(makeElement(["input"]))).toBe(true);
    expect(isEditableElement(makeElement(["textarea"]))).toBe(true);
    expect(isEditableElement(makeElement(["select"]))).toBe(true);
    expect(isEditableElement(makeElement([], true))).toBe(true);
    expect(isEditableElement(makeElement(["button"]))).toBe(false);
    expect(isEditableElement(null)).toBe(false);

    expect(isInteractiveElement(makeElement(["button"]))).toBe(true);
    expect(isInteractiveElement(makeElement(["a[href]"]))).toBe(true);
    expect(isInteractiveElement(makeElement(['[role="button"]']))).toBe(true);
    expect(isInteractiveElement(makeElement(['[role="slider"]']))).toBe(false);

    const button = makeElement(["button"]);
    const overlayDoc = {
      activeElement: button as unknown as Element,
      querySelector: (selector: string) => (selector.includes("[data-overlay]") ? ({} as Element) : null),
    };
    expect(readDelayRemoteKeyContext({ target: null }, false, overlayDoc)).toEqual({
      hudHidden: false,
      overlayOpen: true,
      targetEditable: false,
      targetInteractive: true,
    });

    const dialogDoc = {
      activeElement: null,
      querySelector: (selector: string) => (selector.includes("dialog[open]") ? ({} as Element) : null),
    };
    expect(readDelayRemoteKeyContext({ target: null }, true, dialogDoc).overlayOpen).toBe(true);

    const slider = makeElement(['[role="slider"]']);
    const cleanDoc = {
      activeElement: slider as unknown as Element,
      querySelector: () => null,
    };
    expect(readDelayRemoteKeyContext({ target: slider }, true, cleanDoc)).toEqual({
      hudHidden: true,
      overlayOpen: false,
      targetEditable: false,
      targetInteractive: false,
    });
  });
});

describe("delayRemoteKeys execution semantics", () => {
  test("MediaPlay and MediaPause are strictly idempotent against paused()", () => {
    const playing = makeFakeHandlers({ paused: false });
    expect(executeDelayRemoteAction({ kind: "play" }, playing.handlers)).toBe(false);
    expect(playing.log).toEqual(["show_hud"]);

    expect(executeDelayRemoteAction({ kind: "pause" }, playing.handlers)).toBe(true);
    expect(playing.player.paused()).toBe(true);

    expect(executeDelayRemoteAction({ kind: "pause" }, playing.handlers)).toBe(false);
    expect(playing.player.paused()).toBe(true);

    expect(executeDelayRemoteAction({ kind: "play" }, playing.handlers)).toBe(true);
    expect(playing.player.paused()).toBe(false);
  });

  test("speed cycling loops cleanly through 1 -> 0.5 -> 0.25 -> 1", () => {
    expect(nextReplaySpeed(1)).toBe(0.5);
    expect(nextReplaySpeed(0.5)).toBe(0.25);
    expect(nextReplaySpeed(0.25)).toBe(1);

    const fake = makeFakeHandlers({ speed: 1 });
    for (const expected of [0.5, 0.25, 1, 0.5] as const) {
      executeDelayRemoteAction({ kind: "cycle_speed" }, fake.handlers);
      expect(fake.player.speed()).toBe(expected);
    }
  });

  test("ArrowUp/ArrowDown set filmstrip state idempotently, Home jumps oldest, and BrowserBack/Backspace return live", () => {
    const fake = makeFakeHandlers({ frames: false });
    executeDelayRemoteAction({ kind: "set_frames", open: false }, fake.handlers);
    executeDelayRemoteAction({ kind: "set_frames", open: true }, fake.handlers);
    executeDelayRemoteAction({ kind: "set_frames", open: true }, fake.handlers);
    executeDelayRemoteAction({ kind: "set_frames", open: false }, fake.handlers);
    executeDelayRemoteAction({ kind: "jump_oldest" }, fake.handlers);
    executeDelayRemoteAction({ kind: "return_live" }, fake.handlers);

    expect(fake.log).toEqual([
      "show_hud",
      "show_hud",
      "frames:open",
      "show_hud",
      "show_hud",
      "frames:close",
      "show_hud",
      `move:${-Number.MAX_SAFE_INTEGER}:true`,
      "show_hud",
      "return_live",
    ]);
  });

  test("repeat events continue scrubbing but suppress repeated toggles, speed cycles, and saves", () => {
    const fake = makeFakeHandlers();
    expect(executeDelayRemoteAction({ kind: "scrub", deltaMs: -1000 }, fake.handlers, { repeat: true })).toBe(true);
    expect(executeDelayRemoteAction({ kind: "toggle_pause" }, fake.handlers, { repeat: true })).toBe(false);
    expect(executeDelayRemoteAction({ kind: "cycle_speed" }, fake.handlers, { repeat: true })).toBe(false);
    expect(executeDelayRemoteAction({ kind: "save" }, fake.handlers, { repeat: true })).toBe(false);
    expect(fake.log).toEqual(["show_hud", "move:-1000:true", "show_hud", "show_hud"]);
  });

  test("blind Save stays tucked on success and wakes the HUD if Save cannot start", async () => {
    const okSync = makeFakeHandlers({ saveResult: true });
    expect(executeDelayRemoteAction({ kind: "save" }, okSync.handlers)).toBe(true);
    expect(okSync.log).toEqual(["save"]);

    const failSync = makeFakeHandlers({ saveResult: false });
    expect(executeDelayRemoteAction({ kind: "save" }, failSync.handlers)).toBe(false);
    expect(failSync.log).toEqual(["save", "show_hud"]);

    const okAsync = makeFakeHandlers({ saveResult: Promise.resolve(true) });
    expect(executeDelayRemoteAction({ kind: "save" }, okAsync.handlers)).toBe(true);
    await settle();
    expect(okAsync.log).toEqual(["save"]);

    const failAsync = makeFakeHandlers({ saveResult: Promise.resolve(false) });
    expect(executeDelayRemoteAction({ kind: "save" }, failAsync.handlers)).toBe(true);
    await settle();
    expect(failAsync.log).toEqual(["save", "show_hud"]);
  });
});

describe("on-demand blind Save while HUD is tucked", () => {
  const [, , , readyReply, savedReply] = saveGolden.replies;
  const replay = parseReply(playbackGolden.replies[1]) as Extract<Reply, { kind: "replay_window" }>;
  const peek = parseReply(playbackGolden.replies[0]) as Extract<Reply, { kind: "replay_bounds" }>;
  const livePlan = { ...replay.plan!, planned_target_ms: 22000 };
  const liveSnapshot: Reply = {
    kind: "snapshot",
    mode: "stage",
    configured_delay_ms: 12000,
    target: peek.target,
    node_ms: 1,
    edge_pts_ms: 34000,
    edge_arrival_ms: 1,
    completed_start_ms: 33000,
    consecutive_underruns: 0,
    buffer_sufficient: true,
    state: { kind: "ready", plan: livePlan },
  };

  test("shouldWatchSave disables background bounds polling while HUD is tucked", () => {
    expect(shouldWatchSave(false, { shield: () => false }, { kind: "idle" })).toBe(true);
    expect(shouldWatchSave(true, { shield: () => false }, { kind: "idle" })).toBe(false);
    expect(shouldWatchSave(false, { shield: () => true }, { kind: "idle" })).toBe(false);
    expect(shouldWatchSave(false, { shield: () => false }, { kind: "hidden" })).toBe(false);
  });

  test("tucked Live Delay sends zero background replay_bounds calls, then peeks once on MediaRecord/KeyS/F13 Save", async () => {
    for (const hotkey of [
      { key: "MediaRecord", code: "MediaRecord" },
      { key: "s", code: "KeyS" },
      { key: "F13", code: "F13" },
    ]) {
      let dispose!: () => void;
      let boundsPeeks = 0;
      const saveRequests: SaveRequest[] = [];
      let resolveSave!: (value: unknown) => void;
      const room = createRoot(d => {
        dispose = d;
        return createRoomSave(
          {
            async step(req: Request): Promise<Reply> {
              if (req.op === "replay_bounds") {
                boundsPeeks++;
                return peek;
              }
              if (req.op === "query") return liveSnapshot;
              return replay;
            },
          },
          () => true,
          async req => {
            saveRequests.push(req);
            if (req.op === "describe") return readyReply;
            return new Promise(r => { resolveSave = r; });
          },
        );
      });

      try {
        await room.client.describe();
        expect(room.state().kind).toBe("idle");

        let shielded = false;
        let mode: "live" | "entering" | "replay" | "returning" = "live";
        const player = {
          shield: () => shielded,
          mode: () => mode,
          cursor: () => 0,
          paused: () => false,
          speed: () => 1 as ReplayRate,
          frames: () => false,
          rewind10s: () => {},
          togglePause: () => {},
          setSpeed: () => {},
          toggleFrames: () => {},
        };

        // HUD tucked: watch is false and multiple live queries trigger zero replay_bounds RPCs.
        room.watch(shouldWatchSave(true, player, room.state()));
        await room.playbackPort.step({ op: "query", target: peek.target });
        await room.playbackPort.step({ op: "query", target: peek.target });
        await settle();
        expect(boundsPeeks).toBe(0);
        expect(room.source()).toBeUndefined();

        let hudWoken = false;
        const action = resolveDelayRemoteKey(hotkey, { ...baseCtx, hudHidden: true });
        expect(action).toEqual({ kind: "save" });

        const started = executeDelayRemoteAction(action!, {
          player,
          move: () => {},
          backToLive: () => {},
          back: () => {},
          triggerSave: () => triggerRoomSave(room, player),
          showHud: () => { hudWoken = true; },
        });
        expect(started).toBe(true);
        // Immediate double-press while on-demand peek is in flight is ignored.
        expect(triggerRoomSave(room, player)).toBe(false);

        await settle();
        await settle();
        expect(boundsPeeks).toBe(1);
        expect(hudWoken).toBe(false);
        expect(room.state().kind).toBe("saving");
        expect(receiptMessage(room.state(), room.continuity())).toBe("Saving clip...");

        // Duplicate press while saving cannot trigger a second save.
        expect(triggerRoomSave(room, player)).toBe(false);

        const saveCall = saveRequests.find(r => r.op === "save");
        expect(saveCall).toBeDefined();
        expect(saveCall).toMatchObject({ start_ms: 15000, end_ms: 21000, source_mode: "live_delay" });

        resolveSave({
          ...savedReply,
          operation_id: saveCall!.op === "save" ? saveCall!.operation_id : "",
          requested_start_ms: 15000,
          requested_end_ms: 21000,
          actual_start_ms: 15000,
          actual_end_ms: 21000,
          duration_ms: 6000,
        });
        await settle();
        expect(room.state().kind).toBe("saved");
        expect(receiptMessage(room.state(), room.continuity())).toMatch(/^Saved clip, \d+(\.\d)?s$/);

        // Pressing Save again while state is "saved" is allowed (matches the Save button).
        const secondSave = triggerRoomSave(room, player);
        expect(secondSave).toBeInstanceOf(Promise);
        expect(await secondSave).toBe(true);
        expect(boundsPeeks).toBe(2);
        await settle();
        const secondCall = saveRequests.filter(r => r.op === "save")[1];
        resolveSave({
          ...savedReply,
          operation_id: secondCall!.op === "save" ? secondCall!.operation_id : "",
          requested_start_ms: 15000,
          requested_end_ms: 21000,
          actual_start_ms: 15000,
          actual_end_ms: 21000,
          duration_ms: 6000,
        });
        await settle();
        expect(room.state().kind).toBe("saved");

        // During entering/returning or shielded playback, blind Save returns false and wakes the HUD.
        for (const blocked of [
          () => { mode = "entering"; shielded = false; },
          () => { mode = "returning"; shielded = false; },
          () => { mode = "live"; shielded = true; },
        ]) {
          blocked();
          hudWoken = false;
          const ok = executeDelayRemoteAction({ kind: "save" }, {
            player,
            move: () => {},
            backToLive: () => {},
            back: () => {},
            triggerSave: () => triggerRoomSave(room, player),
            showHud: () => { hudWoken = true; },
          });
          expect(ok).toBe(false);
          expect(hudWoken).toBe(true);
        }
      } finally {
        dispose();
      }
    }
  });

  test("tucked Look-Back blind Save uses cached replay bounds (0 extra RPCs) and wakes HUD on Retry", async () => {
    let dispose!: () => void;
    let boundsPeeks = 0;
    const room = createRoot(d => {
      dispose = d;
      return createRoomSave(
        {
          async step(req: Request): Promise<Reply> {
            if (req.op === "replay_bounds") {
              boundsPeeks++;
              return peek;
            }
            if (req.op === "look_back" || req.op === "replay_window") return replay;
            return liveSnapshot;
          },
        },
        () => true,
        async req => {
          if (req.op === "describe") return readyReply;
          throw new Error("IPC timeout");
        },
      );
    });

    try {
      await room.client.describe();
      const player = {
        shield: () => false,
        mode: () => "replay" as const,
        cursor: () => 18000,
        paused: () => false,
        speed: () => 1 as ReplayRate,
        frames: () => false,
        rewind10s: () => {},
        togglePause: () => {},
        setSpeed: () => {},
        toggleFrames: () => {},
      };
      room.watch(shouldWatchSave(true, player, room.state()));
      await room.playbackPort.step(playbackGolden.requests[1] as Request);
      await settle();

      expect(currentSaveRange(room, player)).toBeUndefined();
      const triggered = await triggerRoomSave(room, player);
      expect(triggered).toBe(true);
      expect(boundsPeeks).toBe(0);
      await settle();
      await settle();
      expect(room.state().kind).toBe("retry");
      expect(receiptMessage(room.state(), room.continuity())).toBe("Checking if the clip was saved");

      let hudWoken = false;
      const retryBlocked = executeDelayRemoteAction({ kind: "save" }, {
        player,
        move: () => {},
        backToLive: () => {},
        back: () => {},
        triggerSave: () => triggerRoomSave(room, player),
        showHud: () => { hudWoken = true; },
      });
      expect(retryBlocked).toBe(false);
      expect(hudWoken).toBe(true);
    } finally {
      dispose();
    }
  });
});

describe("focus-independent Room TV remote", () => {
  const row = {
    id: "replay.F13", accelerator: "F13", ok: true, error: null, backend: "portal" as const,
    triggerDescription: "F13", configurable: true,
  };
  const event = {
    seq: 1, source: "global_shortcut", action: { kind: "save" }, repeat: false, monotonic_ms: 52,
  };

  test("only successful bindings suppress focused key or code; denied and D-pad keys stay usable", () => {
    const suppressedCodes = suppressedRemoteCodes([
      row, { ...row, id: "replay.MediaRecord", accelerator: "MediaRecord" },
      { ...row, id: "replay.MediaRewind", accelerator: "MediaRewind", ok: false },
    ]);
    const ctx = { ...baseCtx, suppressedCodes };
    expect(resolveDelayRemoteKey({ key: "F13", code: "" }, ctx)).toBeNull();
    expect(resolveDelayRemoteKey({ key: "Unidentified", code: "MediaRecord" }, ctx)).toBeNull();
    expect(resolveDelayRemoteKey({ key: "MediaRewind", code: "" }, ctx)).toEqual({ kind: "rewind_10s" });
    expect(resolveDelayRemoteKey({ key: "ArrowLeft", code: "" }, ctx)).toEqual({ kind: "scrub", deltaMs: -1000 });
    expect(resolveDelayRemoteKey({ key: "s", code: "KeyS" }, ctx)).toEqual({ kind: "save" });
    expect(resolveDelayRemoteKey({ key: "F13", code: "" }, { ...ctx, suppressedCodes: suppressedRemoteCodes([]) }))
      .toEqual({ kind: "save" });
  });

  test("drops cross-source pairs in either order through 120 ms, but not rapid taps or scrub repeats", () => {
    const accept = createRemoteActionDeduper();
    const toggle = { kind: "toggle_pause" } as const;
    expect(accept(toggle, "global_shortcut", 0)).toBe(true);
    expect(accept({ kind: "save" }, "dom", 50)).toBe(true);
    expect(accept(toggle, "dom", 120)).toBe(false);
    expect(accept(toggle, "dom", 130)).toBe(true);
    expect(accept(toggle, "global_shortcut", 140)).toBe(false);
    expect(accept(toggle, "dom", 150)).toBe(true);
    expect(accept(toggle, "dom", 151)).toBe(true);
    expect(accept(toggle, "global_shortcut", 272)).toBe(true);
    expect(accept(toggle, "global_shortcut", 273)).toBe(true);
    const scrub = { kind: "scrub", deltaMs: 1000 } as const;
    expect(accept(scrub, "global_shortcut", 300)).toBe(true);
    expect(accept(scrub, "dom", 301)).toBe(true);
    expect(accept(scrub, "dom", 302)).toBe(true);
  });

  test("only an unshielded playing public stage can receive physical actions", async () => {
    const player = { shield: () => false };
    expect(canControlPublicStage("playing", player, false)).toBe(true);
    expect(canControlPublicStage("warming", player, false)).toBe(false);
    expect(canControlPublicStage("playing", undefined, false)).toBe(false);
    expect(canControlPublicStage("playing", player, true)).toBe(false);
    expect(canControlPublicStage("playing", { shield: () => true }, false)).toBe(false);
    expect(canControlPublicStage("playing", player, false, true)).toBe(false);

    // Simulate LookBackOverlay physical dispatch with Settings / Pairing / Review overlays toggled.
    const fake = makeFakeHandlers();
    const accept = createRemoteActionDeduper();
    let settingsOpen = false, pairingOpen = false, reviewing = false;
    const canUsePhysical = () => canControlPublicStage("playing", player, reviewing, settingsOpen || pairingOpen);
    const dispatch = (action: { kind: "toggle_pause" | "save" }, nowMs: number) => {
      if (!canUsePhysical() || !accept(action, "global_shortcut", nowMs)) return false;
      return executeDelayRemoteAction(action, fake.handlers);
    };
    settingsOpen = true;
    expect(dispatch({ kind: "toggle_pause" }, 10)).toBe(false);
    expect(dispatch({ kind: "save" }, 20)).toBe(false);
    settingsOpen = false;
    pairingOpen = true;
    expect(dispatch({ kind: "toggle_pause" }, 30)).toBe(false);
    pairingOpen = false;
    reviewing = true;
    expect(dispatch({ kind: "save" }, 40)).toBe(false);
    reviewing = false;
    expect(dispatch({ kind: "toggle_pause" }, 50)).toBe(true);
    expect(fake.log).toEqual(["show_hud", "pause"]);

    const stageSrc = await Bun.file(new URL("../src/components/delay/DelayStage.tsx", import.meta.url)).text();
    expect(stageSrc).toContain("canControl={canUsePhysicalInput}");
    expect(stageSrc).toContain("settingsOpen() || pairingSheetOpen() || issueSheetOpen() || updateSheetOpen() || moreMenuOpen()");
  });

  test("accepts exactly the public wire shapes and rejects private or malformed events", () => {
    for (const action of [
      ...["toggle_pause", "play", "pause", "rewind_10s", "jump_oldest", "return_live", "cycle_speed", "save"].map(kind => ({ kind })),
      { kind: "scrub", delta_ms: -1000 }, { kind: "set_frames", open: true },
    ]) expect(parsePhysicalRemoteEvent({ ...event, action }).action).toEqual(action);
    for (const invalid of [
      null, { ...event, source: "dom" }, { ...event, repeat: 1 }, { ...event, seq: -1 },
      { ...event, monotonic_ms: Number.MAX_SAFE_INTEGER + 1 }, { ...event, secret: true },
      ...[{ kind: "capture.pause" }, { kind: "review_step" }, { kind: "save", path: "private" },
        { kind: "scrub", delta_ms: 2147483648 }, { kind: "scrub", deltaMs: 1000 }, { kind: "scrub", delta_ms: 1.5 },
        { kind: "set_frames", open: 1 }].map(action => ({ ...event, action })),
    ]) expect(() => parsePhysicalRemoteEvent(invalid)).toThrow();
    const reply = { enabled: true, backend: "portal", configurable: true, results: [row] };
    expect(parsePhysicalRemoteGlobalReply(reply)).toEqual(reply);
    expect(() => parsePhysicalRemoteGlobalReply({ ...reply, extra: 1 })).toThrow();
    for (const invalid of [{ ...row, ok: 1 }, { ...row, id: "capture.pause" }, { ...row, extra: true },
      { ...row, accelerator: "Space", id: "replay.Space" }]) {
      expect(() => parsePhysicalRemoteGlobalReply({ ...reply, results: [invalid] })).toThrow();
    }
  });

  test("global remote preference accepts only one enabled boolean", () => {
    for (const enabled of [true, false]) {
      expect(parsePhysicalRemoteGlobalPreference({ enabled })).toEqual({ enabled });
    }
    for (const invalid of [null, [], {}, true, { enabled: 1 }, { enabled: "false" }, { enabled: null },
      { enabled: true, extra: false }, { version: 1, global_remote_enabled: true }]) {
      expect(() => parsePhysicalRemoteGlobalPreference(invalid)).toThrow();
    }
  });

  test("browser fixtures never request native bindings or listen for native commands", async () => {
    expect(await getPhysicalRemoteGlobalPreference()).toEqual({ enabled: false });
    expect(await setPhysicalRemoteGlobalBindings({ enabled: true })).toEqual({
      enabled: false, backend: "none", configurable: false, results: [],
    });
    await configurePhysicalRemoteGlobalShortcuts();
    const stop = await listenPhysicalRemote(() => { throw new Error("unexpected event"); }, () => {});
    stop();
  });
});
