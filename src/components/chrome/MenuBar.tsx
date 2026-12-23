/**
 * MenuBar: full dropdown menu bar for the legacy app chrome.
 *
 * Provides dropdown menus for File, Edit, and View, calling actions from
 * useAppState() and useLayout().
 */

import { createSignal, onMount, onCleanup } from "solid-js";
import type { JSX } from "solid-js";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useAppState } from "../../context/AppStateProvider";
import { useLayout } from "../../context/LayoutProvider";
import { MenuDropdown } from "./MenuDropdown";
import { MenuItem } from "./MenuItem";

export function MenuBar(): JSX.Element {
  const app = useAppState();
  const layout = useLayout();

  const [openMenu, setOpenMenu] = createSignal<string | null>(null);

  /** Close menus when clicking outside */
  function handleDocumentClick() {
    setOpenMenu(null);
  }

  onMount(() => {
    document.addEventListener("click", handleDocumentClick);
  });

  onCleanup(() => {
    document.removeEventListener("click", handleDocumentClick);
  });

  /** Toggle a menu open/closed. Stops propagation to prevent immediate close. */
  function toggleMenu(name: string, e: MouseEvent) {
    e.stopPropagation();
    setOpenMenu((prev) => (prev === name ? null : name));
  }

  /** Hover into a menu trigger while another menu is open -> switch to it */
  function handleMenuHover(name: string) {
    if (openMenu() !== null && openMenu() !== name) {
      setOpenMenu(name);
    }
  }

  /** Execute a menu action and close menus */
  function menuAction(fn: () => void) {
    return () => {
      fn();
      setOpenMenu(null);
    };
  }

  const isCurrentLayout = (name: string) => layout.layoutName() === name;

  return (
    <div class="flex items-center gap-0.5 text-xs">
      {/* ---- File ---- */}
      <div class="relative" onMouseEnter={() => handleMenuHover("file")}>
        <button
          class="px-2 py-0.5 rounded text-text-secondary hover:text-text-primary transition-colors"
          classList={{ "bg-surface-raised text-text-primary": openMenu() === "file" }}
          onClick={(e: MouseEvent) => toggleMenu("file", e)}
        >
          File
        </button>
        <MenuDropdown open={openMenu() === "file"}>
          <MenuItem
            label="New Session"
            hotkey="Ctrl+N"
            onClick={menuAction(() => app.clearBuffer())}
          />
          <MenuItem label="" separator />
          <MenuItem
            label="Quick Export"
            hotkey="Ctrl+E"
            onClick={menuAction(() => app.exportRecording())}
            disabled={app.stats().gop_count === 0}
          />
          <MenuItem
            label="Export..."
            onClick={menuAction(() => app.setShowExportModal(true))}
            disabled={app.stats().gop_count === 0}
          />
          <MenuItem label="" separator />
          <MenuItem
            label="Settings..."
            hotkey="Ctrl+,"
            onClick={menuAction(() => app.setShowSettings(true))}
          />
          <MenuItem label="" separator />
          <MenuItem
            label="Exit"
            onClick={menuAction(() => getCurrentWindow().close())}
          />
        </MenuDropdown>
      </div>

      {/* ---- Edit ---- */}
      <div class="relative" onMouseEnter={() => handleMenuHover("edit")}>
        <button
          class="px-2 py-0.5 rounded text-text-secondary hover:text-text-primary transition-colors"
          classList={{ "bg-surface-raised text-text-primary": openMenu() === "edit" }}
          onClick={(e: MouseEvent) => toggleMenu("edit", e)}
        >
          Edit
        </button>
        <MenuDropdown open={openMenu() === "edit"}>
          <MenuItem
            label="Undo"
            hotkey="Ctrl+Z"
            onClick={menuAction(() => app.undoEdit())}
            disabled={app.editState().undo_available === 0}
          />
          <MenuItem
            label="Redo"
            hotkey="Ctrl+Shift+Z"
            onClick={menuAction(() => app.redoEdit())}
            disabled={app.editState().redo_available === 0}
          />
          <MenuItem label="" separator />
          <MenuItem
            label="Discard Selected"
            hotkey="Del"
            onClick={menuAction(() => app.excludeRange())}
            disabled={!app.hasRangeSelection() || !app.rangeHasIncluded()}
          />
          <MenuItem
            label="Restore Selected"
            onClick={menuAction(() => app.includeRange())}
            disabled={!app.hasRangeSelection() || !app.rangeHasExcluded()}
          />
        </MenuDropdown>
      </div>

      {/* ---- View ---- */}
      <div class="relative" onMouseEnter={() => handleMenuHover("view")}>
        <button
          class="px-2 py-0.5 rounded text-text-secondary hover:text-text-primary transition-colors"
          classList={{ "bg-surface-raised text-text-primary": openMenu() === "view" }}
          onClick={(e: MouseEvent) => toggleMenu("view", e)}
        >
          View
        </button>
        <MenuDropdown open={openMenu() === "view"}>
          {/* Layout presets */}
          <MenuItem
            label="Capture"
            hotkey="F5"
            checked={isCurrentLayout("Capture")}
            onClick={menuAction(() => layout.setLayout("Capture"))}
          />
          <MenuItem
            label="Balanced"
            hotkey="F6"
            checked={isCurrentLayout("Balanced")}
            onClick={menuAction(() => layout.setLayout("Balanced"))}
          />
          <MenuItem
            label="Curation"
            hotkey="F7"
            checked={isCurrentLayout("Curation")}
            onClick={menuAction(() => layout.setLayout("Curation"))}
          />
          <MenuItem label="" separator />
          {/* Orientation — disabled in Capture (sidebar collapsed + no bottom zone so switching has no visible effect) */}
          <MenuItem
            label={isCurrentLayout("Capture") ? "Horizontal-Vertical (n/a in Capture)" : "Horizontal-Vertical"}
            checked={layout.orientation() === "HV"}
            disabled={isCurrentLayout("Capture")}
            onClick={menuAction(() => layout.setOrientation("HV"))}
          />
          <MenuItem
            label={isCurrentLayout("Capture") ? "Vertical-Horizontal (n/a in Capture)" : "Vertical-Horizontal"}
            checked={layout.orientation() === "VH"}
            disabled={isCurrentLayout("Capture")}
            onClick={menuAction(() => layout.setOrientation("VH"))}
          />
          <MenuItem
            label={isCurrentLayout("Capture") ? "Vertical-Vertical (n/a in Capture)" : "Vertical-Vertical"}
            checked={layout.orientation() === "VV"}
            disabled={isCurrentLayout("Capture")}
            onClick={menuAction(() => layout.setOrientation("VV"))}
          />
          <MenuItem label="" separator />
          {/* Zoom */}
          <MenuItem
            label={`Zoom In`}
            hotkey="Ctrl+="
            onClick={menuAction(() => layout.zoomIn())}
          />
          <MenuItem
            label={`Zoom Out`}
            hotkey="Ctrl+-"
            onClick={menuAction(() => layout.zoomOut())}
          />
          <MenuItem
            label={`Reset Zoom (${Math.round(layout.zoomLevel() * 100)}%)`}
            hotkey="Ctrl+0"
            onClick={menuAction(() => layout.zoomReset())}
          />
          <MenuItem label="" separator />
          <MenuItem
            label="Layout Editor"
            hotkey="E"
            onClick={menuAction(() => layout.toggleLayoutEditor())}
            checked={layout.layoutEditorActive()}
          />
        </MenuDropdown>
      </div>
    </div>
  );
}
