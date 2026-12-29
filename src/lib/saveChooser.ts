import { batch, createSignal } from "solid-js";
import type { Bounds } from "../types/delayLoop";
import type { PublicPlayback } from "./publicPlayback";
import { atLongest, keepSelectable, LAST_FRAME_MS, moveSpan, nudgeSpan, selectableFrom, stripLength, stripView, type Span, type SpanPart } from "./saveSpan";

type Player = Pick<PublicPlayback, "delay" | "mode" | "paused" | "frames" | "bounds" | "cursor" | "shield" | "choosing" |
  "toggleFrames" | "scrubTo" | "returnLive" | "choose" | "playPart" | "passed">;
/** What one press of Save would keep right now, before anyone changes it. */
export type QuickSave = { bounds: Bounds; span: Span };
const SETTLE_MS = 700;
const SOON_MS = 8000;

/** The strip follows the picture and shows what one press of Save keeps. The first touch on an edge
 * freezes that range and plays it as a Look-Back. Nothing here saves. */
export function createSaveChooser(player: Player, quick: () => QuickSave | undefined, locked: () => boolean,
  timer = (ms: number, fire: () => void) => { const id = setTimeout(fire, ms); return () => clearTimeout(id); },
  adjusting = () => {}, changedBy: (how: SpanPart | "drag") => void = () => {}) {
  const [open, setOpen] = createSignal(false);
  const [span, setSpan] = createSignal<Span>();
  const [view, setView] = createSignal<Span>();
  const [part, setPart] = createSignal<SpanPart>("start");
  const [dragging, setDragging] = createSignal(false);
  const [shortened, setShortened] = createSignal(false);
  const [saved, setSaved] = createSignal(false);
  const [rolling, setRolling] = createSignal(false);
  let origin: Span | undefined, wanted: number | undefined, replay = false, oldest: number | undefined;
  let submitted: Span | undefined, cancelSettle: (() => void) | undefined;
  let early: { part: SpanPart; direction: -1 | 1; times: number }[] = [];

  const least = () => stripLength(player.delay);
  let known: Bounds | undefined;
  /** Without a chosen part, the strip shows the buffer as it was for the picture on the screen. The last answer still
   * places the marks until the next one comes. */
  const bounds = () => known = (span() ? player.bounds() ?? quick()?.bounds : quick()?.bounds ?? player.bounds()) ?? known;
  const shown = () => span() ?? quick()?.span;
  const shownView = () => {
    const s = shown(), b = bounds();
    return view() ?? (b && stripView(b, s ?? { start_ms: b.wall_ms, end_ms: b.wall_ms }, least()));
  };
  function stopSettle() { cancelSettle?.(); cancelSettle = undefined; }
  /** Let go of a chosen range, so the strip follows the picture again. */
  function clear() {
    stopSettle();
    origin = wanted = submitted = undefined; replay = false; early = [];
    batch(() => {
      setSpan(); setView(); setPart("start"); setDragging(false);
      setShortened(false); setSaved(false);
    });
  }
  function reset() {
    oldest = undefined;
    batch(() => { clear(); setOpen(false); setRolling(false); });
  }
  function change(next: Span) {
    const now = span();
    if (now && now.start_ms === next.start_ms && now.end_ms === next.end_ms) return false;
    batch(() => { setSpan(next); setSaved(false); });
    return true;
  }
  /** Freeze the range on show, so it stops following the moving picture. */
  function take() {
    if (!open() || locked()) return false;
    adjusting();
    if (span()) return true;
    const b = bounds(), s = shown(), next = b && s && keepSelectable(b, s);
    if (!next) return false;
    batch(() => { setView(stripView(b, next, least())); setSpan(next); });
    return true;
  }
  // One seek at a time. A quick drag skips frames instead of queueing them.
  function pump() {
    if (wanted === undefined || (player.mode() !== "live" && player.shield())) return;
    const at = wanted; wanted = undefined;
    player.scrubTo(at);
    player.choose(dragging());
  }
  function preview() {
    const s = span();
    if (!s) return;
    replay = false;
    wanted = part() === "end" ? Math.max(s.start_ms, s.end_ms - LAST_FRAME_MS) : s.start_ms;
    pump();
  }
  function play() {
    const s = span();
    stopSettle();
    if (!s) return;
    // The switch to Look-Back may still be waiting its turn. sync() picks this up.
    if (player.mode() === "live") { replay = true; return; }
    replay = false; wanted = undefined;
    player.choose(false);
    player.playPart(s);
  }
  function settle() {
    stopSettle();
    cancelSettle = timer(SETTLE_MS, play);
  }
  /** Call whenever playback or the buffer moves on. */
  function sync() {
    if (!open()) return;
    if (!player.frames() || player.mode() === "returning") return reset();
    const b = bounds();
    if (b) {
      if (oldest !== undefined && b.oldest_ms > oldest) setRolling(true);
      oldest = b.oldest_ms;
    }
    if (early.length && !span() && shown()) {
      const presses = early, now = part();
      early = [];
      for (const press of presses) { setPart(press.part); nudge(press.direction, press.times); }
      setPart(now);
    }
    if (player.mode() !== "live" && span()) {
      if (!player.choosing()) player.choose(dragging());
      if (replay) play();
      const s = span()!;
      const next = b && !locked() ? keepSelectable(b, s) : s;
      if (!next) { player.passed(); return; }
      if (next !== s) {
        change(next); setShortened(true);
        if (origin) origin = next;
        if (dragging()) preview();
        else if (!cancelSettle) player.playPart(next, player.cursor() < next.start_ms && !player.paused());
      }
    }
    pump();
  }
  function nudge(direction: -1 | 1, times = 1) {
    if (dragging()) return;
    if (!take()) {
      // The strip has only just appeared. Keep the press until the range is known.
      if (open() && !locked() && !shown()) early.push({ part: part(), direction, times });
      return;
    }
    const b = bounds(), v = view();
    let next = span()!;
    if (b && v) for (let i = 0; i < times; i++) next = nudgeSpan(b, v, next, part(), direction);
    setShortened(false);
    if (change(next)) changedBy(part());
    preview(); settle();
  }
  return {
    clear, nudge, locked,
    open, span, shown, shownView, bounds, part, setPart, dragging, shortened, saved, sync,
    show() {
      if (open()) return;
      // Thumbnails first: a closed filmstrip is how sync() learns that playback went back to Live.
      if (!player.frames()) player.toggleFrames();
      setOpen(true);
      sync();
    },
    close() {
      if (!open()) return;
      if (player.mode() !== "live") player.returnLive();
      else if (player.frames()) player.toggleFrames();
      reset();
    },
    begin(next: SpanPart) {
      if (!take()) return false;
      stopSettle();
      batch(() => { setPart(next); setDragging(true); setShortened(false); });
      origin = span();
      preview();
      return true;
    },
    dragTo(ms: number) {
      const b = bounds(), v = view(), s = part() === "whole" ? origin : span();
      if (dragging() && !locked() && b && v && s && change(moveSpan(b, v, s, part(), ms))) { changedBy("drag"); preview(); }
    },
    drop() {
      if (!dragging()) return;
      setDragging(false); origin = undefined;
      play();
    },
    /** Home and End on a handle: as far as it can go. */
    toLimit(direction: -1 | 1) {
      if (dragging() || !take()) return;
      const b = bounds(), v = view();
      if (b && v && change(moveSpan(b, v, span()!, part(), direction < 0 ? v.start_ms : v.end_ms))) changedBy(part());
      preview(); settle();
    },
    /** Remember which range a Save took, so the same clip is not offered twice. */
    saveChanged(kind: string, writing = span()) {
      // A Save that had to wait can be about another part than the one chosen by now.
      const s = span();
      if (kind === "saving") submitted = s && writing && Math.abs(s.start_ms - writing.start_ms) < 200 && Math.abs(s.end_ms - writing.end_ms) < 200 ? s : undefined;
      else if (kind === "saved") { if (submitted && submitted === span()) setSaved(true); submitted = undefined; }
      else if (kind === "failed") submitted = undefined;
    },
    longest() { const b = bounds(), s = shown(); return !!b && !!s && atLongest(b, s); },
    /** The chosen start is close to leaving the buffer. */
    leaving() {
      const b = bounds(), s = span();
      return rolling() && !!b && !!s && s.start_ms - selectableFrom(b) < SOON_MS;
    },
    dispose: stopSettle,
  };
}
export type SaveChooser = ReturnType<typeof createSaveChooser>;
