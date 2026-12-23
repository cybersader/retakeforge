import type { TakeState } from "../../types/primitives";
import { TAKE_STATE_DEFS } from "../../lib/takeStates";

/**
 * Take-state presentation map derived from the take-state registry (`src/lib/takeStates.ts`),
 * which owns each state's key, label, glyph, and output projection. This map holds static
 * Tailwind utility class literals mapped to semantic design tokens so Tailwind emits them.
 *
 * `label` is the badge abbreviation (`short`) and `full` is the default display name.
 * Components showing the configurable name read reactive `stateLabel(key)` from the registry.
 * Recording status is tracked separately via transient `recordingTakeId`.
 */
export interface TakeStatePresentation {
  dot: string; // bg-* for the small status dot
  badge: string; // bg-* + text-* for the corner badge
  label: string; // short badge label
  full: string; // default human name (configurable name lives in stateLabel())
  text: string; // text-* in the state color (glyph variant + row badges)
  glyph: string; // a distinct SHAPE per state → color-independent readout (WCAG 1.4.1)
}

export const TAKE_STATE = Object.fromEntries(
  TAKE_STATE_DEFS.map((d) => [
    d.key,
    { dot: d.dot, badge: d.badge, label: d.short, full: d.label, text: d.text, glyph: d.glyph },
  ]),
) as Record<TakeState, TakeStatePresentation>;

/** What a take row's fixed leading column carries for ONE row. */
export type TakeRowLeading = "status" | "recording" | "empty";

export interface TakeRowStatusLayout {
  /** Reserve the fixed leading column for every row in a list so columns stay aligned
   *  even when only some rows are recording. */
  leadingSlot: boolean;
  /** What the leading column shows for THIS row. */
  leading: TakeRowLeading;
  /** Grouped keep-status indicator (mark + label) on the trailing side of THIS row. */
  trailingStatus: boolean;
  /** Separate REC chip on the trailing side (the `good-and-rec` recording tag). */
  trailingRecording: boolean;
}

/**
 * Computes where a take row places its keep-status indicator and recording tag.
 *
 * The keep-status mark and label render together as one unit on the side selected by
 * `badge-side`. The `recording-tag` axis is orthogonal: `rec-front` puts REC/PAUSE in the
 * leading column and hides keep-status while recording (since keep-status applies after
 * capture), while `good-and-rec` keeps keep-status in place and adds a separate REC chip.
 * Recording status is transient rather than a keep-status.
 *
 * Kept pure so placement rules can be unit-tested without mounting a browser.
 */
export function takeRowStatusLayout(input: {
  badgeSide: string;
  recordingTag: string;
  recording: boolean;
}): TakeRowStatusLayout {
  const statusLeft = input.badgeSide === "left";
  const recFrontAxis = input.recordingTag === "rec-front";
  const recFront = input.recording && recFrontAxis;
  return {
    // Reserved whenever ANY row could need it: the status lives there, or REC can appear there.
    leadingSlot: statusLeft || recFrontAxis,
    leading: recFront ? "recording" : statusLeft ? "status" : "empty",
    trailingStatus: !recFront && !statusLeft,
    trailingRecording: input.recording && !recFront,
  };
}
