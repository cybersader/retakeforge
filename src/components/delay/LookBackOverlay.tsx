import { createEffect, createMemo, createSignal, For, on, onCleanup, onMount, Show, untrack } from "solid-js";
import { createStripWall, paintStrip, resolveStripPalette, stepStripCursor, stripScale } from "../../lib/delayFilmstrip";
import {
  createRemoteActionDeduper, executeDelayRemoteAction, nextReplaySpeed, readDelayRemoteKeyContext, resolveDelayRemoteKey,
  type DelayRemoteAction, type RemoteInputSource,
} from "../../lib/delayRemoteKeys";
import {
  barePictureHint, remoteWayRules, resolveStageButton,
  type NewRemoteWay, type RemoteWay, type SixButton, type StageButtonContext, type StageFocus,
} from "../../lib/remoteWays";
import { goBack } from "../../lib/backNav";
import { pageEvent } from "../../logger";
import type { PhysicalRemoteEvent } from "../../ipc/physicalRemote";
import { flightRecorder } from "../../lib/flightRecorder";
import type { TrackedSaveRange } from "../../lib/delaySave";
import type { PublicPlayback } from "../../lib/publicPlayback";
import { wholeSeconds, type ReplayRate } from "../../types/delayLoop";
import { createSaveChooser, type QuickSave } from "../../lib/saveChooser";
import { keptSpan, spanMs, type Span, type SpanPart } from "../../lib/saveSpan";
import { AudioMutedGlyph } from "./CameraSetup";
import { currentSaveRange, SaveControl, shouldWatchSave, type RoomSave } from "./SaveControl";
import { SaveRangeActions, SaveRangeStrip } from "./SaveRangeTray";

/** A picture that stays longer than this could look like video that runs, so the bar says that it is loading. */
const SLOW_MS = 1000;
/** A new player reports its first picture before a slow computer has it on the screen, so that picture is drawn over
 * it for this long. A repeat keeps its player and needs a fifth of it. */
const PAINTED_MS = 250;
/** A press waits this long for its turn, as on the phone. */
const WAIT_MS = 1500;
/** A player that has just started falls behind easily, and catching up blanks the picture on Linux. */
const STEADY_MS = 3000;

export function LookBackOverlay(props: {
  player: PublicPlayback;
  audioLabel: string;
  room: RoomSave;
  /** Whether people may change the clip on this screen. One-press Save works either way. */
  adjust: () => boolean;
  canControl: () => boolean;
  suppressedCodes: ReadonlySet<string>;
  bindPhysicalInput: (handler: ((event: PhysicalRemoteEvent) => void) | undefined) => void;
  /** What Back does here: returns true if it handled Back on the stage, false if DelayStage should open the menu. */
  bindBack: (handler: (() => boolean) | undefined) => void;
  /** The menu lies on top. Only Save still works, so nobody loses a clip to an open menu. */
  menuOpen: () => boolean;
  /** Active six-button remote layout ("as_now", "back_replays", or "left_replays"). */
  remoteWay?: () => RemoteWay;
  /** Opens the Live Delay menu directly (used by Up in the two experimental layouts). */
  openMenu?: () => void;
  /** Someone used a key or a remote to get here, so the first hints name keys. */
  startByKeys: boolean;
  onChromeHiddenChange?: (hidden: boolean) => void;
  /** For presses from elsewhere: `wait` runs one in its turn, `rewindNow` is -10s as on this screen. */
  bindPresses: (presses: { wait(run: () => void): void; drop(): boolean; rewindNow(): void; reveal(keys: boolean): void } | undefined) => void;
  /** Live Delay is on its way back, and its picture is not there yet. */
  starting: () => boolean;
  /** The element showing the video right now. */
  picture?: () => Element | null;
}) {
  const p = props.player, live = () => p.mode() === "live";
  const way = () => props.remoteWay?.() ?? "as_now";
  const rules = () => remoteWayRules(way());
  const compact = () => rules().compactDock;
  /** "unseen" is a panel that went away under a mouse that lies on it. Everyone else finds it hidden, but it stays in
   * its place, so a click there is a usual click on the button that the mouse lies on. */
  const [panelState, setPanelState] = createSignal<"shown" | "hidden" | "unseen">("shown");
  const hidden = () => panelState() !== "shown", inPlace = () => panelState() !== "hidden";
  const [wayReadout, setWayReadout] = createSignal<{ kind: "rewind" | "speed" | "pause"; value?: number } | null>(null);
  let readoutTimer: ReturnType<typeof setTimeout> | undefined;
  function clearWayReadout() {
    clearTimeout(readoutTimer);
    readoutTimer = undefined;
    setWayReadout(null);
  }
  function flashWayReadout(kind: "rewind" | "speed" | "pause", value?: number) {
    if (way() === "as_now") return;
    clearTimeout(readoutTimer);
    setWayReadout({ kind, value });
    readoutTimer = setTimeout(() => { readoutTimer = undefined; setWayReadout(null); }, 2500);
  }
  onCleanup(() => clearTimeout(readoutTimer));
  let surface!: HTMLDivElement, dock!: HTMLDivElement, panel!: HTMLDivElement, canvas!: HTMLCanvasElement, held!: HTMLCanvasElement;
  const reduced = matchMedia("(prefers-reduced-motion: reduce)");
  const [byKeys, setByKeys] = createSignal(untrack(() => props.startByKeys));
  /** A key or a remote brought the controls up, or used them since. */
  let wokenByKeys = false;
  function usedKeys() { setByKeys(true); wokenByKeys = true; }
  const [focus, setFocus] = createSignal<SpanPart | "save" | "choose" | "other">();
  let hide: ReturnType<typeof setTimeout>, commit: ReturnType<typeof setTimeout> | undefined;
  let drag: { id: number; x: number; y: number; t: number; speed: number; sign: number; rail: boolean; wasHidden: boolean } | undefined;
  const wall = createStripWall();
  const wallAt = (now: number) => wall.at(p.bounds(), p.cursor(), now);
  const age = () => (wallAt(performance.now()) - p.cursor()) / 1000;
  let goal: number | undefined, at: number | undefined, pressed = -Infinity, flingUntil = 0, tuckedUntil = 0;
  const room = props.room;
  const cover = createMemo(() => p.shield() || p.jumping() || props.starting());
  const comingLive = () => p.leaving() || props.starting();
  /** The one answer to what is on the screen. The badge, the position, the arrow, the marked part and Save follow it and
   * never the player, which is already somewhere else while the last picture is held. */
  const view = createMemo<{ at: "live" | "back"; cursor: number; back_s: number; held: boolean; going: boolean }>(before => {
    const going = comingLive(), held = cover() || going;
    if (before && held) return { ...before, held, going };
    const at = live() ? "live" as const : "back" as const, cursor = p.cursor();
    // Whole seconds behind Live Delay. A value between two of them must not flicker.
    const now = at === "live" ? 0 : age(), last = before?.back_s ?? 0;
    return { at, cursor, held, going, back_s: Math.abs(now - last) < 0.7 ? last : Math.round(now) };
  });
  const onScreen = { mode: () => view().at === "live" ? "live" as const : "replay" as const, cursor: () => view().cursor, shield: () => false };
  const quick = createMemo<QuickSave & { range: TrackedSaveRange } | undefined>(before => {
    if (view().held) return before;
    const bounds = room.source()?.bounds, range = currentSaveRange(room, onScreen);
    const span = bounds && range && keptSpan(bounds, range);
    if (span) return { bounds, span, range };
    // Look-Back can miss one answer about the buffer. The part stays as long as the picture does.
    return view().at === "back" && before?.range.source_mode === "look_back" && Math.abs(before.range.end_ms - view().cursor) < 2000 ? before : undefined;
  });
  const range = createSaveChooser(p, quick, () => view().going || room.state().kind === "saving" || room.state().kind === "retry", undefined,
    // Someone who changes the part has read why the last Save failed.
    () => { if (room.state().kind === "failed") room.client.dismiss(); }, room.hints.learned);
  let evidence: ReturnType<typeof room.evidence>;
  const same = (a: Span | undefined, b: Span | undefined) => !!a && a.start_ms === b?.start_ms && a.end_ms === b.end_ms;
  const [sent, setSent] = createSignal<Span>();
  /** On the way to Live the picture stands still, so another press on the part that was just saved is not meant. */
  const canSave = () => !(view().going && same(range.shown(), sent()) && !room.missed() && room.state().kind !== "failed");
  /** What is marked is what Save keeps, also while the next picture loads or Live comes back. */
  function save() {
    if (!canSave()) return true;
    if (place() === "save") room.hints.learned("save");
    const marked = quick(), part = range.span();
    setSent(range.shown());
    return room.press(onScreen, { range: !part || same(part, marked?.span) ? marked?.range : undefined, evidence: view().held ? evidence : undefined });
  }
  /** Where the mouse was last. A browser also reports a movement when the page changes under a mouse that lies still. */
  let mouse: { x: number; y: number } | undefined;
  /** When a press brought the panel back. A browser sends the click of a finger only after that, to whatever lies there by then. */
  let wokenAt = -Infinity;
  /** The outline went from Save to Live by itself, so an OK right after it was still meant for Save. */
  let sentToLive = false;
  /** One panel with the strip, or the plain bar with Frames where Save or adjusting is off. */
  const strip = createMemo(() => props.adjust() && room.state().kind !== "hidden");
  // Building the panel while Live Delay is starting makes the picture drop out a second time. After a
  // return nobody asked for the controls, so they stay away until the next press, touch or movement.
  const startHidden = untrack(strip) || untrack(compact);
  const [steady, setSteady] = createSignal(!startHidden);
  if (startHidden) setPanelState("hidden");
  // The strip is not even built until the controls are first wanted.
  const built = createMemo<boolean>(before => before || !hidden(), false);
  onMount(() => {
    room.film.back();
    if (!startHidden) return;
    const timer = setTimeout(() => {
      setSteady(true);
      if (!room.intro.done && way() === "as_now") { wokenByKeys = byKeys(); show(); }
    }, STEADY_MS);
    onCleanup(() => clearTimeout(timer));
  });
  createEffect(() => {
    const mode = p.mode(), open = range.open();
    if (comingLive()) return;
    const wanted = strip() && (inPlace() || mode !== "live" || !!range.span());
    untrack(() => {
      if (wanted && !open) { clearGesture(); range.show(); }
      else if (!wanted && open) range.close();
    });
  });
  createEffect(() => room.choose(range.open() ? range.span() : undefined));
  createEffect(() => room.watch(range.open() || shouldWatchSave(!inPlace(), p, room.state())));
  createEffect(() => {
    if (!range.open()) return;
    p.mode(); p.bounds(); p.shield(); p.frames(); room.source(); room.state();
    if (view().going) return; // The chosen part stays as it is until Live is there.
    untrack(range.sync);
  });
  // The last picture stays until the next one is there, so the screen changes once and never goes dark.
  const [holding, setHolding] = createSignal(false);
  const [slow, setSlow] = createSignal(false);
  let uncover: ReturnType<typeof setTimeout> | undefined, waiting = false, paintedMs = 0;
  onCleanup(() => clearTimeout(uncover));
  function drawPicture() {
    const from = props.picture?.();
    const [w, h] = from instanceof HTMLVideoElement ? [from.videoWidth, from.videoHeight]
      : from instanceof HTMLCanvasElement ? [from.width, from.height] : [0, 0];
    if (!from || !w || !h) return;
    const width = Math.min(1920, w), height = Math.round(h * width / w);
    if (held.width !== width || held.height !== height) { held.width = width; held.height = height; }
    held.getContext("2d")?.drawImage(from as CanvasImageSource, 0, 0, width, height);
    setHolding(true);
  }
  function keepPicture() {
    clearTimeout(uncover);
    if (waiting) return;
    waiting = true; evidence = room.evidence();
    drawPicture();
  }
  // The player asks for this itself, because effects can run only after its video is gone.
  onCleanup(p.beforeCover(keepPicture));
  createEffect(() => {
    if (cover()) {
      keepPicture();
      paintedMs = p.shield() || props.starting() ? PAINTED_MS : PAINTED_MS / 5;
      return;
    }
    if (!waiting) return;
    waiting = false;
    drawPicture();
    uncover = setTimeout(() => { setHolding(false); held.width = held.height = 0; }, paintedMs);
  });
  createEffect(() => {
    if (!cover()) return;
    const late = setTimeout(() => setSlow(true), SLOW_MS);
    onCleanup(() => { clearTimeout(late); setSlow(false); });
  });
  // Nobody should have to look for the reason why the picture stands still.
  createEffect(on(slow, () => show(), { defer: true }));
  // Live Delay comes first after a return too, so thumbnails wait again until it is steady.
  createEffect(() => {
    if (view().going) { setSteady(false); return; }
    if (untrack(steady)) return;
    const timer = setTimeout(() => setSteady(true), STEADY_MS);
    onCleanup(() => clearTimeout(timer));
  });
  // Back at Live, nothing in the bar is selected, so it goes away as soon as it does for a mouse.
  createEffect(on(() => view().going, (now, before) => {
    if (!now && before && panel.contains(document.activeElement)) (document.activeElement as HTMLElement).blur();
  }));
  let later: { run: () => void; until: number }[] = [];
  let next: ReturnType<typeof setTimeout> | undefined, running = false;
  /** While Live or Look-Back is on its way, presses wait and then run one after the other, as if nobody had been quick.
   * Back takes them back, and a window or the menu drops them. */
  function act(run: () => void) {
    if (running) return run();
    later.push({ run, until: performance.now() + WAIT_MS });
    untrack(runPresses);
  }
  function runPresses() {
    clearTimeout(next);
    while (later.length) {
      if (!props.canControl() || props.menuOpen() || performance.now() >= later[0].until) return void dropPresses();
      if (comingLive() || p.entryWaits()) { next = setTimeout(runPresses, 30); return; }
      running = true;
      try { later.shift()!.run(); } finally { running = false; }
    }
  }
  function dropPresses() {
    const waited = later.length > 0;
    if (waited) pageEvent("waiting_press_dropped");
    later = [];
    return waited;
  }
  onCleanup(() => { clearTimeout(next); dropPresses(); props.bindPresses(undefined); });
  onCleanup(() => { if (held) held.width = held.height = 0; range.dispose(); room.film.away(); room.choose(); room.watch(false); });
  const position = () => {
    if (slow()) return "Loading...";
    if (view().at === "live" || view().going) return "";
    const base = `${view().back_s} s back`;
    if (way() === "as_now") return base;
    if (p.paused()) return `Paused, ${base}`;
    if (p.speed() !== 1) return `${p.speed()}x, ${base}`;
    return base;
  };
  const readoutText = () => {
    const r = wayReadout();
    if (!r || !hidden() || way() === "as_now" || props.menuOpen()) return "";
    if (r.kind === "pause") return r.value === 0 ? "Paused" : "Playing";
    if (r.kind === "speed") return `${r.value}x`;
    const b = p.bounds();
    const secs = b ? Math.max(0, Math.round((b.wall_ms - p.cursor()) / 1000)) : view().back_s;
    const atOldest = !!b && p.cursor() <= b.oldest_ms + 500;
    const where = atOldest ? `Oldest, ${secs} s back` : `${secs} s back`;
    return p.speed() !== 1 ? `${p.speed()}x, ${where}` : where;
  };
  const bareHintSlot = room.hints.during(() =>
    hidden() && byKeys() && way() !== "as_now" && !props.menuOpen() && props.canControl() && !view().going
      ? "picture"
      : undefined
  );
  const bareHintText = () => bareHintSlot() ? barePictureHint(way(), view().at === "live") : "";
  const scale = () => {
    const view = strip() && range.shownView();
    return view ? panel.clientWidth * 1000 / Math.max(1, spanMs(view)) : stripScale(canvas.clientWidth);
  };
  let gone = false;
  onCleanup(() => { gone = true; });
  function show() {
    if (gone) return; // The answer to a Save can come after Live Delay has stopped.
    setPanelState("shown"); clearTimeout(hide);
    if (strip()) room.intro.done = true;
    // Someone reading a hint needs longer than someone moving a mouse.
    const { kind } = room.state(), slowly = strip() && (place() || kind === "failed" || kind === "retry");
    hide = setTimeout(() => {
      // It waits for the answer to a Save. The end of that Save calls this again.
      const inUse = slow() || range.locked() || (strip() ? !!range.span() : p.frames() || !!place());
      if (view().at === "live" && !view().held && !inUse) hideControls(true);
    }, slowly ? 10_000 : 2600);
  }
  function hideControls(byItself = false) {
    if (panel.contains(document.activeElement)) (document.activeElement as HTMLElement).blur();
    // Losing focus calls show(), which starts these again for a panel that is going away.
    clearTimeout(hide);
    setPanelState(byItself && mouse && panel.matches(":hover") ? "unseen" : "hidden");
  }
  function tuckHud() {
    clearTimeout(hide);
    tuckedUntil = performance.now() + 380;
    setPanelState("hidden");
  }
  function clearGesture() {
    clearTimeout(commit); commit = undefined; goal = drag = undefined; flingUntil = 0;
  }
  function finish() {
    clearTimeout(commit); commit = undefined;
    if (goal === undefined) return;
    const value = goal; goal = undefined;
    p.scrubTo(value);
  }
  function move(ms: number, immediate = false) {
    if (!running) return act(() => move(ms, immediate));
    if (!p.frames()) p.toggleFrames();
    range.clear();
    const b = p.bounds();
    if (!b) { p.scrubBy(ms); return; }
    const wall = b.wall_ms;
    const next = (goal ?? (live() ? wall : p.cursor())) + ms;
    if (next >= wall && ms > 0) { backToLive(); return; }
    goal = Math.min(wall, Math.max(b.oldest_ms, next));
    clearTimeout(commit);
    if (immediate) finish(); else commit = setTimeout(finish, 80);
  }
  function scrubFilm(ms: number, done: boolean) {
    const b = p.bounds();
    if (!b) return;
    goal = Math.min(b.wall_ms, Math.max(b.oldest_ms, ms));
    clearTimeout(commit);
    if (done) finish(); else commit = setTimeout(finish, 80);
  }
  function backToLive() { dropPresses(); clearGesture(); clearWayReadout(); p.returnLive(); }
  function stageContext(): StageButtonContext {
    const f = byKeys() ? focus() : undefined;
    const stageFocus: StageFocus =
      f === "start" || f === "end" || f === "whole" ? "edge"
      : f === "save" || f === "choose" || f === "other" ? "dock"
      : "picture";
    return {
      mode: live() ? "live" : "lookback",
      panelOpen: !hidden(),
      focus: stageFocus,
      justSaved: range.saved(),
    };
  }
  function back(): boolean {
    if (comingLive()) { dropPresses(); return true; }
    const currentWay = way();
    if (currentWay === "as_now") {
      if (!hidden() && byKeys() && !focus() && strip()) room.hints.learned("picture");
      // The strip needs the filmstrip data all the time. Only the old Frames drawer is something to close.
      if (!live() || range.span() || (!strip() && p.frames())) { show(); backToLive(); return true; }
      // A press that still waits for Look-Back to open is taken back, or it would open after Back.
      if (goal !== undefined || p.entryWaits() || later.length) backToLive();
      else if (hidden()) return false;
      const usesThePress = wokenByKeys;
      hideControls();
      return usesThePress;
    }
    const action = resolveStageButton(currentWay, stageContext(), "back");
    switch (action.kind) {
      case "rewind_10s":
        if (byKeys() && !focus()) room.hints.learned("picture");
        room.otherInput();
        usedKeys();
        range.clear();
        hideControls();
        act(() => { rewindNow(action.keepSpeed); flashWayReadout("rewind"); });
        return true;
      case "exit_range_to_picture":
        room.otherInput();
        range.clear();
        p.clearPart();
        hideControls();
        return true;
      case "exit_to_picture":
        room.otherInput();
        if (range.span()) { range.clear(); p.clearPart(); }
        hideControls();
        return true;
      case "return_live":
        if (byKeys() && !focus() && strip()) room.hints.learned("picture");
        if (action.keepHidden) hideControls();
        else show();
        backToLive();
        return true;
      case "hide_controls":
        if (!hidden() && byKeys() && !focus() && strip()) room.hints.learned("picture");
        if (goal !== undefined || p.entryWaits() || later.length) backToLive();
        hideControls();
        return true;
      default:
        return true;
    }
  }
  function rewindNow(keepSpeed = false) { range.clear(); p.rewind10s(keepSpeed); }
  const rewind = () => act(() => rewindNow(false));
  props.bindPresses({ wait: act, drop: dropPresses, rewindNow: () => rewindNow(false), reveal(keys) {
    if (keys) usedKeys(); else setByKeys(false);
    if (way() === "as_now") show();
  } });
  const togglePause = () => act(p.togglePause), setSpeed = (rate: ReplayRate) => act(() => p.setSpeed(rate));
  function pointerDown(e: PointerEvent) {
    if (e.button === 3 || e.button === 4) return; // Back and Forward, see `backNav`.
    if (!e.isPrimary || e.button !== 0 || (e.target as Element).closest("button")) {
      show();
      return;
    }
    const wasHidden = hidden();
    const rail = !!(e.target as Element).closest('[role="slider"]');
    if (rail) show();
    surface.setPointerCapture(e.pointerId);
    drag = { id: e.pointerId, x: e.clientX, y: e.clientY, t: e.timeStamp, speed: 0, sign: 0, rail, wasHidden };
  }
  function wake(e: PointerEvent) {
    if (props.menuOpen()) return;
    const before = mouse;
    // A finger leaves its hover behind, and must never press a button that nobody sees.
    mouse = e.pointerType === "mouse" ? { x: e.clientX, y: e.clientY } : undefined;
    if (e.pointerType === "mouse" && before?.x === e.clientX && before.y === e.clientY) return;
    if (e.pointerType !== "touch" && performance.now() >= tuckedUntil) show();
  }
  function pointerMove(e: PointerEvent) {
    wake(e);
    if (!drag || drag.id !== e.pointerId || !drag.rail) return;
    const dx = e.clientX - drag.x;
    if (!drag.sign) {
      if (Math.abs(dx) < 4) return;
      show();
      drag.sign = live() && dx < 0 ? 1 : -1;
    }
    const step = drag.sign * dx * 1000 / scale();
    drag.speed = .35 * drag.speed + .65 * step / Math.max(8, e.timeStamp - drag.t);
    drag.x = e.clientX; drag.t = e.timeStamp;
    if (Math.abs(drag.speed) > 12) flingUntil = performance.now() + 100;
    if (step) move(step);
  }
  function pointerUp(e: PointerEvent) {
    if (!drag || drag.id !== e.pointerId) return;
    const d = drag; drag = undefined;
    if (d.rail && d.sign) {
      if (!reduced.matches && e.timeStamp - d.t < 80 && d.speed) move(Math.max(-3000, Math.min(3000, d.speed * 100)));
      finish();
    } else if (d.rail) {
      const rect = canvas.getBoundingClientRect();
      move((e.clientX - rect.left - rect.width / 2) * 1000 / scale(), true);
    } else if (Math.abs(e.clientX - d.x) < 12 && Math.abs(e.clientY - d.y) < 12) {
      if (d.wasHidden) { show(); wokenAt = performance.now(); }
      else tuckHud();
    }
  }
  const order: readonly SpanPart[] = ["start", "end", "whole"];
  const buttons = () => [...dock.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")];
  function focusPart(part: SpanPart) {
    range.setPart(part);
    panel.querySelector<HTMLElement>(`.lb-range-${part}`)?.focus({ preventScroll: true });
  }
  function focusSave() {
    const all = buttons();
    (all.find(b => b.matches("[data-range-save]")) ?? all.find(b => b.matches(".lb-live")))?.focus();
  }
  // The clip is safe, so the next OK on a remote goes back to Live.
  createEffect(() => { if (range.saved() && untrack(byKeys)) { focusSave(); sentToLive = true; } });
  createEffect(on(() => room.state().kind, kind => {
    if (kind === "saved" && place() === "save") { dock.querySelector<HTMLElement>(".lb-live")?.focus(); sentToLive = true; }
    // A lost clip is said in the panel, also if someone had closed it.
    if (kind === "failed" && steady()) show();
    // The panel waited for this end, and may go away again now.
    if (kind === "saved" && !hidden()) show();
  }));
  /** Where a remote is. A button that was only clicked with a mouse does not count. */
  const place = () => byKeys() ? focus() : undefined;
  const onEdge = () => { const f = place(); return f === "start" || f === "end" || f === "whole"; };
  /** Keys that belong to the panel. The rest keep their usual Look-Back meaning. */
  function panelAction(action: DelayRemoteAction): boolean {
    const f = place();
    switch (action.kind) {
      case "scrub": {
        const direction = action.deltaMs < 0 ? -1 : 1;
        if (f === "save" || f === "other") {
          const all = buttons();
          const next = all[all.indexOf(document.activeElement as HTMLButtonElement) + direction];
          if (next && f === "other") room.hints.learned("other");
          next?.focus();
        } else if (onEdge() || range.span()) range.nudge(direction, Math.abs(action.deltaMs) >= 5000 ? 5 : 1);
        else return false;
        return true;
      }
      case "set_frames":
        if (!action.open) { if (f !== "save" && f !== "other") focusSave(); }
        else focusPart(onEdge() ? order[(order.indexOf(range.part()) + 1) % order.length] : range.span() ? range.part() : "start");
        return true;
      case "jump_oldest":
        if (!onEdge()) return false;
        range.toLimit(-1); return true;
      // The same range was just saved. A second press must not make a copy.
      case "save": return range.saved();
      default: return false;
    }
  }
  const accept = createRemoteActionDeduper();
  function dispatch(action: DelayRemoteAction, source: RemoteInputSource, repeat: boolean) {
    if (props.menuOpen() && action.kind !== "save") return;
    if (!props.canControl() || (repeat && action.kind !== "scrub") || !accept(action, source)) return;
    const picture = !hidden() && byKeys() && !focus();
    if (picture && action.kind === "set_frames") room.hints.learned("picture");
    if (action.kind !== "save") { room.otherInput(); usedKeys(); }
    if (strip()) {
      if (action.kind !== "save") show();
      if (panelAction(action)) {
        if (!hidden() && action.kind !== "save") show();
        return;
      }
    }
    const run = () => executeDelayRemoteAction(action, {
      player: { ...p, rewind10s: rewindNow, togglePause() { if (picture) room.hints.learned("picture"); p.togglePause(); } },
      move,
      backToLive,
      back: goBack,
      triggerSave: save,
      showHud: show,
    }, { repeat });
    if (["save", "back", "return_live"].includes(action.kind)) run(); else act(run);
  }
  function sixButtonOf(e: KeyboardEvent): SixButton | undefined {
    if (e.shiftKey || e.ctrlKey || e.metaKey || e.altKey) return;
    switch (e.key) {
      case "ArrowUp": return "up";
      case "ArrowDown": return "down";
      case "ArrowLeft": return "left";
      case "ArrowRight": return "right";
      case "Enter": case "Select": return "ok";
      case "Escape": case "Backspace": case "BrowserBack": case "GoBack": return "back";
    }
  }
  function key(e: KeyboardEvent) {
    const currentWay = way();
    if (currentWay === "as_now") {
      const edge = strip() && props.canControl() && (e.target as Element).closest?.(".lb-range [role='slider']");
      if (edge && (e.key === "End" || e.key === "Enter")) {
        e.preventDefault(); usedKeys();
        if (e.key === "End") range.toLimit(1);
        // OK on a basic remote: start, then end, then Save. It never saves by itself.
        else if (!e.repeat) {
          room.hints.learned(range.part());
          if (focus() === "start") focusPart("end"); else focusSave();
        }
        show(); return;
      }
      const action = resolveDelayRemoteKey(e, {
        ...readDelayRemoteKeyContext(e, hidden()), suppressedCodes: props.suppressedCodes,
      });
      if (!action) return;
      e.preventDefault();
      if (action.kind === "back") { if (!e.repeat) goBack(e.key); return; }
      dispatch(action, "dom", e.repeat);
      return;
    }

    if (e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey) return;
    const edge = strip() && props.canControl() && (e.target as Element).closest?.(".lb-range [role='slider']");
    if (edge && e.key === "End") {
      e.preventDefault(); usedKeys(); range.toLimit(1); show(); return;
    }
    const ctx = readDelayRemoteKeyContext(e, hidden());
    if (ctx.overlayOpen || ctx.targetEditable) return;

    const btn = sixButtonOf(e);
    if (btn && props.canControl() && !props.menuOpen()) {
      if (btn === "back") {
        e.preventDefault();
        if (!e.repeat) goBack(e.key);
        return;
      }
      // OK on any focused interactive control outside the picture (dock buttons, Saved clips, Hide live, Undo)
      // activates that control instead of pausing the video.
      if (btn === "ok" && !edge && ctx.targetInteractive) {
        if (e.key === "Select") {
          e.preventDefault();
          if (!e.repeat && document.activeElement instanceof HTMLElement) document.activeElement.click();
        }
        return;
      }
      const onPicture = !focus();
      const pictureHintVisible = hidden() && byKeys() && onPicture;
      const stateCtx = stageContext();
      const effectiveCtx: StageButtonContext = edge ? { ...stateCtx, focus: "edge" }
        : ctx.targetInteractive && dock.contains(document.activeElement) ? { ...stateCtx, focus: "dock" }
        : stateCtx;
      const action = resolveStageButton(currentWay as NewRemoteWay, effectiveCtx, btn);

      if (action.kind === "press_button") {
        if (e.key === "Select") {
          e.preventDefault();
          if (!e.repeat && document.activeElement instanceof HTMLElement) document.activeElement.click();
        }
        return;
      }

      e.preventDefault();
      if (e.repeat && action.kind !== "nudge_edge") return;

      switch (action.kind) {
        case "noop": return;
        case "open_menu":
          if (pictureHintVisible) room.hints.learned("picture");
          room.otherInput(); usedKeys();
          range.clear(); p.clearPart(); hideControls(); clearWayReadout();
          props.openMenu?.();
          return;
        case "rewind_10s":
          if (pictureHintVisible) room.hints.learned("picture");
          room.otherInput(); usedKeys();
          if (action.keepHidden) hideControls(); else show();
          act(() => { rewindNow(action.keepSpeed); flashWayReadout("rewind"); });
          return;
        case "cycle_speed":
          if (pictureHintVisible) room.hints.learned("picture");
          room.otherInput(); usedKeys();
          if (action.keepHidden) hideControls(); else show();
          act(() => { range.clear(); p.clearPart(); const next = nextReplaySpeed(p.speed()); p.setSpeed(next); flashWayReadout("speed", next); });
          return;
        case "return_live":
          if (pictureHintVisible) room.hints.learned("picture");
          room.otherInput(); usedKeys();
          if (action.keepHidden) hideControls(); else show();
          backToLive();
          return;
        case "toggle_pause":
          if (pictureHintVisible) room.hints.learned("picture");
          room.otherInput(); usedKeys();
          if (action.keepHidden) { if (!hidden()) hideControls(); } else show();
          act(() => { const willPause = !p.paused(); p.togglePause(); if (action.keepHidden) flashWayReadout("pause", willPause ? 0 : 1); });
          return;
        case "focus_save":
          if (pictureHintVisible) room.hints.learned("picture");
          room.otherInput(); usedKeys(); clearWayReadout();
          show(); focusSave();
          return;
        case "next_edge":
          room.otherInput(); usedKeys(); show();
          focusPart(order[(order.indexOf(range.part()) + 1) % order.length]);
          return;
        case "nudge_edge":
          room.otherInput(); usedKeys(); show();
          range.nudge(action.direction, 1);
          return;
        case "advance_edge":
          room.otherInput(); usedKeys(); show();
          room.hints.learned(range.part());
          if (focus() === "start") focusPart("end"); else focusSave();
          return;
        case "move_button": {
          room.otherInput(); usedKeys(); show();
          const all = buttons();
          const next = all[all.indexOf(document.activeElement as HTMLButtonElement) + action.direction];
          if (next && (place() === "other" || place() === "choose")) room.hints.learned("other");
          next?.focus();
          return;
        }
      }
      return;
    }

    // Dedicated keys (J, S, V, Space, End, Home, F13..F16, media keys, Shift+Arrows).
    const action = resolveDelayRemoteKey(e, {
      ...ctx, suppressedCodes: props.suppressedCodes,
    });
    if (!action) return;
    e.preventDefault();
    if (action.kind === "back") { if (!e.repeat) goBack(e.key); return; }
    dispatch(action, "dom", e.repeat);
  }
  onMount(() => {
    props.bindPhysicalInput(({ action, source, repeat }) => {
      dispatch(action.kind === "scrub" ? { kind: "scrub", deltaMs: action.delta_ms } : action, source, repeat);
    });
    props.bindBack(back);
    onCleanup(() => { props.bindPhysicalInput(undefined); props.bindBack(undefined); });
    const life = new AbortController();
    // Everything except Save itself ends the time in which a second press of Save is ignored.
    const isSave = (el: Element | null) => !!el?.closest(".lb-save");
    window.addEventListener("keydown", e => {
      if (e.key === "Tab" && panelState() === "unseen") setPanelState("hidden"); // Nobody can see where it would go.
      const focused = document.activeElement, ok = e.key === "Enter" || e.key === " " || (way() !== "as_now" && e.key === "Select");
      if (ok && sentToLive && focused?.matches(".lb-live") && (e.repeat || room.againSave())) {
        e.preventDefault(); e.stopImmediatePropagation();
        return;
      }
      if (e.repeat) return;
      sentToLive = false;
      if (ok ? !isSave(focused) : resolveDelayRemoteKey(e, readDelayRemoteKeyContext(e, hidden()))?.kind !== "save") room.otherInput();
    }, { capture: true, signal: life.signal });
    window.addEventListener("pointerdown", e => {
      wokenAt = -Infinity;
      if (e.pointerType !== "mouse") mouse = undefined;
      if (!isSave(e.target as Element)) room.otherInput();
    }, { capture: true, signal: life.signal });
    panel.addEventListener("click", e => {
      if (performance.now() - wokenAt < 400) { e.preventDefault(); e.stopPropagation(); }
      else if (!range.saved() && (place() === "other" || place() === "choose") && (e.target as Element).closest("button")) room.hints.learned("other");
    }, { capture: true, signal: life.signal });
    window.addEventListener("keydown", key, { signal: life.signal });
    surface.addEventListener("pointerdown", () => { pressed = performance.now(); }, { capture: true, signal: life.signal });
    // The live corner lies on top of this layer, and covers the middle while it shrinks into its place.
    // Movement over it has to bring the controls back too.
    window.addEventListener("pointermove", e => {
      if (!surface.contains(e.target as Node) && props.canControl()) wake(e);
    }, { signal: life.signal });
    let sign = 1, last = -Infinity;
    surface.addEventListener("wheel", e => {
      if (e.ctrlKey || e.metaKey || !(e.target as Element).closest(".lb-drawer, .lb-range-strip[data-film]")) return;
      e.preventDefault(); show();
      const horizontal = Math.abs(e.deltaX) > Math.abs(e.deltaY);
      if (live() && !horizontal && e.timeStamp - last > 220) sign = -Math.sign(e.deltaY) || 1;
      last = e.timeStamp;
      const delta = horizontal ? e.deltaX : e.deltaY * sign;
      if (delta) move(delta * (e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? canvas.clientWidth : 1) * 1000 / scale());
    }, { passive: false, signal: life.signal });
    onCleanup(() => { life.abort(); clearTimeout(hide); clearGesture(); });
  });
  let first = true;
  createEffect(() => {
    if (comingLive()) clearGesture();
    if (!strip()) p.frames();
    if (first && startHidden) { first = false; return; }
    if (way() === "as_now") untrack(show);
    else if (comingLive()) untrack(() => hideControls());
  });
  createEffect(() => {
    if (hidden()) wokenByKeys = false;
    props.onChromeHiddenChange?.(hidden());
  });
  onCleanup(() => props.onChromeHiddenChange?.(false));
  createEffect(() => {
    if (!p.frames() || strip()) return;
    let raf = 0, last = performance.now();
    const ctx = canvas.getContext("2d");
    const palette = resolveStripPalette(canvas);
    function draw(now: number) {
      const b = p.bounds(), width = canvas.clientWidth, height = canvas.clientHeight, dpr = window.devicePixelRatio || 1;
      if (ctx && b && width && height) {
        if (canvas.width !== Math.ceil(width * dpr)) canvas.width = Math.ceil(width * dpr);
        if (canvas.height !== Math.ceil(height * dpr)) canvas.height = Math.ceil(height * dpr);
        const smoothWall = wallAt(now);
        at = stepStripCursor(at, {
          live: view().at === "live",
          goal,
          cursor: view().cursor,
          smoothWall,
          dt: now - last,
          dragging: !!drag,
          reduced: reduced.matches,
        });
        const layout = paintStrip(ctx, { ...b, wall_ms: smoothWall }, at, width, height, dpr, p.tile, palette);
        flightRecorder.recordStripFrame(smoothWall, p.cursor(), at, layout.wall, layout.scale);
        p.setVisibleTiles(now < flingUntil ? [] : layout.visible);
      }
      last = now; raf = requestAnimationFrame(draw);
    }
    untrack(() => draw(last));
    onCleanup(() => {
      cancelAnimationFrame(raf); clearGesture(); at = undefined;
      canvas.width = canvas.height = 0;
    });
  });
  return <div class="lb" ref={surface} inert={props.menuOpen()} onPointerDown={pointerDown} onPointerMove={pointerMove} onPointerUp={pointerUp}
    onLostPointerCapture={() => { drag = undefined; }} onPointerCancel={clearGesture}>
    <Show when={cover() && !holding()}><div class="absolute inset-0 bg-media-hold" /></Show>
    <canvas ref={held} class="lb-held" width="0" height="0" hidden={!holding()} aria-hidden="true" />
    <div class="lb-badge rf-num" data-fr="lb-badge" data-mode={view().going ? "going" : view().at === "live" ? "live" : "lookback"}>
      {/* Green only means video that runs, never a picture that is held. */}
      <i class="lb-lamp" classList={{ replay: !view().going && view().at === "back", off: view().going || (view().held && view().at === "live") }} aria-hidden="true" />
      <span class="lb-badge-mode">{view().going ? "Going to Live" : view().at === "live" ? "Live Delay" : "Look-Back"}</span>{" "}
      {/* In Look-Back the bar says how far back, so the badge only does while the bar is away. */}
      <Show when={!view().going && (view().at === "live" || (hidden() && position()))}>
        <span class="lb-badge-value">{view().at === "live" ? `${wholeSeconds(p.delay)}s` : position()}</span>
      </Show>
      <Show when={props.audioLabel}>
        <span class="lb-badge-audio" role="img" aria-label={props.audioLabel} title={props.audioLabel}>
          <AudioMutedGlyph />
        </span>
      </Show>
    </div>
    <Show when={readoutText()}>
      <div class="lb-way-readout rf-num" role="status" data-rf-way-readout="true">{readoutText()}</div>
    </Show>
    <Show when={bareHintText()}>
      <p class="lb-way-hint" role="status" data-rf-way-hint="true">{bareHintText()}</p>
    </Show>
    <div class="lb-tray" classList={{ "lb-tray--range": strip() }} data-fr="lb-tray">
      <Show when={p.notice()}><div role="status" class="lb-notice">{p.notice()}</div></Show>
      <div id="delay-frames" class="lb-drawer" data-fr="lb-drawer" role="slider" aria-label="Replay filmstrip" tabindex="0" inert={!p.frames() || hidden()} hidden={strip()}
        aria-valuemin={p.bounds()?.oldest_ms} aria-valuemax={p.bounds()?.wall_ms}
        aria-valuenow={p.bounds() ? p.cursor() : undefined}
        aria-valuetext={view().at === "live" ? "Live Delay" : `${view().back_s} seconds back`}>
        <canvas ref={canvas} data-fr="strip-canvas" width="0" height="0" aria-hidden="true" /><i class="lb-needle" />
      </div>
      <div ref={panel} class="lb-panel" data-fr="lb-panel" data-hidden={hidden() ? panelState() : undefined} aria-hidden={hidden()}
        onPointerDown={() => setByKeys(false)} onFocusOut={() => setFocus(undefined)}
        onFocusIn={e => {
          const part = order.find(name => e.target.classList.contains(`lb-range-${name}`));
          setFocus(part ?? (e.target.matches("[data-range-save]") ? "save" : e.target.matches("[data-range-choose]") ? "choose" : "other"));
          // Browsers also call focus "visible" when a touch puts it there.
          if (e.target.matches(":focus-visible") && performance.now() - pressed > 500) usedKeys();
          show();
        }}>
      <Show when={strip() && built()}>
        <SaveRangeStrip chooser={range} player={p} room={room} hidden={hidden()} steady={steady()} onScrub={scrubFilm}
          off={view().going} head={view().at === "live" ? undefined : view().cursor}
          onPointer={() => { setByKeys(false); show(); }} />
      </Show>
      <div ref={dock} class="lb-dock" classList={{ "lb-dock--compact": compact() }} data-fr="lb-dock" role="group" aria-label="Playback controls" inert={!inPlace()}
        onFocusIn={show} onFocusOut={() => { if (!hidden()) show(); }}>
        <span class="lb-where rf-num" data-fr="lb-where">{position()}</span>
        <Show when={!compact()} fallback={
          <>
            <Show when={strip()}>
              <button type="button" class="lb-choose" data-range-choose="" onClick={() => { usedKeys(); focusPart(range.span() ? range.part() : "start"); show(); }}>Choose part</button>
            </Show>
            <Show when={strip()} fallback={
              <>
                <SaveControl room={room} span={quick()?.span} ready={canSave()} press={save} remoteSave />
                <button class="lb-live" title="Return to Live Delay" aria-pressed={view().at === "live" && !view().held} onClick={() => { hideControls(); backToLive(); }}><i class="lb-lamp" aria-hidden="true" />Live</button>
              </>
            }>
              <SaveRangeActions chooser={range} player={p} room={room} byKeys={byKeys()} focus={focus()} live={view().at === "live"}
                hidden={hidden() || props.menuOpen() || !props.canControl()} steady={steady()} ready={canSave()} press={save}
                remoteWay={way()}
                afterSave={<button class="lb-live" title="Return to Live Delay" aria-pressed={view().at === "live" && !view().held} onClick={() => { hideControls(); backToLive(); }}><i class="lb-lamp" aria-hidden="true" />Live</button>} />
            </Show>
          </>
        }>
          <button title="Jump back 10s" aria-keyshortcuts="J" onClick={rewind}>
            <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 10a8.5 8.5 0 1 1 2 8M4 4v6h6" /></svg>-10s
          </button>
          <button class="lb-play" aria-label={p.paused() ? "Play" : "Pause"} onClick={togglePause}>
            <svg viewBox="0 0 24 24" aria-hidden="true"><path fill="currentColor" stroke="none" d={p.paused() ? "M6 3l14 9-14 9z" : "M5 4h5v16H5zM14 4h5v16h-5z"} /></svg>
          </button>
          <div class="lb-rates" role="group" aria-label="Playback speed">
            <For each={[1, .5, .25] as const}>{rate => <button aria-pressed={p.speed() === rate} onClick={() => setSpeed(rate)}>{rate}x</button>}</For>
          </div>
          <button class="lb-live" title="Return to Live Delay" aria-pressed={view().at === "live" && !view().held} onClick={backToLive}><i class="lb-lamp" aria-hidden="true" />Live</button>
          <Show when={!strip()}><button aria-expanded={p.frames()} aria-controls="delay-frames" title="Show or hide the filmstrip" onClick={p.toggleFrames}>
            <svg viewBox="0 0 24 20" aria-hidden="true"><rect x="1.5" y="2" width="21" height="16" rx="1.5" /><path d="M2 6h20M2 14h20M12 6v8M6 2v4m6-4v4m6-4v4M6 14v4m6-4v4m6-4v4" /></svg>Frames
          </button></Show>
          <Show when={strip()} fallback={<SaveControl room={room} span={quick()?.span} ready={canSave()} press={save} />}>
            <SaveRangeActions chooser={range} player={p} room={room} byKeys={byKeys()} focus={focus()} live={view().at === "live"}
              hidden={hidden() || props.menuOpen() || !props.canControl()} steady={steady()} ready={canSave()} press={save} remoteWay={way()} />
          </Show>
        </Show>
      </div>
      </div>
    </div>
  </div>;
}
