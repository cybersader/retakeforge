import { For, Show, createComputed, createSignal, createEffect, onCleanup } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import type { TakeState } from "../../types/primitives";
import { TAKE_STATE, takeRowStatusLayout } from "./takeState";
import { fmtClock } from "../../demo/sampleProject";
import { shipsToOutput, stateLabel } from "../../lib/takeStates";
import { StateMark } from "./StateMark";
import { variant } from "../../lib/appearance";
import { FocusIndicator } from "./FocusIndicator";
import { ModuleName } from "./ModuleName";
import type { TakeTileData } from "./TakeTile";
import { FrameStrip } from "./FrameStrip";
import { EditableName } from "./EditableName";
import { makeDrag } from "../../lib/useDrag";
import { isSegCollapsed, toggleSegCollapse, setAllSegsCollapsed, allSegsCollapsed } from "../../lib/segmentCollapse";
import { Icon } from "./Icon";
import { countLabel } from "../../lib/countLabel";

/** The question "Delete?" stays for 2.5 seconds. A second click in that time is the answer. */
const CONFIRM_MS = 2500;
function createConfirm(): [asked: () => boolean, ask: (asked: boolean) => void] {
  const [asked, setAsked] = createSignal(false);
  let timer: ReturnType<typeof setTimeout> | undefined;
  onCleanup(() => clearTimeout(timer));
  return [asked, (next) => {
    clearTimeout(timer);
    setAsked(next);
    if (next) timer = setTimeout(() => setAsked(false), CONFIRM_MS);
  }];
}

/**
 * SegmentBrowser — the segment list. Two fidelities:
 *  - **flat** (no `takesFor`): one row per segment (color bar, name, take count,
 *    active-state dot). Lightweight listing.
 *  - **rich** (`takesFor` provided): a card per segment with expandable TAKE ROWS —
 *    play button, state dot, name, relative duration bar (state-colored), duration,
 *    and a state badge. This is the Capture-Edit "edit while you record" browser.
 *
 * `colorIndex` (1–5) → per-segment palette tokens (bg-segment-N). Duration-bar +
 * dot + badge colors come from the take-state tokens via the shared TAKE_STATE map
 * (single source; see takeState.ts). Classes are STATIC literals because Tailwind
 * only generates literal class names present in source.
 */
// Decorative per-segment color bars are omitted; color is reserved for functional state.

// state → text color for the row badge (truthful per-state color, not a flat pill).
const BADGE_TEXT: Record<TakeState, string> = {
  active: "text-take-active",
  alternative: "text-take-alternative",
  discarded: "text-take-discarded",
  superseded: "text-text-secondary",
  abandoned: "text-text-secondary",
};

export interface SegmentRowData {
  id: number;
  name: string;
  takes: number;
  active: number; // active take number
  colorIndex: number; // 1-based
  tags?: { id: string; label: string; color: string }[]; // resolved workspace tags
}

function fmtTotal(takes: TakeTileData[]): string {
  const total = takes.reduce((ms, take) => ms + (shipsToOutput(take.state) ? take.durMs ?? 0 : 0), 0);
  return fmtClock(total);
}

/** Playback-session state mirrored onto a take row's play button. */
export type RowPlayState = "loading" | "playing" | "paused" | "buffering" | "ended" | "error";

function TakeRow(props: {
  take: TakeTileData;
  maxMs: number;
  selected: boolean;
  capturePaused?: boolean; // capture is paused → don't blink the ● REC mark
  onSelect: () => void;
  /** This row IS the active preview session → its state drives the ▶ button. */
  playState?: RowPlayState;
  /** Play/pause/cancel for THIS take (falls back to onSelect when absent). */
  onPlay?: () => void;
  /** Double click ensures playback is running; absent when the take-dblclick axis is off.
      The preceding single clicks fire onSelect first, which is idempotent. */
  onDblClick?: () => void;
  /** Delete THIS take (hover-revealed, two-click confirm). Absent → no delete affordance
      (e.g. the recording take, which can't be deleted). */
  onDelete?: () => void;
}) {
  const st = () => TAKE_STATE[props.take.state];
  // Keep the recording identity on the active take even while capture is paused (it still
  // grows on resume rather than appearing as a 00:00 Good take); suppress only the blink.
  const isRec = () => !!props.take.recording;
  const blink = () => isRec() && !props.capturePaused;
  // Behavior variant (Settings → Appearance, experimental): while recording, show REC at the FRONT
  // (where the state tag sits) and hide the keep-status badge — a take is labeled Good/Alt/Discard
  // AFTER recording, not during. 'good-and-rec' instead shows the GOOD badge + a separate REC chip.
  // Where keep-status and the REC tag sit on this row (pure rules in takeState.ts: the
  // rec-front / good-and-rec split above is decided there now, so both slots agree).
  const layout = () =>
    takeRowStatusLayout({
      badgeSide: variant("badge-side"),
      recordingTag: variant("recording-tag"),
      recording: isRec(),
    });
  // Render the state mark and label together as one keep-status unit so they stay visually
  // paired. The mark follows the `state-glyph` axis via StateMark; the label uses the short code.
  const keepStatus = (extra: string) => (
    <span
      data-rf-name="Take state badge"
      data-take-state={props.take.state}
      class={
        "flex min-w-0 items-center gap-1 text-[9px] font-semibold uppercase tracking-wide " +
        extra + " " + BADGE_TEXT[props.take.state]
      }
    >
      <StateMark state={props.take.state} />
      <span class="min-w-0 truncate">{st().label}</span>
    </span>
  );
  // Recording chip: switches from blinking red "REC" to an amber "PAUSE" text badge while
  // capture is paused, matching the text-badge style of other states and fitting within w-9.
  // Reused in both the rec-front (leading) and good-and-rec (trailing) slots.
  const recMark = (extra: string) => (
    <span
      data-rf-name="Take recording"
      class={"flex items-center gap-0.5 font-semibold " + extra + (props.capturePaused ? " text-warn" : " text-danger")}
      title={props.capturePaused ? "Recording · paused (capture held)" : "Recording now"}
    >
      <Show
        when={props.capturePaused}
        fallback={
          <>
            <span class={"inline-block h-1.5 w-1.5 shrink-0 rounded-full bg-danger" + (blink() ? " animate-pulse-recording" : "")} />
            <span class="text-[9px] uppercase tracking-wide">REC</span>
          </>
        }
      >
        <span class="text-[9px] uppercase tracking-wide">PAUSE</span>
      </Show>
    </span>
  );
  const pct = () => {
    const ms = props.take.durMs ?? 0;
    if (!props.maxMs) return 6;
    return Math.max(6, Math.round((ms / props.maxMs) * 100));
  };
  const dimmed = () => props.take.state === "discarded" || props.take.state === "abandoned";
  // Take-row density: "bar" (default) shows a compact single-line duration bar;
  // "filmstrip" wraps keyframe thumbnails below a header row.
  const filmstrip = () => variant("take-row-density") === "filmstrip";
  // Per-take expand toggles larger thumbnails for a closer look in filmstrip mode.
  const [expanded, setExpanded] = createSignal(false);
  // Delete is destructive + there's no visible undo yet (the backend snapshot is undoable, but
  // the UI doesn't surface it), so require a two-click confirm: first click arms "Delete?", a
  // second within ~2.5s deletes; otherwise it disarms.
  const [confirmDel, setConfirmDel] = createConfirm();
  return (
    <div
      onClick={props.onSelect}
      onDblClick={props.onDblClick}
      title={isRec() ? `Recording${props.capturePaused ? " (paused)" : ""} · ${stateLabel(props.take.state)}` : stateLabel(props.take.state)}
      data-rf-name="Take row"
      data-rf-recording={blink() ? "true" : undefined}
      class={
        "flex cursor-pointer rounded px-1.5 py-1 text-[11px] transition-colors " +
        // Filmstrip density stacks a header row + the wrapped keyframes; bar keeps the inline row.
        (filmstrip() ? "flex-col items-stretch gap-1 " : "items-center gap-2 ") +
        // Recording (transient) wins the row tint over selection/current — it's the live focus.
        (isRec() ? "bg-danger/10 " : props.take.current ? "bg-accent-soft " : "hover:bg-surface ") +
        (dimmed() ? "opacity-55 " : "") +
        (isRec() ? "ring-1 ring-danger/50" : props.selected ? "ring-1 ring-selection" : "")
      }
    >
      {/* Leading status slot before the play button: shows REC while recording in rec-front
          mode, or the keep-status indicator when badge-side is left. Fixed width keeps row
          columns aligned across the list. */}
      {/* Header row. In bar mode this wrapper is display:contents (no box) so the row is byte-
          identical to before; in filmstrip mode it's the flex header above the keyframes. */}
      <div class={filmstrip() ? "flex w-full items-center gap-2" : "contents"}>
      <Show when={layout().leadingSlot}>
        <span
          data-rf-name="Take state"
          class={
            "flex shrink-0 items-center overflow-hidden " +
            // The grouped indicator needs room for mark + label; the REC/PAUSE chip alone doesn't.
            (variant("badge-side") === "left" ? "w-[52px]" : "w-9")
          }
        >
          <Show when={layout().leading === "recording"}>{recMark("whitespace-nowrap")}</Show>
          <Show when={layout().leading === "status"}>{keepStatus("")}</Show>
        </span>
      </Show>
      {/* Play/pause button reflecting preview session state: play starts preview, spinner
          indicates loading/buffering (click cancels), pause while playing, play/replay otherwise. */}
      <button
        onClick={(e) => { e.stopPropagation(); (props.onPlay ?? props.onSelect)(); }}
        title={
          props.playState === "playing"
            ? "Pause"
            : props.playState === "loading" || props.playState === "buffering"
              ? "Loading · click to cancel"
              : props.playState === "paused"
                ? "Resume"
                : props.playState === "ended"
                  ? "Replay"
                  : "Play take"
        }
        data-rf-name="Play take"
        data-rf-playstate={props.playState}
        class={
          "flex h-[18px] w-[18px] shrink-0 items-center justify-center rounded text-[9px] " +
          (props.playState === "playing"
            ? "bg-accent text-accent-contrast"
            : "bg-accent-soft text-accent hover:bg-accent hover:text-accent-contrast")
        }
      >
        <Show
          when={props.playState === "loading" || props.playState === "buffering"}
          fallback={
            <Icon
              name={props.playState === "playing" ? "pause" : props.playState === "ended" ? "replay" : "play"}
              size={10}
              strokeWidth={2.5}
            />
          }
        >
          <span class="h-2.5 w-2.5 animate-spin rounded-full border border-current border-t-transparent" />
        </Show>
      </button>
      {/* Take number is hidden by default (takes are identified by state and duration) and
          opt-in via the `data-take-number="show"` appearance axis in styles.css. */}
      <span class={"take-number shrink-0 font-mono text-[10px] text-text-secondary " + (props.take.state === "discarded" ? "line-through" : "")}>
        {props.take.n}
      </span>
      <div data-rf-name="Take duration bar" class="h-1 min-w-[20px] flex-1 overflow-hidden rounded-full bg-surface">
        <div class={`h-full rounded-full ${st().dot}`} style={{ width: `${pct()}%` }} />
      </div>
      <span data-rf-name="Take duration" class="min-w-[34px] shrink-0 text-right font-mono text-[10px] text-text-secondary">{props.take.dur}</span>
      {/* good-and-rec variant: a separate ● REC chip alongside the keep-status badge (two orthogonal
          concepts: recording vs Good/Alt/Disc). In rec-front, REC is at the front instead. */}
      <Show when={layout().trailingRecording}>
        {recMark("shrink-0")}
      </Show>
      {/* Keep-status indicator (right side) — hidden while recording in rec-front (labeled after
          the fact) and when badge-side=left (it lives in the leading slot instead). */}
      <Show when={layout().trailingStatus}>
        {keepStatus("w-[52px] shrink-0 justify-end")}
      </Show>
      {/* Per-take expand chevron (filmstrip mode only): enlarge this take's filmstrip. */}
      <Show when={filmstrip()}>
        <button
          onClick={(e) => { e.stopPropagation(); setExpanded((v) => !v); }}
          title={expanded() ? "Smaller filmstrip" : "Bigger filmstrip"}
          data-rf-name="Expand take"
          class="shrink-0 rounded p-0.5 text-text-secondary hover:bg-surface hover:text-text-primary"
        >
          <Icon name={expanded() ? "chevron-up" : "chevron-down"} size={11} />
        </button>
      </Show>
      {/* Delete take — hover-revealed (like the drag handle / anchor controls), two-click confirm.
          Not shown on the recording take (onDelete is withheld there). Distinct from Discard, which
          only marks keep-status; this removes the take from the project. */}
      <Show when={props.onDelete}>
        <button
          data-rf-name="Delete take"
          onClick={(e) => {
            e.stopPropagation();
            if (confirmDel()) { props.onDelete!(); setConfirmDel(false); }
            else setConfirmDel(true);
          }}
          title={confirmDel() ? "Click again to delete this take" : "Delete take"}
          class={
            "shrink-0 rounded px-1 transition-opacity " +
            (confirmDel()
              ? "text-danger opacity-100"
              : "text-text-secondary opacity-0 hover:text-danger group-hover/trow:opacity-100")
          }
        >
          <Show when={confirmDel()} fallback={<Icon name="trash" size={11} />}>
            <span class="text-[9px] font-semibold uppercase tracking-wide">Delete?</span>
          </Show>
        </button>
      </Show>
      </div>
      {/* Filmstrip density: the take's keyframes wrapped below the header (count ∝ duration).
          Real thumbnails fill in from the GOP cache on desktop; skeletons until then.
          Expanded = larger thumbs for a closer look (per-take expand v1). */}
      <Show when={filmstrip()}>
        <FrameStrip
          durMs={props.take.durMs}
          firstSeq={props.take.firstSeq}
          lastSeq={props.take.lastSeq}
          thumbW={expanded() ? 64 : undefined}
          thumbH={expanded() ? 40 : undefined}
          class="pl-0.5 pb-0.5"
        />
      </Show>
    </div>
  );
}

/**
 * ScrollMinimap renders a compact strip beside the segment list with one block per segment
 * (sized by take count), colored sub-ticks per take, and a viewport scroll indicator band.
 * Clicking a segment jumps to it.
 */
function ScrollMinimap(props: {
  segments: SegmentRowData[];
  takesFor: (segmentId: number) => TakeTileData[];
  listEl: () => HTMLElement | undefined;
}) {
  const [band, setBand] = createSignal({ top: 0, height: 100 });
  // The orange "you are here" band only makes sense when the list ACTUALLY overflows. Without
  // this gate it showed a misleading partial bar (e.g. ~3/4) from a few px of padding overflow
  // even when everything fit on screen.
  const [hasOverflow, setHasOverflow] = createSignal(false);
  const recompute = () => {
    const el = props.listEl();
    if (!el || !el.scrollHeight) return;
    setHasOverflow(el.scrollHeight - el.clientHeight > 2);
    setBand({
      top: (el.scrollTop / el.scrollHeight) * 100,
      height: Math.min(100, (el.clientHeight / el.scrollHeight) * 100),
    });
  };
  createEffect(() => {
    const el = props.listEl();
    if (!el) return;
    recompute();
    el.addEventListener("scroll", recompute, { passive: true });
    const ro = new ResizeObserver(recompute);
    ro.observe(el);
    onCleanup(() => {
      el.removeEventListener("scroll", recompute);
      ro.disconnect();
    });
  });
  const jumpTo = (segId: number) => {
    const card = props.listEl()?.querySelector(`[data-seg-id="${segId}"]`) as HTMLElement | null;
    card?.scrollIntoView({ block: "start", behavior: "smooth" });
  };
  let mapEl: HTMLDivElement | undefined;
  const onWheel = (e: WheelEvent) => {
    props.listEl()?.scrollBy({ top: e.deltaY });
    e.preventDefault();
  };
  // Drag the viewport indicator band to scroll proportionally across the list's scroll range.
  const dragBand = (e: PointerEvent) => {
    e.preventDefault();
    e.stopPropagation();
    const el = props.listEl();
    if (!el || !mapEl) return;
    const startY = e.clientY;
    const startScroll = el.scrollTop;
    const scrollable = el.scrollHeight - el.clientHeight;
    const dragRange = mapEl.clientHeight * (1 - band().height / 100);
    const onMove = (ev: PointerEvent) => {
      if (dragRange <= 0) return;
      el.scrollTop = startScroll + (ev.clientY - startY) * (scrollable / dragRange);
    };
    const onUp = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
  };
  return (
    <div ref={mapEl} onWheel={onWheel} class="relative flex w-[18px] shrink-0 flex-col gap-0.5 border-l border-border bg-surface-inset p-0.5">
      <For each={props.segments}>
        {(s) => (
          <div
            onClick={() => jumpTo(s.id)}
            title={`${s.name}, ${countLabel(s.takes, "take")}`}
            class="flex min-h-[6px] cursor-pointer flex-col gap-px overflow-hidden rounded-sm bg-surface p-px hover:bg-surface-raised"
            style={{ "flex-grow": String(Math.max(1, s.takes)) }}
          >
            <For each={props.takesFor(s.id)}>
              {(t) => <div class={`h-0.5 w-full shrink-0 rounded-full ${TAKE_STATE[t.state].dot}`} />}
            </For>
          </div>
        )}
      </For>
      <Show when={hasOverflow()}>
        <div
          onPointerDown={dragBand}
          title="Drag to scroll"
          class="absolute inset-x-0 z-10 cursor-grab rounded-sm border border-accent bg-accent/20 active:cursor-grabbing"
          style={{ top: `${band().top}%`, height: `${band().height}%` }}
        />
      </Show>
    </div>
  );
}

export function SegmentBrowser(props: {
  /** Numbers of Segments and Takes come back in other projects. Rows never outlive theirs. */
  projectId?: number;
  segments: SegmentRowData[];
  takesFor?: (segmentId: number) => TakeTileData[];
  selectedId?: number;
  selectedTakeId?: number;
  onSelect?: (id: number) => void;
  onSelectTake?: (segmentId: number, takeId: number) => void;
  /** Double click on a take row = ensure it's playing (take-dblclick axis). */
  onDblClickTake?: (segmentId: number, takeId: number) => void;
  focused?: boolean; // keyboard-focus region (draws a ring)
  onActivate?: () => void; // click → claim keyboard focus
  onRenameSegment?: (segmentId: number, name: string) => void; // inline-edit the segment name
  onMoveSegment?: (segmentId: number, delta: number) => void; // reorder up (−1) / down (+1)
  /** Drag-to-move: drop a segment at an explicit index with a live drop-indicator line. */
  onMoveSegmentTo?: (segmentId: number, toIndex: number) => void;
  /** Auto-scroll to keep the recording segment in view as capture adds new segments or takes. */
  autoFollow?: boolean;
  /** Capture is paused: suppress the blinking REC pulse on the recording take row. */
  capturePaused?: boolean;
  /** `start-rec` variant "explorer": float a centered Start Recording button over the browser. */
  startOverlay?: boolean;
  onStartRecording?: () => void;
  /** Explicit pre-arm anchor segment: displays the "new takes land here" indicator.
   *  Hidden while recording because the active REC row already marks the target. */
  anchorSegId?: number;
  /** Actively recording (armed, not paused): the indicator renders in active recording style. */
  recordingLive?: boolean;
  /** Move the anchor to a segment ("record here" while recording, "anchor here" pre-arm). */
  onAnchorHere?: (segmentId: number) => void;
  /** Active playback preview take id and state, driving that row's play button. */
  previewTakeId?: number;
  previewState?: RowPlayState;
  /** Play/pause/cancel a take from its row button (CaptureEdit decides the semantics). */
  onPlayTake?: (segmentId: number, takeId: number) => void;
  /** Pre-arm take-level anchor: positions the insertion indicator right after this take. */
  anchorAfterTakeId?: number;
  /** Anchor/record after a specific take (hover slot between rows). While recording the new
   *  take inserts there immediately; pre-arm updates the anchor only. */
  onAnchorAfterTake?: (segmentId: number, takeId: number) => void;
  /** Drag a take row to re-sequence it within or across segments. */
  onMoveTakeTo?: (segmentId: number, takeId: number, toSegmentId: number, toIndex: number) => void;
  /** Delete a take outright (distinct from Discard). Withheld for the recording take. */
  onDeleteTake?: (segmentId: number, takeId: number) => void;
  /** Delete an empty segment via the hover trash action on the segment header. */
  onDeleteSegment?: (segmentId: number) => void;
  class?: string;
}) {
  const totalTakes = () => props.segments.reduce((a, s) => a + s.takes, 0);
  const [listEl, setListEl] = createSignal<HTMLElement>();

  // Drag edge-autoscroll: dragging near the list's top or bottom edge scrolls the container
  // so long-distance moves do not stall at the viewport boundary. Speed ramps with edge
  // proximity, and drop targets recompute on every scrolled frame.
  let scrollRaf: number | undefined;
  let lastDragY = 0;
  let recomputeOnScroll: ((y: number) => void) | undefined;
  const SCROLL_EDGE = 48; // px band at each edge that engages autoscroll
  const SCROLL_MAX = 14; // px per frame at the very edge (~840 px/s at 60fps)
  const autoScrollTick = () => {
    scrollRaf = undefined;
    const el = listEl();
    const recompute = recomputeOnScroll;
    if (!el || !recompute) return;
    const r = el.getBoundingClientRect();
    let vel = 0;
    if (lastDragY < r.top + SCROLL_EDGE) vel = -SCROLL_MAX * Math.min(1, (r.top + SCROLL_EDGE - lastDragY) / SCROLL_EDGE);
    else if (lastDragY > r.bottom - SCROLL_EDGE) vel = SCROLL_MAX * Math.min(1, (lastDragY - (r.bottom - SCROLL_EDGE)) / SCROLL_EDGE);
    if (vel !== 0) {
      const before = el.scrollTop;
      el.scrollTop = before + vel;
      if (el.scrollTop !== before) recompute(lastDragY);
    }
    scrollRaf = requestAnimationFrame(autoScrollTick);
  };
  const autoScrollDuring = (y: number, recompute: (y: number) => void) => {
    lastDragY = y;
    recomputeOnScroll = recompute;
    if (scrollRaf == null) scrollRaf = requestAnimationFrame(autoScrollTick);
  };
  const autoScrollStop = () => {
    if (scrollRaf != null) cancelAnimationFrame(scrollRaf);
    scrollRaf = undefined;
    recomputeOnScroll = undefined;
  };
  onCleanup(autoScrollStop);

  // Drag-to-move segments: drag a card header to reorder with a live drop-indicator line,
  // using the shared makeDrag pointer primitive (drag threshold preserves clicks; Esc cancels).
  const [dragSegId, setDragSegId] = createSignal<number>();
  const [dropAt, setDropAt] = createSignal<number>(); // boundary index 0..n
  // The page describes its Segments and Takes anew several times a second. A row is the same row as long
  // as it is about the same Segment or Take, so its question, the focus and the pointer stay with it.
  const [rows, setRows] = createStore<SegmentRowData[]>([]);
  let rowsOf: number | undefined;
  createComputed(() => {
    const next = props.segments;
    if (props.projectId !== rowsOf) setRows(reconcile([]));
    rowsOf = props.projectId;
    setRows(reconcile(next, { key: "id" }));
  });
  const computeDrop = (y: number): number | undefined => {
    const el = listEl();
    if (!el) return undefined;
    const cards = [...el.querySelectorAll("[data-seg-id]")] as HTMLElement[];
    for (let i = 0; i < cards.length; i++) {
      const r = cards[i].getBoundingClientRect();
      if (y < r.top + r.height / 2) return i;
    }
    return cards.length;
  };
  const headerDrag = (segId: number) =>
    props.onMoveSegmentTo
      ? makeDrag({
          onStart: () => setDragSegId(segId),
          onMove: (st) => {
            setDropAt(computeDrop(st.y));
            autoScrollDuring(st.y, (y) => setDropAt(computeDrop(y)));
          },
          onEnd: (_st, cancelled) => {
            autoScrollStop();
            const at = dropAt();
            setDragSegId(undefined);
            setDropAt(undefined);
            if (cancelled || at == null) return;
            const cur = props.segments.findIndex((x) => x.id === segId);
            const to = at > cur ? at - 1 : at; // removing shifts later boundaries left
            if (cur >= 0 && to !== cur) props.onMoveSegmentTo!(segId, to);
          },
        })
      : undefined;
  const DropLine = (p: { at: number }) => (
    <Show when={dragSegId() != null && dropAt() === p.at}>
      <div data-rf-name="Drop indicator" class="h-0.5 shrink-0 rounded-full bg-accent" />
    </Show>
  );

  // Drag-to-move takes: drag any non-recording take row to a (segment, index) gap within or
  // across segments (safe because takes hold independent buffer ranges with no cross-links).
  const [dragTake, setDragTake] = createSignal<{ segId: number; takeId: number }>();
  const [takeDropAt, setTakeDropAt] = createSignal<{ segId: number; index: number }>();
  // Per-segment collapse hides a segment's take rows to reclaim vertical space. Uses shared
  // session-scoped state in lib/segmentCollapse so card chevrons, expand/collapse-all, and
  // command-spine shortcuts stay synchronized.
  const computeTakeDrop = (y: number): { segId: number; index: number } | undefined => {
    const el = listEl();
    if (!el) return undefined;
    const cards = [...el.querySelectorAll("[data-seg-id]")] as HTMLElement[];
    for (const card of cards) {
      const cr = card.getBoundingClientRect();
      if (y > cr.bottom) continue;
      const segId = Number(card.getAttribute("data-seg-id"));
      const rows = [...card.querySelectorAll('[data-rf-name="Take row"]')] as HTMLElement[];
      for (let i = 0; i < rows.length; i++) {
        const r = rows[i].getBoundingClientRect();
        if (y < r.top + r.height / 2) return { segId, index: i };
      }
      return { segId, index: rows.length };
    }
    return undefined;
  };
  const takeRowDrag = (segId: number, takeId: number | undefined, recording: boolean) =>
    props.onMoveTakeTo && takeId != null && !recording
      ? makeDrag({
          onStart: () => setDragTake({ segId, takeId }),
          onMove: (st) => {
            setTakeDropAt(computeTakeDrop(st.y));
            autoScrollDuring(st.y, (y) => setTakeDropAt(computeTakeDrop(y)));
          },
          onEnd: (_st, cancelled) => {
            autoScrollStop();
            const at = takeDropAt();
            const src = dragTake();
            setDragTake(undefined);
            setTakeDropAt(undefined);
            if (cancelled || !at || !src) return;
            const seg = props.segments.find((x) => x.id === src.segId);
            const list = seg && props.takesFor ? props.takesFor(seg.id) : [];
            const cur = list.findIndex((t) => t.takeId === src.takeId);
            // same-segment: removing the row shifts later gaps left
            const to = at.segId === src.segId && at.index > cur ? at.index - 1 : at.index;
            if (at.segId === src.segId && to === cur) return;
            props.onMoveTakeTo!(src.segId, src.takeId, at.segId, to);
          },
        })
      : undefined;
  const TakeDropLine = (p: { segId: number; at: number }) => (
    <Show when={dragTake() != null && takeDropAt()?.segId === p.segId && takeDropAt()?.index === p.at}>
      <div data-rf-name="Take drop indicator" class="mx-1.5 h-0.5 shrink-0 rounded-full bg-accent" />
    </Show>
  );

  // Auto-follow the recording target: because take-level anchoring can place the active take
  // in any segment, follow the segment holding it (defaulting to the last segment when idle).
  // `block: "nearest"` avoids unnecessary scrolling when the target is already visible.
  let lastFollowKey = "";
  createEffect(() => {
    if (!props.autoFollow) return;
    const segs = props.segments;
    if (!segs.length) return;
    let target = segs[segs.length - 1];
    let recKey = "-";
    if (props.takesFor) {
      for (const s of segs) {
        const rec = props.takesFor(s.id).find((t) => t.recording);
        if (rec) { target = s; recKey = String(rec.takeId ?? rec.n); break; }
      }
    }
    const key = `${target.id}:${recKey}:${target.takes}`;
    if (key === lastFollowKey) return;
    lastFollowKey = key;
    const card = listEl()?.querySelector(`[data-seg-id="${target.id}"]`) as HTMLElement | null;
    card?.scrollIntoView({ block: "nearest", behavior: "smooth" });
  });
  return (
    <div
      onPointerDown={() => props.onActivate?.()}
      class={"grid-cell-flex relative bg-surface-raised " + (props.class ?? "")}
    >
      {/* keyboard-focus indicator — style is an appearance variant (border/bar) */}
      <FocusIndicator focused={!!props.focused} />
      {/* Start Recording — "explorer overlay" placement variant: floats centered over the
          browser while the stream buffers un-armed (start-rec axis, A/B vs transport/viewport). */}
      <Show when={props.startOverlay}>
        <div class="pointer-events-none absolute inset-0 z-20 flex items-center justify-center bg-surface/55 backdrop-blur-[1px]">
          <button
            data-rf-name="Start recording"
            onClick={(e) => { e.stopPropagation(); props.onStartRecording?.(); }}
            class="pointer-events-auto flex items-center gap-2 rounded-lg border border-danger/40 bg-danger/15 px-4 py-2.5 text-sm font-semibold text-danger shadow-lg transition-colors hover:bg-danger/25"
            title="Begin recording · start organizing the incoming stream into takes (streaming alone only buffers)"
          >
            <span class="inline-block h-2.5 w-2.5 rounded-full bg-danger animate-pulse-recording" />
            Start Recording
          </button>
        </div>
      </Show>
      <ModuleName name="Segment Explorer" pos="right-2 top-2" />
      <div class="flex items-center justify-between border-b border-border px-3 py-2">
        {/* Expand/collapse all segments in rich mode. Offset by ml-[5px] so this icon aligns
            vertically with per-card chevrons (list p-2 + border 1 + header px-2 + button p-0.5
            = 19px vs header px-3 + ml-[5px] + button p-0.5 = 19px). */}
        <Show when={props.takesFor}>
          <button
            onClick={() => setAllSegsCollapsed(props.segments.map((s) => s.id), !allSegsCollapsed(props.segments.map((s) => s.id)))}
            title={allSegsCollapsed(props.segments.map((s) => s.id)) ? "Expand all segments" : "Collapse all segments"}
            data-rf-name="Collapse all segments"
            class="ml-[5px] shrink-0 rounded p-0.5 text-text-secondary hover:bg-surface hover:text-text-primary"
          >
            <Icon name={allSegsCollapsed(props.segments.map((s) => s.id)) ? "chevron-right" : "chevron-down"} size={12} />
          </button>
        </Show>
        <span class="text-xs font-semibold uppercase tracking-wide text-text-secondary">Segments</span>
        <span class="text-[10px] text-text-secondary">
          {countLabel(props.segments.length, "segment")}, {countLabel(totalTakes(), "take")}
        </span>
      </div>
      {/* body row: scrollable cards list + (rich-mode only) scroll-minimap.
          NOTE: explicit flex/scroll classes (not `module-content`, whose `overflow:hidden`
          fought the scroll); cards are `shrink-0` so the list OVERFLOWS + scrolls instead
          of squishing the cards and clipping take rows. */}
      <div class="flex min-h-0 flex-1">
      <div ref={setListEl} class="flex min-h-0 min-w-0 flex-1 flex-col gap-1.5 overflow-y-auto p-2 [scrollbar-width:none] [&::-webkit-scrollbar]:hidden">
        {/* Start Recording lives in the Transport alongside recording status. */}
        <For each={rows}>
          {(s, segIdx) => {
            const [takeRows, setTakeRows] = createStore<TakeTileData[]>([]);
            createComputed(() => setTakeRows(reconcile(props.takesFor?.(s.id) ?? [], { key: "key" })));
            const takes = () => takeRows;
            const maxMs = () => takes().reduce((m, t) => Math.max(m, t.durMs ?? 0), 0);
            // Per-segment two-click delete confirm (same idiom as the take trash): the signal
            // lives inside the For render so confirm state never bleeds across segments.
            const [confirmDelSeg, setConfirmDelSeg] = createConfirm();
            return (
              <Show
                when={props.takesFor}
                fallback={
                  /* flat fallback — simple one-line row */
                  <div
                    class={
                      "flex shrink-0 cursor-pointer items-center gap-2 rounded-md border bg-surface-inset px-2 py-2 " +
                      (props.selectedId === s.id ? "border-accent" : "border-border hover:border-accent-border")
                    }
                    onClick={() => props.onSelect?.(s.id)}
                  >

                    <div class="min-w-0 flex-1">
                      <div class="truncate text-sm text-text-primary">{s.name}</div>
                      <div class="text-[10px] text-text-secondary">take {s.active}/{s.takes} active</div>
                    </div>
                    <span class="h-2 w-2 shrink-0 rounded-full bg-take-active" />
                  </div>
                }
              >
                {/* rich card — header + take rows */}
                <>
                <DropLine at={segIdx()} />
                <div
                  data-seg-id={s.id}
                  class={
                    "shrink-0 overflow-hidden rounded-lg border bg-surface-inset transition-colors " +
                    (props.selectedId === s.id ? "border-accent" : "border-border") +
                    (dragSegId() === s.id ? " opacity-50" : "")
                  }
                >
                  <div
                    onClick={() => props.onSelect?.(s.id)}
                    onPointerDown={(e) => {
                      // Buttons/inputs in the header keep their own interactions.
                      if ((e.target as HTMLElement).closest("button, input")) return;
                      headerDrag(s.id)?.(e);
                    }}
                    title={props.onMoveSegmentTo ? "Drag to reorder" : undefined}
                    class="group/seg flex cursor-pointer items-center gap-2 border-b border-border px-2 py-1.5 hover:bg-surface/40"
                  >
                    {/* Collapse/expand the segment's take rows to reclaim list space.
                        stopPropagation prevents triggering segment select or drag. */}
                    <button
                      onClick={(e) => { e.stopPropagation(); toggleSegCollapse(s.id); }}
                      title={isSegCollapsed(s.id) ? "Expand segment" : "Collapse segment"}
                      data-rf-name="Collapse segment"
                      class="shrink-0 rounded p-0.5 text-text-secondary hover:bg-surface hover:text-text-primary"
                    >
                      <Icon name={isSegCollapsed(s.id) ? "chevron-right" : "chevron-down"} size={12} />
                    </button>
                    <Show
                      when={props.onRenameSegment}
                      fallback={<span class="min-w-0 flex-1 truncate text-sm font-medium text-text-primary">{s.name}</span>}
                    >
                      <EditableName
                        value={s.name}
                        onRename={(n) => props.onRenameSegment!(s.id, n)}
                        class="min-w-0 flex-1 text-sm font-medium text-text-primary"
                        inputClass="w-full text-sm font-medium"
                        title="Rename segment"
                      />
                    </Show>
                    <span class="shrink-0 rounded bg-surface px-1.5 py-px text-[10px] text-text-secondary">{countLabel(s.takes, "take")}</span>
                    <span data-rf-name="Segment duration" class="shrink-0 font-mono text-[10px] text-text-secondary">{fmtTotal(takes())}</span>
                    {/* Anchor here: move the recording target to this segment (also starts a fresh
                        take immediately if recording). Visibility follows the `anchor-controls`
                        variant (hover glyph by default, or always-visible button). */}
                    <Show when={props.onAnchorHere && props.anchorSegId !== s.id}>
                      <button
                        data-rf-name="Anchor here"
                        onClick={(e) => { e.stopPropagation(); props.onAnchorHere!(s.id); }}
                        title={
                          props.recordingLive
                            ? "Record here · move capture into this segment (starts a fresh take)"
                            : "Anchor here · new takes land in this segment when recording starts"
                        }
                        class={
                          "shrink-0 leading-none transition-opacity hover:text-accent " +
                          (variant("anchor-controls") === "visible"
                            ? "rounded border border-border px-1.5 py-0.5 text-[10px] text-text-secondary hover:border-accent-border"
                            : "rounded px-1 text-[12px] text-text-secondary opacity-0 group-hover/seg:opacity-100")
                        }
                      >
                        <Icon name="anchor" size={11} />
                        <Show when={variant("anchor-controls") === "visible"}>
                          <span class="ml-1">{props.recordingLive ? "record here" : "anchor"}</span>
                        </Show>
                      </button>
                    </Show>
                    {/* Hover-revealed up/down reorder buttons wired to moveSegment. */}
                    <Show when={props.onMoveSegment}>
                      <span class="flex shrink-0 flex-col leading-none opacity-0 transition-opacity group-hover/seg:opacity-100">
                        <button
                          onClick={(e) => { e.stopPropagation(); props.onMoveSegment!(s.id, -1); }}
                          title="Move segment up"
                          class="px-0.5 text-[9px] text-text-secondary hover:text-accent"
                        >
                          <Icon name="chevron-up" size={10} />
                        </button>
                        <button
                          onClick={(e) => { e.stopPropagation(); props.onMoveSegment!(s.id, 1); }}
                          title="Move segment down"
                          class="px-0.5 text-[9px] text-text-secondary hover:text-accent"
                        >
                          <Icon name="chevron-down" size={10} />
                        </button>
                      </span>
                    </Show>
                    {/* Delete empty segment: hover-revealed on the header only when the segment
                        has zero takes (no footage pointers to lose). Uses two-click confirmation
                        and stopPropagation so it does not select or drag the card. */}
                    <Show when={props.onDeleteSegment && takes().length === 0}>
                      <button
                        data-rf-name="Delete segment"
                        onClick={(e) => {
                          e.stopPropagation();
                          if (confirmDelSeg()) { props.onDeleteSegment!(s.id); setConfirmDelSeg(false); }
                          else setConfirmDelSeg(true);
                        }}
                        title={confirmDelSeg() ? "Click again to delete this segment" : "Delete empty segment"}
                        class={
                          "shrink-0 rounded px-1 transition-opacity " +
                          (confirmDelSeg()
                            ? "text-danger opacity-100"
                            : "text-text-secondary opacity-0 hover:text-danger group-hover/seg:opacity-100")
                        }
                      >
                        <Show when={confirmDelSeg()} fallback={<Icon name="trash" size={11} />}>
                          <span class="text-[9px] font-semibold uppercase tracking-wide">Delete?</span>
                        </Show>
                      </button>
                    </Show>
                  </div>
                  {/* tags row — colored workspace tags + add-tag stub */}
                  <Show when={s.tags && s.tags.length}>
                    <div class="flex flex-wrap items-center gap-1 border-b border-border px-2 py-1.5">
                      <For each={s.tags}>
                        {(tag) => (
                          <span
                            class="rounded-full border px-1.5 py-0.5 text-[9px] font-medium"
                            style={{ color: tag.color, "background-color": tag.color + "1f", "border-color": tag.color + "59" }}
                          >
                            {tag.label}
                          </span>
                        )}
                      </For>
                      <button
                        title="Add tag (T)"
                        onClick={(e) => e.stopPropagation()}
                        class="rounded-full border border-dashed border-border px-1.5 py-0.5 text-[9px] text-text-secondary hover:border-accent-border hover:text-accent"
                      >
                        + tag
                      </button>
                    </div>
                  </Show>
                  <div class={"flex flex-col gap-px p-1" + (isSegCollapsed(s.id) ? " hidden" : "")}>
                    <For each={takes()}>
                      {(t, ti) => (
                        <>
                          <TakeDropLine segId={s.id} at={ti()} />
                          <div
                            onPointerDown={(e) => takeRowDrag(s.id, t.takeId, !!t.recording)?.(e)}
                            class={
                              "group/trow relative touch-none transition-[padding] " +
                              // For the after-time anchor variant, reserve a right gutter on hover so
                              // the anchor button never overlaps the duration or state badge.
                              (variant("anchor-controls") === "after-time" && props.onAnchorAfterTake && t.takeId != null
                                ? "group-hover/trow:pr-14 "
                                : "") +
                              (dragTake()?.takeId === t.takeId ? " opacity-40" : "")
                            }
                          >
                          <TakeRow
                            take={t}
                            maxMs={maxMs()}
                            capturePaused={props.capturePaused}
                            selected={props.selectedTakeId != null && t.takeId === props.selectedTakeId}
                            playState={
                              props.previewTakeId != null && t.takeId === props.previewTakeId
                                ? props.previewState
                                : undefined
                            }
                            onPlay={
                              props.onPlayTake && t.takeId != null
                                ? () => props.onPlayTake!(s.id, t.takeId!)
                                : undefined
                            }
                            onSelect={() => {
                              props.onSelect?.(s.id);
                              if (t.takeId != null) props.onSelectTake?.(s.id, t.takeId);
                            }}
                            onDblClick={
                              props.onDblClickTake && t.takeId != null
                                ? () => props.onDblClickTake!(s.id, t.takeId!)
                                : undefined
                            }
                            onDelete={
                              props.onDeleteTake && t.takeId != null && !t.recording
                                ? () => props.onDeleteTake!(s.id, t.takeId!)
                                : undefined
                            }
                          />
                          {/* `after-time` anchor variant: compact hover button at the end of the take
                              row to set the anchor here. Does not pin an active label because the
                              "new takes land here" line below already indicates the active anchor. */}
                          <Show when={variant("anchor-controls") === "after-time" && props.onAnchorAfterTake && t.takeId != null}>
                            <button
                              data-rf-name="Anchor after take"
                              onClick={(e) => { e.stopPropagation(); props.onAnchorAfterTake!(s.id, t.takeId!); }}
                              title={
                                props.recordingLive
                                  ? "Record after this take · the next take inserts here"
                                  : "Anchor after this take · new takes insert here when recording starts"
                              }
                              class="absolute right-1.5 top-1/2 z-10 flex h-5 -translate-y-1/2 items-center rounded border border-border bg-surface px-1.5 text-[9px] font-semibold uppercase tracking-wide text-text-secondary opacity-0 transition-opacity hover:border-accent-border hover:text-accent group-hover/trow:opacity-100"
                            >
                              <Icon name="anchor" size={10} />
                            </button>
                          </Show>
                          </div>
                          {/* Pre-arm take-level anchor indicator positioned directly after the target take. */}
                          <Show when={props.anchorSegId === s.id && props.anchorAfterTakeId != null && props.anchorAfterTakeId === t.takeId}>
                            <div
                              data-rf-name="Anchor indicator"
                              class="flex items-center gap-1.5 px-1.5 py-0.5 text-[9px] font-semibold uppercase tracking-wide text-accent"
                              title="New takes insert here when recording starts"
                            >
                              <span class="h-px flex-1 bg-current opacity-30" />
                              <span>▼ new takes land here</span>
                              <span class="h-px flex-1 bg-current opacity-30" />
                            </div>
                          </Show>
                          {/* Insert-here slot between take rows. Default uses an 8px hover band with
                              negative margins (zero layout shift); `anchor-controls: visible` shows a
                              persistent pill on the right of each gap for discoverability. */}
                          <Show when={variant("anchor-controls") !== "after-time" && props.onAnchorAfterTake && t.takeId != null && props.anchorAfterTakeId !== t.takeId}>
                            <Show
                              when={variant("anchor-controls") === "visible"}
                              fallback={
                                <button
                                  data-rf-name="Anchor after take"
                                  onClick={(e) => { e.stopPropagation(); props.onAnchorAfterTake!(s.id, t.takeId!); }}
                                  title={
                                    props.recordingLive
                                      ? "Record after this take · the next take inserts here"
                                      : "Anchor after this take · new takes insert here when recording starts"
                                  }
                                  class="relative z-10 -my-1 flex h-2 w-full cursor-pointer items-center gap-1.5 px-1.5 opacity-0 transition-opacity hover:opacity-100"
                                >
                                  <span class="h-px flex-1 bg-accent/60" />
                                  <span class="flex items-center gap-1 text-[9px] font-semibold uppercase tracking-wide text-accent"><Icon name="anchor" size={10} /> insert here</span>
                                  <span class="h-px flex-1 bg-accent/60" />
                                </button>
                              }
                            >
                              <button
                                data-rf-name="Anchor after take"
                                onClick={(e) => { e.stopPropagation(); props.onAnchorAfterTake!(s.id, t.takeId!); }}
                                title={
                                  props.recordingLive
                                    ? "Record after this take · the next take inserts here"
                                    : "Anchor after this take · new takes insert here when recording starts"
                                }
                                class="group/ins flex w-full cursor-pointer items-center justify-end gap-1.5 px-1.5 py-px"
                              >
                                <span class="h-px flex-1 bg-accent/50 opacity-0 transition-opacity group-hover/ins:opacity-100" />
                                <span class="flex items-center gap-1 rounded border border-border px-1 text-[9px] leading-3 text-text-secondary transition-colors group-hover/ins:border-accent-border group-hover/ins:text-accent">
                                  <Icon name="anchor" size={9} /> insert
                                </span>
                              </button>
                            </Show>
                          </Show>
                        </>
                      )}
                    </For>
                    <TakeDropLine segId={s.id} at={takes().length} />
                    {/* Pre-arm segment anchor indicator: hidden while recording because the REC
                        row already shows the active capture location. Appears at the bottom of
                        the anchored segment unless a take-level anchor places it between rows. */}
                    <Show when={props.anchorSegId === s.id && props.anchorAfterTakeId == null}>
                      <div
                        data-rf-name="Anchor indicator"
                        class="flex items-center gap-1.5 px-1.5 py-0.5 text-[9px] font-semibold uppercase tracking-wide text-accent"
                        title="New takes land here when recording starts"
                      >
                        <span class="h-px flex-1 bg-current opacity-30" />
                        <span>▼ new takes land here</span>
                        <span class="h-px flex-1 bg-current opacity-30" />
                      </div>
                    </Show>
                  </div>
                </div>
                </>
              </Show>
            );
          }}
        </For>
        {/* drop line after the last card */}
        <DropLine at={props.segments.length} />
        {/* No phantom "new segment" row: the Transport's Start Recording control handles the
            default unanchored start, so the anchor line renders only for an explicit anchor. */}
      </div>
        <Show when={props.takesFor}>
          <ScrollMinimap segments={props.segments} takesFor={(id) => props.takesFor!(id)} listEl={listEl} />
        </Show>
      </div>
    </div>
  );
}
