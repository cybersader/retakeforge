import { createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { ChevronDown, Flag, Maximize, Minimize, Pause, Play, Radio, RotateCcw, Settings2, Waves } from "lucide-solid";
import { delayLoopIpcLive, type DelayLoopSource, type DelayPort, type DelaySnapshot } from "../../ipc/delayLoop";
import { createProbeController, evaluateBurnInDim, isFrozen, probeTime, probeUnderruns, type ProbeReading } from "../../lib/delayLoopController";
import type { DivingApplianceConfig, ReplayAction, Target } from "../../types/delayLoop";
import { DelayCanvasPlayer, poolClock } from "../delay/DelayCanvasPlayer";
import { DivingForgeSetupDrawer } from "../delay/DivingForgeSetupDrawer";

const labels = { locked: "Delay locked", warming_up: "Warming up", resyncing: "Re-syncing" };
const button = "inline-flex min-h-11 items-center justify-center gap-2 rounded-lg border border-border bg-surface-inset px-3 font-medium whitespace-nowrap transition-colors hover:bg-surface-overlay aria-pressed:border-accent aria-pressed:bg-accent-soft aria-pressed:text-accent disabled:opacity-40";
const dock = `${button} min-h-13 flex-auto`;

function probeStatus({ snapshot: { state }, read }: ProbeReading) {
  switch (state.kind) {
    case "waiting_for_source": return "Waiting for a source";
    case "warming": return `Buffering ${state.buffered_ms} of ${state.required_ms} ms`;
    case "discontinuity": return `Stream interrupted: ${state.reason.replace(/_/g, " ")}`;
    case "ready": return read?.kind === "read_ok" ? `Verified GOP ${read.seq}`
      : `Read failed: ${read?.reason.replace(/_/g, " ") ?? "unknown"}`;
  }
}

/** Isolated desktop pilot. No creator state, playback, setup drawer or fixture controls. */
export function DelayProbe(props: { port: DelayPort; expected: Target }) {
  const probe = createProbeController(props.port, props.expected);
  const [reading, setReading] = createSignal<ProbeReading | null>(null);
  const [message, setMessage] = createSignal("Starting probe");
  let ended = false, timer: number;
  async function stop(failed = false) {
    if (ended) return;
    ended = true;
    window.clearTimeout(timer);
    setReading(null);
    setMessage("Stopping probe");
    try {
      await probe.stop();
      setMessage(failed ? "Probe unavailable" : "Probe stopped");
    } catch {
      setMessage("Could not confirm that the probe stopped");
    }
  }
  async function poll() {
    try {
      const next = await probe.tick();
      if (ended || !next) return;
      setReading(next);
      setMessage(probeStatus(next));
      timer = window.setTimeout(poll, 500);
    } catch {
      void stop(true);
    }
  }
  onMount(() => {
    void poll();
    const leave = () => void stop();
    window.addEventListener("pagehide", leave);
    onCleanup(() => {
      window.removeEventListener("pagehide", leave);
      leave();
    });
  });
  return <main data-theme="dark" data-style="slate" class="grid h-dvh place-items-center bg-black p-6 text-center text-white tabular-nums">
    <section class="space-y-4">
      <h1>Live Delay probe, 12 seconds. No video playback.</h1>
      <p role="status" class="text-3xl font-semibold">{message()}</p>
      <Show when={reading()}>{value => <>
        <p>Completed GOP start: {probeTime(value().snapshot.completed_start_ms)}<br />
          Latest video PTS: {probeTime(value().snapshot.edge_pts_ms)}<br />
          Consecutive underruns: {probeUnderruns(value())}</p>
        <button class={button} onClick={() => void stop()}>Stop probe</button>
      </>}</Show>
    </section>
  </main>;
}

export function DelayLoop(props: { source?: DelayLoopSource; delaySeconds?: number; kiosk?: boolean }) {
  const source = props.source ?? delayLoopIpcLive;
  const simulated = !!source.injectDiscontinuity;
  const [seconds, setSeconds] = createSignal(props.delaySeconds ?? 12);
  const [snapshot, setSnapshot] = createSignal<DelaySnapshot | null>(null);
  const [error, setError] = createSignal("");
  const [dim, setDim] = createSignal(false);
  const [kiosk, setKiosk] = createSignal(!!props.kiosk);
  const [setup, setSetup] = createSignal(false);
  const [telemetry, setTelemetry] = createSignal(false);
  const [config, setConfig] = createSignal<DivingApplianceConfig>({
    camera: "obs_rtmp", network: "local_lan", media: "ffmpeg_cli", remote: "keyboard", muted: true,
  });
  const target = () => snapshot()?.target;
  const playback = () => snapshot()?.playback;
  const replay = () => playback()?.replay;
  const markers = () => replay()?.markers ?? [];
  const frozen = () => !!replay() && isFrozen(replay()!);
  const manual = () => !!replay() && replay()?.transport !== "delay_live";
  const status = () => {
    if (error()) return "Unavailable";
    if (!target()) return "Starting";
    if (manual()) return "Reviewing";
    if (playback()?.correction?.mode === "soft_nudge") return "Correcting";
    if (playback()?.correction?.mode === "hard_relock") return "Re-locking";
    if (!simulated && target()?.phase === "locked") return "Target ready";
    return labels[target()!.phase];
  };

  // One start/query in flight at a time. Coalesce slider changes and serialize cleanup
  // after a pending start, so a detached player cannot leave the capture hold active.
  let disposed = false, busy = false, started: number | undefined, outageSince: number | undefined;
  let timer: number;
  const stop = () => source.stop().catch(e => console.error("Delay session stop failed", e));
  async function poll() {
    if (disposed || busy) return;
    busy = true;
    const delayMs = seconds() * 1000;
    try {
      if (started !== delayMs) {
        await source.start(delayMs);
        started = delayMs;
      }
      if (disposed) return;
      const next = await source.getSnapshot();
      if (disposed || delayMs !== seconds() * 1000) return;
      if (!next) throw new Error("Delay session stopped");
      setSnapshot(next);
      setError("");
    } catch (e) {
      setError(String(e));
    } finally {
      busy = false;
      if (disposed) {
        if (started !== undefined) void stop();
      } else {
        const now = performance.now();
        outageSince = error() || target()?.phase !== "locked" ? outageSince ?? now : undefined;
        setDim(evaluateBurnInDim(now - (outageSince ?? now)));
        timer = window.setTimeout(poll, simulated && !error() ? 1000 / 30 : 1000);
      }
    }
  }
  function changeDelay(value: number) {
    setSeconds(value);
    window.clearTimeout(timer);
    void poll();
  }
  function act(action: ReplayAction) {
    if (!playback() || error()) return;
    source.dispatch?.(action);
  }
  function mark() {
    if (playback()) act({ type: "mark_dive", displayedPtsMs: playback()!.displayedPtsMs });
  }
  function keydown(e: KeyboardEvent) {
    if (setup() || e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey) return;
    if (e.key === "Escape") { setKiosk(false); return; }
    if (e.target instanceof HTMLElement && (e.target.isContentEditable || e.target.closest("input, textarea, select, dialog"))) return;
    // A pedal sends Space even after a dock click. Keep Enter for native button activation.
    if (e.key === " ") e.preventDefault();
    if (e.repeat && !e.key.startsWith("Arrow")) return;
    switch (e.key.toLowerCase()) {
      case "r": act({ type: "instant_replay" }); break;
      case " ": act({ type: "toggle_freeze" }); break;
      case "arrowleft": act({ type: "step_frame", direction: -1 }); break;
      case "arrowright": act({ type: "step_frame", direction: 1 }); break;
      case "m": mark(); break;
      case "d": act({ type: "resume_delay_loop" }); break;
      default: return;
    }
    e.preventDefault();
  }
  onMount(() => {
    void poll();
    window.addEventListener("keydown", keydown);
    onCleanup(() => {
      disposed = true;
      window.removeEventListener("keydown", keydown);
      window.clearTimeout(timer);
      if (!busy && started !== undefined) void stop();
    });
  });

  return <main data-theme="dark" data-style="slate" data-kiosk={kiosk()}
    class="flex h-dvh flex-col overflow-auto bg-surface text-sm text-text-primary tabular-nums">
    <Show when={!kiosk()}>
      <header class="flex flex-wrap items-center gap-2 border-b border-border bg-surface-raised px-3 py-2 narrow:px-5">
        <Waves size={28} class="text-accent" />
        <h1 class="mr-2 text-lg font-semibold tracking-tight">Diving Forge</h1>
        <span class="inline-flex items-center gap-2 rounded-full border border-border px-3 py-1 text-xs">
          <span class="size-2 rounded-full" classList={{ "bg-success": status() === labels.locked, "bg-warn": status() !== labels.locked }} />
          {status()}
        </span>
        <div class="ml-auto flex gap-2">
          <button class={button} onClick={() => setKiosk(true)}><Maximize size={16} />Pool TV Kiosk</button>
          <button class={button} aria-label="Appliance Setup" onClick={() => setSetup(true)}><Settings2 size={18} /><span class="hidden compact:inline">Appliance Setup</span></button>
        </div>
      </header>
    </Show>
    {/* Keep the same media element and parent in both projections. */}
    <section class={kiosk() ? "fixed inset-0 z-50 bg-black" : "grid min-h-[min(50vw,260px)] flex-1 place-items-center overflow-hidden bg-black [container-type:size]"}>
      <div class={kiosk() ? "h-full w-full" : "h-[min(100cqh,50cqw)] w-[min(100cqw,200cqh)]"}>
        <DelayCanvasPlayer snapshot={snapshot()} simulated={simulated} kiosk={kiosk()} dim={dim()} error={error()} />
      </div>
      <Show when={kiosk()}>
        <button class="absolute top-0 right-0 m-3 rounded-lg bg-black/80 px-4 py-3 text-white opacity-0 transition-opacity hover:opacity-100 focus-visible:opacity-100"
          onClick={() => setKiosk(false)}><Minimize size={15} class="mr-2 inline" />Exit kiosk (Esc)</button>
      </Show>
    </section>
    <Show when={!kiosk()}>
      <section class="space-y-3 border-t border-border bg-surface-raised px-3 py-3 narrow:px-5" aria-label="Coach controls">
        <div class="flex flex-wrap items-center gap-2">
          <label for="df-delay" class="mr-2 flex items-baseline gap-2 text-text-secondary">Delay <strong class="min-w-10 text-xl text-text-primary">{seconds()}s</strong></label>
          <input id="df-delay" type="range" min="1" max="60" step="1" value={seconds()} onInput={e => changeDelay(e.currentTarget.valueAsNumber)}
            class="mr-2 h-9 min-w-28 flex-1 accent-accent" />
          <div class="flex flex-auto gap-1 narrow:flex-none">
            <For each={[8, 12, 15, 30, 45]}>{v => <button class={`${button} flex-1 narrow:min-w-16`} aria-pressed={seconds() === v} onClick={() => changeDelay(v)}>{v}s</button>}</For>
          </div>
        </div>
        <Show when={target()?.buffer_sufficient === false}><p role="alert" class="text-warn">Buffer margin too small. Shorten the delay or increase the buffer in Settings.</p></Show>
        <fieldset disabled={!playback() || !!error()} class="flex flex-wrap gap-2 text-[15px] disabled:opacity-50">
          <button class={dock} onClick={() => act({ type: "instant_replay" })}><RotateCcw size={19} />-8s Replay</button>
          <button class={dock} aria-pressed={frozen()} onClick={() => act({ type: "toggle_freeze" })}>
            <Show when={frozen()} fallback={<><Pause size={18} />Freeze</>}><Play size={18} />Play</Show>
          </button>
          <div class="flex flex-auto gap-1">
            <For each={[0.25, 0.5, 1] as const}>{rate => <button class={dock} aria-pressed={!frozen() && replay()?.rate === rate}
              onClick={() => act({ type: "set_playback_rate", rate })}>{rate}x</button>}</For>
          </div>
          <div class="flex flex-auto gap-1">
            <For each={[-1, 1] as const}>{direction => <button class={dock} onClick={() => act({ type: "step_frame", direction })}>{direction === 1 ? "+1f" : "-1f"}</button>}</For>
          </div>
          <button class={dock} onClick={mark}><Flag size={18} />Mark Dive<Show when={markers().length}> ({markers().length})</Show></button>
          <button class={`${dock} !border-accent !bg-accent !text-surface`} onClick={() => act({ type: "resume_delay_loop" })}><Radio size={19} />Resume Delay</button>
        </fieldset>
      </section>
      <footer class="border-t border-border px-3 narrow:px-5">
        <button class="flex min-h-11 w-full items-center gap-2 text-xs text-text-secondary hover:text-text-primary" aria-expanded={telemetry()} onClick={() => setTelemetry(v => !v)}>
          <ChevronDown size={16} classList={{ "rotate-180": telemetry() }} />Telemetry{simulated ? " & Sim Controls" : ""}
          <span class="ml-auto">{simulated ? "Simulated feed / 30 fps" : "OBS RTMP / target only"}</span>
        </button>
        <Show when={telemetry()}>
          <div class="flex flex-wrap items-center gap-2 pb-3 text-xs">
            <span class="mr-auto font-mono text-text-secondary">Target GOP {target()?.target_seq} / {target()?.actual_delay_ms}ms
              <Show when={markers().length}> / Last mark {poolClock(markers()[markers().length - 1].displayedPtsMs)}</Show>
            </span>
            <Show when={simulated}>
              <button class={button} onClick={() => source.injectDiscontinuity?.()}>Simulate Signal Drop</button>
              <button class={button} disabled={manual() || !playback()} title="Drift correction runs only in delay mode"
                onClick={() => source.injectDriftMs?.(600)}>Inject +600ms Drift</button>
              <button class={button} onClick={() => source.clearBuffer?.()}>Clear Buffer</button>
            </Show>
          </div>
        </Show>
      </footer>
      <Show when={setup()}><DivingForgeSetupDrawer config={config()} update={setConfig} target={target()} close={() => setSetup(false)} /></Show>
    </Show>
  </main>;
}
