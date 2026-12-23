/**
 * LayoutProvider — Layout state + zone management context.
 *
 * Manages the current layout preset, zone sizes (as percentages),
 * per-module variant evaluation based on thresholds, and layout editor toggle.
 */

import {
  createContext,
  createSignal,
  createEffect,
  untrack,
  useContext,
  onMount,
  onCleanup,
  type ParentComponent,
} from "solid-js";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { invoke } from "@tauri-apps/api/core";
import type {
  LayoutDefinition,
  ModuleId,
  ModuleVariant,
  ThresholdConfig,
} from "./types";
import type { AppSettings, LayoutOrientation } from "../types";
import { DEFAULT_LAYOUTS, LAYOUT_NAMES, LAYOUT_HOTKEYS } from "../layout/layouts";
import { log } from "../logger";
import { useAppState } from "./AppStateProvider";

// --- Context type ---

export interface LayoutContextType {
  /** The full current layout definition */
  currentLayout: () => LayoutDefinition;
  /** Current layout name (e.g., "Balanced") */
  layoutName: () => string;
  /** Zone sizes as percentages, keyed by zone ID */
  zoneSizes: () => Record<string, number>;
  /** Computed module variants based on zone sizes + thresholds */
  moduleVariants: () => Record<string, ModuleVariant>;
  /** Whether the layout editor overlay is active */
  layoutEditorActive: () => boolean;
  /** Whether the user is actively dragging a resize handle */
  isDragging: () => boolean;
  /** Set dragging state (used by ResizeHandle) */
  setIsDragging: (v: boolean) => void;

  /** Current orientation (HV, VH, VV) */
  orientation: () => LayoutOrientation;
  /** Set orientation */
  setOrientation: (o: LayoutOrientation) => void;

  /** UI zoom level (1.0 = 100%) */
  zoomLevel: () => number;
  /** Zoom in one step */
  zoomIn: () => void;
  /** Zoom out one step */
  zoomOut: () => void;
  /** Reset zoom to 100% */
  zoomReset: () => void;

  /** Switch to a named layout preset */
  setLayout: (name: string) => void;
  /** Update a single zone's size percentage */
  setZoneSize: (zoneId: string, pct: number) => void;
  /** Toggle layout editor mode */
  toggleLayoutEditor: () => void;
  /** Recalculate module variants based on current zone sizes */
  evaluateThresholds: () => void;

  /** Bottom-zone size in pixels (height in HV, width in VH/VV). */
  bottomZoneSizePx: () => number;
  /** Set bottom-zone size in pixels (clamped to a sensible range). */
  setBottomZoneSizePx: (px: number) => void;
}

const LayoutContext = createContext<LayoutContextType>();

export function useLayout(): LayoutContextType {
  const ctx = useContext(LayoutContext);
  if (!ctx) {
    throw new Error("useLayout must be used within a LayoutProvider");
  }
  return ctx;
}

/**
 * Determine how a module should render based on available space.
 */
function evaluateVariant(
  _moduleId: ModuleId,
  zoneWidthPx: number,
  thresholds: ThresholdConfig,
): ModuleVariant {
  if (zoneWidthPx <= 0) return "hidden";
  if (zoneWidthPx < thresholds.hardMin) return "hidden";
  if (zoneWidthPx < thresholds.overlayBelow) return "overlay";
  if (zoneWidthPx < thresholds.dockMinWidth) return "compact";
  return "full";
}

/**
 * Parse a zone size string (e.g., "55%", "48px") to a percentage.
 * Pixel values are estimated against a default 1200px viewport.
 */
function parseSizeToPercent(size: string): number {
  if (size.endsWith("%")) {
    return parseFloat(size);
  }
  if (size.endsWith("px")) {
    // Estimate percentage from a 900px available height
    const px = parseFloat(size);
    return (px / 900) * 100;
  }
  return 0;
}

/**
 * Build initial zone sizes from a layout definition.
 */
function buildZoneSizes(layout: LayoutDefinition): Record<string, number> {
  const sizes: Record<string, number> = {};
  for (const [zoneId, zone] of Object.entries(layout.zones)) {
    sizes[zoneId] = parseSizeToPercent(zone.size);
  }
  return sizes;
}

/**
 * Compute all module variants based on zone sizes and thresholds.
 * Uses a rough estimate of 1200px total width for percentage-to-pixel conversion.
 */
function computeVariants(
  layout: LayoutDefinition,
  zoneSizes: Record<string, number>,
): Record<string, ModuleVariant> {
  const variants: Record<string, ModuleVariant> = {};
  const estimatedWidth = typeof window !== "undefined" ? window.innerWidth : 1200;

  for (const [zoneId, zone] of Object.entries(layout.zones)) {
    const zonePct = zoneSizes[zoneId] ?? 0;
    // Bottom zone spans full width — use window width for threshold evaluation
    // Other zones use their percentage-based width
    const isFullWidthZone = zoneId === "bottom";
    const zoneWidthPx = isFullWidthZone
      ? estimatedWidth
      : (zonePct / 100) * estimatedWidth;

    // If zone is collapsed, all modules are hidden
    if (zone.collapsed) {
      for (const moduleId of zone.modules) {
        variants[moduleId] = "hidden";
      }
      continue;
    }

    // If zone has pixel-based size (like "52px"), check it's > 0
    if (!isFullWidthZone && zonePct <= 0) {
      for (const moduleId of zone.modules) {
        variants[moduleId] = "hidden";
      }
      continue;
    }

    for (const moduleId of zone.modules) {
      const thresholds = layout.thresholds[moduleId];
      if (thresholds) {
        variants[moduleId] = evaluateVariant(moduleId, zoneWidthPx, thresholds);
      } else {
        variants[moduleId] = zoneWidthPx > 0 ? "full" : "hidden";
      }
    }
  }

  // Overlaid modules get "overlay" variant
  for (const overlayModules of Object.values(layout.overlays)) {
    for (const moduleId of overlayModules) {
      variants[moduleId] = "overlay";
    }
  }

  return variants;
}

export const LayoutProvider: ParentComponent = (props) => {
  const app = useAppState();

  const [layoutName, setLayoutName] = createSignal<string>(LAYOUT_NAMES[1]); // Default: Balanced
  const [zoneSizes, setZoneSizes] = createSignal<Record<string, number>>({});
  const [moduleVariants, setModuleVariants] = createSignal<Record<string, ModuleVariant>>({});
  const [layoutEditorActive, setLayoutEditorActive] = createSignal(false);
  const [isDragging, setIsDragging] = createSignal(false);

  // Orientation: persisted via app.appSettings().layout_orientation.
  // The local signal mirrors persisted state for snappy UI; setOrientation
  // writes both the signal (immediate) and the backend (eventual). A
  // createEffect below syncs incoming appSettings changes back to the
  // signal so external mutations (e.g. SettingsModal save) reflect live.
  const [orientation, setOrientationSignal] = createSignal<LayoutOrientation>(
    (app.appSettings().layout_orientation as LayoutOrientation) || "HV",
  );

  // Sync persisted -> signal whenever appSettings changes (and ONLY when
  // appSettings changes, not when the local signal does). Reading
  // orientation() directly inside this effect would make orientation a
  // dependency, so optimistic local updates would re-trigger the effect
  // and instantly revert the signal back to the stale persisted value —
  // a race that makes orientation buttons appear to do nothing. untrack()
  // reads the current signal value without subscribing to it.
  createEffect(() => {
    const persisted = app.appSettings().layout_orientation as LayoutOrientation;
    const currentSignal = untrack(() => orientation());
    if (persisted && persisted !== currentSignal) {
      setOrientationSignal(persisted);
    }
  });

  async function setOrientation(o: LayoutOrientation) {
    // Optimistic local update — UI re-renders immediately.
    setOrientationSignal(o);

    // Orientation flip changes the bottom zone's geometry: in HV it's a
    // wide horizontal strip across the bottom (~52px tall); in VH/VV it's
    // a tall narrow column on the right side (needs to be ~120px wide so
    // ActionBar buttons stacked vertically have horizontal breathing room).
    // Bump or restore the size accordingly so the user doesn't have to
    // manually drag every time they flip orientation.
    const goingVertical = o === "VH" || o === "VV";
    if (goingVertical) {
      // Going to vertical-column layout — widen the bottom zone if it's
      // currently at a horizontal-strip default value.
      if (bottomZoneSizePx() < 120) {
        setBottomZoneSizePxSignal(120);
      }
    } else {
      // Going back to HV — reset to the layout def's horizontal-strip size.
      const sizeStr = currentLayout().zones.bottom?.size ?? "52px";
      if (sizeStr.endsWith("px") && bottomZoneSizePx() > 80) {
        setBottomZoneSizePxSignal(Math.max(32, Math.min(600, parseInt(sizeStr, 10) || 52)));
      }
    }

    // Zone shapes changed — recompute module variants so threshold-driven
    // downgrades fire correctly under the new orientation.
    evaluateThresholds();

    // Persist to backend if the value differs from what's currently saved.
    // The guard avoids a redundant invoke when setOrientation is called as
    // a follow-up to an `update_settings` that already included this field.
    const current = app.appSettings();
    if (current.layout_orientation === o) return;
    try {
      await invoke<AppSettings>("update_settings", {
        settings: { ...current, layout_orientation: o },
      });
      log.info("layout", `Orientation persisted: ${o}`);
    } catch (e) {
      log.error("layout", `Failed to persist orientation: ${e}`);
    }
  }

  // UI zoom via native WebView2 API
  const ZOOM_STEPS = [0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 5.0];
  const [zoomLevel, setZoomLevel] = createSignal(1.0);

  function applyZoom(level: number) {
    setZoomLevel(level);
    // Use native WebView2 zoom — scales at the renderer level, no CSS layout issues
    getCurrentWebview().setZoom(level).catch((e) =>
      log.warn("layout", `setZoom failed: ${e}`)
    );
    log.info("layout", `Zoom: ${Math.round(level * 100)}%`);
  }

  function zoomIn() {
    const current = zoomLevel();
    const next = ZOOM_STEPS.find((s) => s > current + 0.001);
    if (next) applyZoom(next);
  }

  function zoomOut() {
    const current = zoomLevel();
    const prev = [...ZOOM_STEPS].reverse().find((s) => s < current - 0.001);
    if (prev) applyZoom(prev);
  }

  function zoomReset() {
    applyZoom(1.0);
  }

  // Derived: current layout definition
  const currentLayout = () => DEFAULT_LAYOUTS[layoutName()] ?? DEFAULT_LAYOUTS[LAYOUT_NAMES[1]];

  // Evaluate thresholds whenever zone sizes or layout changes
  function evaluateThresholds() {
    const variants = computeVariants(currentLayout(), zoneSizes());
    setModuleVariants(variants);
  }

  // Bottom-zone size in pixels (height when split is horizontal, width when vertical).
  // Initialized from the layout def's static `size` string when the preset switches.
  const [bottomZoneSizePx, setBottomZoneSizePxSignal] = createSignal(52);

  function setBottomZoneSizePx(px: number) {
    setBottomZoneSizePxSignal(Math.max(32, Math.min(600, px)));
  }

  // Switch layout preset
  function setLayout(name: string) {
    if (!DEFAULT_LAYOUTS[name]) {
      log.warn("layout", `Unknown layout: ${name}`);
      return;
    }
    log.info("layout", `Switching to ${name}`);
    setLayoutName(name);
    const newSizes = buildZoneSizes(DEFAULT_LAYOUTS[name]);
    setZoneSizes(newSizes);

    // Reset bottom-zone pixel size from the preset's static def.
    const bottomSizeStr = DEFAULT_LAYOUTS[name].zones.bottom?.size ?? "0px";
    if (bottomSizeStr.endsWith("px")) {
      setBottomZoneSizePxSignal(Math.max(32, Math.min(600, parseInt(bottomSizeStr, 10) || 52)));
    }

    evaluateThresholds();
  }

  // Update a single zone's size
  function setZoneSize(zoneId: string, pct: number) {
    const clamped = Math.max(0, Math.min(100, pct));
    setZoneSizes((prev) => ({ ...prev, [zoneId]: clamped }));
    evaluateThresholds();
  }

  function toggleLayoutEditor() {
    setLayoutEditorActive((prev) => !prev);
    log.info("layout", `Layout editor ${layoutEditorActive() ? "deactivated" : "activated"}`);
  }

  // Initialize zone sizes from default layout
  createEffect(() => {
    const layout = currentLayout();
    if (layout && Object.keys(zoneSizes()).length === 0) {
      const sizes = buildZoneSizes(layout);
      setZoneSizes(sizes);
    }
  });

  // Re-evaluate thresholds when zone sizes change
  createEffect(() => {
    // Access the signal to create a dependency
    void zoneSizes();
    evaluateThresholds();
  });

  // Keyboard listener for F5/F6/F7 layout switching + Ctrl+=/Ctrl+-/Ctrl+0 zoom
  function handleKeyDown(e: KeyboardEvent) {
    const layoutForKey = LAYOUT_HOTKEYS[e.key];
    if (layoutForKey) {
      e.preventDefault();
      setLayout(layoutForKey);
      return;
    }

    // Zoom shortcuts (Ctrl/Cmd + =/-/0)
    if (e.ctrlKey || e.metaKey) {
      if (e.key === "=" || e.key === "+") {
        e.preventDefault();
        zoomIn();
      } else if (e.key === "-") {
        e.preventDefault();
        zoomOut();
      } else if (e.key === "0") {
        e.preventDefault();
        zoomReset();
      }
    }
  }

  // Recompute variants on window resize — without this, variants stay stuck
  // at whatever was computed at page load. PowerToys FancyZones (or any
  // narrowing of the window) wouldn't trigger module variant downgrades,
  // so modules would clip off the right edge instead of switching to their
  // compact/overlay variants.
  function handleWindowResize() {
    evaluateThresholds();
  }

  onMount(() => {
    // Initialize with default layout
    setLayout(LAYOUT_NAMES[1]);
    document.addEventListener("keydown", handleKeyDown);
    window.addEventListener("resize", handleWindowResize);
    log.info("layout", "LayoutProvider mounted, default: Balanced");
  });

  onCleanup(() => {
    document.removeEventListener("keydown", handleKeyDown);
    window.removeEventListener("resize", handleWindowResize);
  });

  const value: LayoutContextType = {
    currentLayout,
    layoutName,
    zoneSizes,
    moduleVariants,
    layoutEditorActive,
    isDragging,
    setIsDragging,
    orientation,
    setOrientation,
    zoomLevel,
    zoomIn,
    zoomOut,
    zoomReset,
    setLayout,
    setZoneSize,
    toggleLayoutEditor,
    evaluateThresholds,
    bottomZoneSizePx,
    setBottomZoneSizePx,
  };

  return (
    <LayoutContext.Provider value={value}>
      {props.children}
    </LayoutContext.Provider>
  );
};
