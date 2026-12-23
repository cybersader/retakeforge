/**
 * SegmentBrowser: main segment browser module.
 *
 * Reads variant from layout context and renders accordingly:
 * - full: BrowserHeader plus scrollable SegmentCards
 * - compact: condensed list (segment names and active take count only)
 * - collapsed: vertical "SEGMENTS" text and expand arrow
 * - hidden: renders null
 */

import { For, Show, Switch, Match } from "solid-js";
import type { JSX } from "solid-js";
import { useAppState } from "../../../context/AppStateProvider";
import { useLayout } from "../../../context/LayoutProvider";
import { useSession } from "../../../stores/sessionStore";
import { BrowserHeader } from "./BrowserHeader";
import { SegmentCard } from "./SegmentCard";

export function SegmentBrowser(): JSX.Element {
  const app = useAppState();
  const layout = useLayout();
  const { segmentLabel, activeTake } = useSession();

  const variant = () => layout.moduleVariants()["segment-browser"] ?? "full";

  return (
    <Switch>
      {/* Hidden — render nothing */}
      <Match when={variant() === "hidden"}>
        {null}
      </Match>

      {/* Collapsed — vertical text + expand arrow (variant not in ModuleVariant but handled defensively) */}
      <Match when={(variant() as string) === "collapsed"}>
        <div class="flex items-center justify-center h-full w-full">
          <span
            class="text-text-secondary text-[10px] uppercase tracking-widest font-medium"
            style={{ "writing-mode": "vertical-rl", "text-orientation": "mixed" }}
          >
            Segments
          </span>
        </div>
      </Match>

      {/* Compact — condensed list */}
      <Match when={variant() === "compact"}>
        <div class="flex flex-col h-full overflow-hidden">
          <div class="px-2 py-1 text-[10px] uppercase text-text-secondary font-medium tracking-wider border-b border-border shrink-0">
            Segments
          </div>
          <div class="flex-1 overflow-y-auto">
            <For each={app.session.segments}>
              {(segment) => {
                const active = () => activeTake(segment);
                const isRecording = () =>
                  active()?.start_pts_ms !== null &&
                  active()?.end_pts_ms === null;
                return (
                  <div class="flex items-center gap-1.5 px-2 py-1 border-b border-border/50 text-xs">
                    <Show when={isRecording()}>
                      <div class="w-1.5 h-1.5 rounded-full bg-danger animate-pulse-recording shrink-0" />
                    </Show>
                    <span class="text-text-primary truncate flex-1">
                      {segmentLabel(segment)}
                    </span>
                    <span class="text-text-secondary text-[10px] shrink-0">
                      {segment.takes.length}t
                    </span>
                  </div>
                );
              }}
            </For>
            <Show when={app.session.segments.length === 0}>
              <div class="text-[10px] text-text-secondary text-center py-4">
                No segments
              </div>
            </Show>
          </div>
        </div>
      </Match>

      {/* Overlay — same as compact, with backdrop blur */}
      <Match when={variant() === "overlay"}>
        <div class="flex flex-col h-full overflow-hidden bg-surface/80 backdrop-blur-sm rounded-lg border border-border/50">
          <div class="px-2 py-1 text-[10px] uppercase text-text-secondary font-medium tracking-wider border-b border-border/50 shrink-0">
            Segments
          </div>
          <div class="flex-1 overflow-y-auto">
            <For each={app.session.segments}>
              {(segment) => (
                <div class="flex items-center gap-1.5 px-2 py-1 border-b border-border/30 text-xs">
                  <span class="text-text-primary truncate flex-1">
                    {segmentLabel(segment)}
                  </span>
                  <span class="text-text-secondary text-[10px] shrink-0">
                    {segment.takes.length}t
                  </span>
                </div>
              )}
            </For>
          </div>
        </div>
      </Match>

      {/* Full — complete card layout */}
      <Match when={variant() === "full"}>
        <div class="flex flex-col h-full overflow-hidden">
          <BrowserHeader />

          {/* Scrollable segment cards */}
          <div class="flex-1 overflow-y-auto p-1.5 space-y-1.5">
            <For each={app.session.segments}>
              {(segment) => <SegmentCard segment={segment} />}
            </For>

            {/* Empty state — fills available space */}
            <Show when={app.session.segments.length === 0}>
              <div class="flex flex-col items-center justify-center text-text-secondary h-full min-h-[200px] gap-3 px-4">
                <div class="text-3xl opacity-20">
                  <svg width="40" height="40" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round">
                    <rect x="2" y="2" width="20" height="20" rx="2" />
                    <line x1="7" y1="2" x2="7" y2="22" />
                    <line x1="17" y1="2" x2="17" y2="22" />
                    <line x1="2" y1="12" x2="22" y2="12" />
                  </svg>
                </div>
                <p class="text-sm font-medium text-text-primary opacity-60">No segments yet</p>
                <p class="text-[11px] text-center leading-relaxed max-w-[220px]">
                  Stream from OBS to start, or press <kbd class="px-1 py-0.5 bg-surface rounded border border-border font-mono text-[10px]">Ctrl+Shift+M</kbd> for a marker
                </p>
              </div>
            </Show>
          </div>
        </div>
      </Match>
    </Switch>
  );
}
