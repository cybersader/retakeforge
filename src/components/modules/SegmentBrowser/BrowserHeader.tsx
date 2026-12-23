/**
 * BrowserHeader — Header inside the Segment Browser module.
 *
 * Shows: label, mini status line, orientation switcher, auto-save indicator, counts.
 */

import { Show } from "solid-js";
import type { JSX } from "solid-js";
import { useAppState } from "../../../context/AppStateProvider";
import { useLayout } from "../../../context/LayoutProvider";
import { formatDuration } from "../../../utils/formatDuration";
import type { LayoutOrientation } from "../../../types";

const ORIENTATIONS = ["HV", "VH", "VV"] as const;

export function BrowserHeader(): JSX.Element {
  const app = useAppState();
  const layout = useLayout();

  const segCount = () => app.session.segments.length;
  const takeCount = () =>
    app.session.segments.reduce((sum, seg) => sum + seg.takes.length, 0);

  const activeSegIndex = () => {
    const segs = app.session.segments;
    if (segs.length === 0) return 0;
    // Find the segment with an active, recording take
    const idx = segs.findIndex((s) =>
      s.takes.some((t) => t.state === "Active" && t.end_pts_ms === null),
    );
    return idx >= 0 ? idx + 1 : segs.length;
  };

  const activeTakeIndex = () => {
    const segs = app.session.segments;
    for (const seg of segs) {
      const active = seg.takes.find(
        (t) => t.state === "Active" && t.end_pts_ms === null,
      );
      if (active) return active.order + 1;
    }
    // Fallback: last active take
    for (const seg of segs) {
      const active = seg.takes.find((t) => t.state === "Active");
      if (active) return active.order + 1;
    }
    return 0;
  };

  const statusLine = () => {
    const s = app.stats();
    const dur = formatDuration(s.streaming_duration_ms);
    const bitrate =
      s.bitrate_kbps > 0 ? `${(s.bitrate_kbps / 1000).toFixed(1)} Mbps` : "--";
    return `Seg ${activeSegIndex()} : Take ${activeTakeIndex()} · ${dur} · ${bitrate}`;
  };

  return (
    <div class="flex items-center gap-2 px-2 py-1 border-b border-border text-xs shrink-0 min-h-[28px]">
      {/* Label */}
      <span class="uppercase text-text-secondary font-medium tracking-wider text-[10px] shrink-0">
        Segment Browser
      </span>

      {/* Mini status */}
      <Show when={app.stats().is_streaming}>
        <span class="text-text-secondary font-mono text-[10px] truncate">
          {statusLine()}
        </span>
      </Show>

      <div class="flex-1" />

      {/* Segment/take count */}
      <span class="text-text-secondary text-[10px] shrink-0">
        {segCount()} seg &middot; {takeCount()} takes
      </span>

      {/* Orientation switcher */}
      <div class="flex gap-px rounded overflow-hidden border border-border shrink-0">
        {ORIENTATIONS.map((o) => (
          <button
            class={`px-1.5 py-0.5 text-[10px] font-mono transition-colors ${
              layout.orientation() === o
                ? "bg-accent text-accent-contrast"
                : "bg-surface-inset text-text-secondary hover:bg-border"
            }`}
            onClick={() => layout.setOrientation(o as LayoutOrientation)}
            title={`${o} orientation`}
          >
            {o}
          </button>
        ))}
      </div>
    </div>
  );
}
