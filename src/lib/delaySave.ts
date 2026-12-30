import { pageEvent } from "../logger";
import type { DelayPort } from "../ipc/delayLoop";
import { sameAxis, type Bounds, type Plan, type Reply, type StreamAxis, type Target } from "../types/delayLoop";
import { parseSaveReply, parseSaveRequest, type SaveIntent, type LibraryProblem, type SaveRange, type SaveRequest } from "../types/save";
import type { RemoteSaveAction, RemoteSaveStatus } from "../types/remote";
import { libraryProblem } from "./clipLibrary";
import { sameTarget } from "./delayLoopController";
import { keptSpan, requestFor, type Span } from "./saveSpan";
import { canonicalSaveOperationId } from "./sha256";

export type SaveSource = { mode: SaveRange["source_mode"]; target: Target; plan: Plan; bounds: Bounds };

/** Names one uninterrupted run of a stream. After a restart the same times mean other footage. Same as `ContinuityFence::run` in Rust. */
export function streamRun({ ring_generation, publisher_epoch, codec_epoch }: StreamAxis["fence"]) {
  return `${ring_generation}:${publisher_epoch}:${codec_epoch}`;
}
const keyOf = (ids: { station_id: string; session_id: string; source_id: string }, run: string) =>
  `${ids.station_id}:${ids.session_id}:${ids.source_id}:${run}`;
export function continuityKey({ station_id, session_id, fence }: StreamAxis) {
  return keyOf({ station_id, session_id, source_id: fence.source_id }, streamRun(fence));
}
/** The stream that a Save from a phone belongs to. A page from before an update does not say it, so nothing matches it. */
const streamOf = (frozen: RemoteSaveAction) => frozen.run === undefined ? undefined : keyOf(frozen, frozen.run);

export type SaveBasis = Omit<SaveRange, "start_ms" | "end_ms"> & { continuity?: string };
export type TrackedSaveRange = SaveRange & { continuity?: string };
function basis({ mode, target, plan }: Omit<SaveSource, "bounds">): SaveBasis | undefined {
  const axis = plan.range.axis;
  if (!target.reader || axis.session_id !== target.session_id || axis.station_id !== target.station_id) return;
  return { station_id: target.station_id, session_id: target.session_id, source_id: axis.fence.source_id,
    source_mode: mode, revision: target.revision, plan_id: BigInt(plan.plan_id).toString(16).padStart(32, "0"),
    continuity: continuityKey(axis) };
}

/** What was playing, without the borders of the buffer. */
export type SaveEvidence = Omit<SaveSource, "bounds">;
export type SaveObservedPort = DelayPort & { peek(): Promise<SaveSource | undefined>;
  /** The newest picture that was playing. Known also while nobody asks for the borders of the buffer. */
  evidence(): SaveEvidence | undefined;
  boundsOf(axis: StreamAxis, wanted: () => boolean): Promise<Bounds | undefined> };

/** Track playback plans even with the dock tucked. Only a visible Save button needs
 * extra bounds metadata; that peek must never hold up a reader tick. */
export function observeSaveSource(port: DelayPort, watching: () => boolean,
  publish: (source?: SaveSource) => void, track: (active?: SaveBasis) => void = () => {}, timeoutMs = 1500): SaveObservedPort {
  let sequence = 0, peekId = 0, pending: number | undefined;
  let latestLive: Omit<SaveSource, "bounds"> | undefined;
  let latestReplay: SaveSource | undefined;
  let last: SaveEvidence | undefined;
  let onDemandPeek: Promise<SaveSource | undefined> | undefined;
  function clearLive() {
    latestLive = undefined;
    latestReplay = undefined;
    pending = undefined;
  }
  function observe(reply: Reply, id: number) {
    if (id !== sequence) return;
    if (reply.kind === "replay_window" && reply.plan) {
      clearLive();
      const source: SaveSource = { mode: "look_back", target: reply.target, plan: reply.plan, bounds: reply.bounds };
      last = latestReplay = source;
      track(basis(source));
      return publish(watching() ? source : undefined);
    }
    if (reply.kind !== "snapshot" || reply.mode !== "stage" || reply.state.kind !== "ready") {
      clearLive();
      track();
      return publish();
    }
    const live = { mode: "live_delay" as const, target: reply.target, plan: reply.state.plan };
    const sameStream = latestLive !== undefined
      && sameTarget(latestLive.target, live.target)
      && sameAxis(latestLive.plan.range.axis, live.plan.range.axis);
    latestReplay = undefined;
    last = latestLive = live;
    track(basis(live));
    if (!watching()) {
      pending = undefined;
      return publish();
    }
    if (pending !== undefined) {
      if (sameStream) return;
      pending = undefined;
    }
    const currentPeek = ++peekId;
    pending = currentPeek;
    const timer = setTimeout(finish, timeoutMs);
    function finish(result?: Reply) {
      if (pending !== currentPeek) return;
      clearTimeout(timer);
      pending = undefined;
      if (!watching() || !latestLive) return;
      publish(result?.kind === "replay_bounds"
        && sameTarget(latestLive.target, result.target)
        && sameAxis(latestLive.plan.range.axis, result.bounds.axis)
        ? { ...latestLive, bounds: result.bounds } : undefined);
    }
    void port.step({ op: "replay_bounds", target: live.target }).then(finish, () => finish());
  }
  function peek(): Promise<SaveSource | undefined> {
    if (latestReplay) return Promise.resolve(latestReplay);
    if (!latestLive) return Promise.resolve(undefined);
    if (onDemandPeek) return onDemandPeek;
    const live = latestLive;
    const reqSeq = sequence;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const run = new Promise<SaveSource | undefined>(resolve => {
      let settled = false;
      const done = (result?: Reply) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        if (sequence !== reqSeq || latestLive !== live) {
          resolve(undefined);
          return;
        }
        resolve(result?.kind === "replay_bounds"
          && sameTarget(live.target, result.target)
          && sameAxis(live.plan.range.axis, result.bounds.axis)
          ? { ...live, bounds: result.bounds } : undefined);
      };
      timer = setTimeout(() => done(), timeoutMs);
      void port.step({ op: "replay_bounds", target: live.target }).then(done, () => done());
    }).finally(() => {
      if (onDemandPeek === run) onDemandPeek = undefined;
    });
    onDemandPeek = run;
    return run;
  }
  /** The borders of the buffer of one stream, for a press that already knows its moment. It does not matter
   * whether Live Delay or Look-Back brings them, or whether the picture has changed meanwhile. */
  async function boundsOf(axis: StreamAxis, wanted: () => boolean): Promise<Bounds | undefined> {
    const until = performance.now() + timeoutMs;
    let found: Bounds | undefined, asking: Promise<void> | undefined;
    while (performance.now() < until && wanted()) {
      if (latestReplay && sameAxis(latestReplay.bounds.axis, axis)) return latestReplay.bounds;
      if (!asking && latestLive && sameAxis(latestLive.plan.range.axis, axis)) {
        asking = port.step({ op: "replay_bounds", target: latestLive.target }).then(reply => {
          if (reply.kind === "replay_bounds" && sameAxis(reply.bounds.axis, axis)) found = reply.bounds;
        }).catch(() => {}).finally(() => { asking = undefined; });
      }
      const pause = new Promise<void>(resolve => setTimeout(resolve, 50));
      await Promise.race([pause, asking ?? pause]);
      if (found) return wanted() ? found : undefined;
      await pause;
    }
  }
  return {
    peek, boundsOf, evidence: () => last,
    step(request) {
      const result = port.step(request);
      if (!["start", "play", "query", "look_back", "replay_window", "return_live", "cancel_switch", "stop"].includes(request.op)) return result;
      // Order by request, not response: an old camera can answer after its replacement.
      const id = ++sequence;
      void result.then(reply => observe(reply, id)).catch(() => {
        if (id === sequence) { clearLive(); track(); publish(); }
      });
      return result;
    },
  };
}

/** Freeze the exact available span on the first tap, never on a retry. Both tracks
 * must be complete, even if the visible delay wall is already further ahead. */
export function saveRange(source: SaveSource, cursorMs: number): TrackedSaveRange | undefined {
  const { plan, bounds, mode } = source;
  const active = basis(source);
  if (!active || !sameAxis(plan.range.axis, bounds.axis)) return;
  const anchor = mode === "live_delay" ? plan.planned_target_ms : cursorMs;
  const end_ms = Math.min(anchor, bounds.wall_ms, bounds.safe_end_ms);
  const start_ms = Math.max(bounds.oldest_ms, end_ms - 6000);
  if (!Number.isSafeInteger(end_ms) || end_ms - start_ms < 1000) return;
  return { ...active, start_ms, end_ms };
}

/** The same range as the clip that it gives, so a phone names the length that is really kept. */
export function wholeRange(bounds: Bounds, range: TrackedSaveRange | undefined): TrackedSaveRange | undefined {
  const kept = range && keptSpan(bounds, range), wanted = kept && requestFor(bounds, kept);
  return range && wanted ? { ...range, ...wanted } : range;
}

/** Freeze the range someone chose. It is saved whole or not at all. */
export function chosenSaveRange(source: SaveSource, shown: Span): TrackedSaveRange | undefined {
  const active = basis(source);
  if (!active || source.mode !== "look_back" || !sameAxis(source.plan.range.axis, source.bounds.axis)) return;
  const wanted = requestFor(source.bounds, shown);
  return wanted && { ...active, ...wanted };
}

function hex(bytes: Uint8Array) {
  return Array.from(bytes, b => b.toString(16).padStart(2, "0")).join("");
}
export async function operationId(fields:
  Pick<SaveIntent, "nonce" | "station_id" | "session_id" | "source_id" | "start_ms" | "end_ms">) {
  return canonicalSaveOperationId(fields);
}

/** The buffer holds 60 seconds, so after this no clip can still be waiting in it. */
export const KEEP_ASKING_MS = 75_000;
/** Most busy answers last a few milliseconds. Later questions come slower, to spare a slow disk. */
export const askAgainAfter = (turn: number) => [250, 500, 1000, 2000][turn] ?? 3000;
/** The time that one Save may keep asking. A question shortly before the limit gets less time, and after the
 * limit there is always one more question, because the computer may have slept through it. */
export function askingTime(limitMs: number, timeoutMs = 0) {
  const end = performance.now() + limitMs;
  let until = 0, last = false;
  return {
    /** Call before each question. */
    next() {
      const now = performance.now();
      last = now >= end;
      until = last ? now + timeoutMs : Math.max(end, now + 1000);
    },
    last: () => last,
    left: () => Math.min(timeoutMs, Math.max(0, until - performance.now())),
    pause: (ms: number) => new Promise<void>(resolve => setTimeout(resolve, Math.min(ms, Math.max(0, end - performance.now())))),
  };
}

/** One question about a Save from a phone. `keepAskingFrozenIntent` repeats it. */
export async function saveFrozenIntent(
  step: SaveStep,
  frozen: RemoteSaveAction,
  current: () => SaveBasis | undefined,
  timeLeft = () => 15000,
): Promise<RemoteSaveStatus> {
  const { operation_id } = frozen;
  const expectedId = canonicalSaveOperationId(frozen);
  if (expectedId !== operation_id || frozen.end_ms <= frozen.start_ms ||
      frozen.end_ms - frozen.start_ms < 1000 || frozen.end_ms - frozen.start_ms > 12000) {
    return { kind: "rejected", operation_id, reason: "invalid_range" };
  }

  async function send(request: SaveRequest) {
    parseSaveRequest(request);
    let timer: ReturnType<typeof setTimeout> | undefined;
    const limit = new Promise<never>((_, reject) => {
      timer = setTimeout(() => reject(new Error("Save unconfirmed")), timeLeft());
    });
    try {
      return parseSaveReply(await Promise.race([step(request), limit]));
    } finally {
      clearTimeout(timer);
    }
  }

  try {
    let reply = await send({ op: "status", operation_id });
    if (reply.kind === "saved" && reply.operation_id === operation_id) {
      return { kind: "saved", operation_id, duration_ms: reply.duration_ms, reused: true };
    }
    if (reply.kind === "in_progress" && reply.operation_id === operation_id) {
      return { kind: "saving", operation_id };
    }
    if (reply.kind === "disabled") {
      return { kind: "rejected", operation_id, reason: "not_ready" };
    }
    if (reply.kind === "not_found" && reply.operation_id === operation_id) {
      const active = current();
      if (!active) return { kind: "rejected", operation_id, reason: "not_ready" };
      if (active.continuity !== streamOf(frozen)) {
        return { kind: "rejected", operation_id, reason: "stale_session" };
      }
      const wireIntent: SaveIntent = Object.freeze({
        op: "save",
        operation_id,
        nonce: frozen.nonce,
        station_id: frozen.station_id,
        session_id: frozen.session_id,
        source_id: frozen.source_id,
        run: frozen.run,
        start_ms: frozen.start_ms,
        end_ms: frozen.end_ms,
        // Playback may have changed since the press. The station checks this against what plays now.
        source_mode: active.source_mode,
        revision: active.revision,
        plan_id: active.plan_id,
      });
      reply = await send(wireIntent);
    }

    if (reply.kind === "saved" && reply.operation_id === operation_id &&
        reply.requested_start_ms === frozen.start_ms && reply.requested_end_ms === frozen.end_ms) {
      return { kind: "saved", operation_id, duration_ms: reply.duration_ms, reused: reply.reused };
    }
    if (reply.kind === "in_progress" && reply.operation_id === operation_id) {
      return { kind: "saving", operation_id };
    }
    if (reply.kind === "disabled") {
      return { kind: "rejected", operation_id, reason: "not_ready" };
    }
    if (reply.kind === "rejected") {
      if (reply.code === "expired") return { kind: "expired", operation_id };
      if (reply.code === "disk_full") return { kind: "rejected", operation_id, reason: "failed" };
      if (reply.code === "storage_error") return { kind: "unconfirmed", operation_id };
      if (reply.code === "busy") return { kind: "rejected", operation_id, reason: "busy" };
      // Ahead of what the TV has shown, for example after a change to a longer delay. Waiting would keep another moment.
      // Whole groups of pictures and the clocks of phone and camera can make a right Save a little early.
      if (reply.code === "not_ready" && reply.wall_ms !== null && frozen.end_ms > reply.wall_ms + 2000) {
        return { kind: "rejected", operation_id, reason: "invalid_range" };
      }
      if (reply.code === "not_ready") return { kind: "rejected", operation_id, reason: "not_ready" };
      if (reply.code === "invalid_range") return { kind: "rejected", operation_id, reason: "invalid_range" };
      if (reply.code === "stale_session") return { kind: "rejected", operation_id, reason: "stale_session" };
      if (reply.code === "audio_unsupported" || reply.code === "timing_unsupported") {
        return { kind: "rejected", operation_id, reason: "unsupported" };
      }
      return { kind: "rejected", operation_id, reason: "failed" };
    }
    return { kind: "unconfirmed", operation_id };
  } catch {
    return { kind: "unconfirmed", operation_id };
  }
}

/** Ask about one Save from a phone until it is saved, refused or no longer in the buffer. The operation ID
 * and the range never change, so this cannot make a second clip. `session` names the run of Live Delay, and is undefined while there is none. */
export async function keepAskingFrozenIntent(step: SaveStep, frozen: RemoteSaveAction, current: () => SaveBasis | undefined,
  { limitMs = KEEP_ASKING_MS, pause = askAgainAfter, timeoutMs = 15000, stopped = (): boolean => false, session = (): number | undefined => 0 } = {}): Promise<RemoteSaveStatus> {
  const time = askingTime(limitMs, timeoutMs), { operation_id } = frozen, began = session();
  let unsure = false, sent: SaveBasis | undefined;
  // The same camera can come back as a new stream, where these times mean other footage. That can also have
  // happened before this question arrived, so the phone says which stream it was looking at. An older page does
  // not, so there is nothing to wait for.
  const replaced = () => {
    const active = current();
    return frozen.run === undefined || (!!active && (active.continuity !== streamOf(frozen) ||
      (frozen.revision !== undefined && active.revision !== frozen.revision)));
  };
  function plan() {
    const active = current();
    if (active && !replaced()) return sent = active;
    // The request that was already sent lets the station finish a clip that it had begun to write.
    return unsure ? sent : undefined;
  }
  for (let turn = 0; ; turn++) {
    time.next();
    const status = await saveFrozenIntent(step, frozen, plan, time.left);
    const waiting = status.kind === "saving" || status.kind === "unconfirmed" || (status.kind === "rejected" &&
      (status.reason === "busy" || status.reason === "not_ready" || status.reason === "stale_session"));
    if (!waiting || stopped()) return status;
    // Until a Save was sent, a question that failed says nothing about a clip.
    if (status.kind !== "rejected") unsure ||= status.kind === "saving" || !!sent;
    // The station looks for a finished clip before it answers "stale", so then nothing is on the disk.
    else if ((replaced() || began === undefined || session() !== began) && (!unsure || status.reason === "stale_session")) {
      return { kind: "rejected", operation_id, reason: "stale_session" };
    }
    if (time.last()) return { kind: unsure ? "unconfirmed" : "expired", operation_id };
    await time.pause(pause(turn));
  }
}

function fallbackContinuity(ref: Pick<SaveRange, "station_id" | "session_id" | "source_id">) {
  return `${ref.station_id}:${ref.session_id}:${ref.source_id}`;
}

export type SaveState =
  | { kind: "idle" }
  | { kind: "hidden"; problem?: LibraryProblem }
  | { kind: "saving"; source_id: string; continuity: string }
  | { kind: "saved"; source_id: string; continuity: string; duration_ms: number }
  /** `retry` means Replay is still asking by itself. `message` is the short line in the corner, `hint` is for the panel. */
  | { kind: "retry" | "failed"; source_id: string; continuity: string; message: string; hint: string };

export const saveText = {
  busy: { message: "Still saving the clip", hint: "Replay is busy and is still trying to save this clip. You do not need to do anything." },
  checking: { message: "Checking if the clip was saved", hint: "Replay is checking if this clip was saved. You do not need to do anything." },
  gone: { message: "Nothing was saved. That video is gone.",
    hint: "Nothing was saved, because that video has rolled off. Press Save to keep the part marked now." },
  refused: { message: "Nothing was saved. Press Save again.", hint: "Nothing was saved. Press Save again, or choose another part." },
  tooLarge: { message: "Nothing was saved. Choose a shorter part.",
    hint: "Nothing was saved, because this part is too large. Choose a shorter part." },
  otherCamera: { message: "Previous clip not saved", hint: "The previous clip was not saved, because the video started again. Press Save to keep the part marked now." },
  stopped: { message: "Nothing was saved. Live Delay stopped.",
    hint: "Nothing was saved, because Live Delay stopped before this clip was ready." },
  waiting: { message: "The last press was not saved. Two clips are still being saved.",
    hint: "The last press was not saved, because two clips are still being saved. Press Save again in a moment." },
  unsureStopped: { message: "Live Delay stopped. Check your saved clips.",
    hint: "One clip could not be confirmed. Look for it in your saved clips. The next one was not saved, because Live Delay stopped." },
  off: { message: "Nothing was saved. Save is off.", hint: "Nothing was saved, because Save does not work here right now." },
  diskFull: { message: "Nothing was saved. The drive is full.",
    hint: "Nothing was saved because the drive is full. Free up space and press Save again." },
  unconfirmed: { message: "Could not confirm the clip. Check your saved clips.",
    hint: "Replay could not confirm this clip. Look for it in your saved clips. You can press Save again." },
} as const;
export function saveFault(message: string, operation?: string) {
  const code = Object.entries(saveText).find(([, text]) => text.message === message)?.[0];
  pageEvent(`save_${code ?? "off"}`, true, undefined, operation);
}
type SaveText = typeof saveText[keyof typeof saveText];
export type SaveStep = (request: SaveRequest) => Promise<unknown>;
type SaveRecord = { wire: SaveIntent; continuity: string; began: number | undefined };
/** Done, or a reason to ask again. "unsure" means a clip may already be on the disk. */
type SaveAnswer = { saved: number } | { problem: LibraryProblem | undefined } | { failed: SaveText } | "busy" | "unsure";

export function createSaveClient(step: SaveStep, show: (state: SaveState) => void, current: () => SaveBasis | undefined,
  nonce = () => hex(crypto.getRandomValues(new Uint8Array(16))), timeoutMs = 15000, pollMs = 1000,
  { limitMs = KEEP_ASKING_MS, quietMs = 1500, pause = askAgainAfter, session = (): number | undefined => 0 } = {}) {
  let state: SaveState = { kind: "hidden" };
  let poll: ReturnType<typeof setTimeout> | undefined;
  let closed = false;
  let cancel: (() => void) | undefined;
  let askNow: (() => void) | undefined;
  function set(next: SaveState, operation?: string) {
    if (closed) return;
    if (next.kind === "failed") saveFault(next.message, operation);
    state = next;
    show(next);
  }
  async function send(request: SaveRequest, waitMs = timeoutMs) {
    parseSaveRequest(request);
    let timer: ReturnType<typeof setTimeout> | undefined;
    const limit = new Promise<never>((_, reject) => {
      cancel = () => reject(new Error("Save unconfirmed"));
      timer = setTimeout(cancel, waitMs);
    });
    try { return parseSaveReply(await Promise.race([step(request), limit])); }
    finally { clearTimeout(timer); cancel = undefined; }
  }
  async function describe() {
    if (closed || state.kind !== "hidden" || cancel) return;
    clearTimeout(poll);
    try {
      const reply = await send({ op: "describe" });
      const problem = reply.kind === "disabled" && libraryProblem(reply.reason);
      if (problem) set({ kind: "hidden", problem });
      if (closed || (reply.kind !== "ready" && reply.kind !== "rejected")) return;
      if (reply.kind === "ready" && reply.library_ready) set({ kind: "idle" });
      else poll = setTimeout(describe, pollMs);
    } catch { /* An older or unreachable host adds nothing to the room screen. */ }
  }
  /** Why this Save can no longer be made, if its stream was replaced or Live Delay has ended. */
  function ended({ continuity, began }: SaveRecord): SaveText | undefined {
    const active = current();
    if (active && (active.continuity ?? fallbackContinuity(active)) !== continuity) return saveText.otherCamera;
    return began === undefined || session() !== began ? saveText.stopped : undefined;
  }
  /** Ask once. After the first time, look for the finished clip before sending the same Save again. */
  async function ask(record: SaveRecord, again: boolean, timeLeft: () => number): Promise<SaveAnswer> {
    const { wire: frozen, continuity } = record, { operation_id } = frozen;
    try {
      let reply = await send(again ? { op: "status", operation_id } : frozen, timeLeft());
      if (again) {
        // A question that was itself turned away says nothing about the clip.
        if (reply.kind === "rejected") return reply.code === "storage_error" ? "unsure" : "busy";
        if (!closed && reply.kind === "not_found" && reply.operation_id === operation_id) {
          // Read after status: playback can change readers or publishers while reconciling.
          const active = current();
          const same = active && (active.continuity ?? fallbackContinuity(active)) === continuity;
          // Without the same stream, the exact original request still lets Rust repair a Save whose
          // manifest was written, without ever capturing footage from a replacement publisher.
          reply = await send(same ? Object.freeze({ ...frozen,
            revision: active.revision, plan_id: active.plan_id, source_mode: active.source_mode }) : frozen, timeLeft());
        }
      }
      if (reply.kind === "disabled") return { problem: libraryProblem(reply.reason) };
      if (reply.kind === "rejected") {
        switch (reply.code) {
          case "disk_full": return { failed: saveText.diskFull };
          // A manifest may already exist even if the directory sync failed.
          case "storage_error": return "unsure";
          case "busy": case "not_ready": return "busy";
          // Playback renews its plan all the time. Only a new stream means that the footage is gone.
          case "stale_session": {
            const failed = ended(record);
            return failed ? { failed } : "busy";
          }
          case "expired": return { failed: saveText.gone };
          case "invalid_range": return { failed: saveText.tooLarge };
          default: return { failed: saveText.refused };
        }
      }
      if (reply.kind !== "saved" || reply.operation_id !== operation_id || reply.requested_start_ms !== frozen.start_ms ||
        reply.requested_end_ms !== frozen.end_ms) return "unsure";
      return { saved: reply.duration_ms };
    } catch { return "unsure"; }
  }
  /** One press ends here by itself: saved, refused, or no longer in the buffer. */
  async function settle(record: SaveRecord) {
    const { continuity, wire: { source_id } } = record;
    const started = performance.now(), time = askingTime(limitMs, timeoutMs);
    let unsure = false;
    for (let turn = 0; ; turn++) {
      time.next();
      const answer = await ask(record, turn > 0, time.left);
      if (closed) return;
      if (typeof answer === "object") {
        if ("saved" in answer) return set({ kind: "saved", source_id, continuity, duration_ms: answer.saved });
        if ("failed" in answer) return set({ kind: "failed", source_id, continuity, ...answer.failed }, record.wire.operation_id);
        return set({ kind: "hidden", problem: answer.problem });
      }
      unsure ||= answer === "unsure";
      const end = unsure ? undefined : ended(record);
      if (end || time.last()) return set({ kind: "failed", source_id, continuity, ...(end ?? (unsure ? saveText.unconfirmed : saveText.gone)) }, record.wire.operation_id);
      const text = unsure ? saveText.checking : saveText.busy;
      if ((unsure || performance.now() - started >= quietMs) && !(state.kind === "retry" && state.message === text.message)) {
        set({ kind: "retry", source_id, continuity, ...text });
      }
      await Promise.race([time.pause(pause(turn)), new Promise<void>(resolve => { askNow = resolve; })]);
      askNow = undefined;
      if (closed) return;
    }
  }
  /** One press makes one clip. A press while a Save is still running belongs to that Save. */
  async function save(range: TrackedSaveRange) {
    if (closed || state.kind === "hidden" || state.kind === "saving" || state.kind === "retry") return;
    const { continuity: supplied, ...wireRange } = range;
    const continuity = supplied ?? fallbackContinuity(wireRange), { source_id } = wireRange, began = session();
    set({ kind: "saving", source_id, continuity });
    try {
      const fields = { ...wireRange, nonce: nonce() };
      const operation_id = await operationId(fields);
      if (closed) return;
      pageEvent("save_press", false, undefined, operation_id);
      return await settle({ wire: Object.freeze({ op: "save", operation_id, ...fields }), continuity, began });
    } catch { set({ kind: "failed", source_id, continuity, ...saveText.refused }); }
  }
  return { describe, save,
    /** Ask about a running Save now instead of after the pause, for example when the computer wakes up. */
    retry() { askNow?.(); },
    dismiss() { if (state.kind === "saved" || state.kind === "failed") set({ kind: "idle" }); },
    close() { closed = true; clearTimeout(poll); cancel?.(); askNow?.(); },
  };
}
