/**
 * SegmentTimeline: segment/take-aware timeline view.
 *
 * Renders segments as cards with take rows inside.
 * Supports HV (horizontal segments, vertical takes),
 * VH (vertical segments, horizontal takes), and VV layouts.
 *
 * Layout conventions:
 * - Segments are the primary axis
 * - Playback-first interaction
 * - Conservative padding
 * - Segments are unlabeled by default and auto-numbered
 */

import { For, Show, createSignal } from "solid-js";
import type { Take, TakeState, LayoutOrientation } from "../types";
import { useSession } from "../stores/sessionStore";

interface SegmentTimelineProps {
  orientation: LayoutOrientation;
}

const TAKE_STATE_COLORS: Record<TakeState, string> = {
  Active: "bg-accent",
  Superseded: "bg-text-secondary",
  Alternative: "bg-accent/50",
  Discarded: "bg-danger/60",
  Abandoned: "bg-text-secondary/30",
};

const TAKE_STATE_LABELS: Record<TakeState, string> = {
  Active: "",
  Superseded: "sup",
  Alternative: "alt",
  Discarded: "X",
  Abandoned: "—",
};

export function SegmentTimeline(props: SegmentTimelineProps) {
  const { session, segmentLabel, setTakeState, renameSegment } = useSession();
  const [editingSegmentId, setEditingSegmentId] = createSignal<number | null>(null);
  const [editLabel, setEditLabel] = createSignal("");

  // Layout classes based on orientation
  const segmentListClass = () => {
    switch (props.orientation) {
      case "HV": return "flex flex-row overflow-x-auto gap-2 p-2";
      case "VH": return "flex flex-col overflow-y-auto gap-2 p-2";
      case "VV": return "flex flex-col overflow-y-auto gap-2 p-2";
    }
  };

  const takeListClass = () => {
    switch (props.orientation) {
      case "HV": return "flex flex-col gap-1";
      case "VH": return "flex flex-row gap-1 overflow-x-auto";
      case "VV": return "flex flex-col gap-1";
    }
  };

  const segmentCardClass = () => {
    switch (props.orientation) {
      case "HV": return "min-w-[200px] max-w-[300px] flex-shrink-0";
      case "VH": return "w-full";
      case "VV": return "w-full";
    }
  };

  function startRename(segmentId: number, currentLabel: string) {
    setEditingSegmentId(segmentId);
    setEditLabel(currentLabel);
  }

  function commitRename(segmentId: number) {
    const label = editLabel().trim();
    renameSegment(segmentId, label || null);
    setEditingSegmentId(null);
  }

  return (
    <div class={segmentListClass()}>
      <For each={session.segments}>
        {(segment) => (
          <div class={`${segmentCardClass()} bg-surface-raised rounded-lg border border-border`}>
            {/* Segment Header */}
            <div class="flex items-center justify-between px-3 py-1.5 border-b border-border">
              <Show
                when={editingSegmentId() !== segment.id}
                fallback={
                  <input
                    type="text"
                    value={editLabel()}
                    onInput={(e) => setEditLabel(e.currentTarget.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") commitRename(segment.id);
                      if (e.key === "Escape") setEditingSegmentId(null);
                    }}
                    onBlur={() => commitRename(segment.id)}
                    class="bg-transparent border-b border-accent text-text-primary text-sm w-full outline-none"
                    autofocus
                  />
                }
              >
                <span
                  class="text-sm font-medium text-text-primary cursor-pointer"
                  onDblClick={() => startRename(segment.id, segmentLabel(segment))}
                  title="Double-click to rename"
                >
                  {segmentLabel(segment)}
                </span>
              </Show>
              <span class="text-xs text-text-secondary ml-2">
                {segment.takes.length} take{segment.takes.length !== 1 ? "s" : ""}
              </span>
            </div>

            {/* Take List */}
            <div class={`${takeListClass()} p-1.5`}>
              <For each={segment.takes}>
                {(take) => (
                  <TakeRow
                    take={take}
                    isActive={take.state === "Active"}
                    onSetState={(state) => setTakeState(take.id, state)}
                  />
                )}
              </For>
            </div>
          </div>
        )}
      </For>

      {/* Empty state */}
      <Show when={session.segments.length === 0}>
        <div class="flex-1 flex items-center justify-center text-text-secondary text-sm p-8">
          <div class="text-center">
            <p class="mb-2">No segments yet</p>
            <p class="text-xs">Stream from OBS to start recording, or press Ctrl+Shift+M to add a segment marker</p>
          </div>
        </div>
      </Show>
    </div>
  );
}

/** Individual take row */
function TakeRow(props: {
  take: Take;
  isActive: boolean;
  onSetState: (state: TakeState) => void;
}) {
  const activeClass = () =>
    props.isActive
      ? "bg-accent/10 border-accent/30"
      : "bg-surface-inset/50 border-transparent opacity-70";

  const stateLabel = () => TAKE_STATE_LABELS[props.take.state];
  const stateColor = () => TAKE_STATE_COLORS[props.take.state];

  function formatTakeDuration(): string {
    const start = props.take.start_pts_ms;
    const end = props.take.end_pts_ms;
    if (start === null) return "pending";
    if (end === null) return "recording...";
    const dur = (end - start) / 1000;
    const mins = Math.floor(dur / 60);
    const secs = Math.floor(dur % 60);
    return mins > 0 ? `${mins}:${secs.toString().padStart(2, "0")}` : `${secs}s`;
  }

  return (
    <div
      class={`flex items-center gap-2 px-2 py-1 rounded border text-xs ${activeClass()} transition-all`}
    >
      {/* State indicator dot */}
      <div class={`w-2 h-2 rounded-full ${stateColor()} flex-shrink-0`} />

      {/* Take info */}
      <span class="text-text-primary flex-1 truncate">
        Take {props.take.order + 1}
      </span>

      {/* Duration */}
      <span class="text-text-secondary tabular-nums">
        {formatTakeDuration()}
      </span>

      {/* State badge (non-active only) */}
      <Show when={stateLabel()}>
        <span class="text-text-secondary text-[10px] uppercase tracking-wider">
          {stateLabel()}
        </span>
      </Show>

      {/* Quick state toggle */}
      <Show when={!props.isActive && props.take.state !== "Abandoned"}>
        <button
          onClick={() => props.onSetState("Active")}
          class="text-accent text-[10px] hover:underline"
          title="Set as active take"
        >
          use
        </button>
      </Show>
    </div>
  );
}
