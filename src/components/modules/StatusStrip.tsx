/**
 * StatusStrip — Minimal status indicators in the app chrome bar.
 *
 * Shows:
 * - OBS connection dot (green=streaming, yellow=paused, gray=disconnected)
 * - Recording indicator (pulsing red dot + "Rec" when streaming and not paused)
 * - Layout name (italic, muted)
 *
 * Uses useAppState() for stream stats and useLayout() for layout name.
 */

import { createSignal, onMount, onCleanup } from "solid-js";
import type { JSX } from "solid-js";
import { useAppState } from "../../context/AppStateProvider";
import { useLayout } from "../../context/LayoutProvider";
import { log } from "../../logger";

export function StatusStrip(): JSX.Element {
  const app = useAppState();
  const layout = useLayout();

  /** OBS dot color: green = streaming, yellow = paused, gray = disconnected */
  const obsDotColor = () => {
    const s = app.stats();
    if (s.is_streaming && !s.is_paused) return "bg-success";
    if (s.is_streaming && s.is_paused) return "bg-yellow-400";
    if (s.bytes_received > 0) return "bg-yellow-400";
    return "bg-text-secondary opacity-50";
  };

  const obsLabel = () => {
    const s = app.stats();
    if (s.is_streaming) return "OBS";
    if (s.bytes_received > 0) return "OBS";
    return "OBS";
  };

  // Live clock — aligns to log timestamps for debugging/screenshots
  const [clock, setClock] = createSignal("");
  let clockInterval: ReturnType<typeof setInterval>;
  onMount(() => {
    const tick = () => {
      const now = new Date();
      const h = String(now.getHours()).padStart(2, "0");
      const m = String(now.getMinutes()).padStart(2, "0");
      const s = String(now.getSeconds()).padStart(2, "0");
      const ms = String(now.getMilliseconds()).padStart(3, "0");
      setClock(`${h}:${m}:${s}.${ms}`);
    };
    tick();
    clockInterval = setInterval(tick, 50);
  });
  onCleanup(() => clearInterval(clockInterval));

  // OBS stream toggle via WebSocket
  const [obsToggling, setObsToggling] = createSignal(false);
  async function toggleObsStream() {
    if (obsToggling()) return;
    setObsToggling(true);
    try {
      const OBSWebSocket = (await import("obs-websocket-js")).default;
      const obs = new OBSWebSocket();
      const settings = app.appSettings();
      await obs.connect(
        `ws://${settings.obs_host}:${settings.obs_port}`,
        settings.obs_password || undefined,
      );
      const status = await obs.call("GetStreamStatus");
      if (status.outputActive) {
        await obs.call("StopStream");
        log.info("obs", "Stopped OBS stream");
      } else {
        await obs.call("StartStream");
        log.info("obs", "Started OBS stream");
      }
      await obs.disconnect();
    } catch (e) {
      log.error("obs", `Stream toggle failed: ${e}`);
    } finally {
      setObsToggling(false);
    }
  }

  /** Recording state: streaming + not paused */
  const isRecording = () => app.stats().is_streaming && !app.stats().is_paused;

  /** Recording dot color */
  const recDotClass = () => {
    if (isRecording()) return "bg-danger animate-pulse-recording";
    if (app.stats().is_paused) return "bg-yellow-400";
    return "bg-border";
  };

  const recLabel = () => {
    if (isRecording()) return "Rec";
    if (app.stats().is_paused) return "Paused";
    return "Idle";
  };

  return (
    // Responsive collapse: low-priority items (clock, layout name, indicator
    // text labels) hide first when the window narrows. The Stream button +
    // both dots always stay visible since they're the load-bearing controls.
    // min-w-0 lets the strip shrink inside its flex parent so the right edge
    // doesn't bleed off the window (the FancyZones / narrow-window bug).
    <div class="flex items-center gap-3 text-xs text-text-secondary min-w-0 overflow-hidden">
      {/* OBS connection indicator — text label hides on narrow */}
      <div class="flex items-center gap-1.5 shrink-0" title="OBS connection">
        <div class={`w-2 h-2 rounded-full ${obsDotColor()}`} />
        <span class="hidden sm:inline">{obsLabel()}</span>
      </div>

      {/* Recording indicator — text label hides on narrow */}
      <div class="flex items-center gap-1.5 shrink-0" title="Recording status">
        <div class={`w-2 h-2 rounded-full ${recDotClass()}`} />
        <span class="hidden sm:inline">{recLabel()}</span>
      </div>

      {/* Layout name — first to hide */}
      <span
        class="italic opacity-70 hidden md:inline shrink-0"
        title="Current layout (F5/F6/F7 to switch)"
      >
        {layout.layoutName()}
      </span>

      {/* Live clock — also hides on narrow (lowest priority) */}
      <span class="font-mono opacity-50 tabular-nums hidden lg:inline shrink-0" title="Local time (matches log timestamps)">
        {clock()}
      </span>

      {/* OBS stream toggle — never hides; primary control */}
      <button
        class={`px-1.5 py-0.5 rounded text-[10px] font-medium transition-colors shrink-0 ${
          app.stats().is_streaming
            ? "bg-danger/20 text-danger hover:bg-danger/30"
            : "bg-success/20 text-success hover:bg-success/30"
        } ${obsToggling() ? "opacity-50" : ""}`}
        onClick={toggleObsStream}
        disabled={obsToggling()}
        title={app.stats().is_streaming ? "Stop OBS stream" : "Start OBS stream"}
      >
        {obsToggling() ? "..." : app.stats().is_streaming ? "Stop" : "Stream"}
      </button>
    </div>
  );
}
