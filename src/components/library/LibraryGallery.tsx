import type { Hints } from "../../lib/hint";
import { createEffect, createMemo, createSignal, For, on, onCleanup, onMount, Show } from "solid-js";
import {
  AlertTriangle,
  ArrowLeft,
  Film,
  Play,
  Search,
  Share2,
  SlidersHorizontal,
  Star,
  X,
} from "./LibraryIcons";
import {
  clipTitle,
  collectLibraryMoments,
  dayHeading,
  formatClockTime,
  formatTimecode,
  groupTakesByDay,
  keepStatusLabel,
  markerKindLabel,
  type LibraryFilterState,
  type LibrarySource,
} from "../../lib/librarySource";
import type { ReviewPacks } from "../../lib/packs";
import type { TakeMetaController } from "../../lib/takeMeta";
import type { TakeThumbsController } from "../../lib/takeThumbs";
import type { Hex } from "../../types/delayLoop";
import type { BrokenTakeDto, ClipProblem, ReviewTakeDto } from "../../types/review";
import { markerDotClass } from "./LibraryMetaEditor";
import { nextInGrid, windowOnTop, type RemoteKey } from "./libraryRemote";

export interface GalleryKeys {
  /** Returns true when it used the key. */
  key(key: RemoteKey, repeat: boolean): boolean;
  /** Puts the focus on the chosen clip, unless something here already has it. */
  focus(): void;
}

export interface LibraryGalleryProps {
  hints: Hints;
  covered: boolean;
  packs: ReviewPacks;
  meta: TakeMetaController;
  thumbs: TakeThumbsController;
  source: LibrarySource;
  takes: readonly ReviewTakeDto[];
  brokenTakes?: readonly BrokenTakeDto[];
  allNumbers: ReadonlyMap<string, number>;
  posters: ReadonlyMap<string, string>;
  query: string;
  onQueryChange: (value: string) => void;
  filterState: LibraryFilterState;
  onFilterStateChange: (state: LibraryFilterState) => void;
  onOpenTake: (takeId: string, queueIds: readonly string[] | null) => void;
  onOpenMoment: (takeId: string, atMs: number, queueIds: readonly string[] | null) => void;
  onPlayQueue: (takeId: string, queueIds: readonly string[]) => void;
  onBack: () => void;
  backDisabled: boolean;
  interactionLocked: boolean;
  packsMenu: () => unknown;
  /** Large clips and few buttons, while a remote is in use. The mouse brings the rest back. */
  couch: boolean;
  bindKeys: (keys: GalleryKeys | undefined) => void;
  /** Press this button for the remote, so that the clip opens in full screen. */
  onRemotePress: (button: HTMLButtonElement) => void;
}

const FILTER_OPTIONS: readonly { value: LibraryFilterState; label: string }[] = [
  { value: "all", label: "All" },
  { value: "good", label: "Good" },
  { value: "moments", label: "Moments" },
  { value: "trimmed", label: "Trimmed" },
  { value: "released", label: "Released" },
];

function supportsHoverScrub(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") return false;
  return window.matchMedia("(hover: hover) and (pointer: fine)").matches;
}

function GalleryCard(props: {
  take: ReviewTakeDto;
  clipNumber: number;
  packs: ReviewPacks;
  meta: TakeMetaController;
  thumbs: TakeThumbsController;
  source: LibrarySource;
  fallbackPoster?: string;
  selected: boolean;
  locked: boolean;
  onOpen: () => void;
}) {
  const [inView, setInView] = createSignal(typeof IntersectionObserver === "undefined");
  const [loadedSrc, setLoadedSrc] = createSignal("");
  const [scrubRatio, setScrubRatio] = createSignal<number | null>(null);
  let hoverTimer: ReturnType<typeof setTimeout> | undefined;

  function bindVisible(el: HTMLButtonElement) {
    if (typeof IntersectionObserver === "undefined") {
      setInView(true);
      return;
    }
    const observer = new IntersectionObserver(
      entries => {
        // Only clips near the visible part ask for a picture. The memory holds 96, so if every clip that was
        // ever visible kept asking, a longer list would load the same pictures again without end.
        setInView(entries[entries.length - 1].isIntersecting);
      },
      { rootMargin: "200px" },
    );
    observer.observe(el);
    onCleanup(() => observer.disconnect());
  }

  onCleanup(() => {
    if (hoverTimer !== undefined) clearTimeout(hoverTimer);
    props.thumbs.dropPoster(props.take.take_id);
  });

  createEffect(() => {
    if (!inView()) return props.thumbs.dropPoster(props.take.take_id);
    props.thumbs.ensurePoster(
      props.take.take_id as Hex,
      props.take.trim_start_ms,
      props.take.trim_end_ms,
    );
  });

  const metaBody = () => props.meta.bodyFor(props.take.take_id);
  const unreadable = () => props.meta.isUnreadable(props.take.take_id);
  const title = () => clipTitle(props.take, props.clipNumber, props.source, metaBody());
  const sectionLabel = () => props.source.sectionForTake?.(props.take);
  const activeStart = () => props.take.trim_start_ms;
  const activeEnd = () => props.take.trim_end_ms;
  const activeDurationMs = () => Math.max(1, activeEnd() - activeStart());

  const stripTiles = createMemo(() => props.thumbs.stripTilesFor(props.take.take_id));
  const trimStripTiles = createMemo(() =>
    stripTiles().filter(t => t.start_ms >= activeStart() && t.start_ms < activeEnd()),
  );
  const canScrub = () => trimStripTiles().length >= 2;
  const scrubTimeMs = () => {
    const r = scrubRatio();
    if (r === null) return null;
    return Math.round(activeStart() + r * activeDurationMs());
  };

  const posterSrc = () =>
    props.thumbs.posterFor(props.take.take_id, activeStart(), activeEnd()) ?? props.fallbackPoster;

  const displayedSrc = () => {
    const atMs = scrubTimeMs();
    if (atMs !== null && canScrub()) {
      const scrubbed = props.thumbs.frameAtMs(
        props.take.take_id,
        atMs,
        activeStart(),
        activeEnd(),
      );
      if (scrubbed) return scrubbed;
    }
    return posterSrc();
  };

  const visibleMarkers = createMemo(() =>
    metaBody().markers.filter(m => m.at_ms >= activeStart() && m.at_ms <= activeEnd()),
  );

  const visibleTags = () => metaBody().tags.slice(0, 2);
  const extraTags = () => Math.max(0, metaBody().tags.length - 2);
  const status = () => metaBody().keep_status;

  function onPointerEnter(event: PointerEvent) {
    if (event.pointerType === "touch" || !supportsHoverScrub()) return;
    if (hoverTimer !== undefined) clearTimeout(hoverTimer);
    hoverTimer = setTimeout(() => {
      hoverTimer = undefined;
      props.thumbs.ensureStrip(props.take.take_id as Hex, 1);
    }, 150);
  }

  function onPointerMove(event: PointerEvent) {
    if (event.pointerType === "touch" || !supportsHoverScrub() || !canScrub()) return;
    const rect = (event.currentTarget as HTMLElement).getBoundingClientRect();
    if (rect.width <= 0) return;
    const ratio = Math.max(0, Math.min(1, (event.clientX - rect.left) / rect.width));
    setScrubRatio(ratio);
  }

  function clearScrub() {
    if (hoverTimer !== undefined) {
      clearTimeout(hoverTimer);
      hoverTimer = undefined;
    }
    setScrubRatio(null);
  }

  return (
    <button
      ref={bindVisible}
      type="button"
      data-take-id={props.take.take_id}
      aria-current={props.selected ? "true" : undefined}
      disabled={props.locked}
      onClick={props.onOpen}
      onBlur={clearScrub}
      class="rf-clip-card group flex flex-col overflow-hidden rounded-xl border border-hairline bg-surface-raised text-left transition-[border-color] hover:border-hairline-strong aria-[current=true]:border-accent-border disabled:opacity-45"
    >
      <div
        class="rf-media-edge relative aspect-video w-full overflow-hidden bg-media-hold"
        onPointerEnter={onPointerEnter}
        onPointerMove={onPointerMove}
        onPointerLeave={clearScrub}
        onPointerCancel={clearScrub}
      >
        <Show
          when={displayedSrc()}
          fallback={
            <div class="flex h-full w-full items-center justify-center bg-media-hold">
              <Show when={props.thumbs.failedFor(props.take.take_id) || props.thumbs.unsupported()}>
                <span class="rf-num text-sm font-medium text-text-tertiary">
                  {formatTimecode(activeDurationMs(), true)}
                </span>
              </Show>
            </div>
          }
        >
          {src => (
            <img
              src={src()}
              alt=""
              decoding="async"
              draggable={false}
              onLoad={e => setLoadedSrc(e.currentTarget.currentSrc || e.currentTarget.src)}
              class={`h-full w-full object-cover transition-opacity duration-150 ${
                loadedSrc() ? "opacity-100" : "opacity-95"
              }`}
            />
          )}
        </Show>

        <div class="rf-media-scrim pointer-events-none absolute inset-0" aria-hidden="true" />

        <div class="pointer-events-none absolute inset-x-2 top-2 flex items-center justify-between gap-2">
          <Show when={sectionLabel()}>
            {sec => (
              <span class="rf-media-edge rounded-md bg-media-chip px-1.5 py-0.5 text-[11px] font-medium text-media-text backdrop-blur-sm">
                {sec()}
              </span>
            )}
          </Show>
          <span class="rf-num rf-media-edge ml-auto rounded-md bg-media-chip px-1.5 py-0.5 text-[11px] font-medium text-media-text backdrop-blur-sm">
            {formatTimecode(activeDurationMs(), false)}
          </span>
        </div>

        <Show when={scrubRatio() !== null && canScrub()}>
          <div
            class="rf-media-playhead-glow pointer-events-none absolute bottom-0 top-0 z-10 w-px -translate-x-1/2 bg-media-playhead"
            style={{ left: `${scrubRatio()! * 100}%` }}
            aria-hidden="true"
          />
          <span class="rf-num rf-media-edge pointer-events-none absolute bottom-2 left-2 z-10 rounded-md bg-media-chip px-1.5 py-0.5 text-[11px] font-medium text-media-text backdrop-blur-sm">
            {formatTimecode(scrubTimeMs() ?? activeStart(), true)}
          </span>
        </Show>

        <Show when={visibleMarkers().length > 0}>
          <div class="pointer-events-none absolute inset-x-0 bottom-1 h-1.5" aria-hidden="true">
            <For each={visibleMarkers()}>
              {marker => {
                const posPct = Math.min(
                  98,
                  Math.max(2, ((marker.at_ms - activeStart()) / activeDurationMs()) * 100),
                );
                const mediaMarkerClass =
                  marker.kind === "highlight"
                    ? "bg-media-marker-highlight rounded-full"
                    : marker.kind === "chapter"
                      ? "bg-media-marker-chapter rounded-xs"
                      : marker.kind === "retry"
                        ? "bg-media-marker-retry rotate-45 rounded-[1px]"
                        : "bg-media-marker-note rounded-full";
                return (
                  <span
                    style={{ left: `${posPct}%` }}
                    class={`rf-media-halo absolute bottom-0 h-1.5 w-1 -translate-x-1/2 ${mediaMarkerClass}`}
                  />
                );
              }}
            </For>
          </div>
        </Show>

        <Show when={props.take.trimmed}>
          <div class="rf-media-halo absolute inset-x-0 bottom-0 h-0.5 bg-media-rail" aria-hidden="true" />
        </Show>
      </div>

      <div class="rf-clip-words flex flex-1 flex-col gap-1 p-3">
        <div class="flex items-baseline justify-between gap-2">
          <strong class="min-w-0 truncate text-xs font-semibold text-text-primary">
            {title()}
          </strong>
          <time
            dateTime={props.take.created_at_utc}
            class="rf-num shrink-0 text-[11px] text-text-tertiary"
          >
            {formatClockTime(props.take.created_at_utc)}
          </time>
        </div>

        <div class="flex flex-wrap items-center gap-x-2.5 gap-y-1 text-[11px] text-text-secondary">
          <Show when={unreadable()}>
            <span class="inline-flex items-center gap-1 rounded-md border border-danger/40 bg-surface-subtle px-1.5 py-0.5 text-danger">
              <AlertTriangle class="h-2.5 w-2.5" aria-hidden="true" />
              <span>Damaged details</span>
            </span>
          </Show>
          <Show when={!unreadable() && status() !== "unreviewed"}>
            <span
              class={`inline-flex items-center gap-1 font-medium ${
                status() === "good"
                  ? "text-take-good"
                  : status() === "alternative"
                    ? "text-take-alternative"
                    : "text-take-discarded"
              }`}
            >
              <span
                class={`h-1.5 w-1.5 rounded-full ${
                  status() === "good"
                    ? "bg-take-good"
                    : status() === "alternative"
                      ? "bg-take-alternative"
                      : "bg-take-discarded"
                }`}
                aria-hidden="true"
              />
              <span>{keepStatusLabel(status())}</span>
            </span>
          </Show>
          <Show when={props.take.release_authorized && props.source.capabilities?.exportRelease !== false}>
            <span class="inline-flex items-center gap-1 text-take-good">
              <Share2 class="h-2.5 w-2.5" aria-hidden="true" />
              <span>
                Released{props.take.release_count > 1 ? ` ${props.take.release_count}` : ""}
              </span>
            </span>
          </Show>
          <Show when={visibleTags().length > 0}>
            <span class="truncate text-text-secondary">
              {visibleTags().join(", ")}
              <Show when={extraTags() > 0}>
                <span class="rf-num ml-1 text-text-tertiary">+{extraTags()}</span>
              </Show>
            </span>
          </Show>
          <Show when={props.take.audio_origin === "synthetic_silence"}>
            <span class="text-text-tertiary">No camera audio</span>
          </Show>
        </div>

        <For each={props.packs.active()}>
          {slot => (
            <Show when={slot.annotation(props.take.take_id)}>
              {annotation => <slot.pack.Badge data={annotation().data} />}
            </Show>
          )}
        </For>
      </div>
    </button>
  );
}

export function brokenClipProblemText(problem: ClipProblem): string {
  switch (problem) {
    case "missing":
      return "Video file is missing";
    case "damaged":
      return "Video file is damaged or cut off";
    case "unreadable":
      return "Video file cannot be read";
  }
}

function BrokenGalleryCard(props: {
  broken: BrokenTakeDto;
  clipNumber?: number;
  selected: boolean;
  locked: boolean;
  onActivate: () => void;
}) {
  const title = () => (props.clipNumber ? `Clip ${props.clipNumber}` : "Saved clip");
  const problemText = () => brokenClipProblemText(props.broken.problem);
  return (
    <button
      type="button"
      data-take-id={props.broken.take_id}
      data-broken-clip={props.broken.problem}
      aria-pressed={props.selected ? "true" : undefined}
      disabled={props.locked}
      onClick={props.onActivate}
      class="rf-clip-card group flex flex-col overflow-hidden rounded-xl border border-danger/40 bg-surface-raised text-left transition-[border-color] hover:border-danger disabled:opacity-45"
    >
      <div class="rf-media-edge relative flex aspect-video w-full flex-col items-center justify-center gap-2 overflow-hidden bg-media-hold px-4 text-center">
        <AlertTriangle class="h-5 w-5 text-danger" aria-hidden="true" />
        <span class="text-xs font-medium text-danger">{problemText()}</span>
      </div>
      <div class="rf-clip-words flex flex-1 flex-col gap-1 p-3">
        <div class="flex items-baseline justify-between gap-2">
          <strong class="min-w-0 truncate text-xs font-semibold text-text-primary">
            {title()}
          </strong>
          <Show when={props.broken.created_at_utc}>
            {utc => (
              <time dateTime={utc()} class="rf-num shrink-0 text-[11px] text-text-tertiary">
                {formatClockTime(utc())}
              </time>
            )}
          </Show>
        </div>
        <p class="text-[11px] text-danger">{problemText()}</p>
        <Show when={props.selected}>
          <p role="status" class="text-[11px] text-text-secondary">
            Cannot play this clip. Nothing was removed from the disk.
          </p>
        </Show>
      </div>
    </button>
  );
}

export function LibraryGallery(props: LibraryGalleryProps) {
  const packs = props.packs;
  const c = packs.player;
  const [activeBrokenId, setActiveBrokenId] = createSignal<string>();

  const groupedByPack = createMemo(() => {
    const packGroups = packs.groups();
    if (!packGroups?.length) return undefined;
    const allowed = new Set(props.takes.map(t => t.take_id));
    return packGroups
      .map(g => ({ ...g, takes: g.takes.filter(t => allowed.has(t.take_id)) }))
      .filter(g => g.takes.length > 0);
  });

  const visibleFilterOptions = createMemo(() =>
    props.source.capabilities?.exportRelease === false
      ? FILTER_OPTIONS.filter(opt => opt.value !== "released")
      : FILTER_OPTIONS,
  );

  const visibleBroken = createMemo(() => {
    const list = props.brokenTakes ?? [];
    if (!list.length) return [];
    if (props.filterState !== "all" || packs.active().some(slot => !!slot.filter())) return [];
    const q = props.query.trim().toLowerCase();
    if (!q) return list;
    return list.filter(b => {
      const num = props.allNumbers.get(b.take_id);
      const parts = [
        num ? `Clip ${num}` : "Saved clip",
        b.created_at_utc ? formatClockTime(b.created_at_utc) : "",
        brokenClipProblemText(b.problem),
      ];
      return parts.join(" ").toLowerCase().includes(q);
    });
  });

  const sections = createMemo(() => {
    const base = groupedByPack() ?? props.source.groupTakes?.(props.takes) ?? groupTakesByDay(props.takes);
    const broken = visibleBroken();
    if (!broken.length) {
      return base.map(g => ({ ...g, broken: [] as BrokenTakeDto[] }));
    }
    const merged = base.map(g => ({ ...g, broken: [] as BrokenTakeDto[] }));
    const byTitle = new Map(merged.map(g => [g.title, g]));
    for (const item of broken) {
      const title = item.created_at_utc ? dayHeading(item.created_at_utc) : "Unavailable clips";
      let group = byTitle.get(title);
      if (!group) {
        group = { title, takes: [], broken: [] };
        merged.push(group);
        byTitle.set(title, group);
      }
      group.broken.push(item);
    }
    return merged;
  });
  const totalVisibleCards = () => props.takes.length + visibleBroken().length;
  const moments = createMemo(() =>
    collectLibraryMoments(props.takes, props.allNumbers, props.source, id => props.meta.bodyFor(id)),
  );
  const takeById = createMemo(() => new Map(props.takes.map(t => [t.take_id, t])));
  const hasSearchOrFilter = () => props.query.trim().length > 0 || props.filterState !== "all";
  const narrowed = () => hasSearchOrFilter() || packs.active().some(slot => !!slot.filter());
  function showAll() {
    props.onQueryChange("");
    props.onFilterStateChange("all");
    packs.clearFilters();
  }
  function goBack() {
    packs.close();
    props.onBack();
  }

  let scroller!: HTMLDivElement;
  let couchTop: HTMLElement | undefined;
  /** The clip a person is on. It starts with the newest one, or with the one they just watched. */
  let chosen: string | undefined = c.selectedId();
  /** Where up and down aim, so that a short row does not change the column. */
  let column: number | undefined;
  const cards = () => [...scroller.querySelectorAll<HTMLButtonElement>("button[data-take-id]:not(:disabled)")];
  const topButtons = () => [...couchTop?.querySelectorAll<HTMLButtonElement>("button:not(:disabled)") ?? []];
  const middle = (el: Element) => { const box = el.getBoundingClientRect(); return (box.left + box.right) / 2; };
  function choose(card: HTMLButtonElement, all = cards()) {
    card.focus({ preventScroll: true });
    // The first row also shows its heading.
    if (all[0].getBoundingClientRect().top === card.getBoundingClientRect().top) scroller.scrollTop = 0;
    else card.scrollIntoView({ block: "nearest" });
  }
  function focusChosen() {
    const all = cards();
    const id = chosen ?? c.selectedId();
    const card = all.find(el => el.dataset.takeId === id) ?? all[0];
    if (card) choose(card, all);
    else topButtons()[0]?.focus();
  }
  function focus() {
    const now = document.activeElement;
    if (windowOnTop(scroller) || (now && (scroller.contains(now) || couchTop?.contains(now)) && now !== scroller)) return;
    if (!c.loading()) focusChosen();
  }
  const hasClips = () => totalVisibleCards() > 0 && !c.loading() && !c.error();
  const hint = props.hints.during(() => props.couch && hasClips() && !props.covered && !props.interactionLocked ? "gallery" : undefined);
  function key(pressed: RemoteKey, repeat: boolean): boolean {
    const now = document.activeElement as HTMLButtonElement;
    if (pressed === "ok") {
      if (!props.couch) return false; // Reached with Tab, so Enter presses it as always.
      if (now instanceof HTMLButtonElement && (scroller.contains(now) || couchTop?.contains(now))) {
        props.hints.learned("gallery");
        props.onRemotePress(now);
        return true;
      }
      focus();
      return true;
    }
    if (pressed === "back") return false;
    const all = cards(), at = all.indexOf(now);
    if (at >= 0) {
      if (pressed === "left" || pressed === "right") column = undefined;
      else column ??= middle(now);
      const next = nextInGrid(all.map(el => el.getBoundingClientRect()), at, pressed, column ?? 0);
      if (next !== undefined) { props.hints.learned("gallery"); choose(all[next], all); }
      // A held key stops at the first row.
      else if (pressed === "up" && !repeat) topButtons()[0]?.focus();
      return true;
    }
    const top = topButtons(), topAt = top.indexOf(now);
    if (topAt >= 0) {
      if (pressed === "down") { if (all.length) focusChosen(); }
      else if (pressed !== "up") top[topAt + (pressed === "left" ? -1 : 1)]?.focus();
      return true;
    }
    // Nothing was chosen, for example after the mouse. The first press only shows where you are.
    focusChosen();
    return true;
  }
  onMount(() => {
    props.bindKeys({ key, focus });
    onCleanup(() => props.bindKeys(undefined));
  });
  // New details or a new clip draw the cards again, and then the chosen one has lost the focus.
  createEffect(on([sections, () => props.interactionLocked, c.loading, () => props.couch], () => {
    if (props.couch) queueMicrotask(() => { if (scroller.isConnected && props.couch) focus(); });
  }));

  return (
    <div class="flex h-full min-h-0 flex-col bg-surface text-text-primary rf-shell-surface">
      <Show when={props.couch}>
        <header ref={el => (couchTop = el)} class="rf-couch-top">
          <h1>Saved clips</h1>
          <p>
            {narrowed() ? "A search or filter hides some clips."
              : `${groupedByPack() || props.takes.length < 2 ? "" : "The newest is first. "}${props.source.subtitle}.`}
          </p>
          <Show when={narrowed()}>
            <button type="button" disabled={packs.active().some(slot => slot.locked())} onClick={showAll}>Show all clips</button>
          </Show>
          <Show when={props.takes.length > 0}>
            <button
              type="button"
              disabled={props.interactionLocked}
              onClick={() => props.onPlayQueue(props.takes[0].take_id, props.takes.map(t => t.take_id))}
            >
              Play all
            </button>
          </Show>
          <button type="button" disabled={props.backDisabled} onClick={goBack}>{props.source.backLabel}</button>
        </header>
      </Show>
      <header class="rf-desk-only sticky top-0 z-20 flex flex-wrap items-center gap-2 border-b border-hairline bg-surface/95 px-4 py-2.5 backdrop-blur-md sm:px-6">
        <div class="mr-2 flex items-center gap-2.5">
          <div class="flex h-7 w-7 items-center justify-center rounded-lg border border-hairline-strong bg-surface-raised text-accent">
            <Film class="h-4 w-4" aria-hidden="true" />
          </div>
          <div class="min-w-0">
            <h1 class="text-sm font-semibold tracking-tight text-text-primary">Library</h1>
            <p class="hidden text-xs text-text-secondary sm:block">{props.source.subtitle}</p>
          </div>
        </div>

        <label class="relative flex min-w-40 flex-1 items-center sm:max-w-72">
          <Search class="pointer-events-none absolute left-2.5 h-3.5 w-3.5 text-text-tertiary" aria-hidden="true" />
          <input
            type="text"
            role="searchbox"
            inputMode="search"
            value={props.query}
            onInput={e => props.onQueryChange(e.currentTarget.value)}
            placeholder="Search clips"
            aria-label="Search clips"
            class="rf-search-input h-8 w-full rounded-lg border border-hairline bg-surface-subtle pl-8 pr-7 text-xs text-text-primary placeholder:text-text-tertiary focus:border-accent-border"
          />
          <Show when={props.query}>
            <button
              type="button"
              aria-label="Clear search"
              onClick={() => props.onQueryChange("")}
              class="absolute right-1.5 flex h-5 w-5 items-center justify-center rounded text-text-secondary hover:bg-surface-hover hover:text-text-primary"
            >
              <X class="h-3 w-3" aria-hidden="true" />
            </button>
          </Show>
        </label>

        <div
          role="group"
          aria-label="Filter clips"
          class="inline-flex max-w-full flex-wrap items-center gap-0.5 rounded-lg border border-hairline bg-surface-subtle p-0.5"
        >
          <SlidersHorizontal class="mx-1.5 h-3.5 w-3.5 text-text-tertiary" aria-hidden="true" />
          <For each={visibleFilterOptions()}>
            {opt => (
              <button
                type="button"
                aria-pressed={props.filterState === opt.value}
                onClick={() => props.onFilterStateChange(opt.value)}
                class="rounded-md px-2.5 py-1 text-xs font-medium text-text-secondary transition-colors hover:text-text-primary aria-pressed:bg-surface-active aria-pressed:text-text-primary"
              >
                {opt.label}
              </button>
            )}
          </For>
        </div>

        <div class="ml-auto flex items-center gap-2">
          <Show when={props.takes.length > 0}>
            <button
              type="button"
              disabled={props.interactionLocked}
              onClick={() => props.onPlayQueue(props.takes[0].take_id, props.takes.map(t => t.take_id))}
              class="inline-flex h-8 items-center gap-1.5 rounded-lg bg-accent px-3 text-xs font-medium text-accent-contrast transition-colors hover:bg-accent-hover disabled:opacity-40"
            >
              <Play class="h-3.5 w-3.5 fill-current" aria-hidden="true" />
              <span>Play all</span>
            </button>
          </Show>
          {props.packsMenu() as any}
          <button
            type="button"
            disabled={props.backDisabled}
            onClick={goBack}
            class="inline-flex h-8 items-center gap-1.5 rounded-lg border border-hairline-strong bg-surface-subtle px-3 text-xs font-medium text-text-primary transition-colors hover:bg-surface-hover disabled:opacity-40"
          >
            <ArrowLeft class="h-3.5 w-3.5" aria-hidden="true" />
            <span>{props.source.backLabel}</span>
          </button>
        </div>
      </header>

      <Show when={packs.active().length > 0 && c.takes().length > 0}>
        <div class="rf-desk-only border-b border-hairline bg-surface-raised/70 px-4 py-2 sm:px-6">
          <div class="flex flex-col gap-2 sm:flex-row sm:flex-wrap sm:items-center sm:justify-between sm:gap-4">
            <For each={packs.active()}>
              {slot => (
                <>
                  <div class="min-w-0 flex-1">
                    <slot.pack.Filter slot={slot} />
                  </div>
                  <Show when={slot.pack.SummaryExport} keyed>
                    {Panel => (
                      <div class="min-w-0 shrink-0">
                        <Panel slot={slot} />
                      </div>
                    )}
                  </Show>
                </>
              )}
            </For>
          </div>
        </div>
      </Show>

      <div
        ref={scroller}
        class="rf-clip-scroll min-h-0 flex-1 overflow-y-auto px-4 py-5 sm:px-6"
        onFocusIn={event => { chosen = (event.target as HTMLElement).dataset.takeId ?? chosen; }}
      >
        <Show
          when={totalVisibleCards() > 0}
          fallback={
            <div class="mx-auto flex max-w-md flex-col items-center justify-center gap-3 py-20 text-center">
              <p role="status" class="text-sm text-text-secondary">
                {packs.noMatches() || hasSearchOrFilter()
                  ? "No clips match this filter"
                  : c.loading()
                    ? "Opening clips…"
                    : !c.error()
                      ? (props.source.emptyMessage ?? "No saved clips yet.")
                      : c.error()}
              </p>
              <Show when={packs.noMatches() || hasSearchOrFilter()}>
                <button
                  type="button"
                  disabled={packs.active().some(slot => slot.locked())}
                  onClick={showAll}
                  class="rf-desk-only inline-flex h-8 items-center gap-1.5 rounded-lg border border-hairline-strong bg-surface-subtle px-3 text-xs font-medium text-text-primary hover:bg-surface-hover disabled:opacity-40"
                >
                  <X class="h-3.5 w-3.5" aria-hidden="true" />
                  <span>Clear filters</span>
                </button>
              </Show>
            </div>
          }
        >
          <div class="space-y-7">
            <Show when={moments().length > 0}>
              <section aria-label="Marked moments" class="rf-desk-only space-y-2.5">
                <div class="flex items-baseline justify-between gap-2 border-b border-hairline pb-2">
                  <div class="flex items-baseline gap-2">
                    <h2 class="inline-flex items-center gap-1.5 text-sm font-semibold text-text-primary">
                      <Star class="h-3.5 w-3.5 text-text-primary" aria-hidden="true" />
                      <span>Moments</span>
                    </h2>
                    <span class="rf-num text-xs text-text-tertiary">
                      {moments().length} {moments().length === 1 ? "moment" : "moments"}
                    </span>
                  </div>
                </div>
                <div class="flex gap-2.5 overflow-x-auto pb-1">
                  <For each={moments()}>
                    {moment => {
                      const momentFrame = () => {
                        const take = takeById().get(moment.takeId);
                        return (
                          props.thumbs.frameAtMs(moment.takeId, moment.atMs) ??
                          (take
                            ? props.thumbs.posterFor(take.take_id, take.trim_start_ms, take.trim_end_ms)
                            : undefined) ??
                          props.posters.get(moment.takeId)
                        );
                      };
                      return (
                        <button
                          type="button"
                          disabled={props.interactionLocked}
                          onClick={() =>
                            props.onOpenMoment(
                              moment.takeId,
                              moment.atMs,
                              hasSearchOrFilter() ? props.takes.map(t => t.take_id) : null,
                            )
                          }
                          class="flex shrink-0 items-center gap-2.5 rounded-lg border border-hairline bg-surface-raised p-1.5 pr-3 text-left text-xs transition-[border-color] hover:border-hairline-strong disabled:opacity-45"
                        >
                          <div class="rf-media-edge relative h-12 w-22 shrink-0 overflow-hidden rounded-md bg-media-hold">
                            <Show when={momentFrame()}>
                              {src => (
                                <img
                                  src={src()}
                                  alt=""
                                  decoding="async"
                                  class="h-full w-full object-cover"
                                />
                              )}
                            </Show>
                            <span class="rf-num rf-media-edge absolute bottom-1 right-1 rounded bg-media-chip px-1 py-0.5 text-[10px] font-medium text-media-text">
                              {formatTimecode(moment.atMs, true)}
                            </span>
                          </div>
                          <div class="min-w-0 space-y-0.5">
                            <div class="flex items-center gap-1.5">
                              <span
                                class={`h-2 w-2 shrink-0 ${markerDotClass(moment.kind)}`}
                                aria-hidden="true"
                              />
                              <span class="max-w-36 truncate font-medium text-text-primary">
                                {moment.label || markerKindLabel(moment.kind)}
                              </span>
                            </div>
                            <span class="block max-w-36 truncate text-[11px] text-text-tertiary">
                              {moment.clipTitle}
                            </span>
                          </div>
                        </button>
                      );
                    }}
                  </For>
                </div>
              </section>
            </Show>

            <For each={sections()}>
              {group => (
                <section aria-label={group.title} class="space-y-3">
                  <div class="flex flex-wrap items-baseline justify-between gap-2 border-b border-hairline pb-2">
                    <div class="flex flex-wrap items-baseline gap-2.5">
                      <h2 class="text-sm font-semibold text-text-primary">{group.title}</h2>
                      <span class="rf-num text-xs text-text-tertiary">
                        {group.takes.length + group.broken.length}{" "}
                        {group.takes.length + group.broken.length === 1 ? "clip" : "clips"}
                      </span>
                      <Show when={group.subtitle}>
                        <span class="text-xs text-text-secondary">{group.subtitle}</span>
                      </Show>
                    </div>
                    <Show when={group.takes.length > 0}>
                      <button
                        type="button"
                        disabled={props.interactionLocked}
                        onClick={() => props.onPlayQueue(group.takes[0].take_id, group.takes.map(t => t.take_id))}
                        class="rf-desk-only inline-flex h-7 items-center gap-1.5 rounded-md border border-hairline bg-surface-subtle px-2.5 text-xs font-medium text-text-secondary transition-colors hover:border-hairline-strong hover:bg-surface-hover hover:text-text-primary disabled:opacity-40"
                      >
                        <Play class="h-3 w-3 fill-current" aria-hidden="true" />
                        <span>Play group</span>
                      </button>
                    </Show>
                  </div>

                  <div class="rf-clip-grid grid grid-cols-1 gap-3.5 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4">
                    <For each={group.broken}>
                      {item => (
                        <BrokenGalleryCard
                          broken={item}
                          clipNumber={props.allNumbers.get(item.take_id)}
                          selected={activeBrokenId() === item.take_id}
                          locked={props.interactionLocked}
                          onActivate={() =>
                            setActiveBrokenId(prev => (prev === item.take_id ? undefined : item.take_id))
                          }
                        />
                      )}
                    </For>
                    <For each={group.takes}>
                      {take => (
                        <GalleryCard
                          take={take}
                          clipNumber={props.allNumbers.get(take.take_id) ?? 0}
                          packs={packs}
                          meta={props.meta}
                          thumbs={props.thumbs}
                          source={props.source}
                          fallbackPoster={props.posters.get(take.take_id)}
                          selected={take.take_id === c.selectedId()}
                          locked={props.interactionLocked}
                          onOpen={() =>
                            props.onOpenTake(
                              take.take_id,
                              hasSearchOrFilter() ? props.takes.map(t => t.take_id) : null,
                            )
                          }
                        />
                      )}
                    </For>
                  </div>
                </section>
              )}
            </For>
          </div>
        </Show>
      </div>
      <Show when={props.couch}>
        <footer class="rf-couch-foot" style={{ visibility: !hasClips() || hint() ? "visible" : "hidden" }}>
          <p>{hasClips() ? "The arrows choose a clip, and OK plays it. Back goes to the camera."
            : narrowed() ? "OK shows all clips. Back goes to the camera." : "OK or Back goes to the camera."}</p>
          <Show when={totalVisibleCards() > 0}>
            <p>To name, trim, tag or search clips, use the mouse and keyboard.</p>
          </Show>
        </footer>
      </Show>
    </div>
  );
}
