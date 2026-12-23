import { For, createSignal, onMount, onCleanup } from "solid-js";
import { requestThumb, cachedThumb, tauriThumb } from "../../lib/thumbScheduler";

/**
 * FrameStrip displays a take's keyframe thumbnails as a wrapped filmstrip of fixed-size
 * thumbnails that wrap across rows as take duration grows.
 *
 * Each cell fetches its keyframe only when scrolled into view through the shared
 * <thumbScheduler> (bounded concurrency, deduplication, priority, and caching) and renders
 * `<img decoding="async">` with a skeleton until resolved. Pass `firstSeq`/`lastSeq` for
 * real frames; without them, cell count derives from `durMs` and stays static placeholders.
 * The `thumb` transport defaults to `tauriThumb`, which selects between the rfcache
 * `/thumb/{seq}` protocol route and `get_seq_thumbnail` invoke via the media-transport gate.
 */

export interface FrameStripProps {
  durMs?: number;
  firstSeq?: number;
  lastSeq?: number;
  /** Fetch a keyframe thumbnail for a GOP seq. Defaults to `tauriThumb` (transport-gated). */
  thumb?: (seq: number) => Promise<string | null>;
  thumbW?: number;
  thumbH?: number;
  maxThumbs?: number;
  msPerThumb?: number;
  class?: string;
}

export function FrameStrip(props: FrameStripProps) {
  const w = () => props.thumbW ?? 34;
  const h = () => props.thumbH ?? 21;
  // Cap thumbnail cells per take at 160 so long takes remain visibly longer than short
  // ones without creating an unbounded DOM tree.
  const max = () => props.maxThumbs ?? 160;
  // One cell per GOP keyframe over the take's seq range (capped + evenly sampled if huge). Without
  // a real range, derive a count from duration so longer takes wrap to more rows (skeleton-only).
  const cells = (): (number | undefined)[] => {
    const f = props.firstSeq, l = props.lastSeq;
    if (f != null && l != null && l >= f) {
      const span = l - f + 1;
      if (span <= max()) return Array.from({ length: span }, (_, i) => f + i);
      return Array.from({ length: max() }, (_, i) => f + Math.round((i / (max() - 1)) * (span - 1)));
    }
    const n = Math.min(max(), Math.max(3, Math.round((props.durMs ?? 0) / (props.msPerThumb ?? 1500)) || 3));
    return Array.from({ length: n }, () => undefined);
  };
  return (
    <div class={"flex flex-wrap gap-[2px] " + (props.class ?? "")} data-rf-name="Filmstrip">
      <For each={cells()}>
        {(seq) => <FrameCell seq={seq} w={w()} h={h()} fetcher={props.thumb ?? tauriThumb} />}
      </For>
    </div>
  );
}

function FrameCell(props: {
  seq: number | undefined;
  w: number;
  h: number;
  fetcher: (seq: number) => Promise<string | null>;
}) {
  const cached = props.seq != null ? cachedThumb(props.seq) : undefined;
  const [uri, setUri] = createSignal<string | null>(cached ?? null);
  // `settled` tracks whether the fetch resolved (either a frame or null) so a cell with
  // no available thumbnail stops pulsing instead of shimmering indefinitely. seq==null
  // (sim mode, no GOP range) starts settled as a static placeholder.
  const [settled, setSettled] = createSignal(props.seq == null || cached !== undefined);
  let el: HTMLDivElement | undefined;
  onMount(() => {
    if (props.seq == null) return; // skeleton-only cell (no real seq to fetch)
    if (cachedThumb(props.seq) !== undefined) { setUri(cachedThumb(props.seq) ?? null); setSettled(true); return; }
    // Fetch only once the cell scrolls into view; the scheduler caps concurrency + dedupes.
    const io = new IntersectionObserver((entries) => {
      if (!entries.some((e) => e.isIntersecting)) return;
      io.disconnect();
      void requestThumb(props.seq!, props.fetcher).then((u) => { setUri(u); setSettled(true); });
    }, { rootMargin: "150px", threshold: 0.01 });
    if (el) io.observe(el);
    onCleanup(() => io.disconnect());
  });
  return (
    <div
      ref={el}
      class={
        "relative shrink-0 overflow-hidden rounded-[3px] border border-border/50 " +
        (uri()
          ? "bg-black"
          : settled()
            ? "bg-surface-inset" // resolved, no frame → flat (a frameless GOP), never a forever-shimmer
            : "animate-pulse bg-gradient-to-br from-surface-inset to-surface") // genuinely loading
      }
      style={{ width: `${props.w}px`, height: `${props.h}px` }}
    >
      {uri() && (
        <img
          src={uri()!}
          alt=""
          decoding="async"
          loading="lazy"
          class="h-full w-full object-cover"
        />
      )}
    </div>
  );
}
