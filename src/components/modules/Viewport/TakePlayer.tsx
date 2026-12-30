/** Recorded take / assembled-cut preview. MSE decodes video and outputs AUDIO;
 * canvas presents pixels on webviews that cannot composite the hidden video.
 * Each start/Retry owns a new video element, MediaSource, listeners and object URL. */
import { onMount, onCleanup, createEffect, createSignal, on, Show } from "solid-js";
import type { JSX } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { variant } from "../../../lib/appearance";
import { resolveMediaTransport, fetchFragment, b64ToBuf } from "../../../lib/mediaTransport";
import {
  PlaybackBuffer, loadPlanEvidence, spanSeqs, playbackStatusText,
  type BufferedSnapshot, type PlanEvidence, type PlaybackItem, type PlaybackPlan, type PlaybackStatus,
} from "../../../lib/playbackBuffer";
import { PlaybackEnd } from "../../../lib/playbackEnd";
import { log } from "../../../logger";

/** WebKitGTK can block the whole page in a jump that is made before the first picture is out. */
const FIRST_PICTURE_BEFORE_JUMP = /Linux/.test(navigator.userAgent) && !/Android/.test(navigator.userAgent);
/** WebKit plays on from 0 when sound or picture begin this much later. */
const SMALL_GAP_MS = 80;
/** With the first media in place, a picture has to be there after this time. */
const FIRST_PICTURE_MS = 10_000;

let nextPlaybackSessionId = 0;
export type PreviewState = "loading" | "playing" | "paused" | "buffering" | "ended" | "error";
export interface TakePlayerApi {
  play(): void;
  pause(): void;
  toggle(): void;
  seekMs(ms: number): void;
  /** Optional for compatibility with existing handles; intentional recovery, not auto-retry. */
  retry?(): void;
}

export function TakePlayer(props: {
  firstSeq: number;
  lastSeq: number;
  /** Assembled cut: explicit virtual-timeline bases, overriding firstSeq..lastSeq. */
  plan?: Array<{ seq: number; baseMs: number; durationMs?: number }>;
  durationMs: number;
  takeName: string;
  onState?: (s: PreviewState) => void;
  onTime?: (ms: number) => void;
  /** Successfully appended GOP fraction only. NOT resident coverage or playback readiness. */
  onProgress?: (frac: number) => void;
  /** Authoritative planned duration, never the growing appended prefix. */
  onDuration?: (ms: number) => void;
  /** Resolved playback plan items (with real and stored per-GOP lengths). */
  onPlan?: (items: readonly PlaybackItem[]) => void;
  onBuffered?: (snapshot: BufferedSnapshot) => void;
  /** `canRetry` travels WITH the status from this session: an "error" status alone cannot tell
   *  the transport whether Retry could change anything. False means the media cannot be played
   *  as recorded, so Retry must not be offered. */
  onStatus?: (status: PlaybackStatus, canRetry: boolean) => void;
  onLevel?: (level: number) => void;
  /** Closes the player. Without it there are no buttons for that. */
  onCancel?: () => void;
  /** Where `onCancel` leads. */
  cancelLabel?: string;
  /** The page has its own way back, which stays at its place while the Take loads and plays. A second button that goes
   *  away as playing begins would lose clicks. */
  hasWayBack?: boolean;
  /** Live-read play intent during initial loading (select-to-view). */
  startPaused?: boolean;
  playbackRate?: number;
  ready?: (api: TakePlayerApi) => void;
}): JSX.Element {
  let videoHost: HTMLDivElement | undefined;
  let videoEl: HTMLVideoElement | undefined;
  let canvasEl: HTMLCanvasElement | undefined;
  let current: PlaybackBuffer | undefined;
  let generation = 0;
  let disposed = false;
  let rafId: number | undefined;
  let startedAt = 0;
  let firstFrameLogged = false;
  let stallLogged = false;
  let hadPicture = false;
  let waitForPicture: ReturnType<typeof setTimeout> | undefined;
  let lastVideoTime = -1;
  const end = new PlaybackEnd();
  let initialPosition = true;
  let wanted = !props.startPaused;
  let explicitIntent = false;
  let seeking = false;
  let retryPosition = 0;
  const [state, setStateRaw] = createSignal<PreviewState>("loading");
  const [status, setStatusRaw] = createSignal<PlaybackStatus>("loading");
  const [errMsg, setErrMsg] = createSignal("");
  /** False for media the preview cannot play as recorded: Back to live only. */
  const [retryable, setRetryable] = createSignal(true);
  /** The media changed under the preview (stale plan) — distinct from unsupported media. */
  const [stale, setStale] = createSignal(false);
  const [level, setLevel] = createSignal(0);
  let audioCtx: AudioContext | undefined;
  let analyser: AnalyserNode | undefined;
  let levelData: Uint8Array | undefined;
  const setState = (s: PreviewState) => {
    if (disposed || state() === s) return;
    setStateRaw(s); props.onState?.(s);
  };
  const setStatus = (s: PlaybackStatus) => {
    if (disposed || status() === s) return;
    setStatusRaw(s); props.onStatus?.(s, retryable());
  };
  function ensureAnalyser() {
    if (!videoEl || audioCtx) return;
    try {
      audioCtx = new AudioContext();
      const source = audioCtx.createMediaElementSource(videoEl);
      analyser = audioCtx.createAnalyser();
      analyser.fftSize = 256;
      source.connect(analyser);
      analyser.connect(audioCtx.destination); // MediaElementSource reroutes audio; retain output.
      levelData = new Uint8Array(analyser.frequencyBinCount);
    } catch (error) { log.warn("preview", `audio meter unavailable: ${error}`); }
  }
  const positionMs = () => current?.origin != null && videoEl
    ? Math.max(0, Math.min(current.durationMs, (videoEl.currentTime - current.origin) * 1000)) : 0;

  function requestPlay(session: PlaybackBuffer, el: HTMLVideoElement) {
    if (!el.paused) {
      // The playing event can fire while seek bookkeeping still says seeking (the seek
      // finished before the element resumed), leaving the icon stuck on Play. Reconcile
      // here instead of waiting for another event.
      if (!el.seeking) { seeking = false; end.playing(); setState("playing"); setStatus("ready"); }
      return;
    }
    session.play(wanted, () => el.play(), error => {
      wanted = false;
      explicitIntent = true;
      setState("paused"); setStatus("ready");
      log.info("preview", `play blocked (${error}); waiting for user play`);
    });
  }
  function changed(session: PlaybackBuffer, el: HTMLVideoElement) {
    if (!session.active || current !== session || session.origin == null) return;
    if (!waitForPicture) {
      waitForPicture = setTimeout(session.guard(() => {
        if (hadPicture || el.readyState >= 2) return;
        log.warn("preview", "No picture", { ready: el.readyState, seeking: el.seeking });
        session.fail("The preview did not start. Retry to load again, or return to live.");
      }), FIRST_PICTURE_MS);
    }
    if (el.readyState >= 2) hadPicture = true;
    const begin = session.origin + (session.ranges[0]?.startMs ?? 0) / 1000;
    const beginsHere = initialPosition && Math.abs(begin - el.currentTime) <= SMALL_GAP_MS / 1000;
    // The events of the element come back here when the picture is there.
    if (FIRST_PICTURE_BEFORE_JUMP && !hadPicture && beginsHere) return;
    const target = session.pendingSeekMs;
    if (state() === "ended" && !wanted && target == null) return;
    if (target == null && !seeking && end.stopped(el, session.durationMs)) return; // "ended" comes next.
    if (target != null) {
      // Resident, or resolved to the last commonly playable sample when the request sits past
      // the shorter required track's tail. Still pending → wait, never jump somewhere else.
      if (!session.seekReady) return;
      session.settleSeek();
      el.currentTime = session.origin + target / 1000;
      initialPosition = false;
      // Keep the optimistic handle labelled Seeking until the element finishes its seek.
      if (!el.seeking) { seeking = false; setStatus("ready"); }
    } else if (initialPosition) {
      const first = session.ranges[0];
      if (!first) return; // Both required tracks, not just video's updateend.
      initialPosition = false;
      if (!FIRST_PICTURE_BEFORE_JUMP || !beginsHere) el.currentTime = begin;
    }
    if (wanted) requestPlay(session, el);
    else {
      setState("paused");
      if (!seeking) setStatus("ready");
    }
  }

  /** No shared writes after await: a stale plan can never replace the new plan/duration.
   *  `get_playback_plan_evidence` answers one bounded page of the EXACT selected sequences per
   *  call, returning each GOP's duration, its audio-packet presence, AND the init segments built
   *  from that selection's own codec headers — so a long take's plan is read as sequential pages
   *  (never one truncated request that would look like missing footage), audio needs no second
   *  scan, and initialization never comes from a global endpoint.
   *
   *  There is no fallback: an unreadable, empty, or unavailable response is an error the caller
   *  surfaces, not a silent degrade to a guessed plan. */
  async function buildTakePlan(alive: () => boolean): Promise<PlaybackPlan> {
    const assembled = props.plan;
    const seqs = assembled ? assembled.map(item => item.seq) : spanSeqs(props.firstSeq, props.lastSeq);
    return loadPlanEvidence({
      seqs,
      alive,
      page: pageSeqs => invoke<PlanEvidence>("get_playback_plan_evidence", { seqs: pageSeqs }),
      decode: b64ToBuf,
      // Assembled cuts keep their own virtual-timeline bases; evidence still decides audio+init.
      keep: assembled ? { items: assembled, durationMs: props.durationMs } : undefined,
    });
  }

  function start(target?: number) {
    if (disposed || !videoHost) return;
    current?.dispose();
    generation = ++nextPlaybackSessionId;
    initialPosition = true;
    seeking = target != null;
    lastVideoTime = -1;
    firstFrameLogged = false;
    stallLogged = false;
    hadPicture = false;
    end.asked();
    startedAt = performance.now();
    setErrMsg(""); setRetryable(true); setStale(false);
    setStateRaw("loading"); props.onState?.("loading");
    setStatusRaw(target != null ? "seeking" : "loading"); props.onStatus?.(status(), retryable());
    props.onProgress?.(0);
    props.onLevel?.(0); setLevel(0);
    const el = document.createElement("video");
    el.playsInline = true;
    if (props.playbackRate != null && Number.isFinite(props.playbackRate) && props.playbackRate > 0) {
      el.playbackRate = props.playbackRate;
    }
    el.style.cssText = "position:absolute;width:1px;height:1px;opacity:0";
    videoHost.appendChild(el);
    videoEl = el;
    const id = generation;
    let reportedDuration = 0;
    // Annotated: loadPlan reads session.active, so inference would otherwise be circular.
    const session: PlaybackBuffer = new PlaybackBuffer({
      sessionId: id,
      loadPlan: () => buildTakePlan(() => !disposed && id === generation && session.active),
      positionMs,
      onSnapshot: snapshot => {
        if (disposed || id !== generation) return;
        props.onBuffered?.(snapshot);
        if (snapshot.durationMs > 0 && snapshot.durationMs !== reportedDuration) {
          reportedDuration = snapshot.durationMs;
          props.onDuration?.(snapshot.durationMs);
        }
      },
      onPlan: items => {
        if (disposed || id !== generation) return;
        props.onPlan?.(items);
      },
      onChange: () => changed(session, el),
      onProgress: fraction => { if (!disposed && id === generation) props.onProgress?.(fraction); },
      onError: (message, retryable) => {
        if (disposed || current !== session) return;
        // Fires once per failed preview session (PlaybackBuffer.fail disposes itself), so this is
        // not a per-frame path. Logged at `warn` so a refusal is visible at the default `info`
        // filter: the backend's matching plan diagnostics were previously the only record, and
        // they were suppressed. The message is the same sentence already shown on screen.
        log.warn("playback", "Preview refused", { retryable, reason: message });
        setErrMsg(message); setRetryable(retryable); setState("error"); setStatus("error");
        props.onLevel?.(0); setLevel(0);
      },
      open: async plan => {
        const transport = await resolveMediaTransport();
        if (!session.active) throw new Error("Preview replaced");
        // Initialization comes from the plan's own evidence — the init segments the backend built
        // from THIS selection's validated codec headers. The global /init endpoints are not
        // consulted here: a later recording's latched header can never initialise this take.
        // `audio` present means every selected GOP carries audio packets; absent means every one
        // of them was resolved and carries none, so no audio SourceBuffer is opened even if a
        // stale AAC configuration exists elsewhere.
        const vInit = plan.init.video;
        const aInit = plan.init.audio;
        if (!aInit) log.info("preview", "video-only preview (no audio packets in the selection)");
        const source = new MediaSource();
        const url = URL.createObjectURL(source);
        let closed = false;
        const close = () => {
          if (closed) return;
          closed = true;
          el.pause(); el.removeAttribute("src"); el.load();
          URL.revokeObjectURL(url);
        };
        session.own(close);
        await new Promise<void>((resolve, reject) => {
          const opened = () => { source.removeEventListener("sourceopen", opened); release(); resolve(); };
          const release = session.own(() => {
            source.removeEventListener("sourceopen", opened);
            reject(new Error("Preview replaced"));
          });
          source.addEventListener("sourceopen", opened, { once: true });
          el.src = url;
        });
        if (!session.active) throw new Error("Preview replaced");
        const video = source.addSourceBuffer(`video/mp4; codecs="${vInit.codec}"`);
        const audio = aInit ? source.addSourceBuffer(`audio/mp4; codecs="${aInit.codec}"`) : undefined;
        for (const buffer of [video, audio]) if (buffer) {
          listen(buffer, "error", () => session.fail("Media decode failed. Retry to load again."));
        }
        listen(source, "sourceclose", () => session.fail("The preview media source closed. Retry to load again."));
        return {
          video: { buffer: video, init: vInit.data },
          audio: audio && aInit ? { buffer: audio, init: aInit.data } : undefined,
          fetch: (kind, item) => fetchFragment(transport, kind, item.seq, item.baseMs, item.durationMs),
          buffered: () => el.buffered,
          currentTime: () => el.currentTime,
          seal: () => {
            if (source.readyState !== "open") throw new Error("Preview media source is not open.");
            source.endOfStream();
          },
          close,
        };
      },
    });
    current = session;
    // A fresh element makes even queued native events from a replaced source unambiguous.
    function listen(target: EventTarget, type: string, callback: () => void) {
      const handler = session.guard(callback);
      target.addEventListener(type, handler);
      session.own(() => target.removeEventListener(type, handler));
    }
    session.own(() => {
      clearTimeout(waitForPicture);
      waitForPicture = undefined;
      session.cancelPlay();
      el.pause(); el.removeAttribute("src"); el.load(); el.remove();
      void audioCtx?.close().catch(() => {});
      audioCtx = undefined; analyser = undefined; levelData = undefined;
      if (videoEl === el) videoEl = undefined;
    });
    listen(el, "playing", () => {
      if (!wanted || session.pendingSeekMs != null) { el.pause(); return; }
      if (el.seeking) return;
      seeking = false;
      stallLogged = false; // a fresh episode starts after playback actually resumes
      end.playing();
      setState("playing"); setStatus("ready");
      ensureAnalyser(); void audioCtx?.resume().catch(() => {});
      // Lifecycle: when the element actually started, so wall-clock gaps between
      // First frame and real playback are visible in the log.
      log.info("preview", `playing at ${el.currentTime.toFixed(3)}s (t+${Math.round(performance.now() - startedAt)}ms)`);
    });
    listen(el, "pause", () => {
      if (session.pendingSeekMs != null || wanted) return;
      if (state() !== "loading" && state() !== "ended") {
        log.info("preview", `paused at ${el.currentTime.toFixed(3)}s`);
        setState("paused");
      }
    });
    listen(el, "seeking", () => {
      if (state() === "ended") return; // Nobody asked for it: the clock went back at the end.
      seeking = true; setStatus("seeking"); session.snapshot();
      log.info("preview", `seek to ${(session.pendingSeekMs ?? el.currentTime * 1000).toFixed(0)}ms`);
    });
    listen(el, "seeked", () => {
      if (session.pendingSeekMs != null || el.seeking || state() === "ended") return;
      seeking = false; session.snapshot();
      setStatus("ready");
      if (wanted) requestPlay(session, el); else setState("paused");
    });
    for (const event of ["progress", "loadeddata", "canplay", "timeupdate"]) {
      listen(el, event, () => { session.snapshot(); changed(session, el); void session.fill(); });
    }
    listen(el, "waiting", () => {
      if (!wanted || state() === "ended") return;
      setState("buffering");
      setStatus(seeking || session.pendingSeekMs != null ? "seeking" : "waiting");
      session.snapshot(); void session.fill();
      // Stall diagnostic: a `waiting` with every plan item already appended is a no-op
      // refill — the element is stuck on media the buffer cannot help with (e.g. GStreamer
      // refusing overlapping fragment decode times). One log per stall episode: reset when
      // playback actually resumes, so repeated `waiting` events in the same stall stay quiet.
      if (session.completedItems >= session.totalItems && session.totalItems > 0
          && !stallLogged) {
        stallLogged = true;
        const b = el.buffered;
        log.warn("preview", "Stalled with all plan media appended", {
          bufferedRanges: b.length,
          lastBufferedEndS: b.length ? b.end(b.length - 1).toFixed(3) : "0",
          currentTimeS: el.currentTime.toFixed(3),
          planItems: session.totalItems,
        });
      }
    });
    listen(el, "ended", () => {
      if (session.pendingSeekMs != null) return;
      wanted = false;
      end.ended();
      el.pause();
      // Stale-session guard: a plan built from media deleted mid-playback appends only
      // surviving fragments, seals early, and ends near 0 of a long planned duration.
      // Surface the stale state instead of reporting a clean finish; closing rebuilds.
      // WebKitGTK has already set the clock back to 0 here, so the video in the player says how far it went.
      const reachedMs = Math.max(positionMs(), session.ranges.at(-1)?.endMs ?? 0);
      if (reachedMs < 500 && session.durationMs > 1000) {
        log.warn("preview", `ended at ${(reachedMs / 1000).toFixed(3)}s of ${session.durationMs}ms planned — media changed under the preview; it is stale`);
        setErrMsg("Preview is stale. The recording changed while it was open — reopen it to see the current cut.");
        setRetryable(false);
        setStale(true);
        setState("error"); setStatus("error");
        props.onLevel?.(0);
        return;
      }
      setState("ended"); setStatus("ready");
      // Lifecycle: the playhead reached the take end — distinguishes a clean finish
      // from the mid-take stall family (a stall leaves `wanted` set and state
      // buffering, so the two are unambiguous in the log).
      log.info("preview", `ended at ${(reachedMs / 1000).toFixed(3)}s of ${session.durationMs}ms planned`);
      props.onTime?.(session.durationMs); props.onLevel?.(0);
    });
    listen(el, "error", () => session.fail(el.error?.message || "Playback failed. Retry to load again."));
    if (target != null) session.seek(target);
    void session.start();
  }

  const api: TakePlayerApi = {
    play: () => {
      if (!current?.active) return; // errors require intentional Retry, not Play
      wanted = true; explicitIntent = true;
      if (state() === "ended") api.seekMs(0);
      if (videoEl) changed(current, videoEl);
    },
    pause: () => {
      if (!current?.active) return;
      wanted = false; explicitIntent = true;
      end.asked();
      current?.cancelPlay();
      videoEl?.pause();
      if (current?.active && state() !== "loading") setState("paused");
      if (!seeking && current?.pendingSeekMs == null) setStatus("ready");
    },
    toggle: () => wanted ? api.pause() : api.play(),
    seekMs: ms => {
      if (!current?.active || !Number.isFinite(ms)) return;
      retryPosition = Math.max(0, ms);
      end.asked();
      seeking = true;
      current?.cancelPlay();
      videoEl?.pause(); // never leave the old position audible while filling the target
      setState("buffering"); setStatus("seeking");
      if (current.seek(ms)) { start(ms); return; } // controlled eviction recovery, same play intent
      if (videoEl) changed(current, videoEl);
    },
    // Guarded here too: a programmatic caller must not be able to reload media that cannot be
    // played as recorded, which would only reproduce the same failure.
    retry: () => { if (state() === "error" && retryable()) start(retryPosition || undefined); },
  };
  createEffect(on(() => props.startPaused, paused => {
    if (!explicitIntent) {
      wanted = !paused;
      if (current?.active && videoEl) changed(current, videoEl);
    }
  }));
  createEffect(() => {
    const rate = props.playbackRate;
    if (videoEl && rate != null && Number.isFinite(rate) && rate > 0) {
      videoEl.playbackRate = rate;
    }
  });

  /** A canvas is empty after its size has changed, and the element no longer has the last picture. */
  function keepPicture(canvas: HTMLCanvasElement, w: number, h: number) {
    const picture = document.createElement("canvas");
    picture.width = canvas.width; picture.height = canvas.height;
    if (picture.width > 0 && picture.height > 0) picture.getContext("2d")?.drawImage(canvas, 0, 0);
    canvas.width = w; canvas.height = h;
    const ctx = canvas.getContext("2d");
    if (!ctx || !picture.width || !picture.height || !videoEl) return;
    // Without the bars around it, which are different in the new shape.
    const { videoWidth, videoHeight } = videoEl;
    const from = Math.min(picture.width / videoWidth, picture.height / videoHeight);
    const to = Math.min(w / videoWidth, h / videoHeight);
    const [fw, fh, tw, th] = [videoWidth * from, videoHeight * from, videoWidth * to, videoHeight * to];
    ctx.fillStyle = "black"; ctx.fillRect(0, 0, w, h);
    ctx.drawImage(picture, (picture.width - fw) / 2, (picture.height - fh) / 2, fw, fh, (w - tw) / 2, (h - th) / 2, tw, th);
  }

  function renderLoop() {
    if (disposed) return;
    const session = current;
    if (session?.active && videoEl && canvasEl && videoEl.readyState >= 2 && videoEl.videoWidth > 0) {
      const parent = canvasEl.parentElement;
      const dpr = window.devicePixelRatio || 1;
      const w = Math.min(Math.round((parent?.clientWidth || 640) * dpr), videoEl.videoWidth);
      const h = Math.min(Math.round((parent?.clientHeight || 360) * dpr), videoEl.videoHeight);
      const resized = w > 0 && h > 0 && (canvasEl.width !== w || canvasEl.height !== h);
      const t = videoEl.currentTime;
      const held = session.pendingSeekMs == null && !seeking && end.holds(positionMs(), session.durationMs);
      if (held) {
        if (resized) keepPicture(canvasEl, w, h);
      } else if (t !== lastVideoTime || resized) {
        if (resized) { canvasEl.width = w; canvasEl.height = h; }
        if (t !== lastVideoTime) {
          lastVideoTime = t;
          if (!firstFrameLogged) {
            firstFrameLogged = true;
            log.info("preview", `First frame in ${Math.round(performance.now() - startedAt)}ms`);
          }
          if (session.origin != null && session.pendingSeekMs == null && !seeking) {
            end.shown(positionMs());
            props.onTime?.(positionMs());
          }
        }
        const ctx = canvasEl.getContext("2d");
        if (ctx && w > 0 && h > 0) {
          const scale = Math.min(w / videoEl.videoWidth, h / videoEl.videoHeight);
          const dw = videoEl.videoWidth * scale, dh = videoEl.videoHeight * scale;
          ctx.fillStyle = "black"; ctx.fillRect(0, 0, w, h);
          ctx.drawImage(videoEl, (w - dw) / 2, (h - dh) / 2, dw, dh);
        }
      }
    }
    if (session?.active && analyser && levelData && videoEl && !videoEl.paused) {
      analyser.getByteTimeDomainData(levelData);
      let sum = 0;
      for (let i = 0; i < levelData.length; i++) { const d = (levelData[i] - 128) / 128; sum += d * d; }
      const db = 20 * Math.log10(Math.max(Math.sqrt(sum / levelData.length), 1e-5));
      const lv = Math.min(1, Math.max(0, (db + 48) / 48));
      setLevel(lv); props.onLevel?.(lv);
    } else if (level() !== 0) { setLevel(0); props.onLevel?.(0); }
    rafId = requestAnimationFrame(renderLoop);
  }
  onMount(() => { props.ready?.(api); start(); rafId = requestAnimationFrame(renderLoop); });
  onCleanup(() => {
    current?.dispose(); // empty snapshot while owner can still accept it
    disposed = true;
    if (rafId != null) cancelAnimationFrame(rafId);
  });

  return (
    <div data-rf-name="Take player" style={{ width: "100%", height: "100%", position: "relative", background: "black" }}>
      <div ref={el => { videoHost = el; }} />
      <canvas ref={el => { canvasEl = el; }} style={{ width: "100%", height: "100%", display: "block" }} />
      <Show when={variant("audio-meter") === "overlay" && (state() === "playing" || state() === "paused" || state() === "buffering")}>
        <div data-rf-name="Audio meter" title="Audio level (preview)" class="absolute bottom-2 right-1.5 top-2 z-10 w-1.5 overflow-hidden rounded-full bg-black/50">
          <div class="absolute inset-x-0 bottom-0 rounded-full transition-[height] duration-75"
            classList={{ "bg-success": level() < 0.6, "bg-warn": level() >= 0.6 && level() < 0.85, "bg-danger": level() >= 0.85 }}
            style={{ height: `${Math.round(level() * 100)}%` }} />
        </div>
      </Show>
      <Show when={state() === "loading"}>
        <div data-rf-name="Preview loading" class="absolute inset-0 z-10 flex flex-col items-center justify-center gap-2 bg-black/70">
          <span class="h-5 w-5 animate-spin rounded-full border-2 border-accent border-t-transparent" />
          <span class="text-xs text-gray-300">Loading {props.takeName}…</span>
          <Show when={props.onCancel && !props.hasWayBack}>
            <button onClick={() => props.onCancel?.()} class="rounded border border-border px-2 py-0.5 text-[11px] text-gray-300 hover:border-accent-border hover:text-white" title={`${props.cancelLabel ?? "Back to live"} (Esc)`}>Cancel</button>
          </Show>
        </div>
      </Show>
      <Show when={status() === "seeking" || status() === "waiting"}>
        <div class="absolute right-2 top-2 z-10 flex items-center gap-1.5 rounded bg-black/55 px-2 py-1 text-[10px] text-gray-300">
          <span class="h-3 w-3 animate-spin rounded-full border-2 border-accent border-t-transparent" />
          {playbackStatusText(status())}
        </div>
      </Show>
      <Show when={state() === "error"}>
        <div data-rf-name="Preview error" class="absolute inset-0 z-10 flex flex-col items-center justify-center gap-2 bg-black/70 px-4 text-center">
          <span class="text-xs text-danger">{stale() ? "Preview is stale" : retryable() ? "Playback failed" : "Preview not supported"}</span>
          <span class="max-w-[300px] text-[10px] leading-snug text-gray-400">{errMsg()}</span>
          <div class="flex gap-2">
            {/* No Retry when retrying cannot change the outcome. */}
            <Show when={retryable()}>
              <button onClick={() => api.retry?.()} class="rounded border border-border px-2 py-0.5 text-[11px] text-gray-300 hover:border-accent-border hover:text-white">Retry</button>
            </Show>
            <Show when={props.onCancel}>
              <button onClick={() => props.onCancel?.()} class="rounded border border-border px-2 py-0.5 text-[11px] text-gray-300 hover:border-accent-border hover:text-white">{props.cancelLabel ?? "Back to live"}</button>
            </Show>
          </div>
        </div>
      </Show>
    </div>
  );
}
