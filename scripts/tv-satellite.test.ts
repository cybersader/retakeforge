import { describe, expect, test } from "bun:test";
import {
  computeTvSaveRange,
  createTvSatelliteController,
  resolveTvSatelliteKey,
  TV_IDLE_AUTO_RETURN_MS,
  TV_LEASE_TTL_MS,
  TV_NOMINAL_EXTRA_DELAY_MS,
  type TvPendingSaveIntent,
} from "../src/lib/tvSatelliteModel";

describe("TV Satellite 10-foot D-pad key resolution", () => {
  test("resolves video-focused D-pad and keyboard controls with repeat guards", () => {
    const base = { actionRowOpen: false, targetEditable: false };

    expect(resolveTvSatelliteKey({ key: " ", code: "Space" }, base)).toEqual({
      kind: "toggle_pause",
    });
    expect(resolveTvSatelliteKey({ key: "Enter", code: "Enter" }, base)).toEqual({
      kind: "toggle_pause",
    });
    expect(resolveTvSatelliteKey({ key: "ArrowLeft", code: "ArrowLeft" }, base)).toEqual({
      kind: "scrub_step",
      deltaMs: -1_000,
    });
    expect(
      resolveTvSatelliteKey({ key: "ArrowRight", code: "ArrowRight", repeat: true }, base),
    ).toEqual({
      kind: "scrub_step",
      deltaMs: 5_000,
    });
    expect(resolveTvSatelliteKey({ key: "ArrowUp", code: "ArrowUp" }, base)).toEqual({
      kind: "open_action_row",
    });
    expect(resolveTvSatelliteKey({ key: "ArrowDown", code: "ArrowDown" }, base)).toEqual({
      kind: "toggle_frames",
    });
    expect(resolveTvSatelliteKey({ key: "Escape", code: "Escape" }, base)).toEqual({
      kind: "return_live",
    });
    expect(resolveTvSatelliteKey({ key: "s", code: "KeyS" }, base)).toEqual({
      kind: "save_clip",
    });
    expect(resolveTvSatelliteKey({ key: "s", code: "KeyS", repeat: true }, base)).toBeNull();
    expect(
      resolveTvSatelliteKey({ key: "s", code: "KeyS" }, { actionRowOpen: false, targetEditable: true }),
    ).toBeNull();
  });

  test("action row captures arrows and Back closes row before returning to Live Delay", () => {
    const open = { actionRowOpen: true, targetEditable: false };

    expect(resolveTvSatelliteKey({ key: "ArrowRight", code: "ArrowRight" }, open)).toEqual({
      kind: "focus_move",
      delta: 1,
    });
    expect(resolveTvSatelliteKey({ key: "ArrowLeft", code: "ArrowLeft" }, open)).toEqual({
      kind: "focus_move",
      delta: -1,
    });
    expect(resolveTvSatelliteKey({ key: "Enter", code: "Enter" }, open)).toEqual({
      kind: "activate_focused",
    });
    expect(resolveTvSatelliteKey({ key: "Escape", code: "Escape" }, open)).toEqual({
      kind: "close_action_row",
    });
    expect(resolveTvSatelliteKey({ key: "s", code: "KeyS" }, open)).toEqual({
      kind: "save_clip",
    });
  });
});

describe("TV Satellite controller (independent Look-Back, 30s auto-return, Save, revoke & lease)", () => {
  test("tracks nominal delay (+3s headroom), runs independent Look-Back, and auto-returns after 30s idle", () => {
    const ctrl = createTvSatelliteController({
      configuredDelayMs: 12_000,
      initialEdgePtsMs: 100_000,
      initialOldestMs: 50_000,
    });

    const init = ctrl.getState();
    expect(init.nominalDelayMs).toBe(12_000 + TV_NOMINAL_EXTRA_DELAY_MS);
    expect(init.wallMs).toBe(88_000);
    expect(init.cursorMs).toBe(85_000);
    expect(init.mode).toBe("live_delay");

    // Rewind 10s enters Look-Back independently while Core edge advances by 2s.
    ctrl.dispatchAction({ kind: "rewind_10s" });
    expect(ctrl.getState().mode).toBe("look_back");
    expect(ctrl.getState().cursorMs).toBe(75_000);

    // Cycle speed to 0.5x and advance 2s: Core edge moves +2s, Satellite cursor moves +1s.
    ctrl.dispatchAction({ kind: "cycle_speed" });
    expect(ctrl.getState().speed).toBe(0.5);
    ctrl.tick(2_000, 102_000, 12_000, 52_000);
    expect(ctrl.getState().cursorMs).toBe(76_000);
    expect(ctrl.getState().mode).toBe("look_back");

    // Pause in Look-Back and let 30s idle timer expire -> auto-returns to Live Delay!
    ctrl.dispatchAction({ kind: "toggle_pause" });
    expect(ctrl.getState().paused).toBe(true);
    ctrl.tick(TV_IDLE_AUTO_RETURN_MS - 1_000, 131_000, 12_000, 81_000);
    expect(ctrl.getState().mode).toBe("look_back");
    ctrl.tick(1_000, 132_000, 12_000, 82_000);
    const after = ctrl.getState();
    expect(after.mode).toBe("live_delay");
    expect(after.paused).toBe(false);
    expect(after.speed).toBe(1);
    expect(after.cursorMs).toBe(117_000);
  });

  test("Save pins exact Satellite viewer range, keeps identical operationId on Check/Retry, and honors Expired", async () => {
    expect(computeTvSaveRange(75_000, 50_000, 88_000)).toEqual({
      startMs: 69_000,
      endMs: 75_000,
    });
    expect(computeTvSaveRange(52_000, 50_000, 88_000)).toEqual({
      startMs: 50_000,
      endMs: 52_000,
    });
    expect(computeTvSaveRange(50_500, 50_000, 88_000)).toBeNull();

    const ctrl = createTvSatelliteController({
      configuredDelayMs: 12_000,
      initialEdgePtsMs: 100_000,
      initialOldestMs: 50_000,
    });
    ctrl.dispatchAction({ kind: "rewind_10s" });
    expect(ctrl.getState().cursorMs).toBe(75_000);

    const seen: TvPendingSaveIntent[] = [];
    const r1 = await ctrl.triggerSave(intent => {
      seen.push(intent);
      return { kind: "unconfirmed" };
    });
    expect(r1.kind).toBe("unconfirmed");
    expect(seen[0].startMs).toBe(69_000);
    expect(seen[0].endMs).toBe(75_000);

    // Core advances 10s before retry: retry MUST keep exact original op_id & range!
    ctrl.tick(10_000, 110_000, 12_000, 60_000);
    const r2 = await ctrl.retryPendingSave(intent => {
      seen.push(intent);
      return { kind: "saved", durationMs: 6_000, reused: true };
    });
    expect(r2?.kind).toBe("saved");
    expect(seen[1].operationId).toBe(seen[0].operationId);
    expect(seen[1].startMs).toBe(69_000);
    expect(seen[1].endMs).toBe(75_000);

    // Without a person: busy, then free. A second press meanwhile keeps the first clip and makes no other.
    const auto: string[] = [];
    let turns = 0;
    const commit = (intent: TvPendingSaveIntent) => {
      auto.push(intent.operationId);
      return turns++ < 2 ? { kind: "busy" as const } : { kind: "saved" as const, durationMs: 6_000 };
    };
    ctrl.dispatchAction({ kind: "close_action_row" }); // Another key, so this is a new press.
    await ctrl.triggerSave(commit);
    expect(ctrl.getState().saveReceipt).toMatchObject({ kind: "rejected", message: "Still saving the clip. You do not need to do anything." });
    ctrl.dispatchAction({ kind: "rewind_10s" });
    ctrl.tick(4_000, 114_000, 12_000, 60_000);
    const idle = ctrl.getState().idleRemainingMs;
    expect(idle).toBeLessThan(30_000);
    await ctrl.retryPendingSave(() => ({ kind: "busy" }));
    expect(ctrl.getState().idleRemainingMs).toBe(idle); // Only a person's press starts the return timer again.
    const settled = ctrl.settlePendingSave(commit, { pause: () => 5 });
    await ctrl.triggerSave(commit);
    await settled;
    expect(ctrl.getState().saveReceipt.kind).toBe("saved");
    expect(new Set(auto).size).toBe(1);
    // The rewind came in between, so the next press is a new one, but the second half of a double press is not. A press after another key does.
    await ctrl.triggerSave(commit); await ctrl.triggerSave(commit);
    expect(new Set(auto).size).toBe(2);
    ctrl.dispatchAction({ kind: "toggle_frames" });
    await ctrl.triggerSave(() => ({ kind: "unconfirmed" }));
    await ctrl.settlePendingSave(() => ({ kind: "unconfirmed" }), { limitMs: 20, pause: () => 5 });
    expect(ctrl.getState().pendingSave).toBeNull();

    // It was refused, so the next press works at once.
    // Expired outcome never substitutes HDMI range.
    const rExp = await ctrl.triggerSave(() => ({ kind: "expired" }));
    expect(rExp.kind).toBe("expired");

    // Disabled allowSave rejects locally before calling commit.
    ctrl.setAllowSave(false);
    let called = false;
    const rDis = await ctrl.triggerSave(() => {
      called = true;
      return { kind: "saved" };
    });
    expect(called).toBe(false);
    expect(rDis.kind).toBe("rejected");
  });

  test("instant revocation, 2-second lease expiry, and 503 overload shedding fail closed and flush RAM", () => {
    const ctrl = createTvSatelliteController({
      configuredDelayMs: 12_000,
      initialEdgePtsMs: 100_000,
      initialOldestMs: 50_000,
    });
    ctrl.dispatchAction({ kind: "open_action_row" });
    ctrl.dispatchAction({ kind: "toggle_frames" });
    expect(ctrl.getState().actionRowOpen).toBe(true);
    expect(ctrl.getState().framesOpen).toBe(true);

    // Network partition expires 2s lease and flushes RAM.
    ctrl.setNetworkPartition(true);
    ctrl.tick(TV_LEASE_TTL_MS - 100, 101_900, 12_000, 51_900);
    expect(ctrl.getState().connection).toBe("connected");
    ctrl.tick(100, 102_000, 12_000, 52_000);
    expect(ctrl.getState().connection).toBe("lease_expired");
    expect(ctrl.getState().cursorMs).toBe(0);
    expect(ctrl.getState().ramFlushedCount).toBe(1);
    expect(ctrl.getState().actionRowOpen).toBe(false);
    expect(ctrl.getState().framesOpen).toBe(false);

    // Recovering LAN reacquires the moving delayed point (not backlog).
    ctrl.setNetworkPartition(false);
    ctrl.tick(500, 105_000, 12_000, 55_000);
    expect(ctrl.getState().connection).toBe("connected");
    expect(ctrl.getState().cursorMs).toBe(90_000);

    // Overload shedding (503) enters reconnecting and recovers to moving delayed point.
    ctrl.setOverloadShedding(true);
    expect(ctrl.getState().connection).toBe("reconnecting");
    ctrl.setOverloadShedding(false);
    expect(ctrl.getState().connection).toBe("connected");

    // Instant revocation blanks screen, flushes RAM, and ignores D-pad input.
    ctrl.revoke();
    const rev = ctrl.getState();
    expect(rev.connection).toBe("revoked");
    expect(rev.cursorMs).toBe(0);
    expect(rev.ramFlushedCount).toBe(2);
    ctrl.dispatchAction({ kind: "open_action_row" });
    expect(ctrl.getState().actionRowOpen).toBe(false);
  });
});
