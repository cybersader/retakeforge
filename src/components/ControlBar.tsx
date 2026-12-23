import { Show, For } from "solid-js";
import type { StreamStats, Marker, EditStateInfo } from "../types";

interface Props {
  stats: StreamStats;
  feedback: string;
  exporting: boolean;
  markers: Marker[];
  editState: EditStateInfo;
  onRewind: (seconds: number) => void;
  onExport: () => void;
  onClear: () => void;
  onTogglePause: () => void;
  onAddMarker: () => void;
  onRewindToMarker: (markerId: number) => void;
  onUndo: () => void;
  onRedo: () => void;
  onOpenSettings: () => void;
}

export function ControlBar(props: Props) {
  const hasData = () => props.stats.gop_count > 0;

  return (
    <footer class="bg-surface-raised border-t border-border px-5 py-4 shrink-0">
      <p class="text-center text-xs text-text-secondary mb-3">
        Get it right, skip the edit
      </p>

      {/* Pause + Rewind controls */}
      <div class="flex gap-2 justify-center mb-3">
        <button
          class={`px-4 py-1.5 text-sm font-medium rounded-md text-white transition-colors duration-150 disabled:opacity-40 disabled:cursor-not-allowed ${
            props.stats.is_paused
              ? "bg-success hover:bg-success-hover"
              : "bg-danger hover:opacity-80"
          }`}
          disabled={!props.stats.is_streaming}
          onClick={() => props.onTogglePause()}
        >
          {props.stats.is_paused ? "Resume" : "Pause"}
        </button>
        <button
          class="px-3 py-1.5 text-sm font-medium rounded-md bg-surface-inset text-text-primary border border-border hover:bg-border disabled:opacity-40 disabled:cursor-not-allowed transition-colors duration-150"
          disabled={!hasData()}
          onClick={() => props.onRewind(5)}
        >
          -5s
        </button>
        <button
          class="px-3 py-1.5 text-sm font-medium rounded-md bg-surface-inset text-text-primary border border-border hover:bg-border disabled:opacity-40 disabled:cursor-not-allowed transition-colors duration-150"
          disabled={!hasData()}
          onClick={() => props.onRewind(10)}
        >
          -10s
        </button>
        <button
          class="px-4 py-1.5 text-sm font-medium rounded-md bg-accent text-accent-contrast hover:bg-accent-hover disabled:opacity-40 disabled:cursor-not-allowed transition-colors duration-150"
          disabled={!hasData()}
          onClick={() => props.onRewind(Math.min(10, props.stats.buffer_duration_seconds))}
        >
          Rewind
        </button>
      </div>

      {/* Marker + Export + Clear + Undo/Redo */}
      <div class="flex gap-2 justify-center mb-2">
        <button
          class="px-3 py-1.5 text-sm font-medium rounded-md bg-surface-inset text-text-primary border border-border hover:bg-border disabled:opacity-40 disabled:cursor-not-allowed transition-colors duration-150"
          disabled={!props.stats.is_streaming && !hasData()}
          onClick={() => props.onAddMarker()}
          title="Set marker at current position (Ctrl+Shift+M)"
        >
          Set Marker
        </button>
        <button
          class="px-4 py-1.5 text-sm font-medium rounded-md bg-success text-white hover:bg-success-hover disabled:opacity-40 disabled:cursor-not-allowed transition-colors duration-150"
          disabled={props.exporting || !hasData()}
          onClick={() => props.onExport()}
        >
          Export
        </button>
        <button
          class="px-3 py-1.5 text-sm font-medium rounded-md bg-surface-inset text-text-primary border border-border hover:bg-border transition-colors duration-150"
          onClick={() => props.onClear()}
        >
          Clear
        </button>
        <button
          class="px-2 py-1.5 text-sm rounded-md bg-surface-inset text-text-secondary border border-border hover:bg-border hover:text-text-primary transition-colors duration-150"
          onClick={() => props.onOpenSettings()}
          title="Settings"
        >
          &#9881;
        </button>
        <button
          class="px-3 py-1.5 text-sm font-medium rounded-md bg-surface-inset text-text-primary border border-border hover:bg-border disabled:opacity-40 disabled:cursor-not-allowed transition-colors duration-150"
          disabled={props.editState.undo_available === 0}
          onClick={() => props.onUndo()}
          title="Undo last edit (Ctrl+Z)"
        >
          Undo
        </button>
        <button
          class="px-3 py-1.5 text-sm font-medium rounded-md bg-surface-inset text-text-primary border border-border hover:bg-border disabled:opacity-40 disabled:cursor-not-allowed transition-colors duration-150"
          disabled={props.editState.redo_available === 0}
          onClick={() => props.onRedo()}
          title="Redo last undone edit (Ctrl+Shift+Z)"
        >
          Redo
        </button>
      </div>

      {/* Edit state indicator */}
      <Show when={props.editState.excluded_count > 0}>
        <p class="text-xs text-warning text-center mb-1">
          {props.editState.excluded_count} segment{props.editState.excluded_count !== 1 ? "s" : ""} excluded (will be skipped on export)
        </p>
      </Show>

      {/* Marker quick-rewind buttons */}
      <Show when={props.markers.length > 0}>
        <div class="flex gap-1.5 justify-center mb-2 flex-wrap">
          <For each={props.markers}>
            {(marker) => (
              <button
                class="px-2 py-1 text-xs font-medium rounded bg-success/20 text-success hover:bg-success/30 border border-success/30 transition-colors duration-150"
                onClick={() => props.onRewindToMarker(marker.id)}
                title={`Rewind to marker at ${(marker.timestamp_ms / 1000).toFixed(1)}s`}
              >
                {marker.label || `${(marker.timestamp_ms / 1000).toFixed(1)}s`}
              </button>
            )}
          </For>
        </div>
      </Show>

      {/* Feedback */}
      <p class="text-xs text-text-secondary text-center mt-1 min-h-4">
        {props.feedback}
      </p>
    </footer>
  );
}
