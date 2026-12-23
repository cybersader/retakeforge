/**
 * ActionBar: primary action strip module.
 *
 * Variants:
 * - full: horizontal strip with labeled buttons, buffer gauge, and gear icon
 * - compact: icon-only buttons in a row
 * - overlay: floating pill with backdrop-blur and compact buttons
 * - hidden: renders null
 *
 * Marker buttons are loaded dynamically from AppSettings.marker_types.
 * Each button fires `executeMarker(typeId)` to place a marker and run its
 * configured behavior (create segment, retry take, etc.).
 */

import { Switch, Match, For, createMemo } from "solid-js";
import type { JSX } from "solid-js";
import { useAppState } from "../../../context/AppStateProvider";
import { useLayout } from "../../../context/LayoutProvider";
import { ActionButton } from "./ActionButton";
import { BufferGauge } from "./BufferGauge";
import { log } from "../../../logger";
import type { MarkerType } from "../../../types";

export function ActionBar(): JSX.Element {
  const app = useAppState();
  const layout = useLayout();

  const variant = () => layout.moduleVariants()["action-bar"] ?? "full";
  const isPaused = () => app.stats().is_paused;
  const isStreaming = () => app.stats().is_streaming;
  const hasData = () => app.stats().gop_count > 0;

  // In VH/VV orientations the bottom zone is a tall narrow COLUMN on the right
  // side instead of a horizontal strip across the bottom. We need to stack the
  // buttons vertically and rotate the separators so they don't overflow the
  // narrow column width. In HV (default), bottom zone is a wide horizontal
  // strip and buttons stack horizontally as before.
  const isVerticalLayout = () => {
    const o = layout.orientation();
    return o === "VH" || o === "VV";
  };

  // Flex direction + separator dimensions per layout
  const fullFlexClass = () =>
    isVerticalLayout()
      ? "flex flex-col items-stretch gap-1.5 h-full px-1 py-2 overflow-y-auto"
      : "flex flex-wrap items-center gap-1.5 h-full px-2 py-1 overflow-x-auto";
  const compactFlexClass = () =>
    isVerticalLayout()
      ? "flex flex-col items-center gap-1"
      : "flex items-center gap-1";
  const separatorClass = () =>
    isVerticalLayout() ? "h-px w-5 bg-border shrink-0" : "w-px h-5 bg-border shrink-0";
  const compactSeparatorClass = () =>
    isVerticalLayout() ? "h-px w-4 bg-border shrink-0" : "w-px h-4 bg-border shrink-0";

  // Get sorted marker types from settings
  const markerTypes = createMemo(() => {
    const types = app.appSettings().marker_types ?? [];
    return [...types].sort((a, b) => a.sort_order - b.sort_order);
  });

  // Determine if a marker button should be disabled
  function isMarkerDisabled(mt: MarkerType): boolean {
    const behavior = mt.behavior.type;
    // Workflow actions need streaming (paused is OK — sets up structure for resume)
    if (behavior === "CreateSegment" || behavior === "RetryTake") {
      return !isStreaming() && !hasData();
    }
    // SetTakeState needs at least a segment
    if (behavior === "SetTakeState") {
      return app.session.segments.length === 0;
    }
    // Pure markers need streaming or existing data
    return !isStreaming() && !hasData();
  }

  function handleMarkerClick(mt: MarkerType) {
    log.action("marker_button", { type: mt.id });
    app.executeMarker(mt.id);
  }

  function handleTogglePause() {
    log.action("toggle_pause_button");
    app.togglePause();
  }

  function handleSettings() {
    log.action("open_settings");
    app.setShowSettings(true);
  }

  // Compact/overlay content — icon-only buttons
  function CompactButtons(): JSX.Element {
    // In compact mode, show only system markers + pause
    const systemMarkers = createMemo(() =>
      markerTypes().filter((mt) => mt.is_system)
    );

    return (
      <div class={compactFlexClass()}>
        <For each={systemMarkers()}>
          {(mt) => (
            <ActionButton
              label={mt.name}
              icon={mt.icon}
              color={mt.color}
              onClick={() => handleMarkerClick(mt)}
              compact
              disabled={isMarkerDisabled(mt)}
            />
          )}
        </For>
        <div class={compactSeparatorClass()} />
        <ActionButton
          label={isPaused() ? "Resume" : "Pause"}
          icon={isPaused() ? "▶" : "⏸"}
          color="neutral"
          onClick={handleTogglePause}
          compact
          disabled={!isStreaming()}
        />
        <BufferGauge compact />
      </div>
    );
  }

  return (
    <Switch>
      <Match when={variant() === "hidden"}>
        {null}
      </Match>

      <Match when={variant() === "overlay"}>
        <div class="flex items-center justify-center h-full w-full p-1">
          <div class="flex items-center gap-1 bg-surface/80 backdrop-blur-sm rounded-full px-2 py-1 border border-border/50 shadow-lg">
            <CompactButtons />
          </div>
        </div>
      </Match>

      <Match when={variant() === "compact"}>
        <div class={
          isVerticalLayout()
            ? "flex flex-col items-center h-full px-0.5 py-1.5 overflow-y-auto"
            : "flex items-center h-full px-1.5 py-0.5 overflow-x-auto"
        }>
          <CompactButtons />
        </div>
      </Match>

      <Match when={variant() === "full"}>
        <div class={fullFlexClass()}>
          {/* All marker buttons from taxonomy */}
          <For each={markerTypes()}>
            {(mt) => (
              <ActionButton
                label={mt.name}
                icon={mt.icon}
                color={mt.color}
                onClick={() => handleMarkerClick(mt)}
                disabled={isMarkerDisabled(mt)}
              />
            )}
          </For>

          {/* Separator */}
          <div class={separatorClass()} />

          {/* Pause/Resume (not a marker — always present) */}
          <ActionButton
            label={isPaused() ? "Resume" : "Pause"}
            icon={isPaused() ? "▶" : "⏸"}
            color="neutral"
            onClick={handleTogglePause}
            disabled={!isStreaming()}
          />

          {/* Separator */}
          <div class={separatorClass()} />

          {/* Settings */}
          <ActionButton
            label="Customize"
            icon="⚙"
            color="muted"
            onClick={handleSettings}
          />

          {/* Spacer — flex-1 grows along the flex direction so it works for both row and column */}
          <div class="flex-1" />

          {/* Buffer gauge (right side in HV; bottom in VH/VV) */}
          <BufferGauge />
        </div>
      </Match>
    </Switch>
  );
}
