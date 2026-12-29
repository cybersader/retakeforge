import { createSignal, For, Show } from "solid-js";
import { ModuleName } from "./ModuleName";
import { fmtKeys } from "../../lib/commands";
import { Icon } from "./Icon";
import type { TakeTileData } from "./TakeTile";
import { playbackStatusText, type BufferedInterval, type PlaybackStatus } from "../../lib/playbackBuffer";

/**
 * <Timeline> is the unified time-axis component, parameterized by `scale`:
 *
 *  - scale="take": single-clip playback transport for Capture-Edit and Review.
 *    Playback-only (moves the playhead without holding capture or curation verbs).
 *    Context-aware: shows recording status while live, and play/scrubber/markers/frame-step
 *    while previewing a take.
 *  - scale="cut": reserved seam for the assembled-cut timeline.
 */

function mmss(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000));
  return `${String(Math.floor(s / 60)).padStart(2, "0")}:${String(s % 60).padStart(2, "0")}`;
}

export type TimelineScale = "take" | "cut";

export interface TimelineProps {
  /** Which scale to render. Defaults to "take" (the only one built today). */
  scale?: TimelineScale;
  live: boolean;
  take: TakeTileData | undefined;
  playheadMs: number;
  marks: { pct: number; type: "flag" | "star"; label: string }[];
  onStep: (frames: number) => void;
  /** Show Start Recording in the transport when a stream is ingesting and recording is
   *  not yet armed, keeping the arming control beside recording status. */
  canStart?: boolean;
  /** Said beside it instead of the hint about takes, while nothing is being recorded. */
  idleNote?: string;
  onStart?: () => void;
  /** Real playback wiring: play/pause toggles the preview session and scrubber clicks seek.
   *  Absent in demo/sim mode where controls stay inert. */
  playing?: boolean;
  /** When playback reaches the end of the take, show a Replay icon instead of Play. */
  ended?: boolean;
  onPlayPause?: () => void;
  onSeek?: (ms: number) => void;
  /** Trick-play hover handler for scrubber thumbnails (Tauri-only; no-op in sim). */
  onHover?: (e: PointerEvent & { currentTarget: HTMLElement }) => void;
  onHoverLeave?: () => void;
  /** Actual resident audio/video intervals, in take-relative milliseconds. */
  bufferedRanges?: BufferedInterval[];
  playbackStatus?: PlaybackStatus;
  /** Whether retrying could change the outcome. `false` hides Retry: media the preview cannot
   *  play as recorded fails identically every time, so offering Retry would be a false promise.
   *  Absent means retryable, keeping every other caller unchanged. */
  canRetry?: boolean;
  onRetry?: () => void;
  /** REAL media duration from the playback session — the take's metadata undercounts by
   *  ~the last GOP, which made the scrubber finish before the audio/video did. */
  realDurationMs?: number;
}

/** scale="take" — the playback transport (extracted 1:1 from CaptureEdit's Transport). */
function TakeScale(props: TimelineProps) {
  const durMs = () => props.realDurationMs ?? props.take?.durMs ?? 0;
  const frac = () => (durMs() ? Math.max(0, Math.min(1, props.playheadMs / durMs())) : 0);
  // Keep frame-step controls inside a popover since they are keyboard-bound (ArrowLeft/Right)
  // and would otherwise crowd the main transport row.
  const [stepOpen, setStepOpen] = createSignal(false);
  const stepBtn =
    "flex h-7 min-w-7 items-center justify-center rounded px-1 text-[10px] text-text-secondary hover:bg-surface-inset hover:text-text-primary";
  return (
    <div class="relative flex h-11 shrink-0 items-center gap-1.5 bg-surface-raised px-2">
      <ModuleName name="Transport" pos="right-2 top-1/2 -translate-y-1/2" />
      {/* Start Recording — the arming control, living with recording status. Pinned left so it
          coexists with preview playback (you can curate while deciding when to arm). */}
      <Show when={props.canStart}>
        <button
          data-rf-name="Start recording"
          onClick={props.onStart}
          class="flex shrink-0 items-center gap-1.5 rounded-md border border-danger/40 bg-danger/10 px-2.5 py-1 text-xs font-semibold text-danger transition-colors hover:bg-danger/20"
          title="Begin recording · start organizing the incoming stream into takes (streaming alone only buffers)"
        >
          <span class="inline-block h-2 w-2 rounded-full bg-danger animate-pulse-recording" />
          Start Recording
        </button>
        <div class="h-5 w-px shrink-0 bg-border" />
      </Show>
      <Show
        when={!props.live}
        fallback={
          <div data-rf-name="Transport status" class="flex w-full items-center gap-2 px-1 text-xs">
            <span class="inline-block h-2 w-2 rounded-full bg-danger animate-pulse-recording" />
            <span class="font-medium text-danger">REC</span>
            <span class="font-mono text-text-secondary">{mmss(durMs())}</span>
            <span class="text-text-secondary opacity-60">· recording</span>
          </div>
        }
      >
        <Show
          when={props.take}
          fallback={
            <div class="flex w-full items-center justify-center px-1 text-xs italic text-text-secondary opacity-70">
              {props.idleNote ?? "Click a take in the browser to preview it here"}
            </div>
          }
        >
        {/* Transport layout prioritizes the scrubber: play button on the left, full-width
            scrubber, compact time readout, and frame-step controls tucked into a popover. */}
        <button
          data-rf-name="Play pause"
          class="flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-accent text-accent-contrast hover:bg-accent-hover"
          title={props.playing ? "Pause" : props.ended ? "Replay" : "Play"}
          onClick={() => props.onPlayPause?.()}
        >
          <Icon name={props.playing ? "pause" : props.ended ? "replay" : "play"} size={14} strokeWidth={2.5} />
        </button>
        {/* taller track + bigger hit area: a 6px group height holds the click target while
            the visible bar stays slim, so it's easy to grab without looking heavy. */}
        <div class="relative min-w-0 flex-1">
        <span role="status" aria-live="polite" class="pointer-events-none absolute inset-x-2 -top-2 truncate text-[9px] leading-none text-text-secondary">
          {playbackStatusText(props.playbackStatus)}
        </span>
        <div
          data-rf-name="Transport scrubber"
          class={"group/scrub relative mx-2 flex h-6 items-center" + (props.onSeek ? " cursor-pointer" : "")}
          // Hold-and-drag scrub: pointerdown seeks immediately, then window listeners scrub
          // continuously while held (avoids setPointerCapture click-swallowing and headless issues).
          onPointerDown={(e) => {
            if (!props.onSeek || !durMs()) return;
            const el = e.currentTarget;
            const seek = (clientX: number) => {
              const r = el.getBoundingClientRect();
              props.onSeek!(Math.round(Math.max(0, Math.min(1, (clientX - r.left) / r.width)) * durMs()));
            };
            seek(e.clientX);
            const move = (ev: PointerEvent) => seek(ev.clientX);
            const up = () => { window.removeEventListener("pointermove", move); window.removeEventListener("pointerup", up); };
            window.addEventListener("pointermove", move);
            window.addEventListener("pointerup", up);
          }}
          onPointerMove={(e) => props.onHover?.(e)}
          onPointerLeave={() => props.onHoverLeave?.()}
        >
          <div class="relative h-2 w-full rounded-full bg-surface-inset">
            {/* Separate lanes: elapsed cannot paint over resident coverage, even at 100%. */}
            <div class="absolute left-0 top-0 h-1 rounded-full bg-accent" style={{ width: `${frac() * 100}%` }} />
            <div data-rf-name="Resident buffer" aria-hidden="true" class="pointer-events-none absolute inset-x-0 bottom-0 h-0.5 overflow-hidden">
              <For each={props.bufferedRanges ?? []}>
                {(range) => (
                  <div class="absolute inset-y-0 bg-text-secondary" style={{
                    left: `${durMs() > 0 ? range.startMs / durMs() * 100 : 0}%`,
                    width: `${durMs() > 0 ? (range.endMs - range.startMs) / durMs() * 100 : 0}%`,
                  }} />
                )}
              </For>
            </div>
            <For each={props.marks}>
              {(m) => (
                <div
                  class="absolute top-1/2 h-2.5 w-0.5 -translate-y-1/2 rounded-full bg-warn"
                  style={{ left: `${m.pct}%` }}
                  title={`${m.type === "star" ? "★" : "⚐"} ${m.label || "marker"}`}
                />
              )}
            </For>
            {/* thumb — grows on hover, the affordance that says "grab me" */}
            <div class="absolute top-1/2 h-3 w-3 -translate-x-1/2 -translate-y-1/2 rounded-full bg-white shadow transition-transform group-hover/scrub:scale-125" style={{ left: `${frac() * 100}%` }} />
          </div>
        </div>
        </div>
        <Show when={props.playbackStatus === "error" && props.canRetry !== false && props.onRetry}>
          <button onClick={() => props.onRetry?.()} class="shrink-0 rounded border border-border px-1.5 py-0.5 text-[10px] text-text-primary">Retry</button>
        </Show>
        <span class="shrink-0 font-mono text-[11px] text-text-secondary">
          {mmss(props.playheadMs)}<span class="opacity-50"> / {props.realDurationMs != null ? mmss(durMs()) : props.take?.dur ?? "00:00"}</span>
        </span>
        {/* frame-step overflow — demoted from the always-on row. Keys: ←/→, Shift+←/→. */}
        <div class="relative shrink-0">
          <button
            onClick={() => setStepOpen((v) => !v)}
            title={`Frame step (${fmtKeys("arrowleft")}/${fmtKeys("arrowright")}, ${fmtKeys("shift+arrowleft")}/${fmtKeys("shift+arrowright")} for 5)`}
            class={"flex h-7 w-7 items-center justify-center rounded " + (stepOpen() ? "bg-surface-inset text-text-primary" : "text-text-secondary hover:bg-surface-inset hover:text-text-primary")}
          >
            <Icon name="frame-step" size={14} />
          </button>
          <Show when={stepOpen()}>
            <div class="absolute bottom-full right-0 z-30 mb-1 flex items-center gap-0.5 rounded-lg border border-border bg-surface-overlay p-1 shadow-xl">
              <button class={stepBtn} title={`Back 5 frames (${fmtKeys("shift+arrowleft")})`} onClick={() => props.onStep(-5)}><Icon name="chevron-left" size={11} />5</button>
              <button class={stepBtn} title={`Back 1 frame (${fmtKeys("arrowleft")})`} onClick={() => props.onStep(-1)}><Icon name="chevron-left" size={11} />1</button>
              <button class={stepBtn} title={`Forward 1 frame (${fmtKeys("arrowright")})`} onClick={() => props.onStep(1)}>1<Icon name="chevron-right" size={11} /></button>
              <button class={stepBtn} title={`Forward 5 frames (${fmtKeys("shift+arrowright")})`} onClick={() => props.onStep(5)}>5<Icon name="chevron-right" size={11} /></button>
            </div>
          </Show>
        </div>
        </Show>
      </Show>
    </div>
  );
}

export function Timeline(props: TimelineProps) {
  // Currently renders take-scale only; the `scale` prop reserves the seam for cut-scale.
  return <TakeScale {...props} />;
}
