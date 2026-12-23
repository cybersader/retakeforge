import type { DelayPort } from "../ipc/delayLoop";
import { parseReply, parseRequest, type Bounds, type Reply, type Request } from "../types/delayLoop";
import { stripLayout, type StripWall } from "./delayFilmstrip";
import type { StageIO, StageStatus } from "./delayStage";

export type Us = number;
export type ReplayMode = "live" | "entering" | "replay" | "returning";

export const WATCH_IDS = [
  "dock",
  "play",
  "live",
  "rates",
  "save_slot",
  "frames",
  "badge",
  "receipt",
  "inset",
  "stage",
  "timeline",
  "markers",
] as const;
export type WatchId = (typeof WATCH_IDS)[number];

export const ACTION_IDS = [
  "rewind_10s",
  "toggle_pause",
  "set_speed_1x",
  "set_speed_0_5x",
  "set_speed_0_25x",
  "toggle_frames",
  "return_live",
  "save_6s",
  "open_library",
  "back_to_camera",
] as const;
export type ActionId = (typeof ACTION_IDS)[number];

export type ReplayEvent =
  | { t: Us; k: "ipc/delay"; req: Request; reply: Reply | null; reply_t: Us | null }
  | { t: Us; k: "frame/strip"; width: number; dpr: number; cursor_ms: number }
  | { t: Us; k: "layout/rect"; id: WatchId; x: number; y: number; w: number; h: number }
  | { t: Us; k: "input/pointer"; phase: "down" | "move" | "up"; x: number; y: number; buttons: number }
  | { t: Us; k: "ui/action"; action: ActionId }
  | { t: Us; k: "state/transition"; machine: "stage" | "public"; to: StageStatus | ReplayMode };

export interface ReplayTrace {
  schema: "rf.replay.v0";
  origin: "synthetic" | "rfbug";
  events: readonly ReplayEvent[];
}

const WATCH_SET = new Set<string>(WATCH_IDS);
const ACTION_SET = new Set<string>(ACTION_IDS);
const POINTER_PHASES = new Set(["down", "move", "up"]);
const STAGE_STATUSES = new Set<string>(["warming", "gesture", "playing", "stopped", "unsupported"]);
const PUBLIC_MODES = new Set<string>(["live", "entering", "replay", "returning"]);

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function assertExactKeys(obj: Record<string, unknown>, allowed: readonly string[], label: string): void {
  const keys = Object.keys(obj);
  if (keys.length !== allowed.length || keys.some(k => !allowed.includes(k))) {
    throw new Error(`Invalid keys in ${label}: got [${keys.sort().join(", ")}], expected [${[...allowed].sort().join(", ")}]`);
  }
}

function assertNonNegativeInt(value: unknown, label: string): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0) {
    throw new Error(`Expected non-negative safe integer for ${label}`);
  }
  return value;
}

function assertFiniteNumber(value: unknown, label: string): number {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    throw new Error(`Expected finite number for ${label}`);
  }
  return value;
}

export function parseTrace(json: unknown): ReplayTrace {
  if (!isRecord(json)) throw new Error("Replay trace must be an object");
  assertExactKeys(json, ["schema", "origin", "events"], "ReplayTrace");
  if (json.schema !== "rf.replay.v0") throw new Error(`Unsupported trace schema: ${String(json.schema)}`);
  if (json.origin !== "synthetic" && json.origin !== "rfbug") {
    throw new Error(`Invalid trace origin: ${String(json.origin)}`);
  }
  if (!Array.isArray(json.events)) throw new Error("Replay trace events must be an array");

  const parsed: ReplayEvent[] = [];
  let prevT = 0;

  for (let i = 0; i < json.events.length; i++) {
    const raw = json.events[i];
    const label = `events[${i}]`;
    if (!isRecord(raw)) throw new Error(`${label} must be an object`);
    const t = assertNonNegativeInt(raw.t, `${label}.t`);
    if (i > 0 && t < prevT) {
      throw new Error(`Non-monotonic timestamp at ${label}: ${t} < ${prevT}`);
    }
    prevT = t;

    switch (raw.k) {
      case "ipc/delay": {
        assertExactKeys(raw, ["t", "k", "req", "reply", "reply_t"], label);
        const req = parseRequest(raw.req);
        const reply = raw.reply === null ? null : parseReply(raw.reply);
        let replyT: number | null;
        if (reply === null) {
          if (raw.reply_t !== null) throw new Error(`${label}.reply_t must be null when reply is null`);
          replyT = null;
        } else {
          replyT = assertNonNegativeInt(raw.reply_t, `${label}.reply_t`);
          if (replyT < t) throw new Error(`${label}.reply_t (${replyT}) precedes t (${t})`);
        }
        parsed.push({ t, k: "ipc/delay", req, reply, reply_t: replyT });
        break;
      }
      case "frame/strip": {
        assertExactKeys(raw, ["t", "k", "width", "dpr", "cursor_ms"], label);
        const width = assertFiniteNumber(raw.width, `${label}.width`);
        const dpr = assertFiniteNumber(raw.dpr, `${label}.dpr`);
        const cursorMs = assertFiniteNumber(raw.cursor_ms, `${label}.cursor_ms`);
        if (width <= 0 || dpr <= 0 || cursorMs < 0) {
          throw new Error(`Out-of-range frame/strip metrics at ${label}`);
        }
        parsed.push({ t, k: "frame/strip", width, dpr, cursor_ms: cursorMs });
        break;
      }
      case "layout/rect": {
        assertExactKeys(raw, ["t", "k", "id", "x", "y", "w", "h"], label);
        if (typeof raw.id !== "string" || !WATCH_SET.has(raw.id)) {
          throw new Error(`Invalid layout/rect watch id at ${label}: ${String(raw.id)}`);
        }
        parsed.push({
          t,
          k: "layout/rect",
          id: raw.id as WatchId,
          x: assertFiniteNumber(raw.x, `${label}.x`),
          y: assertFiniteNumber(raw.y, `${label}.y`),
          w: assertFiniteNumber(raw.w, `${label}.w`),
          h: assertFiniteNumber(raw.h, `${label}.h`),
        });
        break;
      }
      case "input/pointer": {
        assertExactKeys(raw, ["t", "k", "phase", "x", "y", "buttons"], label);
        if (typeof raw.phase !== "string" || !POINTER_PHASES.has(raw.phase)) {
          throw new Error(`Invalid input/pointer phase at ${label}: ${String(raw.phase)}`);
        }
        parsed.push({
          t,
          k: "input/pointer",
          phase: raw.phase as "down" | "move" | "up",
          x: assertFiniteNumber(raw.x, `${label}.x`),
          y: assertFiniteNumber(raw.y, `${label}.y`),
          buttons: assertNonNegativeInt(raw.buttons, `${label}.buttons`),
        });
        break;
      }
      case "ui/action": {
        assertExactKeys(raw, ["t", "k", "action"], label);
        if (typeof raw.action !== "string" || !ACTION_SET.has(raw.action)) {
          throw new Error(`Invalid ui/action at ${label}: ${String(raw.action)}`);
        }
        parsed.push({ t, k: "ui/action", action: raw.action as ActionId });
        break;
      }
      case "state/transition": {
        assertExactKeys(raw, ["t", "k", "machine", "to"], label);
        if (raw.machine === "stage") {
          if (typeof raw.to !== "string" || !STAGE_STATUSES.has(raw.to)) {
            throw new Error(`Invalid stage transition at ${label}: ${String(raw.to)}`);
          }
          parsed.push({ t, k: "state/transition", machine: "stage", to: raw.to as StageStatus });
        } else if (raw.machine === "public") {
          if (typeof raw.to !== "string" || !PUBLIC_MODES.has(raw.to)) {
            throw new Error(`Invalid public transition at ${label}: ${String(raw.to)}`);
          }
          parsed.push({ t, k: "state/transition", machine: "public", to: raw.to as ReplayMode });
        } else {
          throw new Error(`Invalid state/transition machine at ${label}: ${String(raw.machine)}`);
        }
        break;
      }
      default:
        throw new Error(`Unknown event kind at ${label}: ${String(raw.k)}`);
    }
  }

  return { schema: "rf.replay.v0", origin: json.origin, events: parsed };
}

export interface VirtualClock {
  now(): number;
  timer(ms: number, fire: () => void): () => void;
  frame(cb: (nowMs: number) => void): () => void;
  advanceTo(ms: number): Promise<void>;
  pending(): number;
}

async function drainMicrotasks(): Promise<void> {
  for (let i = 0; i < 6; i++) {
    await Promise.resolve();
  }
}

export function createVirtualClock(maxFirings = 10_000): VirtualClock {
  interface Entry {
    at: number;
    seq: number;
    fire: () => void;
    cancelled: boolean;
  }

  let currentMs = 0;
  let seq = 0;
  let totalFirings = 0;
  const timers: Entry[] = [];
  const frames = new Map<number, (nowMs: number) => void>();

  function schedule(at: number, fire: () => void): () => void {
    const entry: Entry = { at, seq: ++seq, fire, cancelled: false };
    timers.push(entry);
    return () => {
      entry.cancelled = true;
    };
  }

  function nextDue(limitMs: number): Entry | undefined {
    let bestIdx = -1;
    let best: Entry | undefined;
    for (let i = 0; i < timers.length; i++) {
      const candidate = timers[i];
      if (candidate.cancelled) continue;
      if (candidate.at > limitMs) continue;
      if (!best || candidate.at < best.at || (candidate.at === best.at && candidate.seq < best.seq)) {
        best = candidate;
        bestIdx = i;
      }
    }
    if (bestIdx >= 0) timers.splice(bestIdx, 1);
    return best;
  }

  return {
    now() {
      return currentMs;
    },
    timer(ms, fire) {
      return schedule(currentMs + Math.max(0, ms), fire);
    },
    frame(cb) {
      const id = ++seq;
      frames.set(id, cb);
      return () => {
        frames.delete(id);
      };
    },
    async advanceTo(targetMs) {
      if (!Number.isFinite(targetMs) || targetMs < currentMs) {
        throw new Error(`VirtualClock cannot move backwards from ${currentMs} to ${targetMs}`);
      }
      await drainMicrotasks();
      while (true) {
        const due = nextDue(targetMs);
        if (!due) break;
        totalFirings += 1;
        if (totalFirings > maxFirings) {
          throw new Error(`VirtualClock exceeded maxFirings (${maxFirings}) at ${due.at}ms`);
        }
        currentMs = due.at;
        due.fire();
        await drainMicrotasks();
      }
      currentMs = targetMs;
      if (frames.size > 0) {
        const snapshot = [...frames.entries()];
        frames.clear();
        for (const [, cb] of snapshot) {
          cb(currentMs);
        }
        await drainMicrotasks();
      }
    },
    pending() {
      let count = 0;
      for (const entry of timers) if (!entry.cancelled) count += 1;
      return count + frames.size;
    },
  };
}

export interface ReplayPort extends DelayPort {
  readonly sent: readonly Request[];
  unconsumed(): ReplayEvent[];
}

export interface ReplayPortOptions {
  match: "strict" | "op";
  onMiss: "throw" | "stale_view";
}

function canonicalKey(value: unknown): string {
  if (value === null || typeof value !== "object") return JSON.stringify(value);
  if (Array.isArray(value)) return `[${value.map(canonicalKey).join(",")}]`;
  const record = value as Record<string, unknown>;
  const keys = Object.keys(record).sort();
  return `{${keys.map(k => `${JSON.stringify(k)}:${canonicalKey(record[k])}`).join(",")}}`;
}

export function replayPort(clock: VirtualClock, trace: ReplayTrace, opts: ReplayPortOptions): ReplayPort {
  const queue = trace.events
    .filter((ev): ev is Extract<ReplayEvent, { k: "ipc/delay" }> => ev.k === "ipc/delay")
    .map(ev => ({ ev, consumed: false }));
  const sent: Request[] = [];

  return {
    sent,
    unconsumed() {
      return queue.filter(item => !item.consumed).map(item => item.ev);
    },
    step(request) {
      const parsedReq = parseRequest(request);
      sent.push(parsedReq);

      const reqKey = opts.match === "strict" ? canonicalKey(parsedReq) : parsedReq.op;
      const item = queue.find(candidate => {
        if (candidate.consumed) return false;
        const candidateKey = opts.match === "strict" ? canonicalKey(candidate.ev.req) : candidate.ev.req.op;
        return candidateKey === reqKey;
      });

      if (!item) {
        if (opts.onMiss === "stale_view") {
          return Promise.resolve({ kind: "rejected", reason: "stale_view" });
        }
        return Promise.reject(new Error(`ReplayPort miss for op "${parsedReq.op}" at ${clock.now()}ms`));
      }

      item.consumed = true;
      if (item.ev.reply === null) {
        return new Promise<Reply>(() => {});
      }

      const replyAtMs = (item.ev.reply_t ?? item.ev.t) / 1000;
      const delayMs = Math.max(0, replyAtMs - clock.now());
      const replyPayload = item.ev.reply;
      return new Promise<Reply>(resolve => {
        clock.timer(delayMs, () => {
          resolve(parseReply(structuredClone(replyPayload)));
        });
      });
    },
  };
}

export function replayIO(clock: VirtualClock, _port: ReplayPort): StageIO {
  return {
    windows: false,
    now: () => clock.now(),
    timer: (ms, fire) => clock.timer(ms, fire),
    supports: () => true,
    async fetch() {
      return new Response(null, { status: 404, headers: { "x-rf-proto": "1" } });
    },
    create() {
      throw new Error("replayIO.create() is intentionally unsupported in Slice 1 (no DOM media fakes yet)");
    },
  };
}

export interface StripSample {
  t: number;
  cursor: number;
  reported: number;
  drawn: number;
  wallX: number;
  age: number;
  visible: string[];
}

export async function driveStrip(
  trace: ReplayTrace,
  clock: VirtualClock,
  wall: StripWall,
): Promise<StripSample[]> {
  const port = replayPort(clock, trace, { match: "strict", onMiss: "throw" });
  let latestBounds: Bounds | undefined;
  const samples: StripSample[] = [];

  for (const ev of trace.events) {
    if (ev.k === "ipc/delay") {
      const req = ev.req;
      clock.timer(Math.max(0, ev.t / 1000 - clock.now()), () => {
        void port.step(req).then(reply => {
          if (reply.kind === "replay_bounds" || reply.kind === "replay_window") {
            latestBounds = reply.bounds;
          }
        }).catch(() => {});
      });
    }
  }

  for (const ev of trace.events) {
    if (ev.k !== "frame/strip") continue;
    const frameMs = ev.t / 1000;
    await clock.advanceTo(frameMs);
    if (!latestBounds) continue;
    const drawn = wall.at(latestBounds, ev.cursor_ms, clock.now());
    const layout = stripLayout({ ...latestBounds, wall_ms: drawn }, ev.cursor_ms, ev.width, ev.dpr);
    samples.push({
      t: frameMs,
      cursor: ev.cursor_ms,
      reported: latestBounds.wall_ms,
      drawn,
      wallX: layout.wall,
      age: (drawn - ev.cursor_ms) / 1000,
      visible: layout.visible,
    });
  }

  return samples;
}

export function rulerJolts(samples: readonly StripSample[], tolMs = 40): number {
  let jolts = 0;
  for (let i = 1; i < samples.length; i++) {
    const prev = samples[i - 1];
    const curr = samples[i];
    const dt = curr.t - prev.t;
    const deltaDrawn = curr.drawn - prev.drawn;
    if (deltaDrawn < -2 || Math.abs(deltaDrawn - dt) > tolMs) {
      jolts += 1;
    }
  }
  return jolts;
}

export function coastOverrun(samples: readonly StripSample[]): number {
  let maxOverrun = 0;
  for (const sample of samples) {
    const overrun = sample.drawn - sample.reported;
    if (overrun > maxOverrun) maxOverrun = overrun;
  }
  return maxOverrun;
}
