import { createEffect, createMemo, createSignal, For, on, onCleanup, onMount, Show, untrack } from "solid-js";
import { createStripWall, paintStrip, resolveStripPalette, stepStripCursor, stripScale } from "../../lib/delayFilmstrip";
import {
  createRemoteActionDeduper, executeDelayRemoteAction, readDelayRemoteKeyContext, resolveDelayRemoteKey,
  type DelayRemoteAction, type RemoteInputSource,
} from "../../lib/delayRemoteKeys";
import { goBack } from "../../lib/backNav";
import type { PhysicalRemoteEvent } from "../../ipc/physicalRemote";
import { flightRecorder } from "../../lib/flightRecorder";
import type { PublicPlayback } from "../../lib/publicPlayback";
import { wholeSeconds } from "../../types/delayLoop";
import { createSaveChooser, type QuickSave } from "../../lib/saveChooser";
import { keptSpan, spanMs, type SpanPart } from "../../lib/saveSpan";
import { AudioMutedGlyph } from "./CameraSetup";
import { currentSaveRange, SaveControl, shouldWatchSave, type RoomSave } from "./SaveControl";
import { SaveRangeActions, SaveRangeStrip } from "./SaveRangeTray";

const HELD_FRAME_MS = 600;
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
  /** What Back does here: Look-Back returns to Live, then the controls hide. False when neither was there.
   * Controls that a mouse woke never use up a press, because they come up with every movement. */
  bindBack: (handler: (() => boolean) | undefined) => void;
  /** The menu lies on top. Only Save still works, so nobody loses a clip to an open menu. */
  menuOpen: () => boolean;
  /** Someone used a key or a remote to get here, so the first hints name keys. */
  startByKeys: boolean;
  onChromeHiddenChange?: (hidden: boolean) => void;
  /** The element showing the video right now. */
  picture?: () => Element | null;
}) {
  const p = props.player, live = () => p.mode() === "live";
  /** "unseen" is a panel that went away under a mouse that lies on it. Everyone else finds it hidden, but it stays in
   * its place, so a click there is a usual click on the button that the mouse lies on. */
  const [panelState, setPanelState] = createSignal<"shown" | "hidden" | "unseen">("shown");
  const hidden = () => panelState() !== "shown", inPlace = () => panelState() !== "hidden";
  let surface!: HTMLDivElement, dock!: HTMLDivElement, panel!: HTMLDivElement, canvas!: HTMLCanvasElement, held!: HTMLCanvasElement;
  const reduced = matchMedia("(prefers-reduced-motion: reduce)");
  const [byKeys, setByKeys] = createSignal(untrack(() => props.startByKeys));
  /** A key or a remote brought the controls up, or used them since. */
  let wokenByKeys = false;
  function usedKeys() { setByKeys(true); wokenByKeys = true; }
  const [focus, setFocus] = createSignal<SpanPart | "save" | "other">();
  let hide: ReturnType<typeof setTimeout>, commit: ReturnType<typeof setTimeout> | undefined;
  let drag: { id: number; x: number; y: number; t: number; speed: number; sign: number; rail: boolean; wasHidden: boolean } | undefined;
  let goal: number | undefined, at: number | undefined, pressed = -Infinity, flingUntil = 0, tuckedUntil = 0;
  const room = props.room;
  const quick = createMemo<QuickSave | undefined>(before => {
    const bounds = room.source()?.bounds, now = currentSaveRange(room, p);
    const span = bounds && now && keptSpan(bounds, now);
    // A seek hides the range for a moment. Keep showing the last one instead of blinking.
    return span ? { bounds, span } : p.mode() === "replay" || p.mode() === "entering" ? before : undefined;
  });
  const range = createSaveChooser(p, quick, () => room.state().kind === "saving" || room.state().kind === "retry", undefined,
    // Someone who changes the part has read why the last Save failed.
    () => { if (room.state().kind === "failed") room.client.dismiss(); });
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
  const startHidden = untrack(strip);
  const [steady, setSteady] = createSignal(!startHidden);
  if (startHidden) setPanelState("hidden");
  // The strip is not even built until the controls are first wanted.
  const built = createMemo<boolean>(before => before || !hidden(), false);
  onMount(() => {
    room.film.back();
    if (!startHidden) return;
    const timer = setTimeout(() => {
      setSteady(true);
      if (!room.intro.done) { wokenByKeys = byKeys(); show(); }
    }, STEADY_MS);
    onCleanup(() => clearTimeout(timer));
  });
  createEffect(() => {
    const mode = p.mode(), open = range.open();
    if (mode === "returning") return;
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
    untrack(range.sync);
  });
  // Keep the last frame painted across a seek or repeat jump until the new frame arrives, but
  // only briefly: a frame that stays longer would look like live video, so the cover takes over.
  const [holding, setHolding] = createSignal(false);
  const cover = createMemo(() => p.shield() || p.jumping());
  createEffect(() => {
    if (!range.span()) {
      setHolding(false);
      if (held) held.width = held.height = 0;
    }
  });
  createEffect(() => {
    if (!cover()) { setHolding(false); return; }
    if (!untrack(range.span)) return;
    const limit = setTimeout(() => setHolding(false), HELD_FRAME_MS);
    onCleanup(() => clearTimeout(limit));
    const from = props.picture?.(), ctx = held.getContext("2d");
    const [w, h] = from instanceof HTMLVideoElement ? [from.videoWidth, from.videoHeight]
      : from instanceof HTMLCanvasElement ? [from.width, from.height] : [0, 0];
    if (!from || !w || !h) { held.width = held.height = 0; return; }
    const nextW = Math.min(1920, w), nextH = Math.round(h * nextW / w);
    if (held.width !== nextW || held.height !== nextH) { held.width = nextW; held.height = nextH; }
    ctx?.drawImage(from as CanvasImageSource, 0, 0, nextW, nextH);
    setHolding(true);
  });
  onCleanup(() => { if (held) held.width = held.height = 0; range.dispose(); room.film.away(); room.choose(); room.watch(false); });
  const wall = createStripWall();
  const wallAt = (now: number) => wall.at(p.bounds(), p.cursor(), now);
  const age = () => (wallAt(performance.now()) - p.cursor()) / 1000;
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
      const inUse = range.locked() || (strip() ? !!range.span() : p.frames() || !!place());
      if (live() && !inUse) hideControls(true);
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
  function backToLive() { clearGesture(); p.returnLive(); }
  function back(): boolean {
    if (p.mode() === "returning") return true;
    // The strip needs the filmstrip data all the time. Only the old Frames drawer is something to close.
    if (!live() || range.span() || (!strip() && p.frames())) { show(); backToLive(); return true; }
    // A press that still waits for Look-Back to open is taken back, or it would open after Back.
    if (goal !== undefined || p.entryWaits()) backToLive();
    else if (hidden()) return false;
    const usesThePress = wokenByKeys;
    hideControls();
    return usesThePress;
  }
  function rewind() { range.clear(); p.rewind10s(); }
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
          all[all.indexOf(document.activeElement as HTMLButtonElement) + direction]?.focus();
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
      case "rewind_10s": range.clear(); return false;
      // The same range was just saved. A second press must not make a copy.
      case "save": return range.saved();
      default: return false;
    }
  }
  const accept = createRemoteActionDeduper();
  function dispatch(action: DelayRemoteAction, source: RemoteInputSource, repeat: boolean) {
    if (props.menuOpen() && action.kind !== "save") return;
    if (!props.canControl() || (repeat && action.kind !== "scrub") || !accept(action, source)) return;
    if (action.kind !== "save") { room.otherInput(); usedKeys(); }
    if (strip()) {
      if (action.kind !== "save") show();
      if (panelAction(action)) {
        if (!hidden() && action.kind !== "save") show();
        return;
      }
    }
    executeDelayRemoteAction(action, {
      player: p,
      move,
      backToLive,
      back: goBack,
      triggerSave: () => props.room.press(p),
      showHud: show,
    }, { repeat });
  }
  function key(e: KeyboardEvent) {
    const edge = strip() && props.canControl() && (e.target as Element).closest?.(".lb-range [role='slider']");
    if (edge && (e.key === "End" || e.key === "Enter")) {
      e.preventDefault(); usedKeys();
      if (e.key === "End") range.toLimit(1);
      // OK on a basic remote: start, then end, then Save. It never saves by itself.
      else if (!e.repeat) { if (focus() === "start") focusPart("end"); else focusSave(); }
      show(); return;
    }
    const action = resolveDelayRemoteKey(e, {
      ...readDelayRemoteKeyContext(e, hidden()), suppressedCodes: props.suppressedCodes,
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
      const focused = document.activeElement, ok = e.key === "Enter" || e.key === " ";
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
    if (p.mode() === "returning") clearGesture();
    if (!strip()) p.frames();
    if (first && startHidden) { first = false; return; }
    untrack(show);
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
          live: live(),
          goal,
          cursor: p.cursor(),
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
    <Show when={p.shield()}><div class="absolute inset-0 bg-media-hold" /></Show>
    <canvas ref={held} class="lb-held" width="0" height="0" hidden={!holding()} aria-hidden="true" />
    <div class="lb-badge rf-num" data-fr="lb-badge" data-mode={live() ? "live" : "lookback"}>
      <i class="lb-lamp" classList={{ replay: !live() }} aria-hidden="true" />
      <span class="lb-badge-mode">{live() ? "Live Delay" : "Look-Back"}</span>{" "}
      <Show when={live() || p.mode() === "replay"}>
        <span class="lb-badge-value">{live() ? `${wholeSeconds(p.delay)}s` : `-${age().toFixed(1)}s`}</span>
      </Show>
      <Show when={!live()}><span class="lb-badge-note">Temporary</span></Show>
      <Show when={props.audioLabel}>
        <span class="lb-badge-audio" role="img" aria-label={props.audioLabel} title={props.audioLabel}>
          <AudioMutedGlyph />
        </span>
      </Show>
    </div>
    <div class="lb-tray" classList={{ "lb-tray--range": strip() }} data-fr="lb-tray">
      <Show when={p.notice()}><div role="status" class="lb-notice">{p.notice()}</div></Show>
      <div id="delay-frames" class="lb-drawer" data-fr="lb-drawer" role="slider" aria-label="Replay filmstrip" tabindex="0" inert={!p.frames() || hidden()} hidden={strip()}
        aria-valuemin={p.bounds()?.oldest_ms} aria-valuemax={p.bounds()?.wall_ms}
        aria-valuenow={p.bounds() ? p.cursor() : undefined}
        aria-valuetext={live() ? "Live Delay" : `${age().toFixed(1)} seconds back`}>
        <canvas ref={canvas} data-fr="strip-canvas" width="0" height="0" aria-hidden="true" /><i class="lb-needle" />
      </div>
      <div ref={panel} class="lb-panel" data-fr="lb-panel" data-hidden={hidden() ? panelState() : undefined} aria-hidden={hidden()}
        onPointerDown={() => setByKeys(false)} onFocusOut={() => setFocus(undefined)}
        onFocusIn={e => {
          const part = order.find(name => e.target.classList.contains(`lb-range-${name}`));
          setFocus(part ?? (e.target.matches("[data-range-save]") ? "save" : "other"));
          // Browsers also call focus "visible" when a touch puts it there.
          if (e.target.matches(":focus-visible") && performance.now() - pressed > 500) usedKeys();
          show();
        }}>
      <Show when={strip() && built()}>
        <SaveRangeStrip chooser={range} player={p} room={room} hidden={hidden()} steady={steady()} onScrub={scrubFilm}
          onPointer={() => { setByKeys(false); show(); }} />
      </Show>
      <div ref={dock} class="lb-dock" data-fr="lb-dock" role="group" aria-label="Playback controls" inert={!inPlace()}
        onFocusIn={show} onFocusOut={() => { if (!hidden()) show(); }}>
        <button title="Jump back 10s" aria-keyshortcuts="J" onClick={rewind}>
          <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 10a8.5 8.5 0 1 1 2 8M4 4v6h6" /></svg>-10s
        </button>
        <button class="lb-play" aria-label={p.paused() ? "Play" : "Pause"} onClick={p.togglePause}>
          <svg viewBox="0 0 24 24" aria-hidden="true"><path fill="currentColor" stroke="none" d={p.paused() ? "M6 3l14 9-14 9z" : "M5 4h5v16H5zM14 4h5v16h-5z"} /></svg>
        </button>
        <div class="lb-rates" role="group" aria-label="Playback speed">
          <For each={[1, .5, .25] as const}>{rate => <button aria-pressed={p.speed() === rate} onClick={() => p.setSpeed(rate)}>{rate}x</button>}</For>
        </div>
        <button class="lb-live" title="Return to Live Delay" aria-pressed={live()} onClick={backToLive}><i class="lb-lamp" aria-hidden="true" />Live</button>
        <Show when={!strip()}><button aria-expanded={p.frames()} aria-controls="delay-frames" title="Show or hide the filmstrip" onClick={p.toggleFrames}>
          <svg viewBox="0 0 24 20" aria-hidden="true"><rect x="1.5" y="2" width="21" height="16" rx="1.5" /><path d="M2 6h20M2 14h20M12 6v8M6 2v4m6-4v4m6-4v4M6 14v4m6-4v4m6-4v4" /></svg>Frames
        </button></Show>
        <Show when={strip()} fallback={<SaveControl room={room} player={p} />}>
          <SaveRangeActions chooser={range} player={p} room={room} byKeys={byKeys()} focus={focus()} />
        </Show>
      </div>
      </div>
    </div>
  </div>;
}
