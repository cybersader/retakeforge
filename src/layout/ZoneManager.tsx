/**
 * ZoneManager — The main layout component that renders the zone grid.
 *
 * Uses CSS Grid with three columns (main | handle | sidebar) and
 * conditional bottom row for the action bar when docked.
 * Supports animated transitions between layouts (disabled during drag).
 */

import { Show, createMemo } from "solid-js";
import type { JSX } from "solid-js";
import { useLayout } from "../context/LayoutProvider";
import { Zone } from "./Zone";
import { ResizeHandle } from "./ResizeHandle";
import { ModuleContainer } from "./ModuleContainer";
import { PlaceholderModule } from "./PlaceholderModule";

export function ZoneManager(): JSX.Element {
  const layout = useLayout();

  // Is the main split vertical (VH or VV) rather than horizontal (HV)?
  const isVerticalSplit = createMemo(() => {
    const o = layout.orientation();
    return o === "VH" || o === "VV";
  });

  // Compute grid template sizes from zone sizes
  const leftPct = createMemo(() => layout.zoneSizes().main ?? 55);
  const rightPct = createMemo(() => layout.zoneSizes().sidebar ?? 45);

  // Bottom zone: visible when it has modules assigned
  const bottomModules = createMemo(() => {
    const l = layout.currentLayout();
    return l.zones.bottom?.modules ?? [];
  });
  const hasBottom = createMemo(() => bottomModules().length > 0);
  // Bottom-zone size: dynamic via layout.bottomZoneSizePx (mutated by the
  // bottom resize handle). Falls back to the layout def's static size if
  // the signal isn't set.
  const bottomSize = createMemo(() => `${layout.bottomZoneSizePx()}px`);

  // Sidebar collapsed state
  const sidebarCollapsed = createMemo(() => {
    const l = layout.currentLayout();
    return l.zones.sidebar?.collapsed === true;
  });

  // Whether transitions should be enabled (disabled during drag)
  const transitionClass = createMemo(() =>
    layout.isDragging() ? "" : "transition-all duration-300 ease-in-out",
  );

  // Main↔sidebar resize. The same handler runs for both HV (vertical handle,
  // horizontal drag) and VH/VV (horizontal handle, vertical drag). The delta
  // we get is *perpendicular* to the handle line — so for HV it's a
  // horizontal pixel delta (compare against container width), and for VH/VV
  // it's a vertical pixel delta (compare against container height).
  function handleVerticalDrag(delta: number) {
    const container = document.querySelector("[data-forge-zones]") as HTMLElement | null;
    if (!container) return;

    const containerSize = isVerticalSplit()
      ? container.clientHeight
      : container.clientWidth;
    if (!containerSize || containerSize === 0) return;

    const deltaPct = (delta / containerSize) * 100;
    const currentLeft = leftPct();
    const currentRight = rightPct();
    const newLeft = Math.max(15, Math.min(85, currentLeft + deltaPct));
    const newRight = Math.max(15, Math.min(85, currentRight - deltaPct));

    layout.setZoneSize("main", newLeft);
    layout.setZoneSize("sidebar", newRight);
  }

  // Bottom-zone resize. In HV the bottom zone sits below main+sidebar, so
  // dragging the handle UP (delta < 0 vertical) grows the bottom zone; in
  // VH/VV the bottom zone sits to the right of main+sidebar, so dragging
  // the handle LEFT (delta < 0 horizontal) grows it. Mutates the bottom-
  // zone pixel size in LayoutProvider so `bottomSize()` re-renders.
  function handleHorizontalDrag(delta: number) {
    const current = layout.bottomZoneSizePx();
    // Drag toward the bottom zone shrinks it; away grows it. Since the handle
    // sits on the side closest to main+sidebar, positive delta (down in HV;
    // right in VH/VV) shrinks the bottom zone.
    layout.setBottomZoneSizePx(current - delta);
  }

  // Overlays: modules that overlay the main viewport in Capture mode
  const overlayModules = createMemo(() => {
    const l = layout.currentLayout();
    return l.overlays.viewport ?? [];
  });

  return (
    <div
      class={`flex-1 relative ${transitionClass()}`}
      data-forge-zones
      style={{
        display: "grid",
        ...(isVerticalSplit()
          ? {
              // VH/VV: main and sidebar stacked vertically
              "grid-template-columns": hasBottom() ? "1fr 6px auto" : "1fr",
              "grid-template-rows": sidebarCollapsed()
                ? "1fr"
                : `${leftPct()}% 6px 1fr`,
            }
          : {
              // HV (default): main and sidebar side-by-side
              "grid-template-columns": sidebarCollapsed()
                ? "1fr"
                : `${leftPct()}% 6px 1fr`,
              "grid-template-rows": hasBottom() ? "1fr 6px auto" : "1fr",
            }),
        height: "100%",
        "min-height": "0",
      }}
    >
      {/* Main zone (viewport) */}
      <div
        class="grid-cell-flex"
        style={{
          "grid-row": isVerticalSplit() ? "1" : "1",
          "grid-column": "1",
        }}
      >
        <Zone id="main" />

        {/* Overlay modules (Capture mode: action-bar + minimap over viewport) */}
        <Show when={overlayModules().length > 0}>
          <div class="absolute inset-0 pointer-events-none flex flex-col justify-end items-center p-2 gap-2">
            {overlayModules().map((moduleId) => (
              <div class="pointer-events-auto w-full max-w-lg">
                <ModuleContainer moduleId={moduleId}>
                  <PlaceholderModule
                    name={moduleId}
                    color="var(--token-text-secondary)"
                  />
                </ModuleContainer>
              </div>
            ))}
          </div>
        </Show>
      </div>

      {/* Resize handle between main and sidebar */}
      <Show when={!sidebarCollapsed()}>
        <div
          style={{
            "grid-row": isVerticalSplit() ? "2" : "1",
            "grid-column": isVerticalSplit() ? "1" : "2",
          }}
        >
          <ResizeHandle
            axis={isVerticalSplit() ? "horizontal" : "vertical"}
            onDrag={handleVerticalDrag}
          />
        </div>
      </Show>

      {/* Sidebar zone */}
      <Show when={!sidebarCollapsed()}>
        <div
          class="grid-cell-flex"
          style={{
            "grid-row": isVerticalSplit() ? "3" : "1",
            "grid-column": isVerticalSplit() ? "1" : "3",
          }}
        >
          <Zone id="sidebar" />
        </div>
      </Show>

      {/* Bottom zone resize handle */}
      <Show when={hasBottom()}>
        <div
          style={
            isVerticalSplit()
              ? {
                  "grid-row": "1 / -1",
                  "grid-column": "2",
                }
              : {
                  "grid-row": "2",
                  "grid-column": "1 / -1",
                }
          }
        >
          <ResizeHandle
            axis={isVerticalSplit() ? "vertical" : "horizontal"}
            onDrag={handleHorizontalDrag}
          />
        </div>
      </Show>

      {/* Bottom zone (action bar when docked) */}
      <Show when={hasBottom()}>
        <div
          class="min-h-0 overflow-hidden"
          style={
            isVerticalSplit()
              ? {
                  "grid-row": "1 / -1",
                  "grid-column": "3",
                  width: bottomSize(),
                }
              : {
                  "grid-row": "3",
                  "grid-column": "1 / -1",
                  height: bottomSize(),
                }
          }
        >
          <Zone id="bottom" />
        </div>
      </Show>
    </div>
  );
}
