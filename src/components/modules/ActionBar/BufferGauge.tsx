/**
 * BufferGauge — Buffer fill visualization.
 *
 * Shows a horizontal bar with accent fill and duration text.
 * Uses useAppState() directly for buffer stats.
 */

import type { JSX } from "solid-js";
import { useAppState } from "../../../context/AppStateProvider";

interface BufferGaugeProps {
  compact?: boolean;
}

export function BufferGauge(props: BufferGaugeProps): JSX.Element {
  const app = useAppState();

  const bufferSeconds = () => Math.round(app.stats().buffer_duration_seconds);
  const maxBuffer = () => app.appSettings().max_buffer_seconds;
  const fillPct = () => {
    const max = maxBuffer();
    if (max <= 0) return 0;
    return Math.min(100, (app.stats().buffer_duration_seconds / max) * 100);
  };

  // Compact: just the number
  if (props.compact) {
    return (
      <span class="text-[10px] font-mono text-text-secondary tabular-nums">
        {bufferSeconds()}s
      </span>
    );
  }

  return (
    <div class="flex items-center gap-1.5 min-w-[60px]">
      <span class="text-[10px] text-text-secondary uppercase shrink-0">Buf</span>
      <div class="flex-1 h-1.5 rounded-full bg-surface-inset overflow-hidden min-w-[30px]">
        <div
          class="h-full rounded-full bg-accent transition-all"
          style={{ width: `${fillPct()}%` }}
        />
      </div>
      <span class="text-[10px] font-mono text-text-secondary tabular-nums shrink-0">
        {bufferSeconds()}s
      </span>
    </div>
  );
}
