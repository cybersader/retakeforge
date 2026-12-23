/**
 * ExportBar: export controls module.
 *
 * Variants:
 * - full: summary stats plus split button (Quick Export and dropdown)
 * - compact: single "Export" button
 * - hidden: null
 */

import { Show, Switch, Match, createSignal, onCleanup } from "solid-js";
import type { JSX } from "solid-js";
import { useAppState } from "../../../context/AppStateProvider";
import { useLayout } from "../../../context/LayoutProvider";
import { formatDuration } from "../../../utils/formatDuration";
import { log } from "../../../logger";

export function ExportBar(): JSX.Element {
  const app = useAppState();
  const layout = useLayout();

  const variant = () => layout.moduleVariants()["export-bar"] ?? "full";
  const [dropdownOpen, setDropdownOpen] = createSignal(false);

  // Close dropdown on click-away
  function handleClickAway(e: MouseEvent) {
    const target = e.target as HTMLElement;
    if (!target.closest("[data-export-dropdown]")) {
      setDropdownOpen(false);
    }
  }

  // Register global click handler when dropdown is open
  let cleanup: (() => void) | undefined;
  function toggleDropdown() {
    const willOpen = !dropdownOpen();
    setDropdownOpen(willOpen);
    if (willOpen) {
      document.addEventListener("click", handleClickAway, { capture: true });
      cleanup = () =>
        document.removeEventListener("click", handleClickAway, { capture: true });
    } else {
      cleanup?.();
    }
  }

  onCleanup(() => cleanup?.());

  const activeSegCount = () => {
    let count = 0;
    for (const seg of app.session.segments) {
      if (seg.takes.some((t) => t.state === "Active")) count++;
    }
    return count;
  };

  const totalDurationMs = () => {
    let total = 0;
    for (const seg of app.session.segments) {
      const active = seg.takes.find((t) => t.state === "Active");
      if (active && active.start_pts_ms !== null && active.end_pts_ms !== null) {
        total += active.end_pts_ms - active.start_pts_ms;
      }
    }
    return total;
  };

  const segCount = () => app.session.segments.length;
  const hasData = () => app.stats().gop_count > 0;

  function handleQuickExport() {
    log.action("quick_export");
    app.exportRecording();
  }

  function handleDropdownItem(item: string) {
    log.action("export_dropdown", { item });
    setDropdownOpen(false);
    if (item === "export_as" || item === "export_chapters" || item === "export_editor" || item === "export_settings") {
      app.setShowExportModal(true);
    } else {
      app.exportRecording();
    }
  }

  return (
    <Switch>
      <Match when={variant() === "hidden"}>
        {null}
      </Match>

      <Match when={variant() === "compact"}>
        <div class="flex items-center justify-center h-full px-1.5">
          <button
            class="px-2.5 py-1 text-xs font-medium rounded bg-success text-white hover:bg-success-hover disabled:opacity-40 disabled:cursor-not-allowed transition-colors"
            disabled={app.exporting() || !hasData()}
            onClick={handleQuickExport}
          >
            Export
          </button>
        </div>
      </Match>

      <Match when={variant() === "overlay"}>
        <div class="flex items-center justify-center h-full p-1">
          <button
            class="px-3 py-1 text-xs font-medium rounded-full bg-success/90 text-white hover:bg-success backdrop-blur-sm disabled:opacity-40 transition-colors"
            disabled={app.exporting() || !hasData()}
            onClick={handleQuickExport}
          >
            Export
          </button>
        </div>
      </Match>

      <Match when={variant() === "full"}>
        <div class="flex items-center gap-2 h-full px-2 py-1">
          {/* Summary stats */}
          <span class="text-[10px] text-text-secondary shrink-0 tabular-nums">
            {segCount()} seg &middot; {activeSegCount()} active &middot;{" "}
            {formatDuration(totalDurationMs())}
          </span>

          <div class="flex-1" />

          {/* Split button: Quick Export + dropdown */}
          <div class="flex items-center shrink-0" data-export-dropdown>
            <button
              class="px-2.5 py-1 text-xs font-medium rounded-l bg-success text-white hover:bg-success-hover disabled:opacity-40 disabled:cursor-not-allowed transition-colors"
              disabled={app.exporting() || !hasData()}
              onClick={handleQuickExport}
            >
              {app.exporting() ? "Exporting..." : "Quick Export"}
            </button>
            <button
              class="px-1.5 py-1 text-xs font-medium rounded-r bg-success text-white hover:bg-success-hover border-l border-white/20 disabled:opacity-40 disabled:cursor-not-allowed transition-colors"
              disabled={app.exporting() || !hasData()}
              onClick={toggleDropdown}
            >
              &#9662;
            </button>

            {/* Dropdown menu */}
            <Show when={dropdownOpen()}>
              <div class="absolute bottom-full right-0 mb-1 bg-surface-raised border border-border rounded-lg shadow-lg py-1 z-50 min-w-[160px]">
                <button
                  class="w-full text-left px-3 py-1.5 text-xs text-text-primary hover:bg-surface-inset transition-colors"
                  onClick={() => handleDropdownItem("export_as")}
                >
                  Export As...
                </button>
                <button
                  class="w-full text-left px-3 py-1.5 text-xs text-text-primary hover:bg-surface-inset transition-colors"
                  onClick={() => handleDropdownItem("export_chapters")}
                >
                  Export with Chapters...
                </button>
                <button
                  class="w-full text-left px-3 py-1.5 text-xs text-text-primary hover:bg-surface-inset transition-colors"
                  onClick={() => handleDropdownItem("export_editor")}
                >
                  Export to Editor...
                </button>
                <div class="h-px bg-border my-1" />
                <button
                  class="w-full text-left px-3 py-1.5 text-xs text-text-secondary hover:bg-surface-inset transition-colors"
                  onClick={() => handleDropdownItem("export_settings")}
                >
                  Export Settings...
                </button>
              </div>
            </Show>
          </div>
        </div>
      </Match>
    </Switch>
  );
}
