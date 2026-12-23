import { createSignal, createEffect, For, Show } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import type { Marker } from "../types";
import { log } from "../logger";

export interface GopSummary {
  index: number;
  pts_ms: number;
  duration_ms: number;
  size_bytes: number;
  video_frames: number;
  audio_frames: number;
  is_excluded: boolean;
}

interface Props {
  gops: GopSummary[];
  markers: Marker[];
  selectedIndex: number | null;
  rangeStart: number | null;
  rangeEnd: number | null;
  onSegmentClick: (ptsMs: number, shiftKey: boolean) => void;
  onConfirmRewind: () => void;
  onExclude: () => void;
  onInclude: () => void;
  hasRangeSelection: boolean;
  rangeHasExcluded: boolean;
  rangeHasIncluded: boolean;
}

export function GopTimeline(props: Props) {
  // Thumbnail cache: pts_ms -> data URI
  const [thumbnails, setThumbnails] = createSignal<Record<number, string>>({});

  const totalDuration = () =>
    props.gops.reduce((sum, g) => sum + g.duration_ms, 0);

  const formatMs = (ms: number) => {
    if (ms < 1000) return `${ms}ms`;
    return `${(ms / 1000).toFixed(1)}s`;
  };

  const excludedCount = () => props.gops.filter((g) => g.is_excluded).length;

  // Track which thumbnails failed so we don't retry forever
  const [failedThumbs, setFailedThumbs] = createSignal<Set<number>>(new Set());

  // Fetch thumbnails when gops change (lazy, batch of 4 at a time)
  createEffect(() => {
    const gops = props.gops;
    if (gops.length === 0) return;

    const cached = thumbnails();
    const failed = failedThumbs();
    const needed = gops
      .filter((g) => !(g.pts_ms in cached) && !failed.has(g.pts_ms))
      .map((g) => g.pts_ms);

    if (needed.length === 0) return;

    // Fetch in batches of 4
    const batch = needed.slice(0, 4);
    for (const ptsMs of batch) {
      invoke<string | null>("get_gop_thumbnail", { gopId: ptsMs })
        .then((uri) => {
          if (uri) {
            setThumbnails((prev) => ({ ...prev, [ptsMs]: uri }));
          } else {
            // Mark as failed (no thumbnail available for this GOP)
            setFailedThumbs((prev) => new Set([...prev, ptsMs]));
          }
        })
        .catch((e) => {
          log.debug("thumbnail", `fetch failed for ${ptsMs}: ${e}`);
          setFailedThumbs((prev) => new Set([...prev, ptsMs]));
        });
    }
  });

  // Check if a segment is in the selected range
  const isInRange = (ptsMs: number) => {
    const start = props.rangeStart;
    const end = props.rangeEnd;
    if (start === null) return false;
    if (end === null) return ptsMs === start;
    const lo = Math.min(start, end);
    const hi = Math.max(start, end);
    return ptsMs >= lo && ptsMs <= hi;
  };

  // Calculate marker positions as percentage of total duration
  const markerPositions = () => {
    const total = totalDuration();
    if (total === 0) return [];
    return props.markers.map((m) => ({
      id: m.id,
      percent: Math.min((m.timestamp_ms / total) * 100, 100),
      label: m.label,
      timestamp_ms: m.timestamp_ms,
    }));
  };

  return (
    <div class="w-full px-6">
      <div class="flex items-center justify-between mb-2">
        <span class="text-xs font-medium text-text-secondary">
          Buffer Timeline
        </span>
        <span class="text-xs text-text-secondary">
          {props.gops.length} segments &middot; {formatMs(totalDuration())}
          <Show when={excludedCount() > 0}>
            {" "}&middot; {excludedCount()} excluded
          </Show>
          <Show when={props.markers.length > 0}>
            {" "}&middot; {props.markers.length} marker{props.markers.length !== 1 ? "s" : ""}
          </Show>
        </span>
      </div>

      {/* Timeline container with markers overlay */}
      <div class="relative">
        {/* Hint for shift-click */}
        <Show when={props.rangeStart !== null && props.rangeEnd === null}>
          <div class="text-xs text-text-secondary mb-1">
            Shift+click another segment to select a range
          </div>
        </Show>

        {/* GOP blocks */}
        <div class="flex gap-0.5 w-full h-24 rounded-md overflow-hidden bg-surface-inset border border-border">
          <Show
            when={props.gops.length > 0}
            fallback={
              <div class="flex-1 flex items-center justify-center text-xs text-text-secondary">
                No data in buffer
              </div>
            }
          >
            <For each={props.gops}>
              {(gop) => {
                const widthPercent = () => {
                  const total = totalDuration();
                  if (total === 0) return 100 / props.gops.length;
                  return (gop.duration_ms / total) * 100;
                };

                const inRange = () => isInRange(gop.pts_ms);
                const isSelected = () => props.selectedIndex === gop.index;
                const isAfterSelected = () =>
                  props.selectedIndex !== null && gop.index > props.selectedIndex;

                const thumb = () => thumbnails()[gop.pts_ms];

                // Visual state determines the overlay class (rendered as a child div over the thumbnail)
                const overlayClass = () => {
                  if (gop.is_excluded && inRange()) {
                    return "bg-danger/40 ring-2 ring-warning ring-inset";
                  }
                  if (gop.is_excluded) {
                    return "bg-surface-inset/70";
                  }
                  if (inRange()) {
                    return "bg-accent/40 ring-2 ring-accent ring-inset";
                  }
                  if (isSelected()) {
                    return "bg-accent/40 ring-2 ring-accent ring-inset";
                  }
                  if (isAfterSelected()) {
                    return "bg-danger/30";
                  }
                  return "hover:bg-white/10";
                };

                // Base background when no thumbnail
                const baseBg = () => {
                  if (gop.is_excluded) return "bg-surface-inset";
                  return "bg-accent/20";
                };

                return (
                  <button
                    class={`relative h-full transition-all duration-100 cursor-pointer ${thumb() ? "" : baseBg()}`}
                    style={{
                      width: `${widthPercent()}%`,
                      "min-width": "24px",
                      ...(thumb()
                        ? {
                            "background-image": `url(${thumb()})`,
                            "background-size": "cover",
                            "background-position": "center",
                          }
                        : {}),
                    }}
                    onClick={(e) => props.onSegmentClick(gop.pts_ms, e.shiftKey)}
                    title={`Segment ${gop.index + 1}: ${formatMs(gop.duration_ms)}${gop.is_excluded ? " (excluded)" : ""}`}
                  >
                    {/* State overlay — semi-transparent so thumbnails stay visible */}
                    <div class={`absolute inset-0 transition-all duration-100 ${overlayClass()}`} />
                    {/* Segment label when no thumbnail */}
                    <Show when={!thumb()}>
                      <div class="absolute inset-0 flex items-center justify-center">
                        <span class="text-xs text-text-secondary/70">{gop.index + 1}</span>
                      </div>
                    </Show>
                    {/* Selection indicator — bottom border bar */}
                    <Show when={isSelected() || inRange()}>
                      <div class="absolute bottom-0 left-0 right-0 h-1 bg-accent" />
                    </Show>
                    {/* Strikethrough line for excluded segments */}
                    <Show when={gop.is_excluded}>
                      <div class="absolute inset-0 flex items-center">
                        <div class="w-full h-0.5 bg-danger/80" />
                      </div>
                    </Show>
                  </button>
                );
              }}
            </For>
          </Show>
        </div>

        {/* Marker indicators (absolute positioned over timeline) */}
        <For each={markerPositions()}>
          {(marker) => (
            <div
              class="absolute top-0 h-24 w-0.5 bg-success pointer-events-none"
              style={{ left: `${marker.percent}%` }}
              title={`Marker at ${formatMs(marker.timestamp_ms)}`}
            >
              <div class="absolute -top-1 -left-1 w-2.5 h-2.5 rounded-full bg-success border border-surface-raised" />
            </div>
          )}
        </For>
      </div>

      {/* Action buttons for selection */}
      <Show when={props.hasRangeSelection}>
        <div class="flex items-center justify-between mt-2 gap-2">
          <span class="text-xs text-text-secondary">
            {props.rangeEnd !== null ? "Range selected" : "Segment selected"}
          </span>
          <div class="flex gap-1.5">
            {/* Exclude button — only if range has non-excluded segments */}
            <Show when={props.rangeHasIncluded}>
              <button
                class="px-3 py-1 text-xs font-medium rounded bg-danger/80 text-white hover:bg-danger transition-colors"
                onClick={() => props.onExclude()}
              >
                Exclude
              </button>
            </Show>
            {/* Include button — only if range has excluded segments */}
            <Show when={props.rangeHasExcluded}>
              <button
                class="px-3 py-1 text-xs font-medium rounded bg-success/80 text-white hover:bg-success transition-colors"
                onClick={() => props.onInclude()}
              >
                Include
              </button>
            </Show>
            {/* Rewind (truncate) button */}
            <button
              class="px-3 py-1 text-xs font-medium rounded bg-warning/80 text-white hover:bg-warning transition-colors"
              onClick={() => props.onConfirmRewind()}
            >
              Truncate After
            </button>
          </div>
        </div>
      </Show>
    </div>
  );
}
