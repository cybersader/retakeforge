import { createEffect, Show } from "solid-js";
import type { DelaySnapshot } from "../../ipc/delayLoop";
import { frameMs } from "../../lib/delayLoopController";
import { drawPool } from "../../lib/simPoolArtwork";

const seconds = (ms: number) => (ms / 1000).toFixed(1) + "s";
const pad = (v: number) => String(v).padStart(2, "0");
export function poolClock(ms: number) {
  const frames = Math.floor(ms / frameMs + 1e-6);
  return `${pad(Math.floor(frames / 1800))}:${pad(Math.floor(frames / 30) % 60)}:${pad(frames % 30)}`;
}

export function DelayCanvasPlayer(props: {
  snapshot: DelaySnapshot | null;
  simulated: boolean;
  kiosk: boolean;
  dim: boolean;
  error: string;
}) {
  let canvas!: HTMLCanvasElement;
  let lastFrame = -1;
  const target = () => props.snapshot?.target;
  const playback = () => props.snapshot?.playback;
  const correction = () => playback()?.correction;
  const ingest = () => props.snapshot?.newestIngestPtsMs;
  const frame = () => {
    const pts = playback()?.displayedPtsMs;
    return pts == null ? undefined : Math.floor(pts / frameMs + 1e-6);
  };
  const banner = () => {
    const s = playback()?.replay;
    switch (s?.transport) {
      case "instant_replay": return "Instant replay";
      case "slow_motion": return `${s.rate}x slow motion`;
      case "frame_step": return "Frame step";
      case "frozen": return "Frozen";
    }
  };
  const overlay = () => {
    if (props.error) return props.error;
    const info = target();
    if (!info) return "Starting delay loop...";
    if (info.phase === "resyncing") return "Signal lost, re-syncing...";
    if (!info.buffer_sufficient && info.phase !== "locked") return "Increase the buffer or shorten the delay";
    if (info.phase === "warming_up") return `Warming up, back in ~${Math.ceil((info.configured_delay_ms - info.actual_delay_ms) / 1000)}s`;
    if (correction()?.mode === "hard_relock") return "Re-locking delay...";
    if (!props.simulated) return "Target available. Desktop video is not connected yet.";
  };
  createEffect(() => {
    const next = frame();
    if (!props.simulated || next === undefined || correction()?.mode === "hard_relock" || next === lastFrame) return;
    const ctx = canvas.getContext("2d");
    if (ctx) drawPool(ctx, lastFrame = next);
  });

  return <div class="relative h-full w-full overflow-hidden bg-media-stage font-mono text-media-text [container-type:inline-size]"
    data-phase={target()?.phase} data-transport={playback()?.replay.transport} data-frame={frame()}>
    {/* mediaSurfaceSlot: keep this node mounted. The desktop MSE video will drawImage here
        and report decoded currentTime, never infer displayed PTS from the target GOP. */}
    <canvas ref={canvas} width="1280" height="640" class="h-full w-full object-contain" aria-label={props.simulated ? "Simulated diving pool camera" : "Desktop camera preview"} />
    <Show when={playback()}>
      <div class="absolute top-[3%] left-[2%] flex gap-2 rounded-lg bg-media-chip px-2 py-1 text-[clamp(9px,1.1cqw,16px)] narrow:gap-4 narrow:px-3 narrow:py-2" classList={{ "opacity-50": props.kiosk }}>
        <div>LIVE INGEST<strong class="block text-[1.5em]">{ingest() == null ? "Unknown" : poolClock(ingest()!)}</strong></div>
        <div class="border-l border-media-edge pl-4">DELAYED DISPLAY<strong class="block text-[1.5em]">{poolClock(playback()!.displayedPtsMs)}</strong></div>
      </div>
      <div class="absolute bottom-[3%] left-[2%] rounded bg-media-chip px-2 py-1 text-[clamp(10px,1.2cqw,16px)]">SIM CAM 01 / F{frame()}</div>
      <Show when={banner()}><strong class="absolute top-[3%] right-[2%] rounded bg-media-chip px-3 py-2 text-[clamp(11px,1.8cqw,26px)] uppercase">{banner()}</strong></Show>
      <div class="absolute right-[2%] bottom-[3%] rounded bg-media-chip px-2 py-1 text-[clamp(10px,1.2cqw,17px)] text-media-text-secondary" data-correction={correction()?.mode}>
        <span class="mr-2 inline-block size-2 rounded-full" classList={{
          "bg-warn": correction()?.mode === "soft_nudge", "bg-danger": correction()?.mode === "hard_relock",
          "bg-media-text-secondary": !correction() || correction()?.mode === "hold",
        }} />
        {ingest() == null ? "Unknown" : seconds(ingest()! - playback()!.displayedPtsMs)} / {seconds(target()!.configured_delay_ms)}
        <Show when={correction()}>{reading => <span> {Math.round(reading().driftMs)}ms{reading().mode === "soft_nudge" ? ` ${reading().rate.toFixed(3)}x` : ""}</span>}</Show>
        <Show when={playback()!.atBufferEdge}> Buffer limit</Show>
      </div>
    </Show>
    <Show when={overlay()}><div role="status" class="absolute inset-0 grid place-items-center p-6 text-center text-[clamp(16px,2.2cqw,32px)]"
      classList={{
        "bg-media-chip text-media-text-secondary": !props.dim,
        "bg-media-stage text-media-text-tertiary": props.dim,
      }}>{overlay()}</div></Show>
  </div>;
}
