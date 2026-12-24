import { createEffect, createSignal, For, onCleanup, onMount, Show, untrack } from "solid-js";
import { createStripWall, paintStrip, resolveStripPalette, stepStripCursor, stripScale } from "../../lib/delayFilmstrip";
import {
  createRemoteActionDeduper, executeDelayRemoteAction, readDelayRemoteKeyContext, resolveDelayRemoteKey,
  type DelayRemoteAction, type RemoteInputSource,
} from "../../lib/delayRemoteKeys";
import type { PhysicalRemoteEvent } from "../../ipc/physicalRemote";
import { flightRecorder } from "../../lib/flightRecorder";
import type { PublicPlayback } from "../../lib/publicPlayback";
import { createSaveChooser } from "../../lib/saveChooser";
import { keptSpan, type SpanPart } from "../../lib/saveSpan";
import { AudioMutedGlyph } from "./CameraSetup";
import { currentSaveRange, SaveControl, shouldWatchSave, triggerRoomSave, type RoomSave } from "./SaveControl";
import { SaveRangeTray } from "./SaveRangeTray";

export function LookBackOverlay(props: {
  player: PublicPlayback;
  audioLabel: string;
  room: RoomSave;
  canControl: () => boolean;
  suppressedCodes: ReadonlySet<string>;
  bindPhysicalInput: (handler: ((event: PhysicalRemoteEvent) => void) | undefined) => void;
  onChromeHiddenChange?: (hidden: boolean) => void;
  /** The element showing the video right now. */
  picture?: () => Element | null;
}) {
  const p = props.player, live = () => p.mode() === "live";
  const [hidden, setHidden] = createSignal(false);
  let surface!: HTMLDivElement, dock!: HTMLDivElement, canvas!: HTMLCanvasElement, held!: HTMLCanvasElement;
  const reduced = matchMedia("(prefers-reduced-motion: reduce)");
  const [byKeys, setByKeys] = createSignal(false);
  let away: ReturnType<typeof setTimeout> | undefined;
  let hide: ReturnType<typeof setTimeout>, commit: ReturnType<typeof setTimeout> | undefined;
  let drag: { id: number; x: number; y: number; t: number; speed: number; sign: number; rail: boolean; wasHidden: boolean } | undefined;
  let goal: number | undefined, at: number | undefined, flingUntil = 0, tuckedUntil = 0;
  const room = props.room;
  const range = createSaveChooser(p, () => {
    const bounds = room.source()?.bounds, now = currentSaveRange(room, p);
    const span = bounds && now && keptSpan(bounds, now);
    return span && { bounds, span };
  }, () => room.state().kind === "saving" || room.state().kind === "retry");
  const canChoose = () => room.state().kind !== "hidden";
  function openRange() {
    if (!canChoose()) return;
    clearGesture(); range.show(); show();
  }
  function adjust() { setByKeys(false); openRange(); }
  createEffect(() => room.choose(range.open() ? range.span() : undefined));
  createEffect(() => room.watch(range.open() || shouldWatchSave(hidden(), p, room.state())));
  createEffect(() => {
    if (!range.open()) return;
    p.mode(); p.bounds(); p.shield(); p.frames(); room.source(); room.state();
    untrack(range.sync);
  });
  // A seek empties the player. Keep the last frame up until the next one arrives.
  createEffect(() => {
    if (!p.shield() || !untrack(range.open)) return;
    const from = props.picture?.(), ctx = held.getContext("2d");
    const [w, h] = from instanceof HTMLVideoElement ? [from.videoWidth, from.videoHeight]
      : from instanceof HTMLCanvasElement ? [from.width, from.height] : [0, 0];
    if (!from || !w || !h) { held.width = held.height = 0; return; }
    held.width = Math.min(1920, w); held.height = Math.round(h * held.width / w);
    ctx?.drawImage(from as CanvasImageSource, 0, 0, held.width, held.height);
  });
  onCleanup(() => { range.dispose(); room.choose(); room.watch(false); });
  const wall = createStripWall();
  const wallAt = (now: number) => wall.at(p.bounds(), p.cursor(), now);
  const age = () => (wallAt(performance.now()) - p.cursor()) / 1000;
  const scale = () => stripScale(canvas.clientWidth);
  function show() {
    setHidden(false); clearTimeout(hide); clearTimeout(away);
    // Look-Back returns by itself after a minute. A strip nobody touched should leave the picture too.
    away = setTimeout(() => { if (live()) range.close(); }, 60_000);
    hide = setTimeout(() => {
      if (live() && !p.frames() && !dock.matches(":hover, :focus-within")) setHidden(true);
    }, 2600);
  }
  function tuckHud() {
    clearTimeout(hide);
    tuckedUntil = performance.now() + 380;
    setHidden(true);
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
    const b = p.bounds();
    if (!b) { p.scrubBy(ms); return; }
    const wall = b.wall_ms;
    const next = (goal ?? (live() ? wall : p.cursor())) + ms;
    if (next >= wall && ms > 0) { backToLive(); return; }
    goal = Math.min(wall, Math.max(b.oldest_ms, next));
    clearTimeout(commit);
    if (immediate) finish(); else commit = setTimeout(finish, 80);
  }
  function backToLive() { clearGesture(); p.returnLive(); }
  function pointerDown(e: PointerEvent) {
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
  function pointerMove(e: PointerEvent) {
    if (e.pointerType !== "touch" && performance.now() >= tuckedUntil) show();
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
      if (d.wasHidden) show();
      else tuckHud();
    }
  }
  const order: readonly SpanPart[] = ["start", "end", "whole"];
  function focusPart(part: SpanPart) {
    range.setPart(part);
    surface.querySelector<HTMLElement>(`.lb-range-${part}`)?.focus({ preventScroll: true });
  }
  const rangeButtons = () => [...surface.querySelectorAll<HTMLButtonElement>("[data-range-dock] button:not(:disabled)")];
  /** OK on a basic remote: start, then end, then Save. It never saves by itself. */
  function nextStep() {
    if (range.part() === "start" && !range.saved()) focusPart("end");
    else rangeButtons()[0]?.focus();
  }
  /** While someone chooses what to save, the arrows move the clip instead of the picture. */
  function chooseAction(action: DelayRemoteAction): boolean {
    const buttons = rangeButtons();
    const at = buttons.findIndex(b => b === document.activeElement);
    switch (action.kind) {
      case "scrub": {
        const direction = action.deltaMs < 0 ? -1 : 1;
        if (at >= 0) buttons[at + direction]?.focus();
        else range.nudge(direction, Math.abs(action.deltaMs) >= 5000 ? 5 : 1);
        return true;
      }
      case "set_frames": {
        if (!action.open) { if (at < 0) buttons[0]?.focus(); return true; }
        focusPart(at >= 0 ? range.part() : order[(order.indexOf(range.part()) + 1) % order.length]);
        return true;
      }
      case "jump_oldest": range.toLimit(-1); return true;
      case "return_live": range.close(); return true;
      case "rewind_10s": return true;
      // The same range was just saved. A second press must not make a copy.
      case "save": return range.saved();
      default: return false;
    }
  }
  const accept = createRemoteActionDeduper();
  function dispatch(action: DelayRemoteAction, source: RemoteInputSource, repeat: boolean) {
    if (!props.canControl() || (repeat && action.kind !== "scrub") || !accept(action, source)) return;
    setByKeys(true);
    if (range.open()) {
      if (action.kind !== "save") show();
      if (chooseAction(action)) return;
    } else if (action.kind === "set_frames" && action.open && p.frames() && !hidden() && !repeat && canChoose()) {
      openRange(); return;
    }
    executeDelayRemoteAction(action, {
      player: p,
      move,
      backToLive,
      triggerSave: () => triggerRoomSave(props.room, p),
      showHud: show,
    }, { repeat });
  }
  function key(e: KeyboardEvent) {
    if (e.key === "End" && range.open() && (e.target as Element).closest?.(".lb-range [role='slider']")) {
      e.preventDefault(); show(); range.toLimit(1); return;
    }
    if (e.key === "Enter" && range.open() && props.canControl() && !(e.target as Element).closest?.("button, [data-overlay], dialog")) {
      e.preventDefault(); show(); setByKeys(true);
      if (!e.repeat) nextStep();
      return;
    }
    const action = resolveDelayRemoteKey(e, {
      ...readDelayRemoteKeyContext(e, hidden()), suppressedCodes: props.suppressedCodes,
    });
    if (!action) return;
    e.preventDefault();
    dispatch(action, "dom", e.repeat);
  }
  onMount(() => {
    props.bindPhysicalInput(({ action, source, repeat }) => {
      dispatch(action.kind === "scrub" ? { kind: "scrub", deltaMs: action.delta_ms } : action, source, repeat);
    });
    onCleanup(() => props.bindPhysicalInput(undefined));
    const life = new AbortController();
    window.addEventListener("keydown", key, { signal: life.signal });
    let sign = 1, last = -Infinity;
    surface.addEventListener("wheel", e => {
      if (e.ctrlKey || e.metaKey || !(e.target as Element).closest(".lb-drawer")) return;
      e.preventDefault(); show();
      const horizontal = Math.abs(e.deltaX) > Math.abs(e.deltaY);
      if (live() && !horizontal && e.timeStamp - last > 220) sign = -Math.sign(e.deltaY) || 1;
      last = e.timeStamp;
      const delta = horizontal ? e.deltaX : e.deltaY * sign;
      if (delta) move(delta * (e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? canvas.clientWidth : 1) * 1000 / scale());
    }, { passive: false, signal: life.signal });
    onCleanup(() => { life.abort(); clearTimeout(hide); clearTimeout(away); clearGesture(); });
  });
  createEffect(() => {
    if (p.mode() === "returning") clearGesture();
    p.frames(); show();
  });
  createEffect(() => {
    props.onChromeHiddenChange?.(hidden());
  });
  onCleanup(() => props.onChromeHiddenChange?.(false));
  createEffect(() => {
    if (!p.frames() || range.open()) return;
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
  return <div class="lb" ref={surface} onPointerDown={pointerDown} onPointerMove={pointerMove} onPointerUp={pointerUp}
    onLostPointerCapture={() => { drag = undefined; }} onPointerCancel={clearGesture}>
    <Show when={p.shield()}><div class="absolute inset-0 bg-media-hold" /></Show>
    <canvas ref={held} class="lb-held" width="0" height="0" hidden={!p.shield() || !range.open()} aria-hidden="true" />
    <div class="lb-badge rf-num" data-fr="lb-badge" data-mode={live() ? "live" : "lookback"}>
      <i class="lb-lamp" classList={{ replay: !live() }} aria-hidden="true" />
      <span class="lb-badge-mode">{live() ? "Live Delay" : "Look-Back"}</span>{" "}
      <Show when={live() || p.mode() === "replay"}>
        <span class="lb-badge-value">{live() ? `${p.delay % 1000 ? (p.delay / 1000).toFixed(1) : p.delay / 1000}s` : `-${age().toFixed(1)}s`}</span>
      </Show>
      <Show when={!live()}><span class="lb-badge-note">Temporary</span></Show>
      <Show when={props.audioLabel}>
        <span class="lb-badge-audio" role="img" aria-label={props.audioLabel} title={props.audioLabel}>
          <AudioMutedGlyph />
        </span>
      </Show>
    </div>
    <div class="lb-tray" classList={{ "lb-tray--range": range.open() }} data-fr="lb-tray">
      <Show when={p.notice()}><div role="status" class="lb-notice">{p.notice()}</div></Show>
      <div id="delay-frames" class="lb-drawer" data-fr="lb-drawer" role="slider" aria-label="Replay filmstrip" tabindex="0" inert={!p.frames() || hidden()} hidden={range.open()}
        aria-valuemin={p.bounds()?.oldest_ms} aria-valuemax={p.bounds()?.wall_ms}
        aria-valuenow={p.bounds() ? p.cursor() : undefined}
        aria-valuetext={live() ? "Live Delay" : `${age().toFixed(1)} seconds back`}>
        <canvas ref={canvas} data-fr="strip-canvas" width="0" height="0" aria-hidden="true" /><i class="lb-needle" />
      </div>
      <Show when={range.open()}>
        <SaveRangeTray chooser={range} player={p} room={room} hidden={hidden()} byKeys={byKeys()} onPointer={() => { setByKeys(false); show(); }} />
      </Show>
      <div ref={dock} class="lb-dock" hidden={range.open()} data-fr="lb-dock" role="group" aria-label="Playback controls" inert={hidden()}
        onPointerLeave={show} onFocusIn={show} onFocusOut={show}>
        <button title="Jump back 10s" aria-keyshortcuts="J" onClick={p.rewind10s}>
          <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 10a8.5 8.5 0 1 1 2 8M4 4v6h6" /></svg>-10s
        </button>
        <button class="lb-play" aria-label={p.paused() ? "Play" : "Pause"} onClick={p.togglePause}>
          <svg viewBox="0 0 24 24" aria-hidden="true"><path fill="currentColor" stroke="none" d={p.paused() ? "M6 3l14 9-14 9z" : "M5 4h5v16H5zM14 4h5v16h-5z"} /></svg>
        </button>
        <div class="lb-rates" role="group" aria-label="Playback speed">
          <For each={[1, .5, .25] as const}>{rate => <button aria-pressed={p.speed() === rate} onClick={() => p.setSpeed(rate)}>{rate}x</button>}</For>
        </div>
        <button class="lb-live" title="Return to Live Delay" aria-pressed={live()} onClick={backToLive}><i class="lb-lamp" aria-hidden="true" />Live</button>
        <button aria-expanded={p.frames()} aria-controls="delay-frames" title="Show or hide the filmstrip" onClick={p.toggleFrames}>
          <svg viewBox="0 0 24 20" aria-hidden="true"><rect x="1.5" y="2" width="21" height="16" rx="1.5" /><path d="M2 6h20M2 14h20M12 6v8M6 2v4m6-4v4m6-4v4M6 14v4m6-4v4m6-4v4" /></svg>Frames
        </button>
        <SaveControl room={room} player={p} onAdjust={adjust} />
      </div>
    </div>
  </div>;
}
