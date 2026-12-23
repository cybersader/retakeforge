import type { StreamStats } from "../types";

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(2)} MB`;
}

function formatDuration(ms: number): string {
  const totalSeconds = Math.floor(ms / 1000);
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${minutes}:${seconds.toString().padStart(2, "0")}`;
}

interface Props {
  stats: StreamStats;
  maxSeconds: number;
  flashing: boolean;
}

export function BufferBar(props: Props) {
  const displaySeconds = () => props.stats.buffer_duration_seconds;

  const percent = () =>
    Math.min(100, (displaySeconds() / props.maxSeconds) * 100);

  const label = () => {
    const segments = props.stats.gop_count;
    if (props.stats.is_streaming) {
      const streamDur = formatDuration(props.stats.streaming_duration_ms);
      return `Buffer: ${props.stats.buffer_duration_seconds.toFixed(1)}s (${segments} segments) · Stream: ${streamDur} · ${formatBytes(props.stats.bytes_received)}`;
    }
    return `Buffer: ${props.stats.buffer_duration_seconds.toFixed(1)}s (${segments} segments)`;
  };

  return (
    <div class="w-full px-6">
      <div class="h-2 bg-border rounded-full overflow-hidden">
        <div
          class={`h-full bg-accent rounded-full transition-all duration-300 ${props.flashing ? "animate-flash-rewind" : ""}`}
          style={{ width: `${percent()}%` }}
        />
      </div>
      <p class="text-xs text-text-secondary text-center mt-2">{label()}</p>
    </div>
  );
}
