/**
 * VideoPlayer — MSE video with canvas rendering.
 *
 * The <video> element decodes H.264 via MSE but WebView2 doesn't composite
 * it visually. We draw each frame onto a <canvas> via requestAnimationFrame.
 *
 * Key behaviors:
 * - Buffer eviction: keeps only last ~10s of MSE data to avoid QuotaExceededError
 * - Live-edge seek: always tracks the latest buffered position
 * - Pipeline reset: detects buffer trim (retry/rewind) and reinitializes MSE
 * - Canvas capped at source resolution (no point rendering bigger than the video)
 * - Health metrics: tracks draw FPS and staleness for diagnostics
 */

import { onMount, onCleanup, createEffect, on, createSignal } from "solid-js";
import type { JSX } from "solid-js";
import { resolveMediaTransport, fetchFragment, fetchInit, type MediaTransport } from "../../../lib/mediaTransport";
import { log } from "../../../logger";

export interface VideoPlayerProps {
  /** Current rolling-window size (GOPs presently in the ring buffer). */
  gopCount: number;
  /** Monotonic total GOPs completed since stream start. This — not gopCount — is what
   *  tells us new video arrived: gopCount plateaus at the buffer cap, but gopTotal keeps
   *  climbing. Maps 1:1 to the backend's absolute GOP sequence number. */
  gopTotal: number;
  /** Goes up with every new stream. The time of a new stream begins again, while `gopTotal` goes on,
   *  so its video would land behind the old picture and the player would stay on that. */
  session?: number;
}

/** How many seconds of MSE buffer to keep (evict older data) */
const BUFFER_KEEP_SECONDS = 10;

export function VideoPlayer(props: VideoPlayerProps): JSX.Element {
  let videoEl: HTMLVideoElement | undefined;
  let canvasEl: HTMLCanvasElement | undefined;
  let mediaSource: MediaSource | undefined;
  let sourceBuffer: SourceBuffer | undefined;
  let lastAppendedSeq = -1; // absolute GOP sequence number last appended to MSE
  let pendingSegments: ArrayBuffer[] = [];
  let isAppending = false;
  let initDone = false;
  let disposed = false;
  let rafId: number | undefined;
  let isResetting = false;
  // A stream began, and none of its video is here yet: everything before this number is old.
  let newStreamFrom: number | undefined;
  // Byte transport for THIS MSE session (media-transport variant + probe) — resolved once at
  // sourceopen before the init fetch; the poll loop only runs after initDone, so a session is
  // wholly protocol or wholly invoke.
  let transport: MediaTransport = { mode: "invoke" };

  // Health metrics
  let drawCount = 0;
  let lastDrawTime = 0;
  let fpsFrames = 0;
  let fpsLastCheck = 0;
  const [drawFps, setDrawFps] = createSignal(0);
  const [bufferHealth, setBufferHealth] = createSignal("");

  function flushQueue() {
    if (disposed || !sourceBuffer || isAppending || pendingSegments.length === 0) return;
    if (sourceBuffer.updating) return;
    isAppending = true;
    const seg = pendingSegments.shift()!;
    try {
      sourceBuffer.appendBuffer(seg);
    } catch (e: any) {
      const msg = String(e);
      if (msg.includes("QuotaExceededError")) {
        log.warn("mse", "QuotaExceededError — forcing eviction");
        isAppending = false;
        evictBuffer(true);
        // Re-queue the segment
        pendingSegments.unshift(seg);
        // Try again after eviction completes
        setTimeout(() => flushQueue(), 100);
      } else {
        log.error("mse", `appendBuffer: ${e}`);
        isAppending = false;
      }
    }
  }

  function evictBuffer(force = false) {
    if (!sourceBuffer || sourceBuffer.updating) return;
    if (sourceBuffer.buffered.length === 0) return;
    const start = sourceBuffer.buffered.start(0);
    const end = sourceBuffer.buffered.end(sourceBuffer.buffered.length - 1);
    const evictBefore = end - BUFFER_KEEP_SECONDS;
    if (evictBefore > start + 0.5 || force) {
      try {
        sourceBuffer.remove(start, Math.max(start + 0.1, evictBefore));
      } catch (e) {
        log.warn("mse", `evict failed: ${e}`);
      }
    }
  }

  // Canvas render loop: draws on new video frame or on canvas size change so
  // the last decoded frame redraws after stream stop and module resize instead of going blank.
  let lastVideoTime = -1;
  function renderLoop() {
    if (disposed) return;
    const now = performance.now();

    if (newStreamFrom === undefined && videoEl && canvasEl && videoEl.readyState >= 1 && videoEl.videoWidth > 0) {
      // 1) Compute target canvas buffer size, before any draw decision.
      //    Setting canvas.width / canvas.height wipes the pixel buffer,
      //    so we must always immediately redraw whenever the size changes
      //    — including after stream-stop when currentVideoTime is frozen.
      const parent = canvasEl.parentElement;
      const cssW = parent?.clientWidth || canvasEl.clientWidth || 640;
      const cssH = parent?.clientHeight || canvasEl.clientHeight || 360;

      let canvasResized = false;
      let bufW = canvasEl.width;
      let bufH = canvasEl.height;
      if (cssW > 0 && cssH > 0) {
        const dpr = window.devicePixelRatio || 1;
        const vw = videoEl.videoWidth;
        const vh = videoEl.videoHeight;
        bufW = Math.min(Math.round(cssW * dpr), vw);
        bufH = Math.min(Math.round(cssH * dpr), vh);

        if (canvasEl.width !== bufW || canvasEl.height !== bufH) {
          canvasEl.width = bufW;
          canvasEl.height = bufH;
          canvasResized = true;
        }
      }

      // 2) Draw if either a new video frame is available OR the canvas
      //    was just resized (the size change wiped pixels and we need to
      //    repaint the last-known frame so the viewport doesn't go blank).
      const currentVideoTime = videoEl.currentTime;
      const newFrame = currentVideoTime !== lastVideoTime;
      if (newFrame || canvasResized) {
        // Only count "new frame" draws for FPS — resize-redraws are
        // bookkeeping, not actual frame advances.
        if (newFrame) {
          lastVideoTime = currentVideoTime;
          drawCount++;
          fpsFrames++;
          if (drawCount === 1) {
            log.info("mse", `First frame drawn: ${canvasEl.width}x${canvasEl.height} rs=${videoEl.readyState}`);
          }
        }
        lastDrawTime = now;

        if (bufW > 0 && bufH > 0) {
          const ctx = canvasEl.getContext("2d");
          if (ctx) {
            const vw = videoEl.videoWidth;
            const vh = videoEl.videoHeight;
            const scale = Math.min(bufW / vw, bufH / vh);
            const dw = vw * scale;
            const dh = vh * scale;
            const dx = (bufW - dw) / 2;
            const dy = (bufH - dh) / 2;
            ctx.fillStyle = "black";
            ctx.fillRect(0, 0, bufW, bufH);
            ctx.drawImage(videoEl, dx, dy, dw, dh);
          }
        }
      }
    }

    // Update FPS + health counters every second
    if (now - fpsLastCheck >= 1000) {
      setDrawFps(fpsFrames); // actual unique frames drawn
      fpsFrames = 0;
      fpsLastCheck = now;

      if (sourceBuffer && sourceBuffer.buffered.length > 0 && videoEl) {
        const buffEnd = sourceBuffer.buffered.end(sourceBuffer.buffered.length - 1);
        const behind = buffEnd - videoEl.currentTime;
        const stale = lastDrawTime > 0 && (now - lastDrawTime) > 3000;
        setBufferHealth(`${behind.toFixed(1)}s${stale ? " STALE" : ""}`);
      }
    }

    rafId = requestAnimationFrame(renderLoop);
  }

  async function setup() {
    if (!videoEl || disposed) return;
    log.info("mse", "Setting up MediaSource...");

    if (typeof MediaSource === "undefined") {
      log.error("mse", "MediaSource not available");
      return;
    }

    mediaSource = new MediaSource();
    videoEl.src = URL.createObjectURL(mediaSource);

    mediaSource.addEventListener("sourceopen", async () => {
      if (disposed || !mediaSource) return;
      log.info("mse", "sourceopen fired");

      let initResult: { buf: ArrayBuffer; codec: string };
      try {
        transport = await resolveMediaTransport(); // once per MSE session, never mid-stream
        initResult = await fetchInit(transport, "v");
        log.info("mse", `Init: ${initResult.buf.byteLength}b codec=${initResult.codec}`);
      } catch (e) {
        log.error("mse", `Init fetch failed: ${e}`);
        return;
      }

      const mime = `video/mp4; codecs="${initResult.codec}"`;
      if (!MediaSource.isTypeSupported(mime)) {
        log.error("mse", `Unsupported: ${mime}`);
        return;
      }

      try { sourceBuffer = mediaSource.addSourceBuffer(mime); }
      catch (e) { log.error("mse", `addSourceBuffer: ${e}`); return; }

      sourceBuffer.addEventListener("updateend", () => {
        isAppending = false;

        // Live-edge seek — prevents stale frames
        if (videoEl && sourceBuffer && sourceBuffer.buffered.length > 0) {
          const liveEdge = sourceBuffer.buffered.end(sourceBuffer.buffered.length - 1);
          if (liveEdge - videoEl.currentTime > 0.5) {
            videoEl.currentTime = liveEdge - 0.1;
          }

          // Evict old buffer data to prevent QuotaExceededError
          evictBuffer();
        }

        if (videoEl && videoEl.paused) {
          videoEl.play().catch(() => {});
        }

        flushQueue();
      });

      sourceBuffer.addEventListener("error", () => {
        log.error("mse", "SourceBuffer error");
        isAppending = false;
      });

      pendingSegments.push(initResult.buf);
      initDone = true;
      isResetting = false;
      flushQueue();
    });

    if (videoEl) {
      videoEl.addEventListener("error", () => {
        log.error("mse", `Video error: ${videoEl?.error?.code} ${videoEl?.error?.message}`);
      });
    }
  }

  /** Tear down and reinitialize the MSE pipeline (after buffer trim) */
  async function resetPipeline() {
    if (isResetting || disposed) return;
    isResetting = true;
    log.info("mse", "Resetting MSE pipeline (buffer was trimmed)");

    // Clean up old state
    pendingSegments = [];
    isAppending = false;
    initDone = false;
    sourceBuffer = undefined;

    if (mediaSource?.readyState === "open") {
      try { mediaSource.endOfStream(); } catch {}
    }
    if (videoEl) {
      videoEl.pause();
      videoEl.removeAttribute("src");
      videoEl.load();
    }

    // Small delay to let cleanup settle
    await new Promise((r) => setTimeout(r, 200));

    if (!disposed) {
      setup();
    }
  }

  onMount(() => {
    setup();
    fpsLastCheck = performance.now();
    rafId = requestAnimationFrame(renderLoop);
  });

  onCleanup(() => {
    disposed = true;
    if (rafId) cancelAnimationFrame(rafId);
    pendingSegments = [];
    if (mediaSource?.readyState === "open") {
      try { mediaSource.endOfStream(); } catch {}
    }
    if (videoEl) { videoEl.pause(); videoEl.removeAttribute("src"); videoEl.load(); }
    log.info("mse", "VideoPlayer disposed");
  });

  createEffect(
    on(() => props.session, (session, before) => {
      if (before === undefined || session === before) return;
      log.info("mse", "New stream: the old picture is cleared");
      newStreamFrom = props.gopTotal;
      isResetting = false; // a set-up that failed with the old stream must not block this one
      canvasEl?.getContext("2d")?.clearRect(0, 0, canvasEl.width, canvasEl.height);
    })
  );

  createEffect(
    on(() => props.gopTotal, async (total) => {
      if (disposed || total <= 0) return;

      // Set up again with the first video of a new stream. Its header is known by then.
      // This also runs when the number did not change.
      if (newStreamFrom !== undefined) {
        if (isResetting || total <= newStreamFrom) return;
        lastAppendedSeq = newStreamFrom - 1;
        lastVideoTime = -1;
        await resetPipeline();
        newStreamFrom = undefined;
        return;
      }

      // New stream: the monotonic counter resets to 0 on stream start, so a total below
      // what we've already appended means OBS restarted — tear down and rebuild MSE.
      // (Normal rolling eviction NO LONGER triggers a reset; the counter only climbs.)
      if (total <= lastAppendedSeq && lastAppendedSeq > 0) {
        log.info("mse", `Stream restart: total=${total} <= lastAppended=${lastAppendedSeq}, resetting`);
        lastAppendedSeq = -1;
        await resetPipeline();
        return;
      }

      if (!initDone) return;

      // Oldest sequence still in the rolling window. If we fell behind past it (e.g. a long
      // stall), skip the evicted GOPs rather than waiting forever on segments that are gone.
      const firstSeq = Math.max(0, total - props.gopCount);
      if (lastAppendedSeq + 1 < firstSeq) {
        log.info("mse", `Fell behind: skipping evicted GOPs ${lastAppendedSeq + 1}..${firstSeq - 1}`);
        lastAppendedSeq = firstSeq - 1;
      }

      // Live-edge: DON'T chase a backlog. If we're well behind the latest GOP, jump to near the
      // live edge and show CURRENT video instead of grinding the whole backlog — at 1440p the
      // backlog can't be appended in real time, so chasing it keeps the viewport black for ~40s.
      // The viewport is for LIVE monitoring; rewind re-fetches on demand. (Threshold > buffer-keep
      // seconds so brief lags still append contiguously.)
      const behind = total - 1 - lastAppendedSeq;
      if (behind > BUFFER_KEEP_SECONDS) {
        log.info("mse", `Jumping to live edge: lastAppended ${lastAppendedSeq} → ${total - 2} (was ${behind} behind)`);
        lastAppendedSeq = total - 2;
      }

      for (let seq = lastAppendedSeq + 1; seq < total; seq++) {
        try {
          // Live path: NO baseMs — base-absent keeps the backend's canonical/no-persist
          // semantics. Sequential await preserved (in-order appends).
          const buf = await fetchFragment(transport, "v", seq);
          if (!buf) {
            // Empty segment. If NEWER seqs exist (seq < total-1) it's a bad/evicted GOP that
            // mux'd to nothing (e.g. a 0-byte first GOP) — SKIP it, don't get stuck retrying it
            // forever (that was the "black for ~30s until eviction" bug). Only the LATEST seq
            // might be transiently not-yet-muxable → retry that one next poll.
            if (seq < total - 1) {
              log.info("mse", `Skipping empty seq ${seq} (bad/evicted GOP)`);
              lastAppendedSeq = seq;
              continue;
            }
            break;
          }
          pendingSegments.push(buf);
          lastAppendedSeq = seq;
          if (seq % 30 === 0) log.info("mse", `Appended through seq ${seq}`);
        } catch { break; }
      }
      flushQueue();
    })
  );

  return (
    <div style={{ width: "100%", height: "100%", position: "relative", background: "black" }}>
      {/* Hidden video element — MSE decodes into this */}
      <video
        ref={(el) => { videoEl = el; }}
        muted
        autoplay
        playsinline
        style={{ position: "absolute", width: "1px", height: "1px", opacity: "0" }}
      />
      {/* Visible canvas — fills parent, draws video frames */}
      <canvas
        ref={(el) => { canvasEl = el; }}
        style={{ width: "100%", height: "100%", display: "block" }}
      />
      {/* Health overlay — bottom-right corner */}
      <div style={{
        position: "absolute",
        bottom: "4px",
        right: "4px",
        "font-size": "9px",
        "font-family": "monospace",
        color: drawFps() < 15 ? "#f87171" : "#9ca3af",
        opacity: "0.6",
        "pointer-events": "none",
        "user-select": "none",
      }}>
        {drawFps()}fps {bufferHealth()}
      </div>
    </div>
  );
}
