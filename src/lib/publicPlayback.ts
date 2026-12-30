import { batch, createSignal } from "solid-js";
import type { DelayPort } from "../ipc/delayLoop";
import { sameAxis, type Anchor, type Bounds, type ReplayRate, type Reply, type Target } from "../types/delayLoop";
import {
  bounded, createStage, createStageAfterFailure, createStageFromReplay, lostDisplay, releaseReader,
  type GoOn, type Released, type StageDelay, type StageIO, type StageReporter, type StageStatus,
} from "./delayStage";
import { sameTarget } from "./delayLoopController";
import { createLookBack } from "./lookBack";
import { LAST_FRAME_MS, type Span } from "./saveSpan";
import { createTiles, type TileBasis } from "./delayFilmstrip";

type Handoff = NonNullable<ReturnType<ReturnType<typeof createStage>["prepareHandoff"]>>;
type WindowReply = Extract<Reply, { kind: "replay_window" }>;
type Snapshot = Extract<Reply, { kind: "snapshot" }>;
type Switch = { target: Target; switch_id: string; cancel: () => void };
type Mode = "live" | "entering" | "replay" | "returning";
const passed = "That moment has passed. Returning to Live.";
/** WebKitGTK empties the player when the speed changes, and shows nothing until frames arrive again. */
const SPEED_COVER_MS = 250;
/** Without playback nothing tells when frames arrive again. The picture that covers it is the same one anyway. */
const PAUSED_COVER_MS = 900;
const MOST_REBUILDS = 6, REBUILDS_WITHIN_MS = 10_000;
function switchId() {
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), byte => byte.toString(16).padStart(2, "0")).join("");
}
function successor(before: Target, after: Target) {
  return after.reader !== null && after.reader !== before.reader && sameTarget(after,
    { ...before, reader: after.reader, revision: String(BigInt(before.revision) + 1n) });
}

/** Outside a `batch`, a signal write runs its effects before it returns, and those can call back into this
 * player: the clip chooser seeks, plays a part or leaves. Write related signals in one `batch`, and check
 * afterwards what those effects changed.
 *
 * A single reader changes hands by CAS. Metadata polls and describe never confer
 * ownership. During a switch the predecessor and nonce are the cleanup handle. */
export function createPublicPlayback(port: DelayPort, expected: Target, delay: StageDelay, io: StageIO,
  show: StageReporter, silent = () => false, anchor: Anchor = "buffered", playNowAt?: number, from?: GoOn) {
  const [configuredDelay, setConfiguredDelay] = createSignal<number>(delay);
  const [mode, setMode] = createSignal<Mode>("live");
  const [paused, setPaused] = createSignal(false);
  const [speed, setRate] = createSignal<ReplayRate>(1);
  const [frames, setFrames] = createSignal(false);
  const [bounds, setBounds] = createSignal<Bounds>();
  const [cursor, setCursor] = createSignal(0);
  const [notice, setNotice] = createSignal("");
  const [choosing, setChoosing] = createSignal(false);
  const [shield, setShield] = createSignal(false);
  const [jumping, setJumping] = createSignal(false);
  /** Someone asked for Live, also if Look-Back is still opening. */
  const [join, setJoin] = createSignal(false);
  const [warmup, setWarmup] = createSignal<{ bufferedMs: number; requiredMs: number } | "waiting" | undefined>("waiting");
  const tiles = createTiles(port, io);
  let basis: TileBasis | undefined, snapshot: Snapshot | undefined, liveReady = false;
  let handoff: Handoff | undefined, target: Target | undefined, pending: Switch | undefined;
  let decoder: ReturnType<typeof createLookBack> | undefined;
  let stopping: Promise<boolean> | undefined, stopped = false, lost = false;
  let cancelLease: (() => void) | undefined, warn: (() => void) | undefined, idle: (() => void) | undefined;
  let hideNotice: (() => void) | undefined, shortcut: number | undefined, presented: number | null = null;
  let windowBusy = false, requestedSeek = false, retryRenew = false, ticking = false, epoch = 0;
  let peek: Promise<void> | undefined;
  let repeat: Span | undefined, holding = false, rebuilds: number[] = [], shownSince = true;
  let queuedEntry: (() => void) | undefined, seeks = 0, coveredUntil = -Infinity, uncover: (() => void) | undefined;
  let beforeCover = () => {};
  function cover(set: (on: boolean) => void) { beforeCover(); set(true); }
  /** The held moment, once the desktop side has one, also while it plays. */
  const [held, setHeld] = createSignal<Omit<GoOn, "play" | "gone"> | undefined>(undefined, { equals: (a, b) => !!a && !!b && a.seq === b.seq && sameAxis(a.axis, b.axis) });
  const livePort: DelayPort = { step(request) {
    const result = port.step(request);
    if (request.op !== "start" && request.op !== "query" && request.op !== "play") return result;
    return result.then(reply => {
      if (!stopped && mode() === "live" && reply.kind === "snapshot") {
        snapshot = reply;
        setConfiguredDelay(reply.configured_delay_ms);
        if (reply.anchor_seq != null && reply.anchor_axis) setHeld({ axis: reply.anchor_axis, seq: reply.anchor_seq });
        if (reply.state.kind === "warming") {
          setWarmup({ bufferedMs: reply.state.buffered_ms, requiredMs: Math.min(reply.state.required_ms, stage.aim() ?? Infinity) });
        } else if (reply.state.kind === "waiting_for_source") {
          setWarmup("waiting");
        } else if (reply.state.kind === "ready") {
          setWarmup(undefined);
        }
      }
      return reply;
    });
  } };
  function tuck() {
    const active = mode() === "live" ? snapshot?.target : target;
    tiles.clear(frames() ? active : undefined);
    basis = undefined; setFrames(false);
    if (mode() === "live") { epoch++; queuedEntry = undefined; setBounds(undefined); }
  }
  function status(next: StageStatus, detail?: string) {
    liveReady = next === "playing";
    // Keep the entry shield and controls mounted if the predecessor stalls mid-switch.
    if (next === "warming" && mode() === "entering") return;
    if (!liveReady) { tuck(); queuedEntry = undefined; setBounds(undefined); }
    if (next === "unsupported" || next === "stopped") stopped = true;
    show(next, detail);
  }
  let stage = createStage(livePort, expected, delay, io, status, anchor, playNowAt, from);
  function stopIdle() { warn?.(); idle?.(); }
  function activity() {
    stopIdle(); hideNotice?.(); setNotice("");
    if (mode() === "live" || mode() === "returning" || holding) return;
    warn = io.timer(55000, () => setNotice("Returning to Live in 5 seconds"));
    idle = io.timer(60000, returnLive);
  }
  function refreshBounds() {
    const current = snapshot;
    if (peek || ticking || (!frames() && !queuedEntry) || !liveReady || current?.state.kind !== "ready" || mode() !== "live") return;
    const id = epoch, plan = current.state.plan;
    // An optional peek cannot consume a full Stage lease, even if IPC hangs.
    peek = bounded(io, new AbortController().signal, 150, () => port.step({ op: "replay_bounds", target: current.target }))
      .then(r => {
        if (id !== epoch || !liveReady || mode() !== "live" || r.kind !== "replay_bounds" ||
          !sameTarget(r.target, current.target) || !sameAxis(r.bounds.axis, plan.range.axis)) return;
        basis = { target: r.target, planId: plan.plan_id, wall: r.bounds.wall_ms };
        setBounds(r.bounds); setCursor(r.bounds.wall_ms);
        queuedEntry?.();
      }).catch(() => { /* Keep the live picture even without history. */ })
      .finally(() => {
        peek = undefined;
        if (id !== epoch) refreshBounds();
      });
  }
  function toggleFrames() {
    activity();
    if (frames()) tuck();
    else { setFrames(true); void refreshBounds(); }
  }
  function retire(linger = false) {
    epoch++; cancelLease?.(); stopIdle(); queuedEntry = undefined;
    decoder?.close(linger); decoder = undefined;
    windowBusy = requestedSeek = retryRenew = holding = false; presented = null; shownSince = true;
    repeat = undefined; setChoosing(false); setJumping(false);
    tuck(); setBounds(undefined);
  }
  async function cancelSwitch(op: Switch): Promise<Released> {
    op.cancel();
    try {
      const r = await port.step({ op: "cancel_switch", target: op.target, switch_id: op.switch_id });
      if (r.kind === "stopped" && r.target.reader === null && r.target.session_id === op.target.session_id) return { idle: r.target };
    } catch { /* A failed CAS may still leave the predecessor owned. */ }
    return releaseReader(port, op.target);
  }
  /** The switch failed, but nobody else owns the display. Give the reader back, keep the screen
   * covered and let Live Delay start again by itself after a wait. */
  function recover(op: Switch) {
    const { clock, commit } = handoff!, released = cancelSwitch(op);
    pending = undefined;
    if (mode() === "entering") commit();
    retire();
    hideNotice?.(); setNotice("");
    shortcut = undefined; target = handoff = undefined;
    // In one step. "Returning" without anybody on the way to Live would open and close the clip chooser for ever.
    batch(() => { setJoin(false); setPaused(false); setRate(1); setMode("live"); });
    stage = createStageAfterFailure(livePort, op.target, released, configuredDelay(), io, status, clock, anchor, configuredDelay(),
      snapshot?.anchor_seq != null && snapshot.anchor_axis ? { axis: snapshot.anchor_axis, seq: snapshot.anchor_seq, play: true } : undefined);
    setShield(false);
    if (lost) stage.setSignalLost(true);
  }
  /** The node refused the switch, so Live Delay never stopped. Asking again could cost its read lease and
   * with it the picture. Let go of everything about the switch in one step, or the clip chooser would
   * start the next one halfway through. */
  function refused() {
    batch(() => {
      stopIdle(); shortcut = repeat = undefined; requestedSeek = holding = false; setJoin(false);
      target = handoff = undefined;
      setMode("live"); setChoosing(false); tuck(); setPaused(false); setRate(1);
      if (!liveReady) show("warming");
      setShield(false);
      if (lost) stage.setSignalLost(true);
    });
  }
  function stop(reason: StageStatus = "stopped"): Promise<boolean> {
    if (stopping) return stopping;
    stopped = true; hideNotice?.(); retire();
    if (mode() === "live") return stopping = stage.stop(reason);
    if (mode() === "entering") handoff?.commit();
    show(reason);
    const op = pending; pending = undefined;
    return stopping = (op ? cancelSwitch(op) : target ? releaseReader(port, target) : Promise.resolve<Released>("unknown"))
      .then(result => typeof result === "object");
  }
  function armLease(ms: number) {
    cancelLease?.();
    cancelLease = io.timer(ms, expired);
  }
  function expired() {
    if (stopped || mode() !== "replay") return;
    setNotice(passed); cover(setShield); returnLive();
  }
  /** The video player failed, which says nothing about the footage. WebKit's can do so after a few quick
   * seeks, and losing the moment someone is looking at would be worse than a short pause. Give them a
   * new player. A stall, refused footage or a new player that shows nothing still return to Live. */
  function playerFailed(broken: boolean) {
    rebuilds = rebuilds.filter(at => io.now() - at < REBUILDS_WITHIN_MS);
    if (!broken || stopped || mode() !== "replay" || !bounds() || !shownSince || rebuilds.length >= MOST_REBUILDS) return expired();
    rebuilds.push(io.now()); shownSince = false;
    const part = repeat;
    decoder?.close(); decoder = undefined;
    seek(part ? part.start_ms : cursor());
  }
  function accept(r: WindowReply, sent: number) {
    const ttl = r.plan ? r.plan.expires_node_ms - r.node_ms : 1000;
    const until = sent + Math.min(ttl, 1000);
    if (!target || !handoff || !sameTarget(target, r.target) || !sameAxis(handoff.axis, r.bounds.axis) ||
      r.configured_delay_ms !== configuredDelay() || until <= io.now()) return expired();
    armLease(until - io.now());
    const before = seeks;
    batch(() => {
      setBounds(r.bounds);
      if (presented === null) setCursor(r.cursor_ms);
    });
    // New bounds can end the chosen part, and that returns to Live right here. A player made after
    // that would never be removed. They can also shorten it and seek. Then this plan is for the old place.
    if (mode() !== "replay" || stopped || seeks !== before) return;
    if (!r.plan) { basis = undefined; tiles.clear(); return; }
    basis = { target, planId: r.plan.plan_id, wall: r.bounds.wall_ms };
    if (!decoder) {
      decoder = createLookBack(io, target, {
        silent, failed: playerFailed, shield: () => batch(() => { cover(setShield); setJumping(false); }),
        jumping: () => cover(setJumping),
        loopStalled() {
          if (mode() !== "replay" || stopped || !repeat) return expired();
          seek(repeat.start_ms);
        },
        renew() { retryRenew = true; void renew(); },
        presented(ms, last) {
          if (mode() !== "replay" || stopped) return;
          presented = ms; shownSince = true; setCursor(ms);
          if (jumping() && io.now() >= coveredUntil) setJumping(false);
          if (shield()) { show("playing"); setShield(false); }
          if (shortcut !== undefined && ms >= shortcut) returnLive();
          // A repeat is not something a person did, so it never postpones the return to Live.
          else if (repeat && !paused() && (last || ms >= repeat.end_ms - LAST_FRAME_MS)) repeatStart();
        },
      });
      decoder.keep(repeat);
      decoder.transport(paused(), speed());
    }
    decoder?.renew({ plan: r.plan, wall: r.bounds.wall_ms, safeEnd: r.bounds.safe_end_ms, until });
  }
  async function renew() {
    if (windowBusy || stopped || mode() !== "replay" || !target) return;
    const id = epoch, sent = io.now(), seek = requestedSeek;
    windowBusy = true; requestedSeek = retryRenew = false;
    try {
      const r = await port.step({ op: "replay_window", target, cursor_ms: cursor(), visible_ms: presented, seek });
      if (id !== epoch || stopped) return;
      if (r.kind !== "replay_window") return expired();
      if (!requestedSeek) accept(r, sent);
    } catch { if (id === epoch) expired(); }
    finally {
      if (id === epoch) {
        windowBusy = false;
        if (requestedSeek || retryRenew) void renew();
      }
    }
  }
  async function switchReader(enter: boolean) {
    const from = target!, sent = io.now(), switch_id = switchId();
    const op: Switch = { target: from, switch_id, cancel: io.timer(1000, () => { if (pending === op) recover(op); }) };
    pending = op;
    try {
      const r = await port.step(enter ? { op: "look_back", target: from, switch_id, axis: handoff!.axis, cursor_ms: cursor() } :
        { op: "return_live", target: from, switch_id });
      if (pending !== op || stopped) {
        if ("target" in r && successor(from, r.target)) void releaseReader(port, r.target);
        return;
      }
      if (r.kind === "rejected") {
        // Binding loss can revoke the reader before rejection. Nothing can be recovered then.
        if (lostDisplay(r)) { op.cancel(); pending = undefined; return void stop(); }
        if (!enter || r.reason === "unavailable") return recover(op);
        op.cancel(); pending = undefined;
        return refused();
      }
      if (!("target" in r) || !successor(from, r.target)) return void stop();
      if (io.now() - sent >= 1000) return recover(op);
      op.cancel(); pending = undefined; target = Object.freeze({ ...r.target });
      if (enter) {
        handoff!.commit(true); liveReady = false;
        setMode("replay");
        if (join() || lost) return returnLive();
        if (r.kind !== "replay_window") return expired();
        if (requestedSeek) { armLease(1000); void renew(); } else accept(r, sent);
      } else {
        if (r.kind !== "snapshot" || r.mode !== "stage" || r.configured_delay_ms !== configuredDelay()) return void stop();
        snapshot = r; liveReady = false;
        show("warming"); setShield(false);
        stage = createStageFromReplay(livePort, r, configuredDelay(), io, status, handoff!.clock, sent);
        target = handoff = undefined;
        setMode("live");
        if (lost) stage.setSignalLost(true);
        if (notice()) hideNotice = io.timer(4500, () => setNotice(""));
      }
    } catch {
      if (stopped) return;
      if (pending === op) recover(op); else if (!pending) void stop();
    }
  }
  function returnLive() {
    queuedEntry = undefined;
    if (stopped || mode() === "returning") return;
    if (mode() === "live") { tuck(); return; }
    // First, so that everything on the screen stays as it is until Live is there.
    setJoin(true); cover(setShield);
    shortcut = undefined; stopIdle(); tuck();
    if (notice() !== passed) setNotice("");
    setRate(1); setPaused(false);
    if (mode() === "entering") return;
    setMode("returning"); retire(true); void switchReader(false);
  }
  function enter(action: "pause" | "speed" | "shortcut" | "scrub" | "relative", value = 0) {
    if (!liveReady || stopped || lost) return;
    const b = bounds();
    if (!b) { queuedEntry = () => enter(action, value); refreshBounds(); return; }
    const won = stage.prepareHandoff();
    if (!won) { queuedEntry = () => enter(action, value); return; }
    queuedEntry = undefined; epoch++; setJoin(false);
    const scrub = action === "scrub" || action === "relative";
    handoff = won; target = won.target; tiles.clear(); basis = undefined;
    shortcut = action === "shortcut" ? won.wallMs : undefined;
    const at = action === "shortcut" ? won.wallMs - 10000 : action === "relative" ? b.wall_ms + value :
      action === "scrub" ? value : won.presentedMs;
    // Someone may have let go of the chosen part while this waited. Then playing it has the last word.
    batch(() => {
      cover(setShield); setMode("entering"); activity();
      setPaused(action === "pause" || scrub);
      setRate(action === "speed" ? value as ReplayRate : 1);
      setCursor(Math.max(b.oldest_ms, Math.min(Math.round(at), b.wall_ms)));
      if (action === "shortcut" || scrub) setFrames(true);
    });
    void switchReader(true);
  }
  /** Back to a place in Look-Back, as it was left. */
  function lookBackAt(at: { cursor: number; paused: boolean; speed: ReplayRate }) {
    if (mode() !== "live" || !liveReady || stopped || lost) return false;
    const go = () => {
      enter("scrub", at.cursor);
      if (mode() === "entering") transport(at.paused, at.speed);
      else if (queuedEntry) queuedEntry = go; // It waits for the video, and comes back here.
    };
    go();
    return true;
  }
  function seek(ms: number) {
    const b = bounds();
    if (!b) return;
    batch(() => {
      decoder?.seek(); presented = null; cover(setShield); setJumping(false);
    });
    setCursor(Math.max(b.oldest_ms, Math.min(Math.round(ms), b.wall_ms)));
    if (mode() !== "replay" && mode() !== "entering") return;
    seeks++; requestedSeek = true; void renew();
  }
  function repeatStart() {
    const b = bounds();
    if (!b || !repeat) return;
    const at = Math.max(b.oldest_ms, Math.min(Math.round(repeat.start_ms), b.wall_ms));
    if (decoder?.jump(at)) {
      setCursor(at);
      return;
    }
    seek(repeat.start_ms);
  }
  function transport(pause: boolean, rate: ReplayRate) {
    if (mode() === "replay" && rate !== speed() && !shield()) {
      cover(setJumping); coveredUntil = io.now() + SPEED_COVER_MS;
      uncover?.();
      uncover = io.timer(PAUSED_COVER_MS, () => { if (paused()) setJumping(false); });
    }
    activity(); shortcut = undefined; setPaused(pause); setRate(rate); decoder?.transport(pause, rate);
  }
  function rewind10s(keepSpeed = false) {
    if (mode() === "live") return enter("shortcut");
    if (join() || stopped) return;
    const entry = shortcut ?? bounds()?.wall_ms ?? handoff!.wallMs;
    transport(false, keepSpeed ? speed() : 1); shortcut = entry; repeat = undefined; decoder?.keep(undefined);
    setFrames(true); seek(cursor() - 10000);
  }
  function clearPart() {
    if (!repeat) return;
    repeat = undefined; decoder?.keep(undefined);
    if (mode() === "replay" && !join() && !stopped) transport(false, speed());
  }
  function togglePause() {
    if (mode() === "live") return enter("pause");
    if (!join() && !stopped) transport(!paused(), speed());
  }
  function setSpeed(rate: ReplayRate) {
    if (mode() === "live") { if (rate !== 1) enter("speed", rate); return; }
    if (!join() && !stopped) transport(false, rate);
  }
  function scrubTo(ms: number) {
    if (!Number.isFinite(ms)) return;
    if (mode() === "live") return enter("scrub", ms);
    if (join() || stopped) return;
    repeat = undefined; decoder?.keep(undefined); transport(true, speed()); seek(ms);
  }
  /** Someone is choosing what to save. Each repeat briefly covers the picture, and the controls must
   * keep working through that. While `hold` is set, as during a drag, never return by itself. */
  function choose(hold: boolean) {
    if (mode() === "live" || mode() === "returning" || stopped) return;
    setChoosing(true); holding = hold; activity();
  }
  /** Play one part over and over. `restart: false` only changes where it turns round. */
  function playPart(part: Span, restart = true) {
    if (mode() === "live" || mode() === "returning" || join() || stopped) return;
    repeat = part;
    decoder?.keep(part);
    if (restart) { transport(false, speed()); seek(part.start_ms); }
  }
  function scrubBy(ms: number) {
    if (!Number.isFinite(ms)) return;
    if (mode() === "live") return ms > 0 ? returnLive() : enter("relative", ms);
    scrubTo(cursor() + ms);
  }
  async function tick() {
    if (stopped) return;
    if (mode() === "replay") return renew();
    if (mode() !== "live" || ticking) return;
    ticking = true;
    try {
      if (peek) await peek;
      if (stopped || mode() !== "live") return;
      queuedEntry?.();
      if (mode() !== "live") return;
      await stage.tick();
      queuedEntry?.();
    } finally {
      ticking = false;
      refreshBounds();
    }
  }
  function setSignalLost(value: boolean) {
    lost = value;
    if (mode() === "live") stage.setSignalLost(value);
    else if (lost) { returnLive(); show("warming"); }
  }
  return { tick, stop, setSignalLost, resume: () => stage.resume(), mode, paused, speed, frames, bounds, cursor,
    shield, jumping, notice, warmup, choosing, choose, playPart, clearPart, passed: expired, get delay() { return configuredDelay(); }, playNow: () => stage.playNow(), rewind10s, togglePause, setSpeed, scrubBy, scrubTo, returnLive, toggleFrames,
    lookBackAt,
    /** Someone asked for Look-Back, and it opens as soon as it can. */
    leaving: () => mode() !== "live" && join(),
    entryWaits: () => mode() === "live" && !!queuedEntry,
    heldMoment: held,
    tile: tiles.tile,
    /** Called while the last picture is still there, before a new one takes its place. */
    beforeCover(run: () => void) { beforeCover = run; return () => { beforeCover = () => {}; }; },
    setVisibleTiles(ids: string[]) { if (frames()) tiles.setVisibleTiles(basis, ids); } };
}
export type PublicPlayback = ReturnType<typeof createPublicPlayback>;
