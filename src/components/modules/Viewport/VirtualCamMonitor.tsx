import { createSignal, createEffect, onCleanup, onMount, Show } from "solid-js";
import { log } from "../../../logger";
import { invoke } from "@tauri-apps/api/core";
import { resolveMediaTransport, fetchMirrorFrame, type MediaTransport } from "../../../lib/mediaTransport";

/**
 * VirtualCamMonitor provides a near-real-time live monitor.
 * It is monitor-only (pre-encode, low-latency, and not proof of recorded output; the GOP
 * pipeline remains the source of truth), so it displays a "not the recorded signal" badge
 * and never touches recording state.
 *
 * Two capture paths, selected once per session by platform:
 * - Linux (WebKitGTK): backend mirror. WebKitGTK's getUserMedia capture pipeline cannot
 *   decode v4l2loopback devices (WebKit bug 319781, incompatible DMABuf caps), so the Rust
 *   backend reads the device directly (FFmpeg to MJPEG over rfcache `/mirror/frame` or
 *   base64 invoke) and polls frames onto a canvas. The backend idles out after 10s without
 *   fetches; the mirror is monitor-only and never enters ingest.
 * - Windows (WebView2): getUserMedia, painting frames through canvas drawImage because
 *   WebView2 does not composite <video> directly.
 *
 * Opt-in behind the `live-monitor-source` variant (default is the GOP pipeline). Fails
 * gracefully with named states and log lines rather than a silent black viewport.
 */

type VcState = "searching" | "live" | "no-device" | "denied" | "error";
type MirrorStatus = { running: boolean; device?: string; frame_seq: number; error?: string };

// OBS exposes the device as "OBS Virtual Camera" (Win DirectShow / macOS / v4l2loopback).
const OBS_LABEL = /obs[\s-]*virtual|virtual[\s-]*cam/i;

// Linux webviews are WebKitGTK. There the getUserMedia path is dead (bug 319781), so the
// backend mirror takes over; Windows/WebView2 keeps the in-webview camera.
function isLinuxWebview(): boolean {
  const p = (navigator.platform || "").toLowerCase();
  const ua = navigator.userAgent || "";
  return (p.includes("linux") || /x11|linux/.test(ua.toLowerCase())) && !/android/.test(ua.toLowerCase());
}

// Backend mirror pacing: capture is 15 fps (~66 ms); no new frame seq for 3s = stall
// (mirrors mirror.rs STALL_AFTER_MS).
const MIRROR_POLL_MS = 66;
const MIRROR_STALL_MS = 3000;

export function VirtualCamMonitor(props: { onState?: (s: VcState) => void; onDevice?: (label: string) => void } = {}) {
  const [state, setState] = createSignal<VcState>("searching");
  const useBackendMirror = isLinuxWebview();
  const [stalled, setStalled] = createSignal(false);
  const [stallReason, setStallReason] = createSignal<string | undefined>();
  // Surface the state so the parent can render the "not the saved video" badge in the viewport
  // CHROME layer (above the stats overlay) — inside this z-[4] monitor it would sit behind it.
  createEffect(() => props.onState?.(state()));
  let videoEl: HTMLVideoElement | undefined;
  let canvasEl: HTMLCanvasElement | undefined;
  let stream: MediaStream | undefined;
  let disposed = false;
  let rafId: number | undefined;

  const stopStream = () => {
    stream?.getTracks().forEach((t) => t.stop());
    stream = undefined;
    if (videoEl) videoEl.srcObject = null;
  };

  function reportStall(reason: string) {
    if (stalled()) return;
    setStallReason(reason);
    setStalled(true);
    log.warn("viewport", `virtual-cam monitor stall: ${reason}`);
  }

  function clearStall() {
    if (stalled()) {
      setStalled(false);
      setStallReason(undefined);
      log.info("viewport", "virtual-cam monitor: frames advancing again");
    }
  }

  // ── Backend mirror path (Linux) ─────────────────────────────────────────────────────
  let mirrorTransport: MediaTransport | undefined;
  let mirrorSeq = 0;
  let lastFrameMs = 0;
  let mirrorTimer: ReturnType<typeof setTimeout> | undefined;
  let mirrorRunId = 0; // cancels stale poll loops after Retry/stop

  async function startMirror(attempt = 0) {
    if (disposed) return;
    const runId = ++mirrorRunId;
    setState("searching");
    setStalled(false);
    setStallReason(undefined);
    mirrorSeq = 0;
    lastFrameMs = Date.now();
    log.info("viewport", "virtual-cam monitor: starting backend mirror capture");
    try {
      const st = await invoke<MirrorStatus>("mirror_start");
      if (disposed || runId !== mirrorRunId) return;
      if (!st.running) {
        setMirrorError(st.error || "backend mirror did not start");
        return;
      }
      props.onDevice?.(st.device || "Camera input");
      setState("live");
      log.info("viewport", `virtual-cam monitor live: backend mirror (${st.device ?? "unknown device"})`);
      pollFrames(runId);
    } catch (e) {
      if (attempt < 1) {
        // One immediate retry — mirror_start is idempotent and early IPC can race setup.
        setTimeout(() => void startMirror(attempt + 1), 500);
        return;
      }
      setMirrorError(String(e));
    }
  }

  function setMirrorError(msg: string) {
    log.warn("viewport", `virtual-cam monitor failed: ${msg}`);
    // Two user-actionable shapes: no device yet → the "start it in OBS" copy; anything else
    // (ffmpeg missing, spawn failure) → generic error copy that names the message.
    if (/no v4l2 capture device/i.test(msg)) {
      setState("no-device");
    } else {
      setState("error");
      setStallReason(msg);
    }
    setStalled(false);
  }

  function pollFrames(runId: number) {
    if (disposed || runId !== mirrorRunId) return;
    mirrorTimer = setTimeout(async () => {
      if (disposed || runId !== mirrorRunId) return;
      try {
        mirrorTransport ??= await resolveMediaTransport();
        const frame = await fetchMirrorFrame(mirrorTransport);
        if (disposed || runId !== mirrorRunId) return;
        if (frame && frame.seq !== mirrorSeq) {
          mirrorSeq = frame.seq;
          lastFrameMs = Date.now();
          drawFrame(frame.buf);
          clearStall();
        }
        if (state() === "live" && Date.now() - lastFrameMs > MIRROR_STALL_MS) {
          reportStall("no new frames from the backend mirror for 3s");
        }
      } catch (e) {
        // A single failed fetch (e.g. the teardown race at idle-stop) must not kill the
        // monitor; the stall watch names it if frames never resume.
        log.debug?.("viewport", `mirror frame fetch failed: ${e}`);
      }
      pollFrames(runId);
    }, MIRROR_POLL_MS);
  }

  let lastBitmap: ImageBitmap | undefined;
  function drawFrame(buf: ArrayBuffer) {
    if (!canvasEl) return;
    createImageBitmap(new Blob([buf], { type: "image/jpeg" }))
      .then((bmp) => {
        if (disposed || !canvasEl) { bmp.close(); return; }
        lastBitmap?.close();
        lastBitmap = bmp;
        const parent = canvasEl.parentElement;
        const cssW = parent?.clientWidth || 640;
        const cssH = parent?.clientHeight || 360;
        const dpr = window.devicePixelRatio || 1;
        const bufW = Math.round(cssW * dpr);
        const bufH = Math.round(cssH * dpr);
        if (bufW > 0 && bufH > 0 && (canvasEl.width !== bufW || canvasEl.height !== bufH)) {
          canvasEl.width = bufW;
          canvasEl.height = bufH;
        }
        const ctx = canvasEl.getContext("2d");
        if (!ctx || bufW === 0 || bufH === 0) return;
        const scale = Math.min(bufW / bmp.width, bufH / bmp.height);
        const dw = bmp.width * scale;
        const dh = bmp.height * scale;
        ctx.fillStyle = "black";
        ctx.fillRect(0, 0, bufW, bufH);
        ctx.drawImage(bmp, (bufW - dw) / 2, (bufH - dh) / 2, dw, dh);
      })
      .catch((e) => log.debug?.("viewport", `mirror draw failed: ${e}`));
  }

  async function stopMirror() {
    mirrorRunId++; // cancel any poll loop
    if (mirrorTimer) clearTimeout(mirrorTimer);
    lastBitmap?.close();
    lastBitmap = undefined;
    try {
      await invoke("mirror_stop");
    } catch { /* stale binary without the command — nothing to stop */ }
  }
  // ── End backend mirror path ─────────────────────────────────────────────────────────

  // ── getUserMedia path (Windows/WebView2) ────────────────────────────────────────────
  // Frame-flow watch: once "live", watch whether the video element is actually presenting
  // frames. Zero-size or a frozen currentTime across 3 checks (2s apart) latches a stall —
  // named in the log AND on screen, never a silent black box.
  let stallChecks = 0;
  let lastVideoTime = -1;
  let watchTimer: ReturnType<typeof setInterval> | undefined;
  function watchFrames() {
    if (disposed || state() !== "live" || useBackendMirror) return;
    const v = videoEl;
    if (v && v.videoWidth === 0) {
      stallChecks += 1;
      if (stallChecks === 3 && !stalled()) {
        reportStall("device stream attached but no frames decode (no video dimensions)");
        log.warn("viewport", "virtual-cam monitor: device stream attached but no video dimensions (no frames decoding)");
      }
    } else if (v && v.currentTime === lastVideoTime) {
      stallChecks += 1;
      if (stallChecks === 3 && !stalled()) {
        reportStall("frames not advancing");
        log.warn("viewport", "virtual-cam monitor: frames not advancing (render=canvas)");
      }
    } else {
      clearStall();
      stallChecks = 0;
      lastVideoTime = v?.currentTime ?? -1;
    }
  }

  // Draw the camera frames onto the canvas (object-contain letterbox) — WebView2 won't show
  // raw <video> pixels. Runs continuously; paints only once the stream has dimensions.
  function renderLoop() {
    if (disposed) return;
    if (videoEl && canvasEl && videoEl.readyState >= 2 && videoEl.videoWidth > 0) {
      const parent = canvasEl.parentElement;
      const cssW = parent?.clientWidth || 640;
      const cssH = parent?.clientHeight || 360;
      const dpr = window.devicePixelRatio || 1;
      const bufW = Math.round(cssW * dpr);
      const bufH = Math.round(cssH * dpr);
      if (bufW > 0 && bufH > 0 && (canvasEl.width !== bufW || canvasEl.height !== bufH)) {
        canvasEl.width = bufW;
        canvasEl.height = bufH;
      }
      const ctx = canvasEl.getContext("2d");
      if (ctx && bufW > 0 && bufH > 0) {
        const vw = videoEl.videoWidth;
        const vh = videoEl.videoHeight;
        const scale = Math.min(bufW / vw, bufH / vh);
        const dw = vw * scale;
        const dh = vh * scale;
        ctx.fillStyle = "black";
        ctx.fillRect(0, 0, bufW, bufH);
        ctx.drawImage(videoEl, (bufW - dw) / 2, (bufH - dh) / 2, dw, dh);
      }
    }
    rafId = requestAnimationFrame(renderLoop);
  }

  const start = async () => {
    stopStream();
    setState("searching");
    log.info("viewport", "virtual-cam monitor: probing for OBS Virtual Camera via getUserMedia");
    if (!navigator.mediaDevices?.getUserMedia) {
      log.warn(
        "viewport",
        "virtual-cam monitor: navigator.mediaDevices.getUserMedia is unavailable in this webview",
      );
      setState("error");
      return;
    }
    try {
      // Permission probe first, otherwise enumerateDevices() returns blank labels and we can't
      // match "OBS Virtual Camera".
      const probe = await navigator.mediaDevices.getUserMedia({ video: true, audio: false });
      probe.getTracks().forEach((t) => t.stop());
      if (disposed) return;
      const devs = await navigator.mediaDevices.enumerateDevices();
      const cams = devs.filter((d) => d.kind === "videoinput");
      // Prefer an OBS-named virtual camera; only fall back to a generic virtual camera device
      // if no OBS virtual camera is present, avoiding third-party idle placeholder feeds.
      const cam = cams.find((d) => /obs[\s-]*virtual/i.test(d.label)) ?? cams.find((d) => OBS_LABEL.test(d.label));
      if (!cam) { setState("no-device"); return; }
      stream = await navigator.mediaDevices.getUserMedia({
        video: { deviceId: { exact: cam.deviceId } }, audio: false,
      });
      if (disposed) { stopStream(); return; }
      if (videoEl) { videoEl.srcObject = stream; await videoEl.play().catch(() => {}); }
      props.onDevice?.(cam.label || "Virtual camera");
      setState("live");
      setStalled(false);
      stallChecks = 0;
      lastVideoTime = -1;
      log.info("viewport", `virtual-cam monitor live: ${cam.label} (render=canvas)`);
    } catch (e) {
      const name = (e as { name?: string })?.name;
      setState(name === "NotAllowedError" || name === "SecurityError" ? "denied" : "error");
      log.warn("viewport", `virtual-cam monitor failed: ${name ?? e}`);
    }
  };
  // ── End getUserMedia path ───────────────────────────────────────────────────────────

  // Auto pick-up: when the user starts Virtual Camera in OBS *after* we already gave up, the
  // device list changes — re-probe so the mirror appears without a manual Retry. Don't disturb
  // an already-live mirror/stream.
  const onDeviceChange = () => {
    if (!disposed && state() !== "live") {
      if (useBackendMirror) void startMirror();
      else void start();
    }
  };

  onMount(() => {
    if (useBackendMirror) {
      void startMirror();
    } else {
      void start();
      rafId = requestAnimationFrame(renderLoop);
      navigator.mediaDevices?.addEventListener?.("devicechange", onDeviceChange);
    }
    watchTimer = setInterval(watchFrames, 2000);
    // Backend health watch (mirror path): if the capture died server-side (ffmpeg exit),
    // surface the named reason instead of just going black. The 3s seq-stall watch covers
    // "running but starved"; this covers "handle gone".
    if (useBackendMirror) {
      const healthTimer = setInterval(async () => {
        if (disposed || state() !== "live") return;
        try {
          const st = await invoke<MirrorStatus>("mirror_status");
          if (!disposed && state() === "live" && !st.running) {
            reportStall(st.error || "backend mirror stopped (ffmpeg exited)");
          }
        } catch { /* stale binary without the command — ignore */ }
      }, 2000);
      onCleanup(() => clearInterval(healthTimer));
    }
  });

  onCleanup(() => {
    disposed = true;
    if (rafId) cancelAnimationFrame(rafId);
    if (watchTimer) clearInterval(watchTimer);
    if (useBackendMirror) {
      void stopMirror();
    } else {
      navigator.mediaDevices?.removeEventListener?.("devicechange", onDeviceChange);
      stopStream();
    }
  });

  const retry = () => {
    if (useBackendMirror) void startMirror();
    else void start();
  };

  return (
    <div data-rf-name="Virtual camera monitor" class="absolute inset-0 z-[4] overflow-hidden bg-black">
      {/* The <video> is only used by the getUserMedia path (WebView2: hidden 1x1; frames paint
          through the canvas). The backend mirror path (Linux) draws JPEGs straight to canvas. */}
      <Show when={!useBackendMirror}>
        <video
          ref={videoEl}
          autoplay
          muted
          playsinline
          style={{ position: "absolute", width: "1px", height: "1px", opacity: "0" }}
        />
      </Show>
      <canvas ref={canvasEl} class="block h-full w-full" />
      <Show when={state() === "live"}>
        <Show when={stalled()}>
          <div
            data-rf-name="Virtual cam stall notice"
            class="absolute inset-0 flex flex-col items-center justify-center gap-1 bg-black/70 px-6 text-center"
          >
            <span class="text-xs text-warn">Virtual camera connected, but no frames are arriving</span>
            <Show when={stallReason()}>
              <span class="max-w-[340px] text-[10px] leading-snug text-text-secondary">{stallReason()}</span>
            </Show>
            <span class="max-w-[340px] text-[10px] leading-snug text-text-secondary">
              OBS may not be running the virtual camera right now. Start it in OBS (menu at top-right
              of the app bar, or OBS itself), then Retry. Your recording is unaffected.
            </span>
            <button
              data-rf-name="Virtual cam stall retry"
              onClick={retry}
              class="mt-1 rounded border border-border px-2 py-0.5 text-[11px] text-text-secondary hover:border-accent-border hover:text-accent"
            >
              Retry
            </button>
          </div>
        </Show>
      </Show>
      <Show when={state() !== "live"}>
        <div
          data-rf-name="Virtual cam notice"
          class="absolute inset-0 flex flex-col items-center justify-center gap-2 px-6 text-center text-sm"
        >
          <Show when={state() === "searching"}>
            <span class="text-xs text-text-secondary">Looking for the camera input…</span>
          </Show>
          <Show when={state() === "no-device"}>
            <span class="text-xs text-text-primary">Virtual camera not found</span>
            <span class="max-w-[320px] text-[10px] leading-snug text-text-secondary">
              Start it from the <b class="text-text-primary">OBS menu</b> (top-right of the app bar) →
              <b class="text-text-primary"> Start virtual camera</b>, or in OBS itself. Then hit Retry.
              Your recording is unaffected.
            </span>
          </Show>
          <Show when={state() === "denied"}>
            <span class="text-xs text-danger">Camera access blocked</span>
            <span class="max-w-[320px] text-[10px] leading-snug text-text-secondary">
              The app needs camera permission to read the virtual camera. Allow it in your system
              settings, then retry.
            </span>
          </Show>
          <Show when={state() === "error"}>
            <span class="text-xs text-danger">Couldn't open the camera monitor</span>
            <Show when={stallReason()}>
              <span class="max-w-[340px] break-words text-[10px] leading-snug text-text-secondary">{stallReason()}</span>
            </Show>
            <Show when={!stallReason()}>
              <span class="max-w-[320px] text-[10px] leading-snug text-text-secondary">
                This webview may not allow camera access; the recording is unaffected.
              </span>
            </Show>
          </Show>
          <Show when={state() === "no-device" || state() === "denied" || state() === "error"}>
            <button
              data-rf-name="Virtual cam retry"
              onClick={retry}
              class="mt-1 rounded border border-border px-2 py-0.5 text-[11px] text-text-secondary hover:border-accent-border hover:text-accent"
            >
              Retry
            </button>
          </Show>
        </div>
      </Show>
    </div>
  );
}
