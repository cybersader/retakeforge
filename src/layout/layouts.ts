/**
 * Default Layout Definitions — The Forge
 *
 * Three preset layouts: Capture (minimal), Balanced, Curation (full browser).
 * Each layout defines zones, overlay assignments, and per-module thresholds.
 */

import type { LayoutDefinition } from "../context/types";

/** Default threshold configs for each module */
const VIEWPORT_THRESHOLDS = { dockMinWidth: 320, overlayBelow: 200, hardMin: 0 };
const SEGMENT_BROWSER_THRESHOLDS = { dockMinWidth: 280, overlayBelow: 180, hardMin: 120 };
const ACTION_BAR_THRESHOLDS = { dockMinWidth: 400, overlayBelow: 200, hardMin: 0 };
const MINIMAP_THRESHOLDS = { dockMinWidth: 200, overlayBelow: 120, hardMin: 60 };
const EXPORT_BAR_THRESHOLDS = { dockMinWidth: 240, overlayBelow: 160, hardMin: 100 };
const WAVEFORM_THRESHOLDS = { dockMinWidth: 300, overlayBelow: 200, hardMin: 100 };
const BUFFER_GAUGE_THRESHOLDS = { dockMinWidth: 120, overlayBelow: 80, hardMin: 40 };

const SHARED_THRESHOLDS = {
  viewport: VIEWPORT_THRESHOLDS,
  "segment-browser": SEGMENT_BROWSER_THRESHOLDS,
  "action-bar": ACTION_BAR_THRESHOLDS,
  minimap: MINIMAP_THRESHOLDS,
  "export-bar": EXPORT_BAR_THRESHOLDS,
  waveform: WAVEFORM_THRESHOLDS,
  "buffer-gauge": BUFFER_GAUGE_THRESHOLDS,
};

/**
 * Capture layout — viewport-dominant, minimal chrome.
 * Sidebar collapsed, action bar + minimap overlaid on viewport.
 */
const CAPTURE: LayoutDefinition = {
  name: "Capture",
  zones: {
    main: {
      modules: ["viewport"],
      size: "88%",
      direction: "column",
    },
    sidebar: {
      modules: ["segment-browser"],
      size: "12%",
      direction: "column",
      collapsed: true,
    },
    bottom: {
      modules: [],
      size: "0px",
      direction: "row",
    },
  },
  overlays: {
    viewport: ["action-bar", "minimap"],
  },
  thresholds: SHARED_THRESHOLDS,
};

/**
 * Balanced layout — viewport and browser side by side, action bar docked bottom.
 */
const BALANCED: LayoutDefinition = {
  name: "Balanced",
  zones: {
    main: {
      modules: ["viewport"],
      size: "55%",
      direction: "column",
    },
    sidebar: {
      modules: ["segment-browser", "waveform", "minimap", "export-bar"],
      size: "45%",
      direction: "column",
    },
    bottom: {
      modules: ["action-bar"],
      size: "52px",
      direction: "row",
    },
  },
  overlays: {},
  thresholds: SHARED_THRESHOLDS,
};

/**
 * Curation layout — browser-dominant for detailed editing.
 */
const CURATION: LayoutDefinition = {
  name: "Curation",
  zones: {
    main: {
      modules: ["viewport"],
      size: "28%",
      direction: "column",
    },
    sidebar: {
      modules: ["segment-browser", "waveform", "minimap", "export-bar"],
      size: "72%",
      direction: "column",
    },
    bottom: {
      modules: ["action-bar"],
      size: "52px",
      direction: "row",
    },
  },
  overlays: {},
  thresholds: SHARED_THRESHOLDS,
};

/** All default layouts, keyed by name */
export const DEFAULT_LAYOUTS: Record<string, LayoutDefinition> = {
  Capture: CAPTURE,
  Balanced: BALANCED,
  Curation: CURATION,
};

/** Layout names in display order */
export const LAYOUT_NAMES = ["Capture", "Balanced", "Curation"] as const;

/** Hotkey mapping for quick layout switching */
export const LAYOUT_HOTKEYS: Record<string, string> = {
  F5: "Capture",
  F6: "Balanced",
  F7: "Curation",
};
