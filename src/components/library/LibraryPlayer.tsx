import { createEffect, createSignal, For, onCleanup, onMount, Show, untrack } from "solid-js";
import {
  ChevronLeft,
  ChevronRight,
  Download,
  Gauge,
  Pause,
  Play,
  Repeat,
  Scissors,
  SlidersHorizontal,
  Star,
} from "./LibraryIcons";
import { formatTimecode, type LibrarySource } from "../../lib/librarySource";
import type { ReviewPacks } from "../../lib/packs";
import { reviewMime, reviewSpeeds, type PrivateReviewController } from "../../lib/privateReview";
import { bindClipBoundary } from "../../lib/reviewPlayback";
import type { TakeMetaController } from "../../lib/takeMeta";
import type { TakeThumbsController } from "../../lib/takeThumbs";
import type { Hex } from "../../types/delayLoop";
import { MAX_MARKERS, normalizeMetaBody } from "../../types/takeMeta";
import {
  playbackToStoredMs,
  storedToPlaybackMs,
  type PlaybackItem,
} from "../../lib/playbackBuffer";
import { TakePlayer, type TakePlayerApi } from "../modules/Viewport/TakePlayer";
import { LibraryTrimBar } from "./LibraryTrimBar";

export interface SeekTarget {
  takeId: string;
  atMs: number;
  seq: number;
}

/** What the full screen needs from the player. */
export interface PlayerHandle {
  toggle: () => void;
  rewind10s: () => void;
}

export interface LibraryPlayerProps {
  /** The picture covers the whole screen. The same video element is used, so nothing loads again. */
  full: boolean;
  bindPlayer: (handle: PlayerHandle | undefined) => void;
  onProblem: (text: string) => void;
  /** Leaves the clip, for example while it still loads. */
  onLeave: () => void;
  /** The first picture of this clip is there. */
  onPicture: () => void;
  packs: ReviewPacks;
  meta: TakeMetaController;
  thumbs: TakeThumbsController;
  metaDirty: boolean;
  controller: PrivateReviewController;
  source: LibrarySource;
  mode: "watch" | "forge";
  seekTarget: () => SeekTarget | null;
  onSeekConsumed: (seq: number) => void;
  onEnterForge: (tab?: "queue" | "details" | "export") => void;
  /** Runs the step at once, or asks first about changes that are not saved. */
  beforeLeaving: (then: () => void, parts?: readonly ("details" | "trim" | "note")[]) => void;
  onPosterCaptured: (takeId: string, dataUrl: string) => void;
  exportTriggerRef?: (el: HTMLButtonElement) => void;
}

export function LibraryPlayer(props: LibraryPlayerProps) {
  const packs = props.packs;
  const c = props.controller;
  const grant = c.mediaGrant()!;
  const loadAbort = new AbortController();
  const [playbackError, setPlaybackError] = createSignal("");
  const [markNotice, setMarkNotice] = createSignal<{ text: string; isError: boolean } | null>(null);
  let blobUrl: string | undefined;
  let video: HTMLVideoElement | undefined;
  let takePlayerApi: TakePlayerApi | undefined;
  let planItems: readonly PlaybackItem[] | undefined;
  let simTimer: number | undefined;
  const [metadataReady, setMetadataReady] = createSignal(false);
  let creatorEnded = false;

  const isSynthetic = () => !!props.source.syntheticVideo;
  const creatorMedia = () =>
    !props.source.syntheticVideo ? props.source.creatorMediaForTake?.(grant.take_id) : undefined;
  const exportEnabled = () => props.source.capabilities?.exportRelease !== false;

  const current = () => !loadAbort.signal.aborted && c.mediaGrant() === grant;

  function capturePoster(el: HTMLVideoElement) {
    if (!el.videoWidth || !el.videoHeight) return;
    try {
      const canvas = document.createElement("canvas");
      const targetWidth = Math.min(360, el.videoWidth);
      const targetHeight = Math.round((el.videoHeight / el.videoWidth) * targetWidth);
      canvas.width = targetWidth;
      canvas.height = targetHeight;
      const ctx = canvas.getContext("2d");
      if (!ctx) return;
      ctx.drawImage(el, 0, 0, targetWidth, targetHeight);
      props.onPosterCaptured(grant.take_id, canvas.toDataURL("image/jpeg", 0.72));
    } catch {
      // Poster capture is best-effort and memory-only.
    }
  }

  function playbackFailed() {
    if (!current()) return;
    c.setPlaying(false);
    setPlaybackError("Could not play this clip. Choose a clip to try again.");
    props.onProblem("This clip cannot be played.");
    void c.checkAvailability();
  }

  function stopSim() {
    if (simTimer !== undefined) {
      window.clearInterval(simTimer);
      simTimer = undefined;
    }
  }

  function pauseMedia() {
    if (isSynthetic()) {
      stopSim();
      c.setPlaying(false);
      return;
    }
    if (creatorMedia()) {
      takePlayerApi?.pause();
      return;
    }
    video?.pause();
  }

  function seek(ms: number) {
    if (!current()) return;
    const clamped = Math.max(0, Math.min(grant.duration_ms, Math.round(ms)));
    if (isSynthetic()) {
      c.setCurrentTimeMs(clamped);
      return;
    }
    if (creatorMedia()) {
      creatorEnded = false;
      const target = planItems ? storedToPlaybackMs(planItems, clamped) : clamped;
      takePlayerApi?.seekMs(target);
      c.setCurrentTimeMs(clamped);
      return;
    }
    if (video) video.currentTime = clamped / 1000;
    c.setCurrentTimeMs(clamped);
  }

  async function playMedia() {
    if (!current()) return;
    if (isSynthetic()) {
      const start = c.activeStartMs();
      const end = c.activeEndMs();
      if (c.currentTimeMs() < start || c.currentTimeMs() >= end) {
        c.setCurrentTimeMs(start);
      }
      stopSim();
      c.setPlaying(true);
      let lastTick = performance.now();
      simTimer = window.setInterval(() => {
        if (!current()) {
          stopSim();
          return;
        }
        const now = performance.now();
        const delta = (now - lastTick) * c.speed();
        lastTick = now;
        const next = Math.round(c.currentTimeMs() + delta);
        const boundEnd = c.activeEndMs();
        if (next >= boundEnd) {
          stopSim();
          c.setCurrentTimeMs(boundEnd);
          c.setPlaying(false);
          void c.playbackEnded();
        } else {
          c.setCurrentTimeMs(next);
        }
      }, 60);
      return;
    }
    if (creatorMedia()) {
      if (!takePlayerApi) return;
      creatorEnded = false;
      const start = c.activeStartMs();
      const end = c.activeEndMs();
      if (c.currentTimeMs() < start || c.currentTimeMs() >= end) {
        takePlayerApi.seekMs(planItems ? storedToPlaybackMs(planItems, start) : start);
        c.setCurrentTimeMs(start);
      }
      takePlayerApi.play();
      return;
    }
    if (!video) return;
    if (video.ended || video.currentTime * 1000 < c.activeStartMs() || video.currentTime * 1000 >= c.activeEndMs()) {
      seek(c.activeStartMs());
    }
    video.playbackRate = c.speed();
    try {
      await video.play();
    } catch {
      if (current()) c.setPlaying(false);
    }
  }

  function togglePlay() {
    if (c.playing()) pauseMedia();
    else void playMedia();
  }

  function rewind10s() {
    if (!current()) return;
    const start = c.activeStartMs();
    const nowMs = !isSynthetic() && !creatorMedia() && video ? video.currentTime * 1000 : c.currentTimeMs();
    const target = Math.max(start, nowMs - 10_000);
    seek(target);
    if (!c.playing() || (!isSynthetic() && !creatorMedia() && video?.paused)) void playMedia();
  }

  const handle: PlayerHandle = { toggle: togglePlay, rewind10s };
  onMount(() => {
    props.bindPlayer(handle);
    onCleanup(() => props.bindPlayer(undefined));
  });

  const markDisabled = () =>
    props.meta.loading() ||
    props.meta.saving() ||
    props.metaDirty ||
    props.meta.isUnreadable(grant.take_id) ||
    c.savingTrim() ||
    c.exporting() ||
    packs.summaryOpen();

  async function markHighlight() {
    if (!current() || markDisabled()) return;
    setMarkNotice(null);
    const confirmed = props.meta.bodyFor(grant.take_id);
    if (confirmed.markers.length >= MAX_MARKERS) {
      setMarkNotice({ text: `Marker limit reached (${MAX_MARKERS}).`, isError: true });
      return;
    }
    const atMs = Math.max(0, Math.min(grant.duration_ms, Math.round(c.currentTimeMs())));
    if (confirmed.markers.some(m => m.kind === "highlight" && m.at_ms === atMs)) {
      setMarkNotice({ text: `Already marked at ${formatTimecode(atMs, true)}.`, isError: false });
      return;
    }
    const normalized = normalizeMetaBody(
      {
        ...confirmed,
        markers: [...confirmed.markers, { kind: "highlight", at_ms: atMs, label: "" }],
      },
      grant.duration_ms,
    );
    if (!normalized) {
      setMarkNotice({ text: "Could not mark highlight at this timestamp.", isError: true });
      return;
    }
    const ok = await props.meta.save(grant.take_id, normalized, props.meta.revisionFor(grant.take_id));
    if (!current()) return;
    if (ok) {
      setMarkNotice({ text: `Marked highlight at ${formatTimecode(atMs, true)}.`, isError: false });
    } else {
      setMarkNotice({
        text: props.meta.errorFor(grant.take_id) || "Could not save highlight.",
        isError: true,
      });
    }
  }

  createEffect(() => {
    if (c.availability() === "ready") {
      props.thumbs.ensureStrip(grant.take_id as Hex, 0);
    }
  });
  createEffect(() => {
    // Clips of RetakeForge itself keep any trim as it is.
    const frames = props.source.kind === "dvr" ? props.thumbs.indexFor(grant.take_id)?.frames : undefined;
    if (frames) untrack(() => c.setCuts(grant.take_id as Hex, frames));
  });

  onMount(() => {
    if (isSynthetic()) {
      setMetadataReady(true);
      props.onPicture();
      const pending = props.seekTarget();
      if (pending && pending.takeId === grant.take_id) {
        seek(pending.atMs);
        props.onSeekConsumed(pending.seq);
      } else {
        c.setCurrentTimeMs(c.activeStartMs());
      }
      onCleanup(() => {
        loadAbort.abort();
        stopSim();
        c.setPlaying(false);
      });
      return;
    }
    if (creatorMedia()) {
      onCleanup(() => {
        loadAbort.abort();
        takePlayerApi?.pause();
        c.setPlaying(false);
      });
      return;
    }
    const el = video!;
    const boundary = bindClipBoundary(el, c);
    createEffect(boundary.schedule);
    onCleanup(boundary.dispose);
    const once = { once: true, signal: loadAbort.signal };
    el.addEventListener("loadedmetadata", () => {
      setMetadataReady(true);
      const pending = props.seekTarget();
      if (pending && pending.takeId === grant.take_id) {
        seek(pending.atMs);
        props.onSeekConsumed(pending.seq);
      } else {
        seek(c.activeStartMs());
      }
      void playMedia();
    }, once);
    el.addEventListener("loadeddata", () => {
      props.onPicture();
      capturePoster(el);
    }, once);

    void props.source.loadMediaBlob(c.mediaUrl()!, grant.bytes, loadAbort.signal).then(blob => {
      if (!current()) return;
      if (/Linux/.test(navigator.userAgent) && typeof MediaSource !== "undefined") {
        const source = new MediaSource();
        source.addEventListener("sourceopen", () => {
          void blob.arrayBuffer().then(data => {
            if (!current()) return;
            const buffer = source.addSourceBuffer(reviewMime(data));
            buffer.addEventListener("error", playbackFailed, once);
            buffer.addEventListener("updateend", () => {
              if (current() && source.readyState === "open" && !el.error) source.endOfStream();
            }, once);
            buffer.appendBuffer(data);
          }).catch(playbackFailed);
        }, once);
        blobUrl = URL.createObjectURL(source);
      } else {
        blobUrl = URL.createObjectURL(blob);
      }
      el.src = blobUrl;
    }).catch(playbackFailed);

    onCleanup(() => {
      loadAbort.abort();
      try {
        el.pause();
        el.removeAttribute("src");
        el.load();
      } finally {
        if (blobUrl) URL.revokeObjectURL(blobUrl);
      }
    });
  });

  createEffect(() => {
    const pending = props.seekTarget();
    if (!pending || pending.takeId !== grant.take_id) return;
    if (!isSynthetic() && !metadataReady()) return;
    seek(pending.atMs);
    props.onSeekConsumed(pending.seq);
  });

  createEffect(() => {
    if (!isSynthetic() && !creatorMedia() && video) video.playbackRate = c.speed();
  });

  createEffect(() => {
    if (c.trimOpen()) return;
    const start = c.activeStartMs();
    const end = c.activeEndMs();
    if (isSynthetic()) {
      if (c.currentTimeMs() < start || c.currentTimeMs() >= end) c.setCurrentTimeMs(start);
      return;
    }
    if (creatorMedia()) {
      if (metadataReady() && (c.currentTimeMs() < start || c.currentTimeMs() >= end)) seek(start);
      return;
    }
    if (video && video.readyState && (video.currentTime * 1000 < start || video.currentTime * 1000 >= end)) {
      seek(start);
    }
  });

  onMount(() => {
    function onKeyDown(event: KeyboardEvent) {
      if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey) return;
      const target = event.target as HTMLElement | null;
      if (target?.closest('input,textarea,select,button,a,[role="tab"],[role="switch"],[contenteditable]')) return;
      if (event.code === "Space") {
        event.preventDefault();
        togglePlay();
      } else if (props.full) {
        return; // Watching in full screen never changes a clip.
      } else if ((event.key === "m" || event.key === "M") && !markDisabled()) {
        event.preventDefault();
        void markHighlight();
      } else if (props.mode === "forge" && !c.savingTrim() && !c.exporting() && !packs.summaryOpen()) {
        if (event.key === "i" || event.key === "I") {
          event.preventDefault();
          if (!c.trimOpen()) c.toggleTrim();
          pauseMedia();
          c.setInAtCurrent(video);
        } else if (event.key === "o" || event.key === "O") {
          event.preventDefault();
          if (!c.trimOpen()) c.toggleTrim();
          pauseMedia();
          c.setOutAtCurrent(video);
        }
      }
    }
    window.addEventListener("keydown", onKeyDown);
    onCleanup(() => window.removeEventListener("keydown", onKeyDown));
  });

  return (
    <div class="flex min-h-0 flex-1 flex-col gap-2 lg:gap-3">
      <div
        class={props.full
          ? "rf-full-picture"
          : "relative flex min-h-24 flex-1 items-center justify-center overflow-hidden rounded-xl border border-hairline bg-surface-raised"}
      >
        <Show
          when={!isSynthetic()}
          fallback={
            <div
              class="flex h-full w-full flex-col items-center justify-center gap-3 bg-surface-inset p-6 text-center"
              onClick={togglePlay}
            >
              <div class="rf-num text-3xl font-semibold tracking-tight text-text-primary">
                {formatTimecode(c.currentTimeMs(), true)}
              </div>
              <div class="rf-num text-xs text-text-secondary">
                {formatTimecode(c.activeStartMs(), true)} – {formatTimecode(c.activeEndMs(), true)}
              </div>
              <div class="text-[11px] text-text-tertiary">
                {c.playing() ? `Playing at ${c.speed()}x` : "Paused"}
              </div>
            </div>
          }
        >
          <Show
            when={creatorMedia()}
            fallback={
              <video
                ref={el => (video = el)}
                class={`h-full w-full object-contain ${props.full ? "" : "bg-surface"}`}
                playsinline
                disablepictureinpicture
                disableremoteplayback
                muted={c.selectedTake()?.audio_origin === "synthetic_silence"}
                aria-label="Saved clip"
                onContextMenu={event => event.preventDefault()}
                onClick={togglePlay}
                onPlay={() => { if (current()) c.setPlaying(true); }}
                onPause={() => { if (current()) c.setPlaying(false); }}
                onError={playbackFailed}
              />
            }
          >
            {media => (
              <div
                class="h-full w-full"
                onClick={event => {
                  if (!(event.target as HTMLElement | null)?.closest("button")) togglePlay();
                }}
              >
                <TakePlayer
                  firstSeq={media().firstSeq}
                  lastSeq={media().lastSeq}
                  durationMs={media().durationMs}
                  takeName={media().name}
                  playbackRate={c.speed()}
                  startPaused={false}
                  onCancel={props.onLeave}
                  cancelLabel="Back"
                  onPlan={items => {
                    if (!current()) return;
                    planItems = items;
                    const at = c.currentTimeMs();
                    const target = storedToPlaybackMs(items, at);
                    if (at > 0 && target !== at && takePlayerApi) {
                      takePlayerApi.seekMs(target);
                    }
                  }}
                  ready={api => {
                    takePlayerApi = api;
                    queueMicrotask(() => {
                      if (!current()) return;
                      setMetadataReady(true);
                      const pending = props.seekTarget();
                      if (pending && pending.takeId === grant.take_id) {
                        seek(pending.atMs);
                        props.onSeekConsumed(pending.seq);
                      } else if (c.activeStartMs() > 0) {
                        seek(c.activeStartMs());
                      }
                      api.play();
                    });
                  }}
                  onTime={ms => {
                    if (!current()) return;
                    const rounded = Math.round(planItems ? playbackToStoredMs(planItems, ms) : ms);
                    const end = c.activeEndMs();
                    if (c.playing() && !creatorEnded && rounded >= end) {
                      creatorEnded = true;
                      takePlayerApi?.pause();
                      c.setCurrentTimeMs(end);
                      c.setPlaying(false);
                      void c.playbackEnded();
                      return;
                    }
                    c.setCurrentTimeMs(Math.max(0, Math.min(grant.duration_ms, rounded)));
                  }}
                  onState={state => {
                    if (!current()) return;
                    if (state === "playing") {
                      creatorEnded = false;
                      c.setPlaying(true);
                    } else if (state === "paused") {
                      c.setPlaying(false);
                    } else if (state === "ended") {
                      if (!creatorEnded) {
                        creatorEnded = true;
                        c.setCurrentTimeMs(c.activeEndMs());
                        c.setPlaying(false);
                        void c.playbackEnded();
                      }
                    } else if (state === "error") {
                      c.setPlaying(false);
                    }
                  }}
                />
              </div>
            )}
          </Show>
        </Show>

        <Show when={c.speed() !== 1 && !props.full}>
          <span class="rf-num rf-media-edge pointer-events-none absolute right-3 top-3 rounded-md bg-media-chip px-2 py-0.5 text-xs font-medium text-media-text backdrop-blur-sm">
            {c.speed()}x
          </span>
        </Show>
      </div>

      <Show when={playbackError()}>
        <p role="alert" class="rounded-lg border border-danger/40 bg-surface-raised px-3 py-2 text-xs text-danger">
          {playbackError()}
        </p>
      </Show>

      <Show when={markNotice()}>
        {notice => (
          <p
            role={notice().isError ? "alert" : "status"}
            class={`rounded-lg border px-3 py-1.5 text-xs ${
              notice().isError
                ? "border-danger/40 bg-surface-raised text-danger"
                : "border-hairline bg-surface-raised text-text-secondary"
            }`}
          >
            {notice().text}
          </p>
        )}
      </Show>

      <div inert={props.full} class="shrink-0 divide-y divide-hairline rounded-xl border border-hairline bg-surface-raised">
        <div class="px-3 py-2 lg:px-3.5 lg:py-3">
          <LibraryTrimBar
            controller={c}
            durationMs={grant.duration_ms}
            disabled={c.savingTrim() || c.exporting() || packs.summaryOpen()}
            editable={props.mode === "forge"}
            approximate={props.source.kind === "dvr"}
            stripTiles={props.thumbs.stripTilesFor(grant.take_id)}
            markers={props.meta.bodyFor(grant.take_id).markers}
            onSelectMarker={seek}
            onSeek={seek}
            onPause={pauseMedia}
            onSetInAtCurrent={() => {
              pauseMedia();
              c.setInAtCurrent(video);
            }}
            onSetOutAtCurrent={() => {
              pauseMedia();
              c.setOutAtCurrent(video);
            }}
          />
        </div>

        <div
          class="flex flex-wrap items-center gap-2 px-3 py-2"
          role="group"
          aria-label="Playback"
        >
        <div class="flex items-center gap-1">
          <button
            type="button"
            disabled={!c.hasPrev() || c.navigationDisabled()}
            onClick={c.prevTake}
            class="inline-flex h-8 items-center gap-1 rounded-lg border border-hairline bg-surface-subtle px-2.5 text-xs font-medium text-text-primary hover:border-hairline-strong hover:bg-surface-hover disabled:opacity-35"
          >
            <ChevronLeft class="h-3.5 w-3.5" aria-hidden="true" />
            <span>Previous</span>
          </button>

          <button
            type="button"
            onClick={togglePlay}
            class="inline-flex h-8 min-w-22 items-center justify-center gap-1.5 rounded-lg border border-hairline-strong bg-surface-active px-3 text-xs font-semibold text-text-primary hover:bg-surface-hover"
          >
            <Show when={c.playing()} fallback={<Play class="h-3.5 w-3.5 fill-current" aria-hidden="true" />}>
              <Pause class="h-3.5 w-3.5 fill-current" aria-hidden="true" />
            </Show>
            <span>{c.playing() ? "Pause" : "Play"}</span>
          </button>

          <button
            type="button"
            disabled={!c.hasNext() || c.navigationDisabled()}
            onClick={c.nextTake}
            class="inline-flex h-8 items-center gap-1 rounded-lg border border-hairline bg-surface-subtle px-2.5 text-xs font-medium text-text-primary hover:border-hairline-strong hover:bg-surface-hover disabled:opacity-35"
          >
            <span>Next</span>
            <ChevronRight class="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        </div>

        <div
          class="inline-flex items-center gap-0.5 rounded-lg bg-surface-subtle p-0.5"
          role="group"
          aria-label="Playback speed"
        >
          <Gauge class="mx-1.5 h-3.5 w-3.5 text-text-tertiary" aria-hidden="true" />
          <For each={reviewSpeeds}>
            {speed => (
              <button
                type="button"
                aria-pressed={c.speed() === speed}
                onClick={() => c.setSpeed(speed)}
                class="rf-num rounded-md px-2 py-1 text-xs font-medium text-text-secondary hover:text-text-primary aria-pressed:bg-surface-active aria-pressed:text-text-primary"
              >
                {speed}x
              </button>
            )}
          </For>
        </div>

        <label class="inline-flex h-8 items-center gap-2 rounded-lg bg-surface-subtle px-2.5 text-xs text-text-secondary">
          <Repeat class="h-3.5 w-3.5 text-text-tertiary" aria-hidden="true" />
          <input
            type="checkbox"
            disabled={packs.editorOpen() || props.metaDirty}
            checked={c.autoAdvance()}
            onChange={e => c.setAutoAdvance(e.currentTarget.checked)}
            class="accent-accent"
          />
          <span>{packs.editorOpen() || props.metaDirty ? "Auto-next paused" : "Auto-next"}</span>
        </label>

        <div class="ml-auto flex flex-wrap items-center gap-1.5">
          <button
            type="button"
            disabled={markDisabled()}
            title={props.metaDirty ? "Save or discard the clip details first." : undefined}
            onClick={() => void markHighlight()}
            class="inline-flex h-8 items-center gap-1.5 rounded-lg border border-hairline bg-surface-subtle px-2.5 text-xs font-medium text-text-primary hover:border-hairline-strong hover:bg-surface-hover disabled:opacity-35"
          >
            <Star class="h-3.5 w-3.5 text-text-primary" aria-hidden="true" />
            <span>Mark</span>
          </button>

          <button
            type="button"
            aria-pressed={props.mode === "forge" && c.trimOpen()}
            disabled={c.savingTrim() || c.exporting() || packs.summaryOpen()}
            onClick={() => {
              if (props.mode !== "forge") {
                props.onEnterForge("details");
                if (!c.trimOpen()) c.toggleTrim();
              } else if (c.hasUnsavedTrim()) {
                props.beforeLeaving(() => {}, ["trim"]); // Either answer closes the trim.
              } else {
                c.toggleTrim();
              }
            }}
            class="inline-flex h-8 items-center gap-1.5 rounded-lg border border-hairline bg-surface-subtle px-2.5 text-xs font-medium text-text-primary hover:border-hairline-strong hover:bg-surface-hover aria-pressed:border-trim/50 aria-pressed:text-trim disabled:opacity-35"
          >
            <Scissors class="h-3.5 w-3.5" aria-hidden="true" />
            <span>Trim</span>
          </button>

          <Show when={exportEnabled()}>
            <button
              ref={el => props.exportTriggerRef?.(el)}
              type="button"
              aria-expanded={!!c.preparedExport()}
              disabled={
                packs.summaryOpen() ||
                !c.selectedTake() ||
                props.meta.saving() ||
                c.savingTrim() ||
                c.preparingExport() ||
                !!c.preparedExport() ||
                c.exporting()
              }
              onClick={() => {
                if (props.meta.saving()) return;
                pauseMedia();
                props.beforeLeaving(() => {
                  props.onEnterForge("export");
                  void c.prepareExport();
                });
              }}
              class="inline-flex h-8 items-center gap-1.5 rounded-lg border border-hairline-strong bg-surface-subtle px-2.5 text-xs font-medium text-text-primary hover:bg-surface-hover disabled:opacity-35"
            >
              <Download class="h-3.5 w-3.5" aria-hidden="true" />
              <span>{c.preparingExport() ? "Preparing…" : "Export"}</span>
            </button>
          </Show>

          <For each={packs.active()}>
            {slot => (
              <button
                type="button"
                aria-expanded={slot.drawerOpen()}
                disabled={slot.locked()}
                title={slot.locked() && c.hasUnsavedTrim() ? "Save or discard your trim first." : undefined}
                onClick={event => {
                  props.onEnterForge("details");
                  slot.toggleDrawer(event.currentTarget);
                }}
                class="inline-flex h-8 items-center gap-1.5 rounded-lg border border-hairline bg-surface-subtle px-2.5 text-xs font-medium text-text-primary hover:border-hairline-strong hover:bg-surface-hover aria-expanded:border-accent-border aria-expanded:bg-accent-soft aria-expanded:text-accent-text disabled:opacity-35"
              >
                <SlidersHorizontal class="h-3.5 w-3.5" aria-hidden="true" />
                <span>{slot.pack.action}</span>
              </button>
            )}
          </For>
        </div>
        </div>
      </div>
    </div>
  );
}
