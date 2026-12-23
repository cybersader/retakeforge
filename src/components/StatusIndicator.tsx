import type { StreamStats } from "../types";

function formatDuration(ms: number): string {
  const totalSeconds = Math.floor(ms / 1000);
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${minutes}:${seconds.toString().padStart(2, "0")}`;
}

interface Props {
  stats: StreamStats;
}

export function StatusIndicator(props: Props) {
  const statusText = () => {
    if (props.stats.is_paused) {
      return "Paused · OBS still streaming";
    }
    if (props.stats.is_streaming) {
      const dur = formatDuration(props.stats.streaming_duration_ms);
      const bitrate =
        props.stats.bitrate_kbps > 0
          ? ` @ ${props.stats.bitrate_kbps.toFixed(0)} kbps`
          : "";
      return `Streaming ${dur}${bitrate}`;
    }
    if (props.stats.gop_count > 0) return "Connected to OBS";
    return "Waiting for OBS";
  };

  const dotClass = () => {
    if (props.stats.is_paused) return "bg-accent";
    if (props.stats.is_streaming) return "bg-danger animate-pulse-recording";
    if (props.stats.gop_count > 0) return "bg-success";
    return "bg-text-secondary opacity-50";
  };

  return (
    <header class="flex items-center justify-between px-5 py-3 bg-surface-raised border-b border-border h-14 shrink-0">
      <div class="flex items-center gap-2.5">
        <span
          class={`w-2.5 h-2.5 rounded-full transition-colors duration-150 ${dotClass()}`}
        />
        <span class="text-sm font-medium text-text-secondary">{statusText()}</span>
      </div>

      <h1 class="text-base font-semibold tracking-tight">RetakeForge</h1>

      {/* Spacer for future chrome controls */}
      <div class="w-20" />
    </header>
  );
}
