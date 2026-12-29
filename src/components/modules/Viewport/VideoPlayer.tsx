/**
 * VideoPlayer: the live preview in Capture. `createLivePreview` decodes the arriving video in a hidden <video>,
 * and this component draws it on a canvas, because WebView2 does not show such a <video> itself.
 */

import { onMount, onCleanup, createEffect, createMemo, createSignal, on, Show } from "solid-js";
import type { JSX } from "solid-js";
import { resolveMediaTransport, fetchFragment, fetchInit } from "../../../lib/mediaTransport";
import { createLivePreview, type LivePreviewState } from "../../../lib/livePreview";
import { hasTauri } from "../../../lib/globalKeymap";
import { log } from "../../../logger";

export interface VideoPlayerProps {
  /** Goes up with every finished group, also over several streams. The rolling window in memory stays the same
   *  size, so only this number tells that new video arrived. */
  gopTotal: number;
  /** Goes up with every new stream. */
  session?: number;
  /** Video arrives and nothing else covers the picture. Only then may a line say that the preview is missing. */
  arriving?: boolean;
  /** False while another page, a Take or the camera covers the picture. It then plays on without being drawn. */
  seen?: boolean;
}

/** Drawing costs the most here, above all without a graphics card. This is about 15 pictures a second. */
const DRAW_MS = 60;

export function VideoPlayer(props: VideoPlayerProps): JSX.Element {
  let host: HTMLDivElement | undefined;
  let canvasEl: HTMLCanvasElement | undefined;
  let preview: ReturnType<typeof createLivePreview> | undefined;
  let rafId: number | undefined;
  let drawnFrom: HTMLVideoElement | undefined, drawnTime = -1, drawnAt = -Infinity;
  let fpsFrames = 0, fpsLastCheck = 0;
  const [state, setState] = createSignal<LivePreviewState>("starting");
  const [pageVisible, setPageVisible] = createSignal(document.visibilityState !== "hidden");
  const seen = createMemo(() => props.seen !== false && pageVisible());
  const [drawFps, setDrawFps] = createSignal(0);
  const [bufferHealth, setBufferHealth] = createSignal("");

  /** A new size empties a canvas, and the web view may have no picture ready to draw at once. So the last one stays. */
  function resize(canvas: HTMLCanvasElement, ctx: CanvasRenderingContext2D, width: number, height: number) {
    let last: HTMLCanvasElement | undefined;
    if (canvas.width && canvas.height && drawnFrom) {
      last = document.createElement("canvas");
      last.width = canvas.width; last.height = canvas.height;
      last.getContext("2d")?.drawImage(canvas, 0, 0);
    }
    canvas.width = width; canvas.height = height;
    ctx.fillStyle = "black";
    ctx.fillRect(0, 0, width, height);
    if (!last) return;
    const scale = Math.min(width / last.width, height / last.height);
    ctx.drawImage(last, (width - last.width * scale) / 2, (height - last.height * scale) / 2, last.width * scale, last.height * scale);
  }

  /** Draws the picture if it is a new one, or if the canvas got another size and lost it. */
  function draw(now: number) {
    const video = preview?.video(), canvas = canvasEl;
    // Below 2 there is only the size of the video, and while it jumps the old picture.
    if (!video || !canvas || video.readyState < 2 || video.seeking || !video.videoWidth) return;
    const dpr = window.devicePixelRatio || 1;
    const vw = video.videoWidth, vh = video.videoHeight;
    const width = Math.min(Math.round((canvas.parentElement?.clientWidth || 640) * dpr), vw);
    const height = Math.min(Math.round((canvas.parentElement?.clientHeight || 360) * dpr), vh);
    const resized = canvas.width !== width || canvas.height !== height;
    const time = video.currentTime;
    const fresh = video !== drawnFrom || time !== drawnTime;
    if (!resized && (!fresh || now - drawnAt < DRAW_MS)) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    if (resized) resize(canvas, ctx, width, height);
    const scale = Math.min(width / vw, height / vh);
    ctx.drawImage(video, (width - vw * scale) / 2, (height - vh * scale) / 2, vw * scale, vh * scale);
    if (!fresh) return;
    drawnFrom = video; drawnTime = time; drawnAt = now;
    fpsFrames++;
    preview!.drew();
  }

  function renderLoop() {
    const now = performance.now();
    draw(now);
    if (now - fpsLastCheck >= 1000) {
      setDrawFps(fpsFrames);
      fpsFrames = 0;
      fpsLastCheck = now;
      preview?.check();
      const video = preview?.video();
      if (video?.buffered.length) {
        const behind = video.buffered.end(video.buffered.length - 1) - video.currentTime;
        setBufferHealth(`${behind.toFixed(1)}s${now - drawnAt > 3000 ? " STALE" : ""}`);
      }
    }
    rafId = requestAnimationFrame(renderLoop);
  }

  onMount(() => {
    if (!hasTauri()) return; // The browser build has nothing to play.
    preview = createLivePreview({
      now: () => performance.now(),
      timer(ms, fire) { const id = setTimeout(fire, ms); return () => clearTimeout(id); },
      supports: mime => typeof MediaSource !== "undefined" && MediaSource.isTypeSupported(mime),
      create() {
        const video = document.createElement("video");
        const source = new MediaSource();
        const url = URL.createObjectURL(source);
        video.muted = true;
        video.playsInline = true;
        // In the corner, because WebKitGTK stops the clock of a video that lies outside the visible part of the page,
        // and tells nobody. Below the canvas it depended on the rounding of the height whether that happened.
        video.style.cssText = "position:absolute;top:0;left:0;width:1px;height:1px;opacity:0";
        host!.append(video);
        return { video, source, url, release() { video.remove(); URL.revokeObjectURL(url); } };
      },
      async open(first) {
        const transport = await resolveMediaTransport();
        const { buf, codec } = await fetchInit(transport, "v", first);
        // Without a base time the backend serves this from memory and writes nothing to the disk.
        return { codec, init: buf, group: seq => fetchFragment(transport, "v", seq) };
      },
    }, setState, (event, data) => log[event === "stall" || event === "restart" ? "warn" : "info"]("live-preview", event, data));
    preview.update({ total: props.gopTotal, session: props.session });
    const visibility = () => setPageVisible(document.visibilityState !== "hidden");
    document.addEventListener("visibilitychange", visibility);
    onCleanup(() => document.removeEventListener("visibilitychange", visibility));
    createEffect(() => {
      if (!seen()) return;
      const now = performance.now();
      fpsLastCheck = now;
      preview!.check(true);
      draw(now); // At once, not with the next frame.
      rafId = requestAnimationFrame(renderLoop);
      onCleanup(() => cancelAnimationFrame(rafId!));
    });
  });

  onCleanup(() => preview?.stop());

  createEffect(on(() => [props.gopTotal, props.session] as const, ([total, session], before) => {
    // The old picture must not look like the new stream.
    if (before && before[1] !== undefined && session !== before[1]) {
      canvasEl?.getContext("2d")?.clearRect(0, 0, canvasEl.width, canvasEl.height);
    }
    preview?.update({ total, session });
  }));

  return (
    <div ref={(el) => { host = el; }} style={{ width: "100%", height: "100%", position: "relative", background: "black" }}>
      <canvas
        ref={(el) => { canvasEl = el; }}
        style={{ width: "100%", height: "100%", display: "block" }}
      />
      <Show when={state() === "failed" && props.arriving}>
        <div data-rf-name="Preview missing" class="pointer-events-none absolute inset-0 flex items-center justify-center bg-media-scrim px-4 text-center">
          <span class="rounded-md bg-media-chip px-3 py-1.5 text-sm text-media-text">Video is arriving. The preview cannot show it.</span>
        </div>
      </Show>
      {/* Health overlay — bottom-right corner */}
      <div style={{
        position: "absolute",
        bottom: "4px",
        right: "4px",
        "font-size": "9px",
        "font-family": "monospace",
        color: drawFps() < 10 ? "#f87171" : "#9ca3af",
        opacity: "0.6",
        "pointer-events": "none",
        "user-select": "none",
      }}>
        {drawFps()}fps {bufferHealth()}
      </div>
    </div>
  );
}
