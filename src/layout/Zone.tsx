/**
 * Zone: single zone container that renders its assigned modules.
 *
 * Looks up the current layout to determine which modules belong in this zone,
 * then renders each inside a ModuleContainer with the appropriate component
 * (viewport, waveform, segment-browser, action-bar, minimap, export-bar, and buffer-gauge).
 */

import { For, Show } from "solid-js";
import type { Component, JSX } from "solid-js";
import { useLayout } from "../context/LayoutProvider";
import { ModuleContainer } from "./ModuleContainer";
import { PlaceholderModule } from "./PlaceholderModule";
import type { ModuleId } from "../context/types";

// Real module imports
import { SegmentBrowser } from "../components/modules/SegmentBrowser/SegmentBrowser";
import { ActionBar } from "../components/modules/ActionBar/ActionBar";
import { Minimap } from "../components/modules/Minimap/Minimap";
import { ExportBar } from "../components/modules/ExportBar/ExportBar";
import { BufferGauge } from "../components/modules/ActionBar/BufferGauge";
import { Viewport } from "../components/modules/Viewport/Viewport";
import { WaveformTimeline } from "../components/modules/WaveformTimeline/WaveformTimeline";

export interface ZoneProps {
  id: string;
  style?: JSX.CSSProperties;
}

/** Map moduleId to its real component or a placeholder */
const MODULE_COMPONENTS: Record<ModuleId, Component> = {
  viewport: Viewport,
  "segment-browser": SegmentBrowser,
  "action-bar": ActionBar,
  minimap: Minimap,
  "export-bar": ExportBar,
  waveform: WaveformTimeline,
  "buffer-gauge": BufferGauge,
};

export function Zone(props: ZoneProps): JSX.Element {
  const layout = useLayout();

  const zoneDef = () => {
    const l = layout.currentLayout();
    return l.zones[props.id];
  };

  const modules = () => zoneDef()?.modules ?? [];
  const direction = () => zoneDef()?.direction ?? "column";
  const isCollapsed = () => zoneDef()?.collapsed === true;

  return (
    <Show when={!isCollapsed()}>
      <div
        class="zone-fill"
        style={{
          "flex-direction": direction(),
          ...props.style,
        }}
        data-zone={props.id}
      >
        <For each={modules()}>
          {(moduleId) => {
            const Comp = MODULE_COMPONENTS[moduleId];
            // Primary content modules expand to fill; others shrink to fit
            const isExpanding = moduleId === "segment-browser" || moduleId === "viewport";
            return (
              <div
                class={isExpanding ? "module-expand" : "shrink-0"}
              >
                <ModuleContainer moduleId={moduleId}>
                  {Comp ? <Comp /> : (
                    <PlaceholderModule
                      name={moduleId}
                      color="var(--token-text-secondary)"
                    />
                  )}
                </ModuleContainer>
              </div>
            );
          }}
        </For>
      </div>
    </Show>
  );
}
