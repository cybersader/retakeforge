/**
 * SegmentCard: rich segment card with take rows.
 *
 * Shows drag handle, editable segment label, take count badge, and total duration.
 * Recording segments get a red-tinted border and pulsing dot.
 */

import { For, Show, createSignal } from "solid-js";
import type { JSX } from "solid-js";
import type { Segment, TakeState } from "../../../types";
import { useSession } from "../../../stores/sessionStore";
import { TakeRow } from "./TakeRow";
import { formatDuration } from "../../../utils/formatDuration";
import { log } from "../../../logger";

interface SegmentCardProps {
  segment: Segment;
}

export function SegmentCard(props: SegmentCardProps): JSX.Element {
  const { segmentLabel, renameSegment, setTakeState } = useSession();

  const [editing, setEditing] = createSignal(false);
  const [editLabel, setEditLabel] = createSignal("");
  let inputRef: HTMLInputElement | undefined;

  const isRecording = () =>
    props.segment.takes.some(
      (t) => t.state === "Active" && t.start_pts_ms !== null && t.end_pts_ms === null,
    );

  const takeCount = () => props.segment.takes.length;

  const totalDurationMs = () =>
    props.segment.takes.reduce((sum, t) => {
      if (t.start_pts_ms === null) return sum;
      if (t.end_pts_ms === null) return sum; // Recording — skip for total
      return sum + (t.end_pts_ms - t.start_pts_ms);
    }, 0);

  /** Longest take duration in this segment (for proportional bars) */
  const maxTakeDurationMs = () =>
    props.segment.takes.reduce((max, t) => {
      if (t.start_pts_ms === null || t.end_pts_ms === null) return max;
      const dur = t.end_pts_ms - t.start_pts_ms;
      return dur > max ? dur : max;
    }, 0);

  function startRename() {
    setEditLabel(segmentLabel(props.segment));
    setEditing(true);
    // Focus after render
    requestAnimationFrame(() => {
      inputRef?.focus();
      inputRef?.select();
    });
  }

  function commitRename() {
    const label = editLabel().trim();
    log.info("segment", `rename segment ${props.segment.id}`, { label });
    renameSegment(props.segment.id, label || null);
    setEditing(false);
  }

  function cancelRename() {
    setEditing(false);
  }

  function handleKeyDown(e: KeyboardEvent) {
    if (e.key === "Enter") {
      e.preventDefault();
      commitRename();
    }
    if (e.key === "Escape") {
      e.preventDefault();
      cancelRename();
    }
  }

  function handleCardKeyDown(e: KeyboardEvent) {
    if (e.key === "F2" && !editing()) {
      e.preventDefault();
      startRename();
    }
  }

  const borderClass = () =>
    isRecording()
      ? "border-danger/40 bg-danger/5"
      : "border-border bg-surface-raised";

  return (
    <div
      class={`group rounded-lg border ${borderClass()} transition-colors`}
      tabindex={0}
      onKeyDown={handleCardKeyDown}
    >
      {/* Header */}
      <div class="flex items-center gap-1.5 px-2 py-1 border-b border-border min-h-[28px]">
        {/* Drag handle */}
        <span class="drag-handle text-text-secondary cursor-grab text-xs select-none">
          &#10495;
        </span>

        {/* Recording dot */}
        <Show when={isRecording()}>
          <div class="w-2 h-2 rounded-full bg-danger animate-pulse-recording shrink-0" />
        </Show>

        {/* Segment label (editable) */}
        <Show
          when={!editing()}
          fallback={
            <input
              ref={inputRef}
              type="text"
              value={editLabel()}
              onInput={(e) => setEditLabel(e.currentTarget.value)}
              onKeyDown={handleKeyDown}
              onBlur={commitRename}
              class="bg-transparent border-b border-accent text-text-primary text-xs font-medium w-full outline-none min-w-0"
            />
          }
        >
          <span
            class="text-xs font-medium text-text-primary cursor-pointer truncate flex-1 min-w-0"
            onDblClick={startRename}
            title="Double-click to rename (F2)"
          >
            {segmentLabel(props.segment)}
          </span>
        </Show>

        {/* Take count badge */}
        <span class="text-[10px] text-text-secondary bg-surface-inset px-1 py-0.5 rounded shrink-0">
          {takeCount()} take{takeCount() !== 1 ? "s" : ""}
        </span>

        {/* Total duration */}
        <Show when={totalDurationMs() > 0}>
          <span class="text-[10px] text-text-secondary font-mono shrink-0 tabular-nums">
            {formatDuration(totalDurationMs())}
          </span>
        </Show>
      </div>

      {/* Take rows */}
      <div class="flex flex-col gap-0.5 p-1">
        <For each={props.segment.takes}>
          {(take) => (
            <TakeRow
              take={take}
              isActive={take.state === "Active"}
              maxDurationMs={maxTakeDurationMs()}
              onSetState={(state: TakeState) => setTakeState(take.id, state)}
            />
          )}
        </For>

        <Show when={props.segment.takes.length === 0}>
          <div class="text-[10px] text-text-secondary text-center py-2">
            No takes yet
          </div>
        </Show>
      </div>
    </div>
  );
}
