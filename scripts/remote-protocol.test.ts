import { describe, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import goldenSave from "./fixtures/delay-save.json";
import { sha256Hex, canonicalSaveOperationId } from "../src/lib/sha256";
import { encodeQrMatrix, renderQrSvg } from "../src/lib/qrSvg";
import {
  initialPublicRemoteState,
  parsePublicRemoteState,
  parseRemoteAck,
  parseRemoteAction,
  parseRemoteControlReply,
  parseRemoteControlRequest,
  parseRemoteSaveStatus,
  type PublicRemoteState,
  type RemoteAction,
  type RemoteSaveAction,
  type RemoteSaveStatus,
  type SaveWindow,
} from "../src/types/remote";
import { createRemoteSim } from "../src/ipc/remoteSim";
import { createRemoteClient, type RemoteClientSnapshot, type RemoteClientTransport, type RemoteEventHandlers } from "../src/lib/remoteClient";
import { createRemoteBridge } from "../src/lib/remoteBridge";
import { ONE_PRESS_MS } from "../src/lib/onePress";
import { saveFrozenIntent } from "../src/lib/delaySave";
import type { SaveIntent, SaveRequest } from "../src/types/save";

describe("sha256 pure-JS helper", () => {
  test("matches node crypto across empty, ASCII, UTF-8, and multi-block inputs", () => {
    const vectors = [
      "",
      "abc",
      "retakeforge.save.v1\n",
      "a".repeat(55),
      "a".repeat(56),
      "a".repeat(64),
      "a".repeat(200),
      "Display 1 local Wi-Fi remote",
    ];
    for (const v of vectors) {
      expect(sha256Hex(v)).toBe(createHash("sha256").update(v).digest("hex"));
    }
  });

  test("canonicalSaveOperationId matches golden save_step v1 digest", () => {
    const saveReq = goldenSave.requests[1] as SaveIntent;
    const computed = canonicalSaveOperationId({
      nonce: saveReq.nonce,
      station_id: saveReq.station_id,
      session_id: saveReq.session_id,
      source_id: saveReq.source_id,
      start_ms: saveReq.start_ms,
      end_ms: saveReq.end_ms,
    });
    expect(computed).toBe(saveReq.operation_id);
    // The same digest is checked in remote_tests.rs.
    const phone = { nonce: "ab".repeat(16), station_id: "local-program", session_id: "22".repeat(16), source_id: "33".repeat(16),
      run: "2:5:1", start_ms: 16_000, end_ms: 22_000 };
    expect(canonicalSaveOperationId(phone)).toBe("e9c807263de38918d624e7bb468f2473179590b588f03da29221b6883a23ed11");
  });
});

describe("qrSvg zero-dependency encoder", () => {
  test("encodes Versions 1 through 6 ECC-M with valid finder, timing, and dark modules", () => {
    const samples: [string, number, number][] = [
      ["http://1.2.3.4", 1, 21],
      ["http://10.0.0.1:8080", 2, 25],
      ["http://192.168.1.42:38471/#t=a1b2c3", 3, 29],
      ["http://192.168.1.42:38471/#t=" + "A".repeat(32), 4, 33],
      ["http://192.168.100.200:38471/#t=" + "B".repeat(50), 5, 37],
      ["http://192.168.100.200:38471/#t=" + "C".repeat(70), 6, 41],
    ];
    for (const [text, expectedVersion, expectedSize] of samples) {
      const m = encodeQrMatrix(text);
      expect(m.version).toBe(expectedVersion);
      expect(m.size).toBe(expectedSize);
      expect(m.modules.length).toBe(expectedSize * expectedSize);
      const at = (r: number, c: number) => m.modules[r * m.size + c];
      // Top-left, top-right, bottom-left finder centers must be dark
      expect(at(3, 3)).toBe(true);
      expect(at(3, m.size - 4)).toBe(true);
      expect(at(m.size - 4, 3)).toBe(true);
      // Separators must be light
      expect(at(7, 0)).toBe(false);
      expect(at(0, 7)).toBe(false);
      // Dark module at (size - 8, 8)
      expect(at(m.size - 8, 8)).toBe(true);
      // Timing pattern alternating at row 6
      expect(at(6, 8)).toBe(true);
      expect(at(6, 9)).toBe(false);
    }
  });

  test("renders black-on-white SVG with quiet zone and rejects oversize payloads", () => {
    const svg = renderQrSvg("http://192.168.1.42:38471/#t=" + "x".repeat(32), { quietZone: 4 });
    expect(svg.startsWith("<svg ")).toBe(true);
    expect(svg).toContain('viewBox="0 0 41 41"');
    expect(svg).toContain('fill="rgb(255, 255, 255)"');
    expect(svg).toContain('fill="rgb(0, 0, 0)"');
    expect(() => renderQrSvg("x".repeat(120))).toThrow();
  });
});

describe("remote wire validators", () => {
  const validWindow: SaveWindow = {
    station_id: "local-program",
    session_id: "22".repeat(16),
    source_id: "33".repeat(16), run: "2:5:1", revision: "7",
    source_mode: "live_delay",
    start_ms: 16_000,
    end_ms: 22_000,
    available_ms: 6_000,
  };

  test("accepts canonical PublicRemoteState and rejects extra or private fields", () => {
    const state: PublicRemoteState = {
      ...initialPublicRemoteState("Display 1", "2"),
      mode: "live_delay",
      can_control: true,
      can_save: true,
      save_window: validWindow,
      state_seq: "7",
    };
    expect(parsePublicRemoteState(state)).toEqual(state);
    expect(() => parsePublicRemoteState({ ...state, saved_count: 4 })).toThrow();
    expect(() => parsePublicRemoteState({ ...state, edge_pts_ms: 99_000 })).toThrow();
    expect(() => parsePublicRemoteState({ ...state, speed: 2 })).toThrow();
    expect(() =>
      parsePublicRemoteState({ ...state, save_window: { ...validWindow, available_ms: 5000 } }),
    ).toThrow();
  });

  test("validates RemoteAction, RemoteSaveStatus, RemoteAck, and RemoteControl DTOs", () => {
    expect(parseRemoteAction({ op: "toggle_pause" }).op).toBe("toggle_pause");
    expect(parseRemoteAction({ op: "set_speed", speed: 0.25 }).op).toBe("set_speed");
    expect(() => parseRemoteAction({ op: "set_speed", speed: 0.75 })).toThrow();
    expect(() => parseRemoteAction({ op: "toggle_pause", extra: 1 })).toThrow();

    const savedStatus: RemoteSaveStatus = {
      kind: "saved",
      operation_id: "a".repeat(64),
      duration_ms: 6_000,
      reused: false,
    };
    expect(parseRemoteSaveStatus(savedStatus)).toEqual(savedStatus);
    expect(() => parseRemoteSaveStatus({ ...savedStatus, take_id: "1".repeat(32) })).toThrow();
    expect(() => parseRemoteSaveStatus({ ...savedStatus, object_sha256: "b".repeat(64) })).toThrow();

    expect(parseRemoteAck({ command_id: "1", accepted: true, reason: null, save_status: null }).accepted).toBe(true);
    expect(parseRemoteControlRequest({ op: "rotate_pairing" }).op).toBe("rotate_pairing");
    expect(parseRemoteControlReply({ kind: "blocked", code: "mirrored_display" }).kind).toBe("blocked");
  });
});

describe("remoteSim + remoteClient + remoteBridge P06 and security contracts", () => {
  test("manual code enforces 5/60s per-IP lockout and 15 global failures auto-rotate", () => {
    let clock = 1000;
    const sim = createRemoteSim({ startEnabled: true, now: () => clock });
    const initialCode = sim.getCredentials().manualCode;

    for (let i = 0; i < 5; i++) {
      const res = sim.pairWithIp({ method: "code", code: "ZZZZZZ" }, "192.168.1.10");
      expect(res.ok).toBe(false);
      if (!res.ok) expect(res.status).toBe(401);
    }
    const locked = sim.pairWithIp({ method: "code", code: initialCode }, "192.168.1.10");
    expect(locked.ok).toBe(false);
    if (!locked.ok) expect(locked.status).toBe(429);

    for (let i = 0; i < 10; i++) {
      const res = sim.pairWithIp({ method: "code", code: "ZZZZZZ" }, `192.168.1.${20 + i}`);
      expect(res.ok).toBe(false);
    }
    const after = sim.getCredentials();
    expect(after.codeAutoRotations).toBe(1);
    expect(after.manualCode).not.toBe(initialCode);
  });

  test("offline Save queues frozen intent on phone and flushes exact operation_id on reconnect", async () => {
    const sim = createRemoteSim({ startEnabled: true });
    const dispatchedSaves: RemoteSaveAction[] = [];

    const bridge = createRemoteBridge({
      port: sim.hostPort,
      stage: {
        canControl: () => true,
        togglePause: () => {}, setPaused: () => {},
        rewind10s: () => {},
        setSpeed: () => {},
        returnLive: () => {},
        async saveFrozenIntent(intent) {
          dispatchedSaves.push(intent);
          return { kind: "saved", operation_id: intent.operation_id, duration_ms: 6000, reused: false };
        },
      },
    });
    await bridge.start();

    const saveWin: SaveWindow = {
      station_id: "local-program" as const,
      session_id: "22".repeat(16),
      source_id: "33".repeat(16), run: "2:5:1", revision: "7",
      source_mode: "live_delay",
      start_ms: 16_000,
      end_ms: 22_000,
      available_ms: 6_000,
    };
    bridge.pushState({
      ...initialPublicRemoteState("Display 1", "1"),
      mode: "live_delay",
      can_control: true,
      can_save: true,
      save_window: saveWin,
    });

    let latest!: RemoteClientSnapshot;
    const client = createRemoteClient({
      transport: sim.clientTransport,
      onUpdate: snap => { latest = snap; },
      nonce: () => "ab".repeat(16),
    });

    const paired = await client.pairWithToken(sim.getCredentials().qrToken);
    expect(paired).toBe(true);
    expect(latest.connection).toBe("connected");

    // Drop Wi-Fi before tapping Save 6s
    sim.setNetworkDropped(true);
    expect(latest.connection).toBe("lost");

    const frozen = await client.save6s();
    expect(frozen).not.toBeNull();
    expect(latest.receipt.kind).toBe("queued");
    expect(dispatchedSaves.length).toBe(0);

    // Advance TV save_window while phone is offline; queued intent must NOT substitute newer range.
    bridge.pushState({
      ...initialPublicRemoteState("Display 1", "1"),
      mode: "live_delay",
      can_control: true,
      can_save: true,
      save_window: { ...saveWin, start_ms: 26_000, end_ms: 32_000 },
    });

    // Restore Wi-Fi -> flushes exact frozen operation_id and range [16000, 22000]
    sim.setNetworkDropped(false);
    await new Promise(resolve => setTimeout(resolve, 20));
    expect(dispatchedSaves.length).toBe(1);
    expect(dispatchedSaves[0].operation_id).toBe(frozen!.operation_id);
    expect(dispatchedSaves[0].start_ms).toBe(16_000);
    expect(dispatchedSaves[0].end_ms).toBe(22_000);
    expect(latest.receipt.kind).toBe("saved");

    // Revocation transitions client to distinct revoked state immediately
    sim.revokeAll();
    expect(latest.connection).toBe("revoked");

    client.close();
    bridge.close();
  });

  test("a phone asks about an unconfirmed Save by itself, with the same operation ID, and always stops", async () => {
    const sim = createRemoteSim({ startEnabled: true });
    const asked: string[] = [];
    let free = false;
    const bridge = createRemoteBridge({
      port: sim.hostPort,
      stage: {
        canControl: () => true, togglePause: () => {}, setPaused: () => {}, rewind10s: () => {}, setSpeed: () => {}, returnLive: () => {},
        async saveFrozenIntent({ operation_id }) {
          asked.push(operation_id);
          return free ? { kind: "saved", operation_id, duration_ms: 6000, reused: false } : { kind: "unconfirmed", operation_id };
        },
      },
    });
    await bridge.start();
    bridge.pushState({
      ...initialPublicRemoteState("Display 1", "1"), mode: "live_delay", can_control: true, can_save: true,
      save_window: { station_id: "local-program", session_id: "22".repeat(16), source_id: "33".repeat(16), run: "2:5:1", revision: "7",
        source_mode: "live_delay", start_ms: 16_000, end_ms: 22_000, available_ms: 6_000 },
    });
    let latest!: RemoteClientSnapshot;
    const client = createRemoteClient({ transport: sim.clientTransport, onUpdate: snap => { latest = snap; }, askEveryMs: 20, askLimitMs: 150 });
    await client.pairWithToken(sim.getCredentials().qrToken);
    await client.save6s();
    expect(latest.receipt.kind).toBe("unconfirmed");
    expect(await client.save6s()).toBeNull();
    setTimeout(() => { free = true; }, 50);
    await new Promise(resolve => setTimeout(resolve, 120));
    expect(latest.receipt.kind).toBe("saved");
    expect(asked.length).toBeGreaterThan(1);
    expect(new Set(asked).size).toBe(1);
    expect(latest.pendingSave).toBeNull();

    // Never confirmed: it stops, says so, and the next press works.
    free = false;
    await Bun.sleep(ONE_PRESS_MS + 50); // A new press, not the second click of the one before.
    await client.save6s();
    await new Promise(resolve => setTimeout(resolve, 350));
    expect(latest.receipt).toMatchObject({ kind: "failed", message: "The station did not confirm this clip. Look for it in the saved clips." });
    const stopped = asked.length;
    await new Promise(resolve => setTimeout(resolve, 60));
    expect(asked.length).toBe(stopped);
    free = true;
    await client.save6s();
    expect(latest.receipt.kind).toBe("saved");
    client.close(); bridge.close();
  });

  test("a double tap on the phone makes one clip, and a later tap makes another", async () => {
    const window: SaveWindow = { station_id: "local-program", session_id: "22".repeat(16), source_id: "33".repeat(16), run: "2:5:1", revision: "7",
      source_mode: "live_delay", start_ms: 16_000, end_ms: 22_000, available_ms: 6_000 };
    const sim = createRemoteSim({ startEnabled: true }), saved: string[] = [];
    const bridge = createRemoteBridge({ port: sim.hostPort, stage: {
      canControl: () => true, togglePause: () => {}, setPaused: () => {}, rewind10s: () => {}, setSpeed: () => {}, returnLive: () => {},
      async saveFrozenIntent({ operation_id }) { saved.push(operation_id); return { kind: "saved", operation_id, duration_ms: 6000, reused: false }; } } });
    await bridge.start();
    bridge.pushState({ ...initialPublicRemoteState("Display 1", "1"), mode: "live_delay", can_control: true, can_save: true, save_window: window });
    const client = createRemoteClient({ transport: sim.clientTransport, onUpdate: () => {} });
    await client.pairWithToken(sim.getCredentials().qrToken);
    await client.save6s(); await client.save6s();
    expect(saved).toHaveLength(1);
    await client.rewind10s(); await client.save6s();
    expect(saved).toHaveLength(2);
    await Bun.sleep(ONE_PRESS_MS + 50); await client.save6s();
    expect(saved).toHaveLength(3);
    client.close(); bridge.close();
  });

  test("a final refusal stays final when the phone asks late, and busy may still end as saved", async () => {
    const window: SaveWindow = { station_id: "local-program", session_id: "22".repeat(16), source_id: "33".repeat(16), run: "2:5:1", revision: "7",
      source_mode: "live_delay", start_ms: 16_000, end_ms: 22_000, available_ms: 6_000 };
    for (const [reason, final] of [["stale_session", true], ["invalid_range", true], ["unsupported", true], ["busy", false], ["not_ready", false]] as const) {
      const sim = createRemoteSim({ startEnabled: true });
      const runs: RemoteSaveAction[] = [];
      const bridge = createRemoteBridge({
        port: sim.hostPort,
        stage: {
          canControl: () => true, togglePause: () => {}, setPaused: () => {}, rewind10s: () => {}, setSpeed: () => {}, returnLive: () => {},
          async saveFrozenIntent(intent) {
            runs.push(intent);
            const { operation_id } = intent;
            return runs.length > 1 ? { kind: "saved", operation_id, duration_ms: 6000, reused: false } : { kind: "rejected", operation_id, reason };
          },
        },
      });
      await bridge.start();
      bridge.pushState({ ...initialPublicRemoteState("Display 1", "1"), mode: "live_delay", can_control: true, can_save: true, save_window: window });
      const session = await sim.clientTransport.pair({ method: "token", token: sim.getCredentials().qrToken });
      if (!session.ok) throw new Error("pairing failed");
      const { available_ms: _, ...fields } = window, nonce = "ab".repeat(16);
      const action: RemoteSaveAction = { op: "save_6s", nonce, ...fields, operation_id: canonicalSaveOperationId({ nonce, ...fields }) };
      const ask = async () => {
        const res = await sim.clientTransport.action(session.payload.csrf_token, action);
        return res.ok ? res.ack.save_status?.kind : undefined;
      };
      expect(await ask()).toBe("rejected");
      expect(await ask()).toBe(final ? "rejected" : "saved");
      expect(runs).toHaveLength(final ? 1 : 2);
      bridge.close();
    }
  });

  test("a reload or a lost connection keeps the same Save, its true state and its time limit", async () => {
    const stored = new Map<string, string>();
    const before = (globalThis as { sessionStorage?: unknown }).sessionStorage;
    Object.defineProperty(globalThis, "sessionStorage", { configurable: true, value: {
      getItem: (k: string) => stored.get(k) ?? null, setItem: (k: string, v: string) => stored.set(k, v), removeItem: (k: string) => stored.delete(k) } });
    try {
      const sim = createRemoteSim({ startEnabled: true });
      let answer: RemoteSaveStatus["kind"] = "unconfirmed";
      const asked: string[] = [];
      const bridge = createRemoteBridge({
        port: sim.hostPort,
        stage: {
          canControl: () => true, togglePause: () => {}, setPaused: () => {}, rewind10s: () => {}, setSpeed: () => {}, returnLive: () => {},
          async saveFrozenIntent({ operation_id }) {
            asked.push(operation_id);
            return answer === "saved" ? { kind: "saved", operation_id, duration_ms: 6000, reused: false } : { kind: "unconfirmed", operation_id };
          },
        },
      });
      await bridge.start();
      bridge.pushState({ ...initialPublicRemoteState("Display 1", "1"), mode: "live_delay", can_control: true, can_save: true,
        save_window: { station_id: "local-program", session_id: "22".repeat(16), source_id: "33".repeat(16), run: "2:5:1", revision: "7",
          source_mode: "live_delay", start_ms: 16_000, end_ms: 22_000, available_ms: 6_000 } });
      let latest!: RemoteClientSnapshot;
      const load = () => createRemoteClient({ transport: sim.clientTransport, onUpdate: snap => { latest = snap; }, storageKey: "k", askEveryMs: 20, askLimitMs: 300 });
      const wait = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));

      let client = load();
      await client.pairWithToken(sim.getCredentials().qrToken);
      const began = Date.now();
      await client.save6s(); await wait(30); client.close();
      client = load();
      await client.refreshSession(); await wait(70);
      expect(latest.receipt.kind).toBe("unconfirmed");
      sim.setNetworkDropped(true); await wait(50);
      expect(latest.receipt.kind).toBe("unconfirmed"); // Not "queued": the station already has it.
      sim.setNetworkDropped(false); await wait(40);
      expect(latest.pendingSave?.operation_id).toBe(asked[0]);
      while (latest.pendingSave && Date.now() - began < 2000) await wait(10);
      expect(Date.now() - began).toBeLessThan(450);
      expect(latest.receipt.kind).toBe("failed");

      await client.save6s(); client.close();
      answer = "saved"; client = load();
      await client.refreshSession(); await wait(40);
      expect(latest.receipt.kind).toBe("saved");
      expect(new Set(asked).size).toBe(2); expect(stored.size).toBe(0);

      // Offline before the press, and for too long.
      sim.setNetworkDropped(true); await client.save6s();
      expect(latest.receipt.kind).toBe("queued");
      await wait(360);
      expect(latest.receipt).toMatchObject({ kind: "failed", message: "Nothing was saved. That video is gone." });
      client.close(); bridge.close();
    } finally { Object.defineProperty(globalThis, "sessionStorage", { configurable: true, value: before }); }
  });

  test("a phone waits for its last answer, never sends an old Save, and an offline reload still ends", async () => {
    const stored = new Map<string, string>();
    const before = (globalThis as { sessionStorage?: unknown }).sessionStorage;
    Object.defineProperty(globalThis, "sessionStorage", { configurable: true, value: {
      getItem: (k: string) => stored.get(k) ?? null, setItem: (k: string, v: string) => stored.set(k, v), removeItem: (k: string) => stored.delete(k) } });
    try {
      const wait = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));
      const state: PublicRemoteState = { ...initialPublicRemoteState("Display 1", "1"), mode: "live_delay", can_control: true, can_save: true,
        save_window: { station_id: "local-program", session_id: "22".repeat(16), source_id: "33".repeat(16), run: "2:5:1", revision: "7",
          source_mode: "live_delay", start_ms: 16_000, end_ms: 22_000, available_ms: 6_000 } };
      let online = true, answerAfter = 0, posts = 0, latest!: RemoteClientSnapshot;
      let kind: "unconfirmed" | "saved" = "unconfirmed", events: RemoteEventHandlers | undefined;
      const payload = { csrf_token: "ab".repeat(16), revocation_epoch: "1", capabilities: [], state, saves: [] };
      const transport: RemoteClientTransport = {
        pair: async () => ({ ok: true, payload }),
        session: async () => online ? { ok: true, payload } : { ok: false, status: 0 },
        async action(_, action) {
          posts++;
          const { operation_id } = action as RemoteSaveAction, reply = kind;
          await wait(answerAfter);
          return { ok: true, ack: { command_id: "1", accepted: true, reason: null, save_status: reply === "saved"
            ? { kind: "saved", operation_id, duration_ms: 6000, reused: false } : { kind: "unconfirmed", operation_id } } };
        },
        subscribe(handlers) { events = handlers; return () => {}; },
      };
      const load = () => createRemoteClient({ transport, onUpdate: s => { latest = s; }, storageKey: "k", askEveryMs: 20, askLimitMs: 30 });

      // The limit passes, and the answer to the last question takes longer than one pause.
      let client = load(); await client.refreshSession(); await client.save6s();
      kind = "saved"; answerAfter = 70; await wait(160);
      expect(latest.receipt.kind).toBe("saved");

      // Too old before it was ever sent.
      events!.onDisconnect(); posts = 0; client.close();
      client = load(); await client.refreshSession(); events!.onDisconnect(); await client.save6s();
      const { until, ...rest } = JSON.parse(stored.get("k")!); client.close();
      stored.set("k", JSON.stringify({ ...rest, until: until - 1000 }));
      client = load(); await client.refreshSession(); await wait(30);
      expect(posts).toBe(0);
      expect(latest.receipt).toMatchObject({ kind: "failed", message: "Nothing was saved. That video is gone." });

      // Loaded again while the station cannot be reached.
      events!.onDisconnect(); await client.save6s(); client.close(); online = false;
      client = load(); await client.refreshSession(); await wait(90);
      expect(client.getSnapshot().pendingSave).toBeNull();
      client.close();
    } finally { Object.defineProperty(globalThis, "sessionStorage", { configurable: true, value: before }); }
  });

  test("remoteBridge throttles continuous updates to <= 4 Hz while publishing discrete changes immediately", () => {
    let clock = 1000;
    const published: PublicRemoteState[] = [];
    const bridge = createRemoteBridge({
      port: {
        control: async () => ({ kind: "disabled", reason: "test" }),
        publishState: async s => { published.push(s); },
        ackCommand: async () => {},
        reportSaveOutcome: async () => {},
        onCommand: () => () => {},
      },
      stage: {
        canControl: () => true,
        togglePause: () => {}, setPaused: () => {},
        rewind10s: () => {},
        setSpeed: () => {},
        returnLive: () => {},
        saveFrozenIntent: async i => ({ kind: "saved", operation_id: i.operation_id, duration_ms: 6000, reused: false }),
      },
      minIntervalMs: 250,
      now: () => clock,
    });

    const base: PublicRemoteState = {
      ...initialPublicRemoteState("Display 1", "1"),
      mode: "look_back",
      lookback_offset_ms: 10_000,
      can_control: true,
    };
    bridge.pushState(base);
    expect(published.length).toBe(1);

    // Continuous offset updates within 250ms are coalesced
    clock += 50;
    bridge.pushState({ ...base, lookback_offset_ms: 10_100 });
    clock += 50;
    bridge.pushState({ ...base, lookback_offset_ms: 10_200 });
    expect(published.length).toBe(1);

    // Discrete transition (paused=true) publishes immediately
    clock += 10;
    bridge.pushState({ ...base, lookback_offset_ms: 10_200, paused: true });
    expect(published.length).toBe(2);
    expect(published[1].paused).toBe(true);

    bridge.close();
  });

  test("saveFrozenIntent reports expired when footage rolled off and never substitutes", async () => {
    const nonce = "ef".repeat(16);
    const session_id = "22".repeat(16);
    const source_id = "33".repeat(16);
    const operation_id = canonicalSaveOperationId({
      nonce,
      station_id: "local-program" as const,
      session_id,
      source_id,
      run: "2:5:1",
      start_ms: 10_000,
      end_ms: 16_000,
    });
    const requests: SaveRequest[] = [];
    const step = async (req: SaveRequest) => {
      requests.push(req);
      if (req.op === "status") return { kind: "not_found", operation_id: req.operation_id };
      return {
        kind: "rejected",
        code: "expired",
        message: "That range has left the delay buffer.",
        earliest_ms: 20_000,
        wall_ms: 40_000,
      };
    };
    const outcome = await saveFrozenIntent(
      step,
      {
        op: "save_6s",
        operation_id,
        nonce,
        station_id: "local-program" as const,
        session_id,
        source_id,
        run: "2:5:1",
        start_ms: 10_000,
        end_ms: 16_000,
        source_mode: "live_delay",
      },
      () => ({
        station_id: "local-program" as const,
        session_id,
        source_id,
        source_mode: "live_delay",
        revision: "3",
        plan_id: "0".repeat(31) + "9",
        continuity: `local-program:${session_id}:${source_id}:2:5:1`,
      }),
    );
    expect(outcome).toEqual({ kind: "expired", operation_id });
    expect(requests.length).toBe(2);
  });

  test("saveFrozenIntent returns retryable not_ready while stage is shielded and succeeds once playing resumes", async () => {
    const nonce = "ab".repeat(16);
    const session_id = "22".repeat(16);
    const source_id = "33".repeat(16);
    const operation_id = canonicalSaveOperationId({
      nonce,
      station_id: "local-program" as const,
      session_id,
      source_id,
      run: "2:5:1",
      start_ms: 10_000,
      end_ms: 16_000,
    });
    const frozen = {
      op: "save_6s" as const,
      operation_id,
      nonce,
      station_id: "local-program" as const,
      session_id,
      source_id,
      run: "2:5:1",
      start_ms: 10_000,
      end_ms: 16_000,
      source_mode: "live_delay" as const,
    };
    let shielded = true;
    let savedReq: SaveRequest | undefined;
    const step = async (req: SaveRequest) => {
      if (req.op === "status") return { kind: "not_found", operation_id: req.operation_id };
      if (req.op !== "save") throw new Error(`Unexpected op: ${req.op}`);
      savedReq = req;
      return {
        kind: "saved",
        operation_id: req.operation_id,
        take_id: "44".repeat(16),
        object_sha256: "55".repeat(32),
        requested_start_ms: req.start_ms,
        requested_end_ms: req.end_ms,
        actual_start_ms: req.start_ms,
        actual_end_ms: req.end_ms,
        duration_ms: req.end_ms - req.start_ms,
        bytes: "1024",
        audio_origin: "real_paired",
        reused: false,
      };
    };
    const basis = () =>
      shielded
        ? undefined
        : {
            station_id: "local-program" as const,
            session_id,
            source_id,
            source_mode: "look_back" as const,
            revision: "4",
            plan_id: "0".repeat(31) + "a",
            continuity: `local-program:${session_id}:${source_id}:2:5:1`,
          };

    const whileShielded = await saveFrozenIntent(step, frozen, basis);
    expect(whileShielded).toEqual({ kind: "rejected", operation_id, reason: "not_ready" });

    shielded = false;
    const afterResume = await saveFrozenIntent(step, frozen, basis);
    expect(afterResume).toEqual({ kind: "saved", operation_id, duration_ms: 6000, reused: false });
    // The station compares this with what plays now, not with what played at the press.
    expect(savedReq?.op === "save" ? savedReq.source_mode : undefined).toBe("look_back");
  });

  test("presses while the picture changes wait for it, in their order, and only for a moment", async () => {
    let shown = false, fits = true, waits = false;
    const done: string[] = [], acks: boolean[] = [];
    const bridge = createRemoteBridge({
      port: { control: async () => ({ kind: "disabled", reason: "test" }), publishState: async () => {}, reportSaveOutcome: async () => {},
        ackCommand: async a => { acks.push(a.accepted); }, onCommand: () => () => {} },
      stage: { canControl: () => shown && fits, settling: () => fits, entryWaits: () => waits, togglePause: () => {}, setSpeed: () => {},
        setPaused: on => { done.push(on ? "pause" : "play"); }, rewind10s: () => { done.push("rewind"); }, returnLive: () => { done.push("live"); },
        saveFrozenIntent: async ({ operation_id }) => ({ kind: "unconfirmed", operation_id }) },
    });
    const send = (action: RemoteAction) => bridge.handleCommand({ command_id: "1", session_epoch: "1", action });
    const all = Promise.all([send({ op: "rewind_10s" }), send({ op: "set_paused", paused: true }), send({ op: "return_live" })]);
    await Bun.sleep(80); expect(done).toEqual([]);
    shown = true; await all;
    expect(done).toEqual(["rewind", "pause", "live"]); expect(acks).toEqual([true, true, true]);
    // The picture never comes. Neither press may act later.
    shown = false; const began = performance.now();
    await Promise.all([send({ op: "rewind_10s" }), send({ op: "return_live" })]);
    expect(performance.now() - began).toBeLessThan(2000);
    expect(done).toHaveLength(3); expect(acks.slice(3)).toEqual([false, false]);
    fits = false; await send({ op: "rewind_10s" }); expect(acks.at(-1)).toBe(false);
    // A press in plain Live Delay is still on its way into Look-Back. The next one would replace it, but Live may end it.
    fits = shown = waits = true;
    const next = send({ op: "set_paused", paused: true });
    await Bun.sleep(80); expect(done).toHaveLength(3);
    waits = false; await next; expect(done.at(-1)).toBe("pause");
    waits = true; await send({ op: "return_live" }); expect(done.at(-1)).toBe("live");
    bridge.close();
  });
});
