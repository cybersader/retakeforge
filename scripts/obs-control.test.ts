import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { obsControlCommands, OBS_SCENE_SLOT_COUNT } from "../src/context/ObsControlProvider";
import type { CommandInvocation } from "../src/lib/commands";
import {
  assignSceneSlot,
  resolveSceneSlot,
  sceneSlotConfig,
  setSceneSlotMode,
} from "../src/lib/sceneSlots";
import {
  isLinuxPlatform,
  obsActionFailure,
  obsChipPresentation,
  obsChipTone,
  obsLocalTargetCopy,
  obsLocalTargetPresentation,
} from "../src/lib/obsPresentation";
import {
  OFFLINE_OBS_STATUS,
  ObsOperationController,
  type ObsControlApi,
  type ObsControlClient,
  type ObsStatus,
} from "../src/lib/useObsControl";

function deferred() {
  let resolve!: () => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<void>((done, fail) => { resolve = done; reject = fail; });
  return { promise, resolve, reject };
}

/** Let settlement handlers, their recovery status read, and its timers all run. */
async function flush(ticks = 10) {
  for (let i = 0; i < ticks; i++) await new Promise((done) => setTimeout(done, 0));
}

class FakeObsClient implements ObsControlClient {
  state: ObsStatus = { ...OFFLINE_OBS_STATUS, connected: true };
  mutations: string[] = [];
  statusCalls = 0;
  gate?: Promise<void>;
  pointGate?: Promise<void>;
  /** Per-call status gates, indexed by issue order, so reads can answer out of order. */
  statusGates: Array<Promise<void> | undefined> = [];
  failStatusAfter?: number;
  mutationError?: Error;
  applyBeforeError = false;

  async status(): Promise<ObsStatus> {
    const index = this.statusCalls;
    this.statusCalls += 1;
    if (this.failStatusAfter != null && this.statusCalls > this.failStatusAfter) {
      throw new Error("status unavailable");
    }
    const held = this.statusGates[index];
    if (held) await held;
    return { ...this.state };
  }

  async mutate(command: string): Promise<void> {
    this.mutations.push(command);
    if (this.gate) await this.gate;
    if (this.applyBeforeError) this.apply(command);
    if (this.mutationError) throw this.mutationError;
    this.apply(command);
  }

  async launch(): Promise<string> {
    return "fake-obs";
  }

  async pointStreamToLocal(): Promise<void> {
    this.mutations.push("obs_point_stream_to_local");
    if (this.pointGate) await this.pointGate;
    this.state.streaming = true;
  }

  async listScenes() {
    return { scenes: [], current: null };
  }

  async switchScene(scene: string): Promise<void> {
    this.mutations.push(`obs_switch_scene:${scene}`);
  }

  private apply(command: string) {
    if (command === "obs_start_stream") this.state.streaming = true;
    if (command === "obs_stop_stream") this.state.streaming = false;
    if (command === "obs_start_record") this.state.recording = true;
    if (command === "obs_stop_record") this.state.recording = false;
    if (command === "obs_start_virtual_cam") this.state.virtual_cam = true;
    if (command === "obs_stop_virtual_cam") this.state.virtual_cam = false;
  }
}

function controller(client: FakeObsClient, patch: Partial<ConstructorParameters<typeof ObsOperationController>[0]> = {}) {
  const errors: string[] = [];
  const pending: string[] = [];
  const value = new ObsOperationController({
    client,
    password: () => null,
    reconcileDelaysMs: [0],
    mutationTimeoutMs: 20,
    statusTimeoutMs: 20,
    sleep: async () => undefined,
    onError: (resource, error) => { if (error) errors.push(`${resource}:${error}`); },
    onPending: (resource, active) => pending.push(`${resource}:${active}`),
    ...patch,
  });
  return { value, errors, pending };
}

function apiFor(value: ObsOperationController): ObsControlApi {
  return {
    status: () => value.status(),
    statusKnown: () => value.statusKnown(),
    password: () => "",
    setPassword: () => undefined,
    path: () => "",
    choosePath: async () => undefined,
    clearPath: async () => undefined,
    pending: (resource) => value.pending(resource),
    uncertain: (resource) => value.uncertain(resource),
    actionError: () => null,
    dismissError: () => undefined,
    scenes: () => [],
    currentScene: () => null,
    switchScene: async () => "changed" as const,
    sceneSwitchPending: () => false,
    commandStatus: (resource) => value.pending(resource)
      ? { available: false, reason: "pending" }
      : { available: true },
    launch: async () => undefined,
    refresh: () => value.refresh(),
    startStream: () => value.request("stream", "start"),
    stopStream: () => value.request("stream", "stop"),
    toggleStream: () => value.request("stream", "toggle"),
    startRecord: () => value.request("record", "start"),
    stopRecord: () => value.request("record", "stop"),
    toggleRecord: () => value.request("record", "toggle"),
    startVirtualCam: () => value.request("vcam", "start"),
    stopVirtualCam: () => value.request("vcam", "stop"),
    toggleVirtualCam: () => value.request("vcam", "toggle"),
    pointStreamToLocal: (port) => value.pointStreamToLocal(port),
  };
}

describe("shared OBS operation controller", () => {
  test("button and command paths share one opposing-operation lock and drop repeats", async () => {
    const client = new FakeObsClient();
    const gate = deferred();
    client.gate = gate.promise;
    const { value, pending } = controller(client);
    const api = apiFor(value);
    const toggleCommand = obsControlCommands(api).find((command) => command.id === "obs.stream.toggle")!;

    const buttonOperation = api.startStream();
    for (let attempt = 0; attempt < 10 && client.mutations.length === 0; attempt++) {
      await Promise.resolve();
    }
    expect(client.mutations).toEqual(["obs_start_stream"]);
    expect(toggleCommand.availability?.({ source: "settings" })).toBe(false);
    expect(toggleCommand.disabledReason?.({ source: "settings" })).toBe("pending");
    const commandOperation = toggleCommand.run({ source: "global" });
    const repeatedButton = api.stopStream();
    await commandOperation;
    expect(await repeatedButton).toBe("dropped");

    gate.resolve();
    expect(await buttonOperation).toBe("changed");
    expect(pending).toEqual(["stream:true", "stream:false"]);
  });

  test("explicit start and stop are idempotent after a fresh status read", async () => {
    const client = new FakeObsClient();
    client.state.streaming = true;
    const { value } = controller(client);
    expect(await value.request("stream", "start")).toBe("noop");
    expect(client.mutations).toEqual([]);
    expect(await value.request("stream", "stop")).toBe("changed");
    expect(client.mutations).toEqual(["obs_stop_stream"]);
    expect(await value.request("stream", "stop")).toBe("noop");
  });

  test("toggles always compute from freshly reconciled backend state", async () => {
    const client = new FakeObsClient();
    const { value } = controller(client);
    expect(await value.request("record", "toggle")).toBe("changed");
    expect(client.mutations).toEqual(["obs_start_record"]);

    client.state.recording = false;
    expect(await value.request("record", "toggle")).toBe("changed");
    expect(client.mutations).toEqual(["obs_start_record", "obs_start_record"]);
  });

  test("disconnected or stale preflight reports an error without mutating", async () => {
    const disconnected = new FakeObsClient();
    disconnected.state = { ...OFFLINE_OBS_STATUS, error: "OBS offline" };
    const first = controller(disconnected);
    await expect(first.value.request("vcam", "toggle")).rejects.toThrow("OBS offline");
    expect(disconnected.mutations).toEqual([]);
    expect(first.errors.at(-1)).toContain("OBS offline");

    const stale = new FakeObsClient();
    stale.failStatusAfter = 0;
    const second = controller(stale);
    await expect(second.value.request("stream", "toggle")).rejects.toThrow("Could not refresh");
    expect(stale.mutations).toEqual([]);
  });

  test("a mutation error is accepted only when status reconciliation proves the target", async () => {
    const client = new FakeObsClient();
    client.mutationError = new Error("transport closed");
    client.applyBeforeError = true;
    const { value } = controller(client);
    expect(await value.request("vcam", "start")).toBe("changed");
    expect(value.status().virtual_cam).toBe(true);
  });

  test("timeout plus failed reconciliation stays uncertain and never blind-retries", async () => {
    const client = new FakeObsClient();
    client.gate = new Promise<void>(() => undefined);
    client.failStatusAfter = 1;
    const { value } = controller(client, { mutationTimeoutMs: 1, statusTimeoutMs: 1 });
    await expect(value.request("stream", "start")).rejects.toThrow();
    expect(value.uncertain("stream")).toBe(true);
    expect(client.mutations).toEqual(["obs_start_stream"]);

    // The frontend wait ended; the request did not. A second attempt is dropped at the lock
    // instead of reaching OBS, and never reaches the preflight that used to release it.
    expect(await value.request("stream", "start")).toBe("dropped");
    expect(client.mutations).toEqual(["obs_start_stream"]);
  });

  test("a request outliving its timeout keeps the resource held against healthy status reads", async () => {
    const client = new FakeObsClient();
    const gate = deferred();
    client.gate = gate.promise;
    const { value } = controller(client, { mutationTimeoutMs: 1 });

    await expect(value.request("stream", "start")).rejects.toThrow("still outstanding");
    expect(client.mutations).toEqual(["obs_start_stream"]);
    expect(value.held("stream")).toBe(true);
    expect(value.uncertain("stream")).toBe(true);
    expect(value.pending("stream")).toBe(false);
    expect(value.heldReason("stream")).toContain("obs_start_stream");
    expect(value.held("record")).toBe(false);

    // A healthy connected status still reporting the old value is not permission to mutate.
    expect(await value.refresh()).toMatchObject({ connected: true, streaming: false });
    expect(await value.request("stream", "start")).toBe("dropped");
    expect(await value.request("stream", "stop")).toBe("dropped");
    expect(client.mutations).toEqual(["obs_start_stream"]);

    // Neither is an externally observed matching target: it is evidence about OBS, not proof
    // that this outstanding request finished.
    client.state.streaming = true;
    await value.refresh();
    expect(value.held("stream")).toBe(true);
    expect(value.uncertain("stream")).toBe(true);
    expect(await value.request("stream", "stop")).toBe("dropped");
    expect(client.mutations).toEqual(["obs_start_stream"]);

    // Settlement is the only release, and a connected read afterwards recovers the resource.
    gate.resolve();
    await flush();
    expect(value.held("stream")).toBe(false);
    expect(value.uncertain("stream")).toBe(false);
    expect(await value.request("stream", "stop")).toBe("changed");
    expect(client.mutations).toEqual(["obs_start_stream", "obs_stop_stream"]);
  });

  test("a timed-out point-to-local request holds the same per-resource stream lock", async () => {
    const client = new FakeObsClient();
    const gate = deferred();
    client.pointGate = gate.promise;
    const { value } = controller(client, { mutationTimeoutMs: 1 });

    await expect(value.pointStreamToLocal(1935)).rejects.toThrow("still outstanding");
    expect(value.held("stream")).toBe(true);
    expect(await value.request("stream", "stop")).toBe("dropped");
    expect(await value.request("stream", "toggle")).toBe("dropped");
    expect(await value.pointStreamToLocal(1935)).toBe("dropped");
    expect(client.mutations).toEqual(["obs_point_stream_to_local"]);
    expect(await value.request("record", "start")).toBe("changed");

    gate.resolve();
    await flush();
    expect(value.held("stream")).toBe(false);
  });

  test("a poll issued before settlement cannot clear the uncertainty that settlement creates", async () => {
    const client = new FakeObsClient();
    const mutationGate = deferred();
    const stalePoll = deferred();
    const recoveryRead = deferred();
    client.gate = mutationGate.promise;
    // Status read 0 is the action preflight. Read 1 is the routine poll held open across
    // settlement, and it answers BEFORE read 2, the recovery read chained after settlement.
    client.statusGates[1] = stalePoll.promise;
    client.statusGates[2] = recoveryRead.promise;
    const { value } = controller(client, { mutationTimeoutMs: 1, statusTimeoutMs: 0 });

    await expect(value.request("stream", "start")).rejects.toThrow("still outstanding");
    expect(value.held("stream")).toBe(true);
    expect(client.statusCalls).toBe(1);

    // A routine poll goes out while the request is still outstanding.
    const poll = value.refresh().catch(() => undefined);
    await flush(3);
    expect(client.statusCalls).toBe(2);

    // The outstanding request settles: the hold becomes uncertainty.
    mutationGate.resolve();
    await flush(3);
    expect(value.held("stream")).toBe(false);
    expect(value.uncertain("stream")).toBe(true);

    // The pre-settlement poll answers first. It describes the state before the change, so it
    // cannot speak to the uncertainty the change created.
    stalePoll.resolve();
    await poll;
    await flush(3);
    expect(client.statusCalls).toBe(3);
    expect(value.uncertain("stream")).toBe(true);

    // The read issued after settlement is the one allowed to settle it.
    recoveryRead.resolve();
    await flush(4);
    expect(value.uncertain("stream")).toBe(false);
    expect(client.mutations).toEqual(["obs_start_stream"]);
  });

  test("a held request that later rejects releases the hold and recovers definitively", async () => {
    const client = new FakeObsClient();
    const gate = deferred();
    client.gate = gate.promise;
    const holds: string[] = [];
    const { value } = controller(client, {
      mutationTimeoutMs: 1,
      onHold: (resource, held) => holds.push(`${resource}:${held}`),
    });

    await expect(value.request("record", "start")).rejects.toThrow("still outstanding");
    expect(value.held("record")).toBe(true);
    expect(await value.request("record", "start")).toBe("dropped");

    // OBS finally answers with a definitive failure.
    gate.reject(new Error("obs refused"));
    await flush();
    expect(value.held("record")).toBe(false);
    expect(holds).toEqual(["record:true", "record:false"]);
    expect(value.uncertain("record")).toBe(false);
    expect(client.mutations).toEqual(["obs_start_record"]);

    const retryGate = deferred();
    retryGate.resolve();
    client.gate = retryGate.promise;
    expect(await value.request("record", "start")).toBe("changed");
    expect(client.mutations).toEqual(["obs_start_record", "obs_start_record"]);
  });

  test("a settled failure is uncertain, not held, and recovers from a connected status read", async () => {
    const client = new FakeObsClient();
    client.mutationError = new Error("transport closed");
    client.failStatusAfter = 1;
    const { value } = controller(client);

    await expect(value.request("record", "start")).rejects.toThrow("transport closed");
    expect(value.held("record")).toBe(false);
    expect(value.uncertain("record")).toBe(true);
    expect(client.mutations).toEqual(["obs_start_record"]);

    client.failStatusAfter = undefined;
    client.mutationError = undefined;
    await value.refresh();
    expect(value.uncertain("record")).toBe(false);
    expect(await value.request("record", "start")).toBe("changed");
    expect(client.mutations).toEqual(["obs_start_record", "obs_start_record"]);
  });

  test("a failed start whose target OBS later reaches on a status read clears the error", async () => {
    const client = new FakeObsClient();
    // OBS rejects the mutation outright (no state change), so reconciliation cannot confirm:
    // the action reports a failure whose text would otherwise never leave the screen.
    client.mutationError = new Error("OBS refused: stream did not start");
    // The helper records only real errors; this test also needs to see the null clear.
    const clearEvents: string[] = [];
    const { value } = controller(client, {
      onError: (resource, error) => {
        if (error) clearEvents.push(`${resource}:${error}`);
        else clearEvents.push(`${resource}:null`);
      },
    });
    await expect(value.request("stream", "start")).rejects.toThrow("OBS refused");
    expect(clearEvents.at(-1)).toContain("OBS refused");
    expect(value.held("stream")).toBe(false);

    // The user starts streaming from OBS's own UI; the next plain status read sees it.
    client.mutationError = undefined;
    client.state.streaming = true;
    await value.refresh();
    expect(value.uncertain("stream")).toBe(false);
    expect(clearEvents.at(-1)).toBe("stream:null");

    // A repeat is now a plain idempotent noop, not a dropped request.
    expect(await value.request("stream", "start")).toBe("noop");
    expect(client.mutations).toEqual(["obs_start_stream"]);
  });

  test("an observed target while a request is still outstanding does not clear the error or the hold", async () => {
    const client = new FakeObsClient();
    const gate = deferred();
    client.gate = gate.promise;
    const { value, errors } = controller(client, { mutationTimeoutMs: 1 });

    await expect(value.request("stream", "start")).rejects.toThrow("still outstanding");
    expect(value.held("stream")).toBe(true);

    // OBS itself happens to reach the target while the app's request is still in flight. A
    // plain status read is evidence about OBS, never permission to retire the hold: the
    // outstanding request may still land on top of it, and settlement remains the only release.
    client.state.streaming = true;
    await value.refresh();
    expect(value.held("stream")).toBe(true);
    expect(value.uncertain("stream")).toBe(true);
    expect(errors.some((entry) => entry.startsWith("stream:") && !entry.endsWith(":null"))).toBe(true);
    expect(await value.request("stream", "stop")).toBe("dropped");
    expect(client.mutations).toEqual(["obs_start_stream"]);

    // Settlement releases the hold; the fresh post-settlement read then shows the target and
    // the presentation layer (and uncertainty) both clear.
    gate.resolve();
    await flush();
    expect(value.held("stream")).toBe(false);
    expect(value.uncertain("stream")).toBe(false);
  });
});

describe("OBS status chip copy", () => {
  const AUTH_ERROR =
    "OBS WebSocket needs a password (or it's wrong). In OBS: Tools -> WebSocket Server Settings -> Show Connect Info.";
  const REACH_ERROR =
    "Could not reach OBS WebSocket on localhost:4455. In OBS: Tools -> WebSocket Server Settings -> Enable (port 4455). [connection refused]";

  function chip(patch: Partial<Parameters<typeof obsChipPresentation>[0]> = {}) {
    return obsChipPresentation({
      connected: false,
      streaming: false,
      statusKnown: true,
      error: null,
      passwordSupplied: false,
      ...patch,
    });
  }

  test("the chip never claims OBS is offline, on any input", () => {
    const every = [
      chip({ statusKnown: false }),
      chip({ connected: true, streaming: true }),
      chip({ connected: true }),
      chip({ error: AUTH_ERROR }),
      chip({ error: AUTH_ERROR, passwordSupplied: true }),
      chip({ error: REACH_ERROR }),
      chip(),
    ];
    for (const presentation of every) {
      expect(presentation.label).not.toContain("offline");
    }
  });

  test("an auth refusal with no password asks for one; with a password it says to check it", () => {
    expect(chip({ error: AUTH_ERROR })).toEqual({
      kind: "password-needed",
      label: "OBS · password needed",
    });
    expect(chip({ error: AUTH_ERROR, passwordSupplied: true })).toEqual({
      kind: "password-rejected",
      label: "OBS · check password",
    });
  });

  test("a blank password is not an error when OBS has auth disabled", () => {
    // Connected with nothing typed in: the correct configuration, and it must read as normal.
    expect(chip({ connected: true, passwordSupplied: false })).toEqual({
      kind: "idle",
      label: "OBS · idle",
    });
    // And a blank password with a NON-auth failure is still just "not connected".
    expect(chip({ error: REACH_ERROR }).kind).toBe("not-connected");
  });

  test("a generic disconnect does not infer that the OBS process is absent", () => {
    expect(chip({ error: REACH_ERROR })).toEqual({
      kind: "not-connected",
      label: "OBS · not connected",
    });
    expect(chip({ error: null })).toEqual({ kind: "not-connected", label: "OBS · not connected" });
  });

  test("state before the first status read is reported as unknown, not as a failure", () => {
    expect(chip({ statusKnown: false })).toEqual({ kind: "checking", label: "OBS · checking" });
    expect(obsChipTone("checking")).toBe("idle");
  });

  test("connected states keep their existing streaming and idle copy and tone", () => {
    expect(chip({ connected: true, streaming: true }).label).toBe("OBS · streaming");
    expect(chip({ connected: true }).label).toBe("OBS · idle");
    expect(obsChipTone("streaming")).toBe("ok");
    expect(obsChipTone("idle")).toBe("warn");
    expect(obsChipTone("password-needed")).toBe("bad");
  });
});

describe("point-OBS-here availability", () => {
  function target(patch: Partial<Parameters<typeof obsLocalTargetPresentation>[0]> = {}) {
    return obsLocalTargetPresentation({
      connected: true,
      statusKnown: true,
      gate: { available: true },
      rtmpPort: 1935,
      ...patch,
    });
  }

  test("it is offered on the default port as well as a fallback port", () => {
    for (const rtmpPort of [1935, 1936, 9999]) {
      expect(target({ rtmpPort })).toEqual({
        visible: true,
        disabled: false,
        reason: null,
        port: rtmpPort,
      });
    }
  });

  test("it stays hidden until a connected status is actually known", () => {
    expect(target({ connected: false }).visible).toBe(false);
    expect(target({ statusKnown: false }).visible).toBe(false);
  });

  test("the shared stream gate disables it and supplies the reason verbatim", () => {
    const blocked = target({ gate: { available: false, reason: "obs_start_stream is still outstanding" } });
    expect(blocked).toMatchObject({
      visible: true,
      disabled: true,
      reason: "obs_start_stream is still outstanding",
    });
  });

  test("no confirmed listener port disables it instead of guessing 1935", () => {
    for (const rtmpPort of [undefined, null, 0, -1, 70000, 1935.5]) {
      const state = target({ rtmpPort });
      expect(state.disabled).toBe(true);
      expect(state.port).toBeNull();
      expect(state.reason).toBe("Waiting for the local RTMP listener port");
    }
  });

  test("the copy names every effect, including the stop and the target URL", () => {
    const copy = obsLocalTargetCopy(1936);
    expect(copy.title).toContain("Stops any stream");
    expect(copy.title).toContain("rtmp://localhost:1936/live");
    expect(copy.title).toContain("retake");
    expect(copy.title).toContain("starts streaming");
    // The effect is click-driven; the copy says so rather than implying it happens on sight.
    expect(copy.title).toContain("only when you click");
    expect(copy.label).toBe("Point OBS here & start streaming");
  });
});

describe("OBS command catalog", () => {
  test("registers nine optional globally eligible commands with no default keys", () => {
    const commands = obsControlCommands(apiFor(controller(new FakeObsClient()).value));
    expect(commands.slice(0, 9).map((command) => command.id)).toEqual([
      "obs.stream.start", "obs.stream.stop", "obs.stream.toggle",
      "obs.record.start", "obs.record.stop", "obs.record.toggle",
      "obs.vcam.start", "obs.vcam.stop", "obs.vcam.toggle",
    ]);
    expect(commands.every((command) => command.globalEligible === true)).toBe(true);
    expect(commands.slice(0, 9).every((command) => command.keys?.length === 0)).toBe(true);
  });

  test("registers eight fixed scene slots, global eligible, mapped by position at invocation", () => {
    const commands = obsControlCommands(apiFor(controller(new FakeObsClient()).value));
    const sceneCommands = commands.filter((command) => command.id.startsWith("obs.scene.slot."));
    expect(sceneCommands.map((command) => command.id)).toEqual(
      Array.from({ length: OBS_SCENE_SLOT_COUNT }, (_, i) => `obs.scene.slot.${i + 1}`),
    );
    // Disconnected fixture: slots unavailable with the connection reason.
    for (const command of sceneCommands) {
      const invocation: CommandInvocation = { source: "local" };
      expect(command.availability?.(invocation)).toBe(false);
      expect(command.disabledReason?.(invocation)).toContain("OBS WebSocket is not connected");
    }
  });

  test("scene slots map to the current scene list position and disable past the end", async () => {
    // By name is the persisted default (2026-09-16); this test pins the position axis.
    setSceneSlotMode("position");
    const fake = new FakeObsClient();
    const value = controller(fake).value;
    // Simulate a connected state with three scenes loaded.
    fake.state = { ...OFFLINE_OBS_STATUS, connected: true };
    const obs = apiFor(value);
    (obs as { scenes: () => string[] }).scenes = () => ["Scene A", "Scene B", "Scene C"];
    (obs as { status: () => ObsStatus }).status = () => ({ ...OFFLINE_OBS_STATUS, connected: true });
    const commands = obsControlCommands(obs).filter((c) => c.id.startsWith("obs.scene.slot."));
    const invocation: CommandInvocation = { source: "local" };
    // Slots 1-3 available; slots 4-8 name the shortage.
    for (let slot = 1; slot <= 3; slot++) {
      expect(commands[slot - 1].availability?.(invocation)).toBe(true);
      expect(commands[slot - 1].disabledReason?.(invocation)).toBeUndefined();
    }
    for (let slot = 4; slot <= 8; slot++) {
      expect(commands[slot - 1].availability?.(invocation)).toBe(false);
      expect(commands[slot - 1].disabledReason?.(invocation)).toContain("only 3 scenes");
    }
    // Slot 1 fires a switch to the first scene by name.
    let switched: string | undefined;
    (obs as { switchScene: (s: string) => Promise<unknown> }).switchScene = async (scene) => {
      switched = scene;
      return "changed" as const;
    };
    void commands[0].run({ source: "local" });
    await Promise.resolve();
    expect(switched).toBe("Scene A");
  });
});

describe("scene slot resolution", () => {
  // The resolver reads module-level persisted config; swap the mode per test via the
  // exported mutators. Position-mode tests run first so name-mode leakage stays visible.

  test("position mode resolves by list index and names a shortage", () => {
    setSceneSlotMode("position");
    expect(resolveSceneSlot(sceneSlotConfig(), 2, ["A", "B", "C"])).toEqual({ ok: true, scene: "B" });
    expect(resolveSceneSlot(sceneSlotConfig(), 4, ["A", "B", "C"]).ok).toBe(false);
    expect(resolveSceneSlot(sceneSlotConfig(), 4, ["A", "B", "C"])).toMatchObject({
      error: expect.stringContaining("only 3 scenes"),
    });
    expect(resolveSceneSlot(sceneSlotConfig(), 1, [])).toMatchObject({
      error: expect.stringContaining("not loaded yet"),
    });
  });

  test("name mode resolves the remembered scene and names its absence", () => {
    setSceneSlotMode("name");
    assignSceneSlot(1, "Gaming");
    expect(resolveSceneSlot(sceneSlotConfig(), 1, ["Gaming", "Chat"])).toEqual({ ok: true, scene: "Gaming" });
    // Reorder in OBS does not move the target.
    expect(resolveSceneSlot(sceneSlotConfig(), 1, ["Chat", "Gaming"])).toEqual({ ok: true, scene: "Gaming" });
    // Deletion is a named failure, never a silent retarget.
    const missing = resolveSceneSlot(sceneSlotConfig(), 1, ["Chat"]);
    expect(missing.ok).toBe(false);
    expect(missing).toMatchObject({ error: expect.stringContaining("Gaming") });
    // Unassigned slot.
    expect(resolveSceneSlot(sceneSlotConfig(), 5, ["Chat"]).ok).toBe(false);
  });
});

describe("OBS action failure copy", () => {
  const LINUX = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36";
  const WINDOWS = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36";
  // The kind of message OBS returns when a virtual-camera start does not take effect. It names
  // no cause, so nothing downstream may claim one.
  const GENERIC = "obs-websocket error 604: InvalidResourceState";

  test("names the action that failed instead of showing a bare error line", () => {
    const vcam = obsActionFailure({ resource: "vcam", error: GENERIC, platform: WINDOWS });
    expect(vcam.summary).toBe("The virtual camera action did not go through.");
    // "OBS streaming", not bare "streaming": the popover sits beside RetakeForge's own capture.
    expect(obsActionFailure({ resource: "stream", error: GENERIC }).summary).toBe("The OBS streaming action did not go through.");
    expect(obsActionFailure({ resource: "record", error: GENERIC }).summary).toContain("recording");
    expect(obsActionFailure({ resource: null, error: GENERIC }).summary).toBe("The OBS action did not go through.");
  });

  test("always says what to check and keeps the raw message as the detail", () => {
    const f = obsActionFailure({ resource: "vcam", error: "  " + GENERIC + "  ", platform: LINUX });
    expect(f.explanation).toContain("Check OBS");
    expect(f.detail).toBe(GENERIC);
  });

  test("never asserts a cause from a generic OBS error", () => {
    for (const platform of [LINUX, WINDOWS, undefined]) {
      const f = obsActionFailure({ resource: "vcam", error: GENERIC, platform });
      const claim = [f.summary, f.explanation, f.hint ?? ""].join(" ");
      expect(claim).not.toContain("is missing");
      expect(claim).not.toContain("is not installed");
      expect(claim.toLowerCase()).not.toContain("because");
    }
  });

  test("every action hint leads with the conditional Settings-window refusal", () => {
    // OBS blocks ALL outputs while its Settings dialog is open, so the sentence rides on every
    // surface, always conditional, never asserting that it was the cause.
    for (const resource of ["stream", "record", "vcam"] as const) {
      const f = obsActionFailure({ resource, error: GENERIC, platform: WINDOWS });
      expect(f.hint).toContain("while its Settings window is open");
      expect(f.hint).toContain("If Settings is open, close it and try again");
      expect(f.hint).toContain("does not say whether that is the cause");
      // The Settings sentence comes first: it is the cheap check.
      expect(f.hint!.indexOf("Settings")).toBeLessThan(
        f.hint!.indexOf("v4l2loopback") === -1 ? f.hint!.length : f.hint!.indexOf("v4l2loopback"),
      );
    }
  });

  test("the vcam hint carries the Settings sentence and the Linux module sentence together", () => {
    const linux = obsActionFailure({ resource: "vcam", error: GENERIC, platform: LINUX });
    expect(linux.hint).toContain("Settings window");
    expect(linux.hint).toContain("v4l2loopback");
    expect(linux.hint).toContain("does not say whether either is the cause");
    expect(linux.hint).not.toContain("—");
    // Windows still gets the Settings sentence but never the module sentence.
    expect(obsActionFailure({ resource: "vcam", error: GENERIC, platform: WINDOWS }).hint).not.toContain("v4l2loopback");
  });

  test("the v4l2loopback prerequisite is Linux-only, virtual-camera-only, and hypothetical", () => {
    const linux = obsActionFailure({ resource: "vcam", error: GENERIC, platform: LINUX });
    expect(linux.hint).toContain("v4l2loopback");
    // Stated as worth checking, explicitly not as the diagnosis.
    expect(linux.hint).toContain("does not say whether either is the cause");
    expect(obsActionFailure({ resource: "vcam", error: GENERIC, platform: WINDOWS }).hint).not.toContain("v4l2loopback");
    expect(obsActionFailure({ resource: "vcam", error: GENERIC, platform: undefined }).hint).not.toContain("v4l2loopback");
    expect(obsActionFailure({ resource: "stream", error: GENERIC, platform: LINUX }).hint).not.toContain("v4l2loopback");
  });

  test("the hint names the restart OBS needs after a late module load, and its cost", () => {
    // OBS registers its virtual-camera output only while starting, so loading v4l2loopback
    // afterwards leaves a live OBS that still cannot start the camera. Without this sentence the
    // hint sends the user to check a module that is already correct.
    const linux = obsActionFailure({ resource: "vcam", error: GENERIC, platform: LINUX });
    expect(linux.hint).toContain("only picks the module up while it starts");
    expect(linux.hint).toContain("restart OBS");
    // Restarting is not free while capture is running, so the copy says so.
    expect(linux.hint).toContain("interrupts any stream or recording");
    // The module and restart sentences stay scoped exactly as before: Linux vcam only.
    expect(obsActionFailure({ resource: "vcam", error: GENERIC, platform: WINDOWS }).hint).not.toContain("v4l2loopback");
    expect(obsActionFailure({ resource: "record", error: GENERIC, platform: LINUX }).hint).not.toContain("v4l2loopback");
  });

  test("the vcam hint uses no em-dashes", () => {
    expect(obsActionFailure({ resource: "vcam", error: GENERIC, platform: LINUX }).hint).not.toContain("—");
  });

  test("Android is not treated as a Linux desktop", () => {
    expect(isLinuxPlatform("Mozilla/5.0 (Linux; Android 14) AppleWebKit/537.36")).toBe(false);
    expect(isLinuxPlatform(LINUX)).toBe(true);
    expect(isLinuxPlatform(null)).toBe(false);
  });
});

describe("OBS control wiring", () => {
  const SRC = readFileSync(join(import.meta.dir, "../src/components/chrome/ObsControl.tsx"), "utf8");

  test("the popover renders failures through the helper, not the raw error", () => {
    expect(SRC).toContain("obsActionFailure({ resource, error, platform: PLATFORM })");
    expect(SRC).toContain("<Show when={failure()}>");
    expect(SRC).not.toContain("<Show when={obs.actionError()}>");
  });

  test("the failure block carries a dismiss control wired to dismissError", () => {
    expect(SRC).toContain("dismissError");
    expect(SRC).toContain('data-rf-name="Dismiss OBS action error"');
    expect(SRC).toContain('title="Dismiss"');
    expect(SRC).toContain('aria-label="Dismiss"');
  });

  test("the virtual-camera benefit copy is visible, not hover-only", () => {
    // Everything after the button label, i.e. rendered text rather than a title attribute.
    const block = SRC.slice(SRC.indexOf("Stop virtual camera"));
    expect(block).toContain("Optional: OBS Virtual Camera can provide a smoother, lower-delay live preview.");
    expect(block).toContain("Recording still comes from the OBS stream.");
    // Starting the camera is not the same as selecting it: point at the existing setting.
    expect(block).toContain("Starting it does not change your live view.");
    expect(block).toContain("Live view source (experimental)");
  });

  test("no copy in the popover promises instant or measured performance", () => {
    // The preview's delay is never measured, so it is never stated as a guarantee.
    expect(SRC).not.toContain("instant");
    expect(SRC).not.toContain("Instant");
    expect(SRC).not.toMatch(/\bms\b/);
    // It also must not claim the feed is the physical camera: OBS composes what it carries.
    expect(SRC).not.toContain("straight from your camera");
  });
});

describe("live view source labels", () => {
  const SRC = readFileSync(join(import.meta.dir, "../src/lib/appearance.ts"), "utf8");
  const axis = SRC.slice(SRC.indexOf('key: "live-monitor-source"'), SRC.indexOf('key: "anchor-controls"'));

  test("the axis keeps its exact name, values, and default", () => {
    expect(axis).toContain('label: "Live view source (experimental)"');
    expect(axis).toContain('{ value: "virtual-camera", label: "Camera mirror" }');
    expect(axis).toContain('value: "gop"');
    expect(axis).toContain('default: "gop"');
  });

  test("the mirror option no longer promises an instant view", () => {
    expect(axis).not.toContain("instant");
    expect(axis).toContain("smoother, lower-delay");
  });

  test("the description keeps the preview-is-not-the-recording warning", () => {
    expect(axis).toContain("only a preview");
    expect(axis).toContain("confirm what's actually captured");
    // The mirror shows whatever the virtual camera carries, which is composed OBS output.
    expect(axis).toContain("composed OBS output");
  });
});
