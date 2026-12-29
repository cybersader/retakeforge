/**
 * Viewport — Live video area module.
 *
 * Shows MSE hardware-decoded video when streaming from OBS.
 * Falls back to camera icon placeholder when idle.
 */

import { obsServer, obsWaiting } from "../../../lib/obsAddress";
import { Switch, Match, Show, createSignal, createEffect } from "solid-js";
import type { JSX } from "solid-js";
import { useAppState } from "../../../context/AppStateProvider";
import { useLayout } from "../../../context/LayoutProvider";
import { VideoPlayer } from "./VideoPlayer";

function formatElapsed(ms: number): string {
  const totalSec = Math.floor(ms / 1000);
  const min = Math.floor(totalSec / 60);
  const sec = totalSec % 60;
  return `${String(min).padStart(2, "0")}:${String(sec).padStart(2, "0")}`;
}

function formatBitrate(kbps: number): string {
  if (kbps >= 1000) return `${(kbps / 1000).toFixed(1)} Mbps`;
  return `${Math.round(kbps)} kbps`;
}

export function Viewport(): JSX.Element {
  const app = useAppState();
  const layout = useLayout();

  const variant = () => layout.moduleVariants()["viewport"] ?? "full";
  const isStreaming = () => app.stats().is_streaming;
  const isPaused = () => app.stats().is_paused;
  const gopCount = () => app.stats().gop_count;
  const gopTotal = () => app.stats().gops_completed;

  // Once we've ever received GOPs, keep VideoPlayer mounted
  const [hasEverStreamed, setHasEverStreamed] = createSignal(false);
  createEffect(() => {
    if (gopCount() > 0) setHasEverStreamed(true);
  });

  // Once streamed, always keep VideoPlayer mounted — unmounting kills the MSE pipeline
  const showVideo = () => hasEverStreamed();

  const statusColor = () => {
    if (isPaused()) return "#f87171";
    if (isStreaming()) return "#4ade80";
    return "#9ca3af";
  };

  return (
    <Switch>
      <Match when={variant() === "hidden"}>{null}</Match>

      <Match when={variant() === "compact"}>
        <div class="relative h-full w-full overflow-hidden bg-black rounded">
          <Show when={showVideo()}>
            <VideoPlayer gopTotal={gopTotal()} arriving={isStreaming() && !isPaused()} />
          </Show>
          <Show when={!showVideo()}>
            <div class="flex items-center justify-center h-full text-gray-500 text-xs">
              {isStreaming() ? "Buffering..." : "No stream"}
            </div>
          </Show>
        </div>
      </Match>

      <Match when={variant() === "full" || variant() === "overlay"}>
        <div class="relative flex-1 overflow-hidden bg-black">
          {/* Video layer — fills entire viewport. Once mounted, never unmount (kills MSE). */}
          <Show when={hasEverStreamed()}>
            <div class="absolute inset-0">
              <VideoPlayer gopTotal={gopTotal()} arriving={isStreaming() && !isPaused()} />
            </div>
          </Show>

          {/* Idle placeholder — centered, shown ONLY when we've never streamed */}
          <Show when={!hasEverStreamed()}>
            <div class="absolute inset-0 flex flex-col items-center justify-center"
                 style={{ background: "linear-gradient(135deg, #1a1a2e, #16213e, #0f3460)" }}>
              <Show
                when={isStreaming()}
                fallback={
                  <div class="flex flex-col items-center gap-3 text-gray-400">
                    <svg width="48" height="48" viewBox="0 0 24 24" fill="none"
                      stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"
                      class="opacity-40">
                      <path d="M23 19a2 2 0 0 1-2 2H3a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h4l2-3h6l2 3h4a2 2 0 0 1 2 2z" />
                      <circle cx="12" cy="13" r="4" />
                    </svg>
                    <span class="text-sm font-medium">Waiting for OBS stream</span>
                    <span class="text-xs opacity-60 font-mono">{obsServer(app.stats()) ?? obsWaiting(app.stats())}</span>
                  </div>
                }
              >
                <div class="flex items-center gap-2 text-gray-400">
                  <div class="w-2 h-2 rounded-full animate-pulse" style={{ background: statusColor() }} />
                  <span class="text-sm">Buffering video...</span>
                </div>
              </Show>
            </div>
          </Show>

          {/* Stats overlay — bottom-left corner, always on top when streaming */}
          <Show when={isStreaming()}>
            <div class="absolute bottom-2 left-2 z-20 flex flex-col gap-0.5 bg-black/50 rounded px-2 py-1 text-xs backdrop-blur-sm font-mono">
              <div class="flex items-center gap-2">
                <div class="w-2 h-2 rounded-full shrink-0"
                     style={{ background: statusColor(), animation: !isPaused() ? "pulse-recording 1s infinite" : "none" }} />
                <span class="text-gray-200">
                  {formatElapsed(app.stats().streaming_duration_ms)}
                </span>
                <span class="text-gray-400">
                  {formatBitrate(app.stats().bitrate_kbps)} · {gopCount()} GOPs
                </span>
              </div>
              {/* Pipeline latency metrics */}
              <div class="text-gray-500 text-[9px] flex gap-2">
                <span>gop:{(app.stats().last_gop_assembly_us / 1000).toFixed(0)}ms</span>
                <span>push:{(app.stats().last_buffer_push_us / 1000).toFixed(1)}ms</span>
                <span>mux:{(app.stats().last_mux_us / 1000).toFixed(1)}ms</span>
                <span>cache:{app.stats().fmp4_cache_hits ?? 0}/{(app.stats().fmp4_cache_hits ?? 0) + (app.stats().fmp4_cache_misses ?? 0)}</span>
              </div>
            </div>
          </Show>
        </div>
      </Match>
    </Switch>
  );
}
