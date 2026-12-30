import { createEffect, createMemo, For, onCleanup, Show, untrack, type JSX } from "solid-js";
import type { PublicPlayback } from "../../lib/publicPlayback";
import { justSavedHint, stageDockHint, type RemoteWay } from "../../lib/remoteWays";
import type { SaveChooser } from "../../lib/saveChooser";
import { seconds, selectableFrom, spanMs, type Span, type SpanPart } from "../../lib/saveSpan";
import { saveText } from "../../lib/delaySave";
import { saveNews, type RoomSave } from "./SaveControl";

const parts: readonly SpanPart[] = ["whole", "start", "end"];
const partLabel: Record<SpanPart, string> = {
  start: "Start of the clip", end: "End of the clip", whole: "Move the whole clip",
};
/** Stays inside the 12 thumbnails the Look-Back filmstrip may ask for. */
const MOST_CELLS = 10;
/** How often to look for a new thumbnail, and so the shortest time between two of them. */
const FILM_MS = 200;

export function SaveRangeStrip(props: { chooser: SaveChooser; player: PublicPlayback; room: RoomSave; hidden: boolean;
  /** Live Delay has played steadily for a while, so thumbnails may load. */
  steady: boolean;
  /** Live is on its way back, so there is nothing to change. */
  off: boolean;
  /** Where the picture on the screen is, if it is not the newest. */
  head: number | undefined;
  onPointer: () => void;
  /** Look back to a moment by pressing or dragging the film outside the marked part. */
  onScrub: (ms: number, done: boolean) => void }) {
  const { chooser: c, player: p, room } = props;
  let strip!: HTMLDivElement, canvas!: HTMLCanvasElement;
  const handles = {} as Record<SpanPart, HTMLDivElement>;
  let drag: { id: number; x: number; at: number } | undefined;
  let scrub: { id: number; view: Span } | undefined;
  let early: { part: SpanPart; id: number; x: number } | undefined;
  const live = () => !c.span();
  const pct = (ms: number) => {
    const v = c.shownView();
    return v ? Math.max(0, Math.min(100, (ms - v.start_ms) / Math.max(1, spanMs(v)) * 100)) : 0;
  };
  const kind = () => room.state().kind;
  const locked = () => kind() === "saving" || kind() === "retry";
  const length = () => seconds(c.shown() ? spanMs(c.shown()!) : 0);
  const gone = () => {
    const b = c.bounds();
    return c.span() && b ? pct(b.keys.find(k => k.start_ms >= selectableFrom(b))?.start_ms ?? b.oldest_ms) : 0;
  };
  const newest = () => c.bounds()?.keys.at(-1)?.end_ms ?? 0;
  const ago = (ms: number) => (newest() - ms) / 1000;
  /** A chosen part keeps its place while time goes on, so then the marks move. */
  const marks = createMemo(() => {
    const v = c.shownView();
    if (!v || !newest()) return [];
    const step = spanMs(v) > 16_000 ? 10_000 : 5000, out: { at: number; label: string }[] = [];
    if (newest() - v.end_ms < 1500) out.push({ at: 100, label: "Now" });
    for (let ms = newest() - step; ms >= v.start_ms; ms -= step) if (ms <= v.end_ms) out.push({ at: pct(ms), label: `${ago(ms)} s` });
    return out;
  });
  function down(part: SpanPart, e: PointerEvent) {
    if (!e.isPrimary || e.button !== 0) return;
    e.preventDefault(); e.stopPropagation(); props.onPointer();
    if (props.off) return;
    handles[part].focus({ preventScroll: true });
    handles[part].setPointerCapture(e.pointerId);
    early = { part, id: e.pointerId, x: e.clientX };
    grab();
  }
  function grab() {
    const press = early;
    if (!press) return;
    // Starting a drag changes what is shown, which runs this again.
    early = undefined;
    if (!c.begin(press.part)) { early = press; return; }
    const s = c.span()!;
    drag = { id: press.id, x: press.x, at: press.part === "end" ? s.end_ms : s.start_ms };
  }
  // A press can land before the range is known. Pick it up as soon as it is.
  createEffect(() => { if (c.shown() && !locked()) untrack(grab); });
  function move(e: PointerEvent) {
    const v = c.shownView();
    if (!drag || drag.id !== e.pointerId || !v) return;
    e.stopPropagation();
    c.dragTo(drag.at + (e.clientX - drag.x) / Math.max(1, strip.clientWidth) * spanMs(v));
  }
  function up(e: PointerEvent) {
    early = undefined;
    if (!drag || drag.id !== e.pointerId) return;
    e.stopPropagation();
    drag = undefined; c.drop();
  }
  function film(e: PointerEvent, done = false) {
    if (!scrub || scrub.id !== e.pointerId) return;
    e.stopPropagation();
    const box = strip.getBoundingClientRect(), { view } = scrub;
    if (done) scrub = undefined;
    props.onScrub(Math.round(view.start_ms + (e.clientX - box.left) / Math.max(1, box.width) * spanMs(view)), done);
  }
  function pressFilm(e: PointerEvent) {
    const view = c.shownView();
    if (!e.isPrimary || e.button !== 0 || c.span() || !view || props.off) return;
    strip.setPointerCapture(e.pointerId);
    scrub = { id: e.pointerId, view };
    film(e);
  }

  // Live Delay comes first. The marked part and Save need no pictures, so the film is only drawn when
  // it changed, and thumbnails wait until the picture has been steady, then come one at a time.
  const { film: pictures } = room;
  let painted = "", asked: string | undefined;
  function update() {
    const v = c.shownView(), bounds = c.bounds(), keys = bounds?.keys;
    const width = canvas.clientWidth, height = canvas.clientHeight, dpr = window.devicePixelRatio || 1;
    if (!v || !bounds || !keys?.length || !width || !height) return;
    pictures.use(JSON.stringify(bounds.axis));
    const cells = Math.max(3, Math.min(MOST_CELLS, Math.round(width / (height * 1.2))));
    const span = spanMs(v), step = Math.max(500, Math.ceil(span / cells / 500) * 500);
    const shown = c.shown(), middle = shown ? (shown.start_ms + shown.end_ms) / 2 : v.end_ms;
    let next: string | undefined, nearest = Infinity, waiting = false;
    const cellsShown: { ms: number; copy: HTMLCanvasElement }[] = [];
    for (let ms = Math.floor(v.start_ms / step) * step; ms < v.end_ms; ms += step) {
      const at = Math.min(Math.max(ms, keys[0].start_ms), v.end_ms - 1);
      const seq = keys.find(k => k.start_ms <= at && at < k.end_ms)?.seq;
      const image = seq === undefined ? undefined : p.tile(seq);
      // Named by time, so a picture stays in place after the video behind it rolls off.
      if (image) pictures.keep(ms, image);
      const copy = pictures.at(ms);
      if (copy) cellsShown.push({ ms, copy });
      else if (seq !== undefined) {
        if (seq === asked) waiting = true;
        if (Math.abs(ms - middle) < nearest) { nearest = Math.abs(ms - middle); next = seq; }
      }
    }
    pictures.dropBefore(Math.min(keys[0].start_ms, v.start_ms) - step);
    const look = `${v.start_ms} ${v.end_ms} ${width} ${height} ${dpr} ${cellsShown.map(cell => cell.ms)}`;
    if (look !== painted) paint(cellsShown, v, step, width, height, dpr), painted = look;
    if (!props.steady || locked() || p.shield()) return;
    if (!waiting) asked = next;
    p.setVisibleTiles(asked === undefined ? [] : [asked]);
  }
  function paint(cells: { ms: number; copy: HTMLCanvasElement }[], v: Span, step: number, width: number, height: number, dpr: number) {
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    canvas.width = Math.ceil(width * dpr); canvas.height = Math.ceil(height * dpr);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    const scale = width / spanMs(v), w = step * scale;
    for (const { ms, copy } of cells) {
      const cropW = Math.min(copy.width, copy.height * w / height), cropH = Math.min(copy.height, copy.width * height / w);
      ctx.drawImage(copy, (copy.width - cropW) / 2, (copy.height - cropH) / 2, cropW, cropH, (ms - v.start_ms) * scale, 0, w - 1.5, height);
    }
  }
  createEffect(() => {
    if (props.hidden) { asked = undefined; return; }
    c.shownView();
    untrack(update);
  });
  createEffect(() => {
    if (props.hidden) return;
    const timer = setInterval(update, FILM_MS);
    onCleanup(() => clearInterval(timer));
  });
  createEffect(() => c.saveChanged(kind(), room.writing()));

  const time = (part: SpanPart, s: Span) => part === "end" ? s.end_ms : s.start_ms;
  function place(part: SpanPart) {
    const s = c.shown();
    if (!s) return { left: "100%", opacity: 0 };
    return part === "whole" ? { left: `${pct(s.start_ms)}%`, width: `${pct(s.end_ms) - pct(s.start_ms)}%` }
      : { left: `${pct(time(part, s))}%` };
  }
  return <div class="lb-range" data-fr="lb-range" data-state={c.dragging() ? "dragging" : live() ? "live" : "chosen"}
    data-start-ms={c.shown()?.start_ms} data-end-ms={c.shown()?.end_ms} data-view-ms={c.shownView() && spanMs(c.shownView()!)}
    role="group" aria-label="What Save keeps" inert={props.hidden} onPointerDown={e => { e.stopPropagation(); props.onPointer(); }}>
    <div class="lb-range-strip" ref={strip} data-film={live() ? "" : undefined} onPointerDown={pressFilm}
      onPointerMove={film} onPointerUp={e => film(e, true)} onPointerCancel={e => film(e, true)}>
      <canvas ref={canvas} width="0" height="0" aria-hidden="true" />
      <Show when={c.shown()}>{s => <>
        <i class="lb-range-shade" style={{ left: "0", width: `${pct(s().start_ms)}%` }} />
        <i class="lb-range-shade" style={{ right: "0", width: `${100 - pct(s().end_ms)}%` }} />
      </>}</Show>
      <Show when={gone() > 0}><i class="lb-range-gone" style={{ width: `${gone()}%` }} /></Show>
      <Show when={c.shownView()}><i class="lb-range-head" style={{ left: `${props.head === undefined ? 100 : pct(props.head)}%` }} /></Show>
      <For each={parts}>{part =>
        <div ref={el => { handles[part] = el; }} class={`lb-range-${part}`} role="slider" tabindex="0"
          aria-label={partLabel[part]} aria-orientation="horizontal" aria-disabled={!c.shown() || c.locked()}
          aria-valuemin={c.shownView() ? -Math.round(ago(c.shownView()!.start_ms) * 10) / 10 : undefined} aria-valuemax={0}
          aria-valuenow={c.shown() ? -Math.round(ago(time(part, c.shown()!)) * 10) / 10 : undefined}
          aria-valuetext={c.shown() ? `${ago(time(part, c.shown()!)).toFixed(1)} seconds before the newest video. The clip is ${length()} seconds long.` : undefined}
          style={place(part)}
          onFocus={() => { if (!c.dragging()) c.setPart(part); }}
          onPointerDown={e => down(part, e)} onPointerMove={move} onPointerUp={up} onPointerCancel={up}
          onLostPointerCapture={up} />
      }</For>
    </div>
    <div class="lb-range-axis rf-num" aria-hidden="true">
      <For each={marks()}>{mark => <span style={{ left: `${mark.at}%` }}>{mark.label}</span>}</For>
    </div>
  </div>;
}

/** Messages, hints and Save, at the end of the usual controls. The place for the text is always there, mostly empty. */
export function SaveRangeActions(props: { chooser: SaveChooser; player: PublicPlayback; room: RoomSave;
  /** The last input was a key or a remote, so hints name keys. */
  byKeys: boolean; focus: SpanPart | "save" | "choose" | "other" | undefined; live: boolean;
  hidden: boolean; steady: boolean; ready: boolean; press: () => void;
  remoteWay?: RemoteWay; afterSave?: JSX.Element }) {
  const { chooser: c, player: p, room } = props;
  const way = () => props.remoteWay ?? "as_now";
  const saving = () => room.state().kind === "saving" || room.state().kind === "retry";
  const length = () => c.shown() ? ` ${seconds(spanMs(c.shown()!))}s` : "";
  const keys = () => stageDockHint(way(), props.focus, { paused: p.paused(), live: props.live, length: length(), canAdjust: true });
  const message = () => {
    const state = room.state(), missed = saveNews(room)?.hint;
    if (missed) return missed;
    if (state.kind === "retry") return state.hint;
    // Old news once another stream plays, unless that is the very thing it is about.
    if (state.kind === "failed" && (state.continuity === room.continuity() || state.hint === saveText.otherCamera.hint)) return state.hint;
    if (state.kind === "saving") return "";
    if (c.saved()) {
      if (way() === "as_now") return props.byKeys ? justSavedHint("as_now", true) : "";
      if (props.focus !== "start" && props.focus !== "end" && props.focus !== "whole") {
        return props.byKeys ? justSavedHint(way(), true, props.focus === "choose") : "";
      }
    }
    if (c.leaving()) return "The start of this clip is about to roll off. Save now to keep it.";
    if (c.shortened()) return "The oldest video has rolled off, so this clip now starts later.";
    if (c.span() && c.longest() && props.focus !== "save") return "12 seconds is the longest clip you can save.";
  };
  const hint = room.hints.during(() => {
    if (props.hidden || message() !== undefined) return;
    if (props.byKeys) return props.focus === "choose" ? "other" : props.focus ?? "picture";
    if (props.steady && !c.span()) return "drag";
  });
  const tip = () => message() ?? (hint() === "drag" ? "Drag an edge to change the clip." : hint() ? keys() : "");
  const saveSlot = (
    <div class="lb-save-slot" data-fr="lb-save">
      <button class="lb-save rf-num" data-range-save="" disabled={c.saved()}
        aria-disabled={saving() || !props.ready} onClick={() => props.press()}>
        {saving() ? "Saving..." : c.saved() ? "Saved" : `Save${length()}`}
      </button>
    </div>
  );
  // While a Save runs, the button only looks disabled. A disabled button would drop the outline of a
  // remote, and then the arrows and OK reach nothing.
  if (props.afterSave !== undefined) {
    return <>
      {saveSlot}
      {props.afterSave}
      <p class="lb-range-tip" role="status">{tip()}</p>
    </>;
  }
  return <>
    <p class="lb-range-tip" role="status">{tip()}</p>
    {saveSlot}
  </>;
}
