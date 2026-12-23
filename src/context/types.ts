/**
 * Layout System Types
 *
 * Zone, module, layout, and threshold definitions for the configurable workspace.
 */

/** Identifiers for first-class draggable modules */
export type ModuleId =
  | "viewport"
  | "segment-browser"
  | "action-bar"
  | "minimap"
  | "export-bar"
  | "waveform"
  | "buffer-gauge";

/** How a module renders based on available space */
export type ModuleVariant = "full" | "compact" | "overlay" | "hidden";

/** Zone identifier — string key in a layout definition */
export type ZoneId = string;

/** Per-module thresholds that control variant transitions */
export interface ThresholdConfig {
  /** Minimum zone width (px) to render docked at full size */
  dockMinWidth: number;
  /** Below this width (px), switch from docked to overlay */
  overlayBelow: number;
  /** Absolute minimum (px) — below this, hide entirely */
  hardMin: number;
}

/** A zone is a named region that holds an ordered list of modules */
export interface ZoneDefinition {
  /** Modules rendered in this zone, in order */
  modules: ModuleId[];
  /** CSS size hint (e.g., "55%", "48px", "1fr") */
  size: string;
  /** Stack direction within the zone */
  direction: "row" | "column";
  /** Whether the zone starts collapsed */
  collapsed?: boolean;
}

/** A complete layout definition — named preset with zones, overlays, and thresholds */
export interface LayoutDefinition {
  /** Human-readable layout name */
  name: string;
  /** Zone definitions keyed by zone ID */
  zones: Record<ZoneId, ZoneDefinition>;
  /** Overlay assignments: host module -> list of modules overlaid on it */
  overlays: Record<string, ModuleId[]>;
  /** Per-module threshold configs */
  thresholds: Record<string, ThresholdConfig>;
}

/** Display metadata for a module (used in layout editor, headers, etc.) */
export interface ModuleInfo {
  id: ModuleId;
  label: string;
  icon?: string;
}

/** All known modules with display metadata */
export const MODULE_REGISTRY: Record<ModuleId, ModuleInfo> = {
  viewport: { id: "viewport", label: "Viewport" },
  "segment-browser": { id: "segment-browser", label: "Segment Browser" },
  "action-bar": { id: "action-bar", label: "Action Bar" },
  minimap: { id: "minimap", label: "Minimap" },
  "export-bar": { id: "export-bar", label: "Export Bar" },
  waveform: { id: "waveform", label: "Waveform" },
  "buffer-gauge": { id: "buffer-gauge", label: "Buffer Gauge" },
};
