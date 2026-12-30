import { createMemo, createSignal, For, Show } from "solid-js";
import { Check, ChevronLeft, ChevronRight, RotateCcw, Scissors, X } from "./LibraryIcons";
import { formatSeconds, formatTimecode, markerKindLabel } from "../../lib/librarySource";
import type { PrivateReviewController } from "../../lib/privateReview";
import type { StripTileView } from "../../lib/takeThumbs";
import type { MarkerDto } from "../../types/takeMeta";
import { markerDotClass } from "./LibraryMetaEditor";

export interface LibraryTrimBarProps {
  controller: PrivateReviewController;
  durationMs: number;
  disabled: boolean;
  editable: boolean;
  /** This library can only cut at certain pictures, so a trim is not exact until these are known. */
  approximate: boolean;
  stripTiles?: readonly StripTileView[];
  markers?: readonly MarkerDto[];
  onSelectMarker?: (atMs: number) => void;
  onSeek: (ms: number) => void;
  onPause: () => void;
  onSetInAtCurrent: () => void;
  onSetOutAtCurrent: () => void;
}

export function LibraryTrimBar(props: LibraryTrimBarProps) {
  const c = props.controller;
  const [dragging, setDragging] = createSignal<"in" | "out" | "playhead" | null>(null);
  const [hoveredMarkerMs, setHoveredMarkerMs] = createSignal<number | null>(null);
  let activePointerId: number | null = null;
  let trackRef!: HTMLDivElement;

  const startMs = () => (props.editable && c.trimOpen() ? c.draftStartMs() : c.activeStartMs());
  const endMs = () => (props.editable && c.trimOpen() ? c.draftEndMs() : c.activeEndMs());
  const isTrimmed = () => startMs() > 0 || endMs() < props.durationMs;
  const keptMs = () => Math.max(0, endMs() - startMs());

  const pct = (ms: number) =>
    props.durationMs > 0 ? Math.max(0, Math.min(100, (ms / props.durationMs) * 100)) : 0;
  const startPct = () => pct(startMs());
  const endPct = () => pct(endMs());
  const playheadPct = () => pct(c.currentTimeMs());

  const rulerTicks = createMemo(() => {
    const totalSec = Math.max(1, props.durationMs / 1000);
    const step = totalSec <= 10 ? 1 : totalSec <= 30 ? 2 : 5;
    const ticks: { sec: number; leftPct: number; showLabel: boolean; isOrigin: boolean }[] = [];
    for (let s = 0; s <= Math.floor(totalSec); s += step) {
      const left = ((s * 1000) / Math.max(1, props.durationMs)) * 100;
      const showLabel = s === 0 || (left >= 9 && left <= 90);
      ticks.push({ sec: s, leftPct: left, showLabel, isOrigin: s === 0 });
    }
    return ticks;
  });

  // Honest proportional spans: each real decoded keyframe occupies [start_ms, next.start_ms)
  // with zero duplicated images and 1px keyframe boundary seams.
  const tileSpans = createMemo(() => {
    const raw = props.stripTiles ?? [];
    if (!raw.length || props.durationMs <= 0) return [];
    return raw.map((tile, i) => {
      const nextStart = i + 1 < raw.length ? raw[i + 1].start_ms : props.durationMs;
      const leftPct = i === 0 ? 0 : pct(tile.start_ms);
      const rightPct = pct(Math.max(tile.end_ms, nextStart));
      return {
        ...tile,
        leftPct,
        widthPct: Math.max(0.5, rightPct - leftPct),
      };
    });
  });

  function clientXToMs(clientX: number): number {
    const rect = trackRef.getBoundingClientRect();
    if (rect.width <= 0) return 0;
    const ratio = Math.max(0, Math.min(1, (clientX - rect.left) / rect.width));
    return Math.round(ratio * props.durationMs);
  }

  function ensureTrimOpen() {
    if (props.editable && !c.trimOpen() && !props.disabled) c.toggleTrim();
  }

  function beginDrag(kind: "in" | "out" | "playhead", event: PointerEvent) {
    if (props.disabled) return;
    if (kind !== "playhead" && !props.editable) return;
    event.preventDefault();
    event.stopPropagation();
    activePointerId = event.pointerId;
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
    if (kind !== "playhead") ensureTrimOpen();
    props.onPause();
    setDragging(kind);
    applyDrag(kind, event.clientX);
  }

  function applyDrag(kind: "in" | "out" | "playhead", clientX: number) {
    const ms = clientXToMs(clientX);
    if (kind === "playhead") {
      props.onSeek(ms);
    } else if (kind === "in") {
      c.setDraftStartMs(ms);
      props.onSeek(c.draftStartMs());
    } else {
      c.setDraftEndMs(ms);
      props.onSeek(c.draftEndMs());
    }
  }

  function moveDrag(event: PointerEvent) {
    const kind = dragging();
    if (!kind || event.pointerId !== activePointerId) return;
    event.stopPropagation();
    applyDrag(kind, event.clientX);
  }

  function endDrag(event: PointerEvent) {
    if (!dragging() || event.pointerId !== activePointerId) return;
    event.stopPropagation();
    setDragging(null);
    activePointerId = null;
    if ((event.currentTarget as HTMLElement).hasPointerCapture(event.pointerId)) {
      (event.currentTarget as HTMLElement).releasePointerCapture(event.pointerId);
    }
  }

  function adjustEdge(edge: "in" | "out", deltaMs: number) {
    if (props.disabled || !props.editable) return;
    ensureTrimOpen();
    props.onPause();
    if (edge === "in") {
      c.nudgeStart(deltaMs);
      props.onSeek(c.draftStartMs());
    } else {
      c.nudgeEnd(deltaMs);
      props.onSeek(c.draftEndMs());
    }
  }

  /** Moves an edge by half a second, or to the next place where the video can be cut. It says how far that is. */
  function StepButton(step: { edge: "in" | "out"; deltaMs: number }) {
    const byMs = () => c.nudgeStep(step.edge === "in" ? "start" : "end", step.deltaMs);
    const seconds = () => (byMs() || Math.abs(step.deltaMs)) / 1000;
    const text = () => String(Number(seconds().toFixed(1)));
    return (
      <button
        type="button"
        disabled={props.disabled || !byMs()}
        aria-label={`Move ${step.edge === "in" ? "In" : "Out"} ${step.deltaMs < 0 ? "earlier" : "later"} by ${text()} ${text() === "1" ? "second" : "seconds"}`}
        onClick={() => adjustEdge(step.edge, step.deltaMs)}
        class="rf-num inline-flex h-7 w-[3.25rem] items-center justify-center rounded-md border border-hairline bg-surface-subtle text-[11px] text-text-secondary hover:bg-surface-hover hover:text-text-primary disabled:opacity-40"
      >
        {step.deltaMs < 0 ? "-" : "+"}{text()}s
      </button>
    );
  }

  return (
    <div class="space-y-2 select-none">
      <div class="relative h-5 w-full" aria-hidden="true">
        <For each={rulerTicks()}>
          {tick => (
            <div class="absolute bottom-0 top-0" style={{ left: `${tick.leftPct}%` }}>
              <Show when={tick.showLabel}>
                <span
                  class={`rf-num absolute top-0 text-[10px] leading-none text-text-tertiary ${
                    tick.isOrigin ? "translate-x-0" : "-translate-x-1/2"
                  }`}
                >
                  {formatTimecode(tick.sec * 1000, false)}
                </span>
              </Show>
              <span class="absolute bottom-0 h-1.5 w-px bg-hairline-strong" />
            </div>
          )}
        </For>
      </div>

      {/* Sibling interaction layers over one shared time coordinate (never nested buttons in slider) */}
      <div ref={trackRef} class="relative h-12 w-full">
        <div
          role="slider"
          tabIndex={0}
          aria-label="Clip timeline"
          aria-disabled={props.disabled ? "true" : undefined}
          aria-valuemin={0}
          aria-valuemax={props.durationMs}
          aria-valuenow={c.currentTimeMs()}
          aria-valuetext={`${formatTimecode(c.currentTimeMs(), true)} of ${formatTimecode(props.durationMs, true)}`}
          onPointerDown={e => beginDrag("playhead", e)}
          onPointerMove={moveDrag}
          onPointerUp={endDrag}
          onPointerCancel={endDrag}
          onLostPointerCapture={endDrag}
          onKeyDown={e => {
            if (props.disabled) return;
            if (e.key === "ArrowLeft") {
              e.preventDefault();
              props.onSeek(Math.max(0, c.currentTimeMs() - 500));
            } else if (e.key === "ArrowRight") {
              e.preventDefault();
              props.onSeek(Math.min(props.durationMs, c.currentTimeMs() + 500));
            } else if (e.key === "Home") {
              e.preventDefault();
              props.onSeek(startMs());
            } else if (e.key === "End") {
              e.preventDefault();
              props.onSeek(endMs());
            }
          }}
          class="rf-media-edge relative h-full w-full cursor-pointer overflow-hidden rounded-lg bg-media-hold"
        >
          {/* Real decoded keyframe filmstrip tiles */}
          <div class="pointer-events-none absolute inset-0" data-filmstrip-tiles="">
            <For each={tileSpans()}>
              {(tile, idx) => (
                <div
                  class="absolute bottom-0 top-0 overflow-hidden bg-media-hold"
                  style={{ left: `${tile.leftPct}%`, width: `${tile.widthPct}%` }}
                >
                  <Show when={tile.src}>
                    {src => (
                      <img
                        src={src()}
                        alt=""
                        decoding="async"
                        draggable={false}
                        data-strip-gop={tile.gop}
                        class="h-full w-full object-cover"
                      />
                    )}
                  </Show>
                  <Show when={idx() > 0}>
                    <span class="absolute bottom-0 left-0 top-0 w-px bg-media-seam" />
                  </Show>
                </div>
              )}
            </For>
          </div>

          <Show when={isTrimmed()}>
            <div
              class="pointer-events-none absolute bottom-0 left-0 top-0 bg-media-dim"
              style={{ width: `${startPct()}%` }}
            />
            <div
              class="pointer-events-none absolute bottom-0 right-0 top-0 bg-media-dim"
              style={{ width: `${Math.max(0, 100 - endPct())}%` }}
            />
            <div
              class="rf-media-halo pointer-events-none absolute top-0 h-0.5 bg-media-rail"
              style={{
                left: `${startPct()}%`,
                width: `${Math.max(0, endPct() - startPct())}%`,
              }}
            />
            <div
              class="rf-media-halo pointer-events-none absolute bottom-0 h-0.5 bg-media-rail"
              style={{
                left: `${startPct()}%`,
                width: `${Math.max(0, endPct() - startPct())}%`,
              }}
            />
          </Show>

          <Show when={hoveredMarkerMs() !== null}>
            <div
              class="rf-media-halo pointer-events-none absolute bottom-0 top-0 z-10 w-px -translate-x-1/2 bg-media-playhead/80"
              style={{ left: `${pct(hoveredMarkerMs()!)}%` }}
            />
          </Show>

          <div
            class="rf-media-playhead-glow pointer-events-none absolute bottom-0 top-0 z-20 w-0.5 -translate-x-1/2 bg-media-playhead"
            style={{ left: `${playheadPct()}%` }}
          >
            <span class="rf-media-halo absolute -top-0.5 left-1/2 h-2 w-2 -translate-x-1/2 rounded-full bg-media-playhead" />
          </div>
        </div>

        <Show when={props.editable}>
          <button
            type="button"
            disabled={props.disabled}
            aria-label="Trim In handle"
            data-own-arrows="true"
            onPointerDown={e => beginDrag("in", e)}
            onPointerMove={moveDrag}
            onPointerUp={endDrag}
            onPointerCancel={endDrag}
            onLostPointerCapture={endDrag}
            onKeyDown={e => {
              if (e.key === "ArrowLeft") {
                e.preventDefault();
                adjustEdge("in", -500);
              } else if (e.key === "ArrowRight") {
                e.preventDefault();
                adjustEdge("in", 500);
              }
            }}
            style={{ left: `${startPct()}%` }}
            class="group/h absolute bottom-0 top-0 z-10 flex w-6 -translate-x-1/2 cursor-ew-resize items-center justify-center disabled:opacity-40"
          >
            <span
              class={`rf-media-halo flex h-full items-center justify-center rounded-l-md transition-[width,background-color] ${
                isTrimmed() || dragging() === "in"
                  ? "w-3.5 bg-media-rail text-surface"
                  : "w-1.5 bg-media-playhead/85 text-surface group-hover/h:w-3.5 group-hover/h:bg-media-rail group-focus-visible/h:w-3.5"
              }`}
            >
              <ChevronLeft
                class={`h-3 w-3 ${isTrimmed() || dragging() === "in" ? "opacity-100" : "opacity-0 group-hover/h:opacity-100"}`}
                aria-hidden="true"
              />
            </span>
          </button>

          <button
            type="button"
            disabled={props.disabled}
            aria-label="Trim Out handle"
            data-own-arrows="true"
            onPointerDown={e => beginDrag("out", e)}
            onPointerMove={moveDrag}
            onPointerUp={endDrag}
            onPointerCancel={endDrag}
            onLostPointerCapture={endDrag}
            onKeyDown={e => {
              if (e.key === "ArrowLeft") {
                e.preventDefault();
                adjustEdge("out", -500);
              } else if (e.key === "ArrowRight") {
                e.preventDefault();
                adjustEdge("out", 500);
              }
            }}
            style={{ left: `${endPct()}%` }}
            class="group/h absolute bottom-0 top-0 z-10 flex w-6 -translate-x-1/2 cursor-ew-resize items-center justify-center disabled:opacity-40"
          >
            <span
              class={`rf-media-halo flex h-full items-center justify-center rounded-r-md transition-[width,background-color] ${
                isTrimmed() || dragging() === "out"
                  ? "w-3.5 bg-media-rail text-surface"
                  : "w-1.5 bg-media-playhead/85 text-surface group-hover/h:w-3.5 group-hover/h:bg-media-rail group-focus-visible/h:w-3.5"
              }`}
            >
              <ChevronRight
                class={`h-3 w-3 ${isTrimmed() || dragging() === "out" ? "opacity-100" : "opacity-0 group-hover/h:opacity-100"}`}
                aria-hidden="true"
              />
            </span>
          </button>
        </Show>
      </div>

      {/* Dedicated marker pin lane below the filmstrip (zero collision with ruler or trim handles) */}
      <Show when={(props.markers?.length ?? 0) > 0}>
        <div role="group" class="relative h-4 w-full" aria-label="Clip markers">
          <For each={props.markers}>
            {marker => {
              const outside = () =>
                isTrimmed() && !c.trimOpen() && (marker.at_ms < startMs() || marker.at_ms > endMs());
              return (
                <button
                  type="button"
                  disabled={outside()}
                  aria-label={`Jump to ${markerKindLabel(marker.kind)} at ${formatTimecode(marker.at_ms, true)}${marker.label ? `, ${marker.label}` : ""}${outside() ? ", outside trimmed range" : ""}`}
                  title={`${markerKindLabel(marker.kind)} at ${formatTimecode(marker.at_ms, true)}${marker.label ? `: ${marker.label}` : ""}${outside() ? " (outside trimmed range)" : ""}`}
                  onPointerEnter={() => setHoveredMarkerMs(marker.at_ms)}
                  onPointerLeave={() => setHoveredMarkerMs(null)}
                  onFocus={() => setHoveredMarkerMs(marker.at_ms)}
                  onBlur={() => setHoveredMarkerMs(null)}
                  onClick={() => {
                    if (!outside()) props.onSelectMarker?.(marker.at_ms);
                  }}
                  style={{ left: `${pct(marker.at_ms)}%` }}
                  class={`group/pin absolute top-0 flex h-4 w-4 -translate-x-1/2 items-center justify-center ${
                    outside() ? "cursor-not-allowed opacity-35" : ""
                  }`}
                >
                  <span
                    class={`h-2 w-2 ring-1 ring-surface transition-transform group-hover/pin:scale-125 ${markerDotClass(marker.kind)}`}
                  />
                </button>
              );
            }}
          </For>
        </div>
      </Show>

      <div class="flex flex-col gap-1.5 text-xs">
        <div class="rf-num flex flex-wrap items-baseline gap-2">
          <span class="font-semibold text-text-primary">
            {isTrimmed() ? formatSeconds(keptMs()) : `Full clip, ${formatSeconds(props.durationMs)}`}
          </span>
          <Show when={isTrimmed()}>
            <span class="text-text-secondary">
              of {formatSeconds(props.durationMs)}
            </span>
            <span class="text-trim">
              {formatTimecode(startMs(), true)} – {formatTimecode(endMs(), true)}
            </span>
          </Show>
        </div>

        <Show when={props.editable}>
          <div class="flex flex-wrap items-center gap-1.5">
            <button
              type="button"
              disabled={props.disabled}
              onClick={() => {
                ensureTrimOpen();
                props.onSetInAtCurrent();
              }}
              class="inline-flex h-7 items-center gap-1 rounded-md border border-hairline bg-surface-subtle px-2 text-xs font-medium text-text-primary hover:border-hairline-strong hover:bg-surface-hover disabled:opacity-40"
            >
              <Scissors class="h-3 w-3 text-trim" aria-hidden="true" />
              <span>Set In</span>
            </button>
            <StepButton edge="in" deltaMs={-500} />
            <StepButton edge="in" deltaMs={500} />

            <button
              type="button"
              disabled={props.disabled}
              onClick={() => {
                ensureTrimOpen();
                props.onSetOutAtCurrent();
              }}
              class="ml-1 inline-flex h-7 items-center gap-1 rounded-md border border-hairline bg-surface-subtle px-2 text-xs font-medium text-text-primary hover:border-hairline-strong hover:bg-surface-hover disabled:opacity-40"
            >
              <Scissors class="h-3 w-3 text-trim" aria-hidden="true" />
              <span>Set Out</span>
            </button>
            <StepButton edge="out" deltaMs={-500} />
            <StepButton edge="out" deltaMs={500} />

            <div class="ml-auto flex items-center gap-1.5">
              <Show when={c.trimOpen() && c.hasUnsavedTrim()}>
                <button
                  type="button"
                  disabled={props.disabled || c.draftEndMs() - c.draftStartMs() < c.minTrimMs()}
                  onClick={c.saveTrim}
                  class="inline-flex h-7 items-center gap-1 rounded-md bg-accent px-2.5 text-xs font-semibold text-accent-contrast hover:bg-accent-hover disabled:opacity-40"
                >
                  <Check class="h-3.5 w-3.5" aria-hidden="true" />
                  <span>{c.savingTrim() ? "Saving…" : "Save trim"}</span>
                </button>
                <button
                  type="button"
                  disabled={props.disabled}
                  onClick={c.toggleTrim}
                  class="inline-flex h-7 items-center gap-1 rounded-md border border-hairline bg-surface-subtle px-2 text-xs font-medium text-text-secondary hover:bg-surface-hover hover:text-text-primary disabled:opacity-40"
                >
                  <X class="h-3 w-3" aria-hidden="true" />
                  <span>Discard</span>
                </button>
              </Show>

              <Show when={c.selectedTake()?.trimmed}>
                <button
                  type="button"
                  disabled={props.disabled}
                  onClick={c.resetTrim}
                  class="inline-flex h-7 items-center gap-1 rounded-md border border-hairline bg-surface-subtle px-2 text-xs font-medium text-text-secondary hover:bg-surface-hover hover:text-text-primary disabled:opacity-40"
                >
                  <RotateCcw class="h-3 w-3" aria-hidden="true" />
                  <span>Reset</span>
                </button>
              </Show>
            </div>
          </div>
        </Show>
      </div>

      <Show when={props.editable && c.trimOpen()}>
        <p class="text-[11px] text-text-tertiary">
          {props.approximate && (c.trimIsExact() ? "The handles stop where the video can be cut. " : "The start and the end can still move a little when you save. ")}
          The original clip stays private and unchanged.
        </p>
      </Show>

      <Show when={c.trimError()}>
        <p role="alert" data-rf-trim-error="true" class="rounded-lg border border-danger/40 bg-surface-subtle px-2.5 py-1.5 text-xs text-danger">
          {c.trimError()}
        </p>
      </Show>
    </div>
  );
}
