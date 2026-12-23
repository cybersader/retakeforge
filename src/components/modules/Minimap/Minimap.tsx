/**
 * Minimap — Segment overview module.
 *
 * Shows segments as groups of vertical bars (one per take).
 * Bar height proportional to duration, color matches take state.
 *
 * Variants:
 * - full: panel with segment bars, take stacks, labels
 * - compact: just the bars, no labels
 * - overlay: semi-transparent HUD, backdrop blur
 * - hidden: null
 */

import { For, Show, Switch, Match } from "solid-js";
import type { JSX } from "solid-js";
import { useAppState } from "../../../context/AppStateProvider";
import { useLayout } from "../../../context/LayoutProvider";
import { useSession } from "../../../stores/sessionStore";
import type { Take, TakeState } from "../../../types";

const TAKE_BAR_COLORS: Record<TakeState, string> = {
  Active: "bg-accent",
  Superseded: "bg-text-secondary/50",
  Alternative: "bg-accent/40",
  Discarded: "bg-danger/40",
  Abandoned: "bg-text-secondary/20",
};

export function Minimap(): JSX.Element {
  const app = useAppState();
  const layout = useLayout();
  const { segmentLabel } = useSession();

  const variant = () => layout.moduleVariants()["minimap"] ?? "full";

  /** Find the longest take duration across all segments for proportional scaling */
  const maxDurationMs = () => {
    let max = 0;
    for (const seg of app.session.segments) {
      for (const take of seg.takes) {
        if (take.start_pts_ms !== null && take.end_pts_ms !== null) {
          const dur = take.end_pts_ms - take.start_pts_ms;
          if (dur > max) max = dur;
        }
      }
    }
    return max || 1; // Avoid division by zero
  };

  function takeBarHeight(take: Take): number {
    if (take.start_pts_ms === null) return 4;
    if (take.end_pts_ms === null) return 20; // Recording — show as partial
    const dur = take.end_pts_ms - take.start_pts_ms;
    const maxH = 40; // Max bar height in pixels
    const minH = 4;
    return Math.max(minH, (dur / maxDurationMs()) * maxH);
  }

  const isRecordingSegment = (segIdx: number) => {
    const seg = app.session.segments[segIdx];
    if (!seg) return false;
    return seg.takes.some(
      (t) => t.state === "Active" && t.start_pts_ms !== null && t.end_pts_ms === null,
    );
  };

  function MinimapBars(options: { showLabels: boolean }): JSX.Element {
    return (
      <div class="flex items-end gap-1 h-full p-1.5 overflow-x-auto">
        <For each={app.session.segments}>
          {(segment, idx) => (
            <div class="flex flex-col items-center gap-0.5 shrink-0">
              {/* Take bars */}
              <div class="flex items-end gap-px">
                <For each={segment.takes}>
                  {(take) => (
                    <div
                      class={`w-2 rounded-sm transition-all ${TAKE_BAR_COLORS[take.state]} ${
                        isRecordingSegment(idx()) &&
                        take.state === "Active" &&
                        take.end_pts_ms === null
                          ? "animate-pulse-recording"
                          : ""
                      }`}
                      style={{ height: `${takeBarHeight(take)}px` }}
                      title={`Take ${take.order + 1} (${take.state})`}
                    />
                  )}
                </For>
              </div>

              {/* Label */}
              <Show when={options.showLabels}>
                <span class="text-[8px] text-text-secondary truncate max-w-[40px]">
                  {segmentLabel(segment)}
                </span>
              </Show>
            </div>
          )}
        </For>

        <Show when={app.session.segments.length === 0}>
          <span class="text-[10px] text-text-secondary">No segments</span>
        </Show>
      </div>
    );
  }

  return (
    <Switch>
      <Match when={variant() === "hidden"}>
        {null}
      </Match>

      <Match when={variant() === "overlay"}>
        <div class="h-full w-full p-1">
          <div class="h-full bg-surface/70 backdrop-blur-sm rounded-lg border border-border/50">
            <MinimapBars showLabels={false} />
          </div>
        </div>
      </Match>

      <Match when={variant() === "compact"}>
        <div class="h-full overflow-hidden">
          <MinimapBars showLabels={false} />
        </div>
      </Match>

      <Match when={variant() === "full"}>
        <div class="flex flex-col h-full overflow-hidden">
          <div class="px-2 py-0.5 text-[10px] uppercase text-text-secondary font-medium tracking-wider border-b border-border shrink-0">
            Minimap
          </div>
          <div class="flex-1 overflow-hidden">
            <MinimapBars showLabels={true} />
          </div>
        </div>
      </Match>
    </Switch>
  );
}
