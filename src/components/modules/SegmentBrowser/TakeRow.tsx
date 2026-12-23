/**
 * TakeRow: rich take row with playback-first interaction.
 *
 * Shows play button, state dot, take name, duration bar, duration text,
 * state badge, hover drag handle, and "use" button for non-active takes.
 */

import { Show } from "solid-js";
import type { JSX } from "solid-js";
import type { Take, TakeState } from "../../../types";
import { formatDuration } from "../../../utils/formatDuration";
import { log } from "../../../logger";

interface TakeRowProps {
  take: Take;
  isActive: boolean;
  maxDurationMs: number;
  onSetState: (state: TakeState) => void;
}

const STATE_DOT_COLORS: Record<TakeState, string> = {
  Active: "bg-accent state-dot-active",
  Superseded: "bg-text-secondary",
  Alternative: "bg-text-secondary",
  Discarded: "bg-danger",
  Abandoned: "bg-text-secondary opacity-40",
};

const STATE_BADGE: Record<TakeState, { label: string; color: string }> = {
  Active: { label: "active", color: "text-success" },
  Superseded: { label: "sup", color: "text-text-secondary" },
  Alternative: { label: "alt", color: "text-text-secondary" },
  Discarded: { label: "X", color: "text-danger" },
  Abandoned: { label: "·", color: "text-text-secondary opacity-40" },
};

const STATE_BAR_COLORS: Record<TakeState, string> = {
  Active: "bg-accent",
  Superseded: "bg-text-secondary/50",
  Alternative: "bg-accent/40",
  Discarded: "bg-danger/40",
  Abandoned: "bg-text-secondary/20",
};

export function TakeRow(props: TakeRowProps): JSX.Element {
  const isDiscarded = () => props.take.state === "Discarded";
  const isAbandoned = () => props.take.state === "Abandoned";
  const isRecording = () =>
    props.take.state === "Active" &&
    props.take.start_pts_ms !== null &&
    props.take.end_pts_ms === null;

  const durationMs = () => {
    const start = props.take.start_pts_ms;
    const end = props.take.end_pts_ms;
    if (start === null) return 0;
    if (end === null) return 0; // Recording — unknown final duration
    return end - start;
  };

  const durationText = () => {
    if (props.take.start_pts_ms === null) return "pending";
    if (props.take.end_pts_ms === null) return ""; // Handled by pulsing "rec"
    return formatDuration(durationMs());
  };

  const barWidthPct = () => {
    if (props.maxDurationMs <= 0) return 0;
    const dur = durationMs();
    return Math.min(100, (dur / props.maxDurationMs) * 100);
  };

  const rowBg = () => {
    if (props.isActive) return "bg-accent/5";
    return "";
  };

  const opacityClass = () => {
    if (isDiscarded() || isAbandoned()) return "opacity-50";
    return "";
  };

  function handlePlay() {
    log.info("take", `play take ${props.take.id}`);
  }

  return (
    <div
      class={`group flex items-center gap-1.5 px-1.5 py-1 rounded text-xs transition-all ${rowBg()} ${opacityClass()} hover:bg-surface-inset/50`}
    >
      {/* Drag handle (visible on hover) */}
      <span class="drag-handle text-text-secondary cursor-grab text-[10px] select-none w-3 shrink-0">
        &#10495;
      </span>

      {/* Play button */}
      <button
        class="w-5 h-5 flex items-center justify-center rounded bg-accent/10 text-accent hover:bg-accent/20 transition-colors shrink-0"
        onClick={handlePlay}
        title={`Play Take ${props.take.order + 1}`}
      >
        <span class="text-[10px]">&#9654;</span>
      </button>

      {/* State dot */}
      <div
        class={`w-2 h-2 rounded-full shrink-0 ${STATE_DOT_COLORS[props.take.state]}`}
      />

      {/* Take name */}
      <span
        class={`text-text-primary shrink-0 ${isDiscarded() ? "line-through" : ""}`}
      >
        Take {props.take.order + 1}
      </span>

      {/* Duration bar + text area */}
      <div class="flex-1 flex items-center gap-1.5 min-w-0">
        {/* Duration bar */}
        <div class="flex-1 h-1 rounded-full bg-surface-inset overflow-hidden min-w-[20px]">
          <div
            class={`h-full rounded-full transition-all ${STATE_BAR_COLORS[props.take.state]}`}
            style={{ width: `${barWidthPct()}%` }}
          />
        </div>

        {/* Duration text or pulsing "rec" */}
        <Show
          when={!isRecording()}
          fallback={
            <span class="text-danger font-mono text-[10px] animate-pulse-recording shrink-0">
              rec
            </span>
          }
        >
          <span class="text-text-secondary font-mono text-[10px] shrink-0 tabular-nums">
            {durationText()}
          </span>
        </Show>
      </div>

      {/* State badge */}
      <span
        class={`text-[10px] uppercase tracking-wider shrink-0 ${STATE_BADGE[props.take.state].color}`}
      >
        {STATE_BADGE[props.take.state].label}
      </span>

      {/* Future: take selection/activation button when export uses take choices */}
    </div>
  );
}
