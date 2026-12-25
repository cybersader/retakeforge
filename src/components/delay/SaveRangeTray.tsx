import { createEffect, createMemo, For, onCleanup, Show, untrack } from "solid-js";
import { glide } from "../../lib/delayFilmstrip";
import type { PublicPlayback } from "../../lib/publicPlayback";
import type { SaveChooser } from "../../lib/saveChooser";
import { seconds, selectableFrom, spanMs, type Span, type SpanPart } from "../../lib/saveSpan";
import { currentSaveRange, triggerRoomSave, type RoomSave } from "./SaveControl";

const parts: readonly SpanPart[] = ["whole", "start", "end"];
const partLabel: Record<SpanPart, string> = {
  start: "Start of the clip", end: "End of the clip", whole: "Move the whole clip",
};
/** Stays inside the 12 thumbnails the Look-Back filmstrip may ask for. */
const MOST_CELLS = 10;

export function SaveRangeStrip(props: { chooser: SaveChooser; player: PublicPlayback; room: RoomSave; hidden: boolean;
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
  const ticks = createMemo(() => {
    const v = c.shownView();
    if (!v) return [];
    const step = spanMs(v) > 16_000 ? 10_000 : 5000;
    const out: { at: number; label: string }[] = [];
    for (let back = step; back <= spanMs(v); back += step) out.push({ at: 100 - back / spanMs(v) * 100, label: `${back / 1000}s earlier` });
    return out;
  });
  function down(part: SpanPart, e: PointerEvent) {
    if (!e.isPrimary || e.button !== 0) return;
    e.preventDefault(); e.stopPropagation(); props.onPointer();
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
    if (!e.isPrimary || e.button !== 0 || c.span() || !view) return;
    strip.setPointerCapture(e.pointerId);
    scrub = { id: e.pointerId, view };
    film(e);
  }

  // Keep small copies of thumbnails already shown. Entering Look-Back or hiding the controls drops the
  // shared ones. With copies, the strip never goes blank and only new video needs a thumbnail.
  const kept = new Map<number, HTMLCanvasElement>();
  let keptAxis = "", asked: string[] = [];
  onCleanup(() => kept.clear());
  createEffect(() => {
    asked = [];
    if (props.hidden) return;
    const ctx = canvas.getContext("2d");
    const reduced = matchMedia("(prefers-reduced-motion: reduce)");
    let raf = 0, last = performance.now(), end: number | undefined;
    function draw(now: number) {
      raf = requestAnimationFrame(draw);
      const v = c.shownView(), keys = c.bounds()?.keys;
      const width = canvas.clientWidth, height = canvas.clientHeight, dpr = window.devicePixelRatio || 1;
      if (!ctx || !v || !keys?.length || !width || !height) return;
      if (canvas.width !== Math.ceil(width * dpr)) canvas.width = Math.ceil(width * dpr);
      if (canvas.height !== Math.ceil(height * dpr)) canvas.height = Math.ceil(height * dpr);
      const cells = Math.max(3, Math.min(MOST_CELLS, Math.round(width / (height * 1.2))));
      const axis = JSON.stringify(c.bounds()!.axis);
      if (axis !== keptAxis) { kept.clear(); keptAxis = axis; }
      const span = spanMs(v), step = Math.max(500, Math.ceil(span / cells / 500) * 500);
      end = end === undefined ? v.end_ms : glide(end, v.end_ms, now - last, false, reduced.matches);
      last = now;
      const start = end - span, scale = width / span;
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, width, height);
      const wanted: { seq: string; away: number }[] = [], shown = c.shown();
      const middle = shown ? (shown.start_ms + shown.end_ms) / 2 : v.end_ms;
      for (let ms = Math.floor(start / step) * step; ms < end; ms += step) {
        const at = Math.min(Math.max(ms, keys[0].start_ms), v.end_ms - 1);
        const seq = keys.find(k => k.start_ms <= at && at < k.end_ms)?.seq;
        const image = seq === undefined ? undefined : p.tile(seq);
        // Named by time, so a picture stays in place after the video behind it rolls off.
        if (image && !kept.has(ms)) {
          const copy = document.createElement("canvas");
          copy.width = image.width; copy.height = image.height;
          copy.getContext("2d")?.drawImage(image, 0, 0);
          kept.set(ms, copy);
          if (kept.size > 24) kept.delete(kept.keys().next().value!);
        }
        const copy = kept.get(ms);
        if (!copy) {
          if (seq !== undefined && !wanted.some(w => w.seq === seq)) wanted.push({ seq, away: Math.abs(ms - middle) });
          continue;
        }
        const x = (ms - start) * scale, w = step * scale;
        const cropW = Math.min(copy.width, copy.height * w / height), cropH = Math.min(copy.height, copy.width * height / w);
        ctx.drawImage(copy, (copy.width - cropW) / 2, (copy.height - cropH) / 2, cropW, cropH, x, 0, w - 1.5, height);
      }
      for (const ms of kept.keys()) if (ms + step < Math.min(keys[0].start_ms, v.start_ms)) kept.delete(ms);
      // Thumbnails wait while a Save is running or the picture is being fetched.
      if (locked() || p.shield()) return;
      // Changing the list restarts the downloads, so finish the one under way before asking for more.
      if (!wanted.length) asked = [];
      else if (!wanted.every(w => asked.includes(w.seq))) {
        const next = wanted.sort((a, b) => a.away - b.away).slice(0, 12).map(w => w.seq);
        if (!asked.some(seq => next.includes(seq))) asked = next;
      }
      p.setVisibleTiles(asked);
    }
    untrack(() => draw(last));
    onCleanup(() => cancelAnimationFrame(raf));
  });
  createEffect(() => c.saveChanged(kind()));

  const ago = (ms: number) => {
    const v = c.shownView();
    return v ? (v.end_ms - ms) / 1000 : 0;
  };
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
    <div class="lb-range-label rf-num">
      <Show when={c.shown()}>{s =>
        <b style={{ left: `clamp(5.5em, ${(pct(s().start_ms) + pct(s().end_ms)) / 2}%, 100% - 5.5em)` }}>
          {c.saved() ? "Saved, " : "Save keeps this "}{length()}s
        </b>
      }</Show>
    </div>
    <div class="lb-range-strip" ref={strip} data-film={live() ? "" : undefined} onPointerDown={pressFilm}
      onPointerMove={film} onPointerUp={e => film(e, true)} onPointerCancel={e => film(e, true)}>
      <canvas ref={canvas} width="0" height="0" aria-hidden="true" />
      <Show when={c.shown()}>{s => <>
        <i class="lb-range-shade" style={{ left: "0", width: `${pct(s().start_ms)}%` }} />
        <i class="lb-range-shade" style={{ right: "0", width: `${100 - pct(s().end_ms)}%` }} />
      </>}</Show>
      <Show when={gone() > 0}><i class="lb-range-gone" style={{ width: `${gone()}%` }} /></Show>
      <Show when={p.mode() === "replay"}><i class="lb-range-head" style={{ left: `${pct(p.cursor())}%` }} /></Show>
      <For each={parts}>{part =>
        <div ref={el => { handles[part] = el; }} class={`lb-range-${part}`} role="slider" tabindex="0"
          aria-label={partLabel[part]} aria-orientation="horizontal" aria-disabled={!c.shown() || locked()}
          aria-valuemin={c.shownView() ? -Math.round(spanMs(c.shownView()!) / 100) / 10 : undefined} aria-valuemax={0}
          aria-valuenow={c.shown() ? -Math.round(ago(time(part, c.shown()!)) * 10) / 10 : undefined}
          aria-valuetext={c.shown() ? `${ago(time(part, c.shown()!)).toFixed(1)} seconds before the newest video. The clip is ${length()} seconds long.` : undefined}
          style={place(part)}
          onFocus={() => { if (!c.dragging()) c.setPart(part); }}
          onPointerDown={e => down(part, e)} onPointerMove={move} onPointerUp={up} onPointerCancel={up}
          onLostPointerCapture={up} />
      }</For>
    </div>
    <div class="lb-range-axis rf-num" aria-hidden="true">
      <For each={ticks()}>{tick => <span style={{ left: `clamp(3em, ${tick.at}%, 100%)` }}>{tick.label}</span>}</For>
      <span class="last">{p.mode() === "live" ? "now on screen" : "newest"}</span>
    </div>
  </div>;
}

/** The hint and Save, at the end of the usual controls. */
export function SaveRangeActions(props: { chooser: SaveChooser; player: PublicPlayback; room: RoomSave;
  /** The last input was a key or a remote, so hints name keys. */
  byKeys: boolean; focus: SpanPart | "save" | "other" | undefined }) {
  const { chooser: c, player: p, room } = props;
  const kind = () => room.state().kind;
  const length = () => c.shown() ? ` ${seconds(spanMs(c.shown()!))}s` : "";
  const cutStep = () => {
    const keys = c.bounds()?.keys, last = keys?.[keys.length - 1];
    return last ? seconds(last.end_ms - last.start_ms) : "1";
  };
  const keys = () => {
    switch (props.focus) {
      case "start": return "Left or right moves the start, OK goes to the end, down goes to Save.";
      case "end": return "Left or right moves the end, OK goes to Save.";
      case "whole": return "Left or right moves the whole clip, OK goes to Save.";
      case "save": return `OK saves this${length()}. Up changes it.`;
      case "other": return "OK presses the outlined button. Left or right picks another.";
      default: return `OK ${p.paused() ? "plays" : "pauses"}. Up changes what Save keeps, and down goes to Save.`;
    }
  };
  const tip = () => {
    if (kind() === "retry") return "Check the last save before you choose another part.";
    if (kind() === "saving") return "Saving...";
    if (kind() === "failed") return "That part was not saved. Try again, or choose another part.";
    if (c.saved() && props.byKeys) return "Saved. OK goes back to Live. Up changes the clip.";
    if (c.saved()) return "Saved. Go back to Live, or move an edge to save another part.";
    if (c.leaving()) return "The start of this clip is about to roll off. Save now to keep it.";
    if (c.shortened()) return "The oldest video has rolled off, so this clip now starts later.";
    if (c.span() && c.longest() && props.focus !== "save") return "12 seconds is the longest clip you can save.";
    if (props.byKeys) return keys();
    if (c.dragging()) return `Edges move about ${cutStep()}s at a time, because that is where the video can be cut.`;
    if (c.span()) return "This part repeats until you save it or go back to Live.";
    return "Drag an edge to change the clip.";
  };
  return <>
    <p class="lb-range-tip" role="status">{tip()}</p>
    <div class="lb-save-slot" data-fr="lb-save">
      <button class="lb-save rf-num" data-range-save="" disabled={kind() === "saving" || kind() === "retry" || c.saved()}
        aria-disabled={!currentSaveRange(room, p)} onClick={() => void triggerRoomSave(room, p)}>
        {kind() === "saving" ? "Saving..." : c.saved() ? "Saved" : `Save${length()}`}
      </button>
    </div>
  </>;
}
