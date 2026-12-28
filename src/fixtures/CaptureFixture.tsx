import type { FfmpegState, ObsVideo } from "../types/capture";
import { createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { DelayStage, type DelayHost, type StartViewMode } from "../components/delay/DelayStage";
import type { CaptureSurface } from "../ipc/captureSim";
import {
  createCaptureWorld,
  formatIngestClock,
  type FixtureLogEntry,
  type SaveOutcomeMode,
} from "../ipc/delayStageSim";
import { createRemoteSim } from "../ipc/remoteSim";
import { createFixtureRemoteShare } from "../lib/fixtureRemoteShare";
import type { UpdaterPort, UpdaterStatusDto } from "../ipc/updater";
import type { Request, Target } from "../types/delayLoop";

export type CapturePreset =
  | "setup"
  | "obs"
  | "buffering"
  | "live"
  | "lookback"
  | "save"
  | "retry"
  | "lost"
  | "library";

const PRESETS: readonly { id: CapturePreset; label: string }[] = [
  { id: "setup", label: "Setup" },
  { id: "obs", label: "OBS Backup" },
  { id: "buffering", label: "Buffering" },
  { id: "live", label: "Live 12s" },
  { id: "lookback", label: "Look-Back" },
  { id: "save", label: "Save 6s" },
  { id: "retry", label: "Save Retry" },
  { id: "lost", label: "Signal Lost" },
  { id: "library", label: "Library" },
];

type JourneyStep = {
  id: Extract<CapturePreset, "setup" | "live" | "lookback" | "library">;
  label: string;
  hint: string;
  deskOnly?: boolean;
};

const JOURNEY: readonly JourneyStep[] = [
  { id: "setup", label: "Setup", hint: "Pick a camera and start the delay" },
  { id: "live", label: "Live Delay", hint: "Watch yourself 12 seconds late" },
  { id: "lookback", label: "Look-Back", hint: "Rewind 10 seconds, then try Save" },
  { id: "library", label: "Library", hint: "Play back what you saved", deskOnly: true },
];

function parsePreset(raw: string | null): CapturePreset {
  if (raw && PRESETS.some(item => item.id === raw)) {
    return raw as CapturePreset;
  }
  return "setup";
}

function parseSurface(raw: string | null): CaptureSurface {
  return raw === "room_tv" || raw === "tv" ? "room_tv" : "desk";
}

function parseStartView(raw: string | null): StartViewMode {
  return raw === "ring" ? "ring" : "held_frame";
}

function SlidersIcon() {
  return (
    <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6"
      stroke-linecap="round" aria-hidden="true" class="rf-demo-icon">
      <path d="M2.5 4.5h11M2.5 11.5h11" />
      <circle cx="5.5" cy="4.5" r="1.6" fill="currentColor" stroke="none" />
      <circle cx="10.5" cy="11.5" r="1.6" fill="currentColor" stroke="none" />
    </svg>
  );
}

function CloseIcon() {
  return (
    <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8"
      stroke-linecap="round" aria-hidden="true" class="rf-demo-icon">
      <path d="M4 4l8 8M12 4l-8 8" />
    </svg>
  );
}

interface CameraManners { listMs: number; stopMs: number; testStops: boolean }

export interface CaptureFixtureHandle {
  getState(): ReturnType<ReturnType<typeof createCaptureWorld>["getState"]> & {
    preset: CapturePreset;
    railOpen: boolean;
    startView: StartViewMode;
  };
  getLog(): readonly FixtureLogEntry[];
  clearLog(): void;
  setSurface(surface: CaptureSurface, options?: { remount?: boolean }): void;
  setOnlyTv(on: boolean): void;
  setTvClips(allowed: boolean): void;
  failTvClips(): void;
  setScreenCheckDelay(ms: number): void;
  setStartView(mode: StartViewMode): void;
  setSaveMode(mode: SaveOutcomeMode): void;
  setThumbDelay(ms: number): void;
  setMediaTime(ms: number): void;
  setSaveDelay(ms: number): void;
  setSeekStall(stalled: boolean): void;
  holdReply(op: Request["op"], every?: boolean): void;
  releaseReply(): void;
  refuseLookBack(times: number): void;
  refusePlay(times: number): void;
  setSignalLost(lost: boolean): void;
  failPlayer(): void;
  sleep(ms: number): void;
  setDisplay(display: "same" | "other" | "missing"): void;
  setAwakeRefused(refused: boolean): void;
  setNoDevices(noDevices: boolean): void;
  /** What OBS does, and whether FFmpeg is there. The start screen notices the first within a second. */
  setObs(obs: ObsVideo): void;
  setFfmpeg(ffmpeg: FfmpegState): void;
  setLegacyDisabled(disabled: boolean): void;
  /** A slow or stubborn camera: how long a search and a stop take, and whether a test can be stopped. */
  setCameraManners(manners: Partial<CameraManners>): void;
  advance(ms: number): void;
  freezeClock(frozen: boolean): void;
  applyPreset(preset: CapturePreset): Promise<void>;
  setRailOpen(open: boolean): void;
}

declare global {
  interface Window {
    __RF_CAPTURE_FIXTURE__?: CaptureFixtureHandle;
  }
}

/** Enough of an updater to turn updates on and find a new version. It never downloads anything. */
function createFixtureUpdater(): UpdaterPort {
  let status: UpdaterStatusDto = {
    currentVersion: "0.1.0-alpha.13", targetPlatform: "linux-x86_64", installsInPlace: true, remoteUpdatesCompiled: true,
    settings: { channel: "off", customMirrorUrl: null, autoCheckOnIdle: false }, defaultGithubUrl: "https://example.invalid/latest.json",
    pubkey: { configured: true, source: "embedded", keyId: "fixture" }, interlock: { safe: true, blockers: [], blockerLabels: [] },
    staged: null, previousVersion: null, highestSeenVersion: null, lastCheck: null, blockedByDisplay: false,
  };
  const soon = <T,>(value: T) => new Promise<T>(done => setTimeout(() => done(value), 300));
  return {
    status: async () => status,
    setConfig: settings => soon(status = { ...status, settings }),
    check: () => soon({ kind: "update_available", current_version: status.currentVersion, candidate_version: "0.1.0-alpha.14",
      channel: status.settings.channel, manifest_url: "", artifact_filename: "fixture.AppImage", notes: "", pub_date: "2026-12-26T00:00:00Z" }),
    stage: () => soon({ kind: "disabled" }), verifyLocalBundle: () => soon({ kind: "disabled" }), applyStaged: () => soon({ kind: "disabled" }),
    setDeferApply: async () => status, discardStaged: async () => status,
  };
}

export function CaptureFixture(props: { params: URLSearchParams }) {
  const initialSurface = parseSurface(props.params.get("surface"));
  const initialStartView = parseStartView(props.params.get("startView"));
  const timing = props.params.get("startMode");
  const initialPreset = parsePreset(props.params.get("state"));
  // Seconds of video already in the buffer.
  const history = (Number(props.params.get("history")) || 28) * 1000;
  /** `stored=1` leaves the start settings to this browser, as in the app. */
  const stored = props.params.get("stored") === "1";
  const chromeHidden = props.params.get("chrome") === "0";
  const explicitRoomTv = props.params.get("surface") === "room_tv" || props.params.get("surface") === "tv";

  const world = createCaptureWorld({
    surface: initialSurface,
    onlyTv: props.params.get("onlyScreen") === "tv",
    noDevices: initialPreset === "obs",
    prewarmMs: initialPreset === "buffering" ? 2_000 : history,
    saveMode: initialPreset === "retry" ? "unconfirmed_once" : "ok",
  });

  if (props.params.get("clock") === "manual") world.freezeClock(true);
  const remoteShare = createFixtureRemoteShare();
  const manners: CameraManners = { listMs: 0, stopMs: 0, testStops: true };
  const delayHost: DelayHost = {
    stillTransport: () => {
      const { windows, fetch } = world.canvasStage(stageWrapRef);
      return { windows, fetch };
    },
    capture: { async step(request) {
      const wait = request.op === "list" ? manners.listMs : request.op === "stop" ? manners.stopMs : 0;
      if (wait) await new Promise(done => setTimeout(done, wait));
      if (request.op === "probe_cancel" && !manners.testStops) throw new Error("The camera does not answer");
      return world.capturePort.step(request);
    } },
    review: world.reviewPort,
    save: world.saveStep,
    sleep: world.sleepPort,
    tvClips: world.tvClipsPort,
    remoteShare: remoteShare.port,
    // Only for the phone window. Without it the window closes at once, as in a browser.
    updater: props.params.get("updates") === "1" ? createFixtureUpdater() : undefined,
    remote: props.params.get("phone") === "1" ? createRemoteSim().hostPort : undefined,
    stage: host => world.canvasStage(host),
    fullscreen: action => world.fullscreen(action),
    library: world.librarySource,
  };

  let stageWrapRef!: HTMLDivElement;
  let pillRef: HTMLButtonElement | undefined;
  let presetRunId = 0;
  let tvIdleTimer: ReturnType<typeof setTimeout> | undefined;

  const [surface, setSurfaceSignal] = createSignal<CaptureSurface>(initialSurface);
  const [startView, setStartView] = createSignal<StartViewMode>(initialStartView);
  const [preset, setPreset] = createSignal<CapturePreset>(initialPreset);
  const [saveMode, setSaveModeSignal] = createSignal<SaveOutcomeMode>(world.getSaveMode());
  const [signalLost, setSignalLostSignal] = createSignal(false);
  const [railOpen, setRailOpen] = createSignal(false);
  const [stagePlaying, setStagePlaying] = createSignal(false);
  const [tvIdle, setTvIdle] = createSignal(false);
  const [cameraClock, setCameraClock] = createSignal(formatIngestClock(world.getEdgePtsMs()));
  const [mountVersion, setMountVersion] = createSignal(1);
  const [expectedTarget, setExpectedTarget] = createSignal<Target>(world.initialTarget);

  function resetTvIdle() {
    setTvIdle(false);
    clearTimeout(tvIdleTimer);
    if (surface() === "room_tv") {
      tvIdleTimer = setTimeout(() => setTvIdle(true), 2000);
    }
  }

  function remountStage() {
    setExpectedTarget(world.getIdleTarget());
    setMountVersion(v => v + 1);
  }

  function waitForCondition<T>(
    check: () => T | null | undefined,
    runId: number,
    timeoutMs = 6000,
  ): Promise<T | undefined> {
    return new Promise(resolve => {
      const started = performance.now();
      const poll = () => {
        if (runId !== presetRunId) {
          resolve(undefined);
          return;
        }
        const value = check();
        if (value) {
          resolve(value);
          return;
        }
        if (performance.now() - started >= timeoutMs) {
          resolve(undefined);
          return;
        }
        setTimeout(poll, 40);
      };
      poll();
    });
  }

  function findButton(matcher: (text: string, btn: HTMLButtonElement) => boolean): HTMLButtonElement | undefined {
    if (!stageWrapRef) return undefined;
    const buttons = Array.from(stageWrapRef.querySelectorAll("button"));
    return buttons.find(btn => !btn.disabled && matcher((btn.textContent ?? "").trim(), btn));
  }

  function setSurface(next: CaptureSurface, options?: { remount?: boolean }) {
    const reviewingNow = world.isReviewOpen();
    world.setSurface(next);
    setSurfaceSignal(next);
    resetTvIdle();
    if (reviewingNow && next === "room_tv" && options?.remount !== true) {
      window.dispatchEvent(new Event("focus"));
      return;
    }
    if (options?.remount !== false) {
      remountStage();
    } else {
      window.dispatchEvent(new Event("focus"));
    }
  }

  function setSaveMode(next: SaveOutcomeMode) {
    world.setSaveMode(next);
    setSaveModeSignal(next);
  }

  function setSignalLost(lost: boolean) {
    world.setSignalLost(lost);
    setSignalLostSignal(lost);
  }

  function setNoDevices(next: boolean) {
    world.setNoDevices(next);
  }

  function journeyRow(): JourneyStep["id"] {
    const current = preset();
    if (current === "setup" || current === "obs") return "setup";
    if (current === "lookback") return "lookback";
    if (current === "library") return "library";
    return "live";
  }

  async function applyPreset(nextPreset: CapturePreset, options: { initial?: boolean } = {}) {
    if (nextPreset === "library" && surface() === "room_tv") {
      if (!(options.initial && !explicitRoomTv)) {
        return;
      }
      world.setSurface("desk");
      setSurfaceSignal("desk");
    }

    const runId = ++presetRunId;
    setPreset(nextPreset);
    world.log("fixture.preset", nextPreset);

    setSignalLost(false);
    setNoDevices(nextPreset === "obs");
    world.setLegacyDisabled(false);

    if (nextPreset === "retry") {
      setSaveMode("unconfirmed_once");
    } else if (nextPreset === "save" || nextPreset === "setup") {
      setSaveMode("ok");
    }

    const prewarm = nextPreset === "buffering" ? 2_000 : history;
    world.resetRing(prewarm);

    if (!options.initial) {
      remountStage();
    }

    if (nextPreset === "setup" || nextPreset === "obs") {
      return;
    }

    if (nextPreset === "library") {
      const reviewBtn = await waitForCondition(
        () => findButton(text => text.startsWith("Saved clips (")),
        runId,
        4000,
      );
      if (reviewBtn && runId === presetRunId) {
        reviewBtn.click();
      }
      return;
    }

    const startBtn = await waitForCondition(
      () => stageWrapRef.querySelector<HTMLButtonElement>('[data-rf-start-delay="true"]:not(:disabled)') ?? undefined,
      runId,
      4000,
    );
    if (!startBtn || runId !== presetRunId) return;
    startBtn.click();

    if (nextPreset === "buffering") {
      return;
    }

    // Presets jump to a populated history, not merely past the first ready frame.
    await waitForCondition(() => world.getState().readerMode === "live" ? true : undefined, runId, 4000);
    if (runId !== presetRunId) return;
    if (world.getState().anchorSeq) world.advance(world.getState().configuredDelayMs + 12_000);
    const playing = await waitForCondition(
      () => stageWrapRef?.querySelector(".lb-badge"),
      runId,
      6000,
    );
    if (!playing || runId !== presetRunId) return;

    if (nextPreset === "live") {
      return;
    }

    if (nextPreset === "lost") {
      setSignalLost(true);
      return;
    }

    if (nextPreset === "lookback") {
      const rewindBtn = await waitForCondition(
        () => findButton(text => text.includes("-10s")),
        runId,
        4000,
      );
      if (rewindBtn && runId === presetRunId) {
        rewindBtn.click();
      }
      return;
    }

    if (nextPreset === "save" || nextPreset === "retry") {
      const saveBtn = await waitForCondition(
        () => findButton(text => text.startsWith("Save ")),
        runId,
        5000,
      );
      if (saveBtn && runId === presetRunId) {
        saveBtn.click();
      }
    }
  }

  function closeSheet(refocus = false) {
    setRailOpen(false);
    if (refocus) {
      queueMicrotask(() => pillRef?.focus());
    }
  }

  function stopBubble(event: Event) {
    event.stopPropagation();
  }

  function handleRailKeyDown(event: KeyboardEvent) {
    if (event.key === "Escape" && railOpen()) {
      event.preventDefault();
      event.stopPropagation();
      closeSheet(true);
      return;
    }
    if (event.key !== "`") {
      event.stopPropagation();
    }
  }

  onMount(() => {
    resetTvIdle();

    const clockTimer = setInterval(() => {
      setCameraClock(formatIngestClock(world.getEdgePtsMs()));
      setStagePlaying(!!stageWrapRef?.querySelector(".lb"));
    }, 100);

    const onPointerMove = () => {
      if (surface() === "room_tv") resetTvIdle();
    };
    window.addEventListener("pointermove", onPointerMove, { passive: true });

    const onGlobalKeyDown = (event: KeyboardEvent) => {
      if (chromeHidden || event.key !== "`" || event.ctrlKey || event.metaKey || event.altKey) return;
      const target = event.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable)
      ) {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      resetTvIdle();
      setRailOpen(open => !open);
    };
    window.addEventListener("keydown", onGlobalKeyDown, { capture: true });

    window.__RF_REMOTE_SHARE_FIXTURE__ = remoteShare;
    window.__RF_CAPTURE_FIXTURE__ = {
      getState: () => ({
        ...world.getState(),
        preset: preset(),
        railOpen: railOpen(),
        startView: startView(),
      }),
      getLog: () => world.getLog(),
      clearLog: () => world.clearLog(),
      setSurface,
      setOnlyTv: world.setOnlyTv,
      setTvClips: allowed => { void world.tvClipsPort.set(allowed); },
      failTvClips: world.failTvClips,
      setScreenCheckDelay: world.setScreenCheckDelay,
      setStartView,
      setSaveMode,
      setThumbDelay: world.setThumbDelay,
      setMediaTime: world.setMediaTime,
      setSaveDelay: world.setSaveDelay,
      setSeekStall: world.setSeekStall,
      holdReply: world.holdReply,
      releaseReply: world.releaseReply,
      refuseLookBack: world.refuseLookBack,
      refusePlay: world.refusePlay,
      setSignalLost,
      failPlayer: () => world.failPlayer(),
      sleep: world.sleep,
      setDisplay: world.setDisplay,
      setAwakeRefused: world.setAwakeRefused,
      setNoDevices,
      setObs: world.setObs,
      setFfmpeg: world.setFfmpeg,
      setLegacyDisabled: disabled => {
        world.setLegacyDisabled(disabled);
        remountStage();
      },
      setCameraManners: next => { Object.assign(manners, next); },
      freezeClock: world.freezeClock,
      advance: ms => {
        world.advance(ms);
        setCameraClock(formatIngestClock(world.getEdgePtsMs()));
      },
      applyPreset: next => applyPreset(next),
      setRailOpen,
    };

    if (initialPreset !== "setup" && initialPreset !== "obs") {
      void applyPreset(initialPreset, { initial: true });
    }

    onCleanup(() => {
      presetRunId++;
      clearInterval(clockTimer);
      clearTimeout(tvIdleTimer);
      window.removeEventListener("pointermove", onPointerMove);
      window.removeEventListener("keydown", onGlobalKeyDown, { capture: true });
      delete window.__RF_CAPTURE_FIXTURE__;
      if (window.__RF_REMOTE_SHARE_FIXTURE__ === remoteShare) {
        delete window.__RF_REMOTE_SHARE_FIXTURE__;
      }
    });
  });

  const visibleSteps = () =>
    JOURNEY.filter(step => !(step.deskOnly && surface() === "room_tv"));

  return (
    <div class="relative h-dvh w-screen overflow-hidden bg-[var(--token-surface)] text-[var(--token-text-primary)]">
      <div ref={stageWrapRef} class="h-full w-full" onPointerDown={() => { if (railOpen()) setRailOpen(false); }}>
        <Show when={mountVersion()} keyed>
          {_version => (
            <DelayStage
              port={world.delayPort}
              expected={expectedTarget()}
              host={delayHost}
              startView={stored ? undefined : startView}
              previewBeforeStart={stored ? undefined : props.params.get("preview") === "off" ? "off" : "desk"}
              startMode={stored ? undefined : timing === "manual" || timing === "early_play" ? timing : "auto"}
              onStartViewChange={stored ? undefined : setStartView}
              adjustClips={props.params.get("adjust") === "off" ? false : undefined}
            />
          )}
        </Show>
      </div>

      <Show when={!chromeHidden}>
        <div
          class="rf-demo"
          data-playing={stagePlaying() ? "true" : "false"}
          data-tv-idle={surface() === "room_tv" && tvIdle() && !railOpen() ? "true" : "false"}
          onPointerDown={stopBubble}
          onPointerMove={stopBubble}
          onPointerUp={stopBubble}
          onWheel={stopBubble}
          onKeyDown={handleRailKeyDown}
        >
          <Show
            when={railOpen()}
            fallback={
              <button
                ref={pillRef}
                type="button"
                class="rf-demo-pill"
                aria-label="Open preview sandbox controls"
                aria-expanded="false"
                title="Preview sandbox controls (`)"
                onClick={() => setRailOpen(true)}
              >
                <SlidersIcon />
                <span class="rf-demo-pill-label">Sandbox</span>
              </button>
            }
          >
            <aside class="rf-demo-sheet" aria-label="Preview sandbox (synthetic camera)">
              <header class="rf-demo-head">
                <div class="rf-demo-head-text">
                  <span>Preview sandbox</span>
                  <small>Browser test harness only</small>
                </div>
                <button
                  type="button"
                  class="rf-demo-close"
                  aria-label="Hide preview sandbox"
                  title="Hide (`)"
                  onClick={() => closeSheet(true)}
                >
                  <CloseIcon />
                </button>
              </header>

              <div class="rf-demo-seg" role="group" aria-label="Screen">
                <button
                  type="button"
                  aria-pressed={surface() === "desk"}
                  onClick={() => setSurface("desk")}
                >
                  Desk
                </button>
                <button
                  type="button"
                  aria-pressed={surface() === "room_tv"}
                  onClick={() => setSurface("room_tv")}
                >
                  Room TV
                </button>
              </div>

              <Show when={surface() === "desk"}>
                <div class="rf-demo-field">
                  <span class="rf-demo-field-label">While it gets ready</span>
                  <div class="rf-demo-seg rf-demo-seg--stack" role="group" aria-label="While it gets ready">
                    <button
                      type="button"
                      aria-pressed={startView() === "ring"}
                      onClick={() => setStartView("ring")}
                    >
                      Countdown
                    </button>
                    <button
                      type="button"
                      aria-pressed={startView() === "held_frame"}
                      onClick={() => setStartView("held_frame")}
                    >
                      Camera picture
                    </button>
                  </div>
                </div>
              </Show>

              <ol class="rf-demo-steps">
                <For each={visibleSteps()}>
                  {(step, i) => (
                    <li>
                      <button
                        type="button"
                        class="rf-demo-row"
                        aria-current={journeyRow() === step.id ? "step" : undefined}
                        onClick={() => {
                          setRailOpen(false);
                          void applyPreset(step.id);
                        }}
                      >
                        <span class="rf-demo-num rf-num">{i() + 1}</span>
                        <span>
                          <strong>{step.label}</strong>
                          <small>{step.hint}</small>
                        </span>
                      </button>
                    </li>
                  )}
                </For>
              </ol>

              <details class="rf-demo-edge">
                <summary>Test edge cases</summary>
                <div class="rf-demo-edge-list">
                  <button
                    type="button"
                    class="rf-demo-row"
                    onClick={() => void applyPreset("buffering")}
                  >
                    Buffering ring
                  </button>
                  <button
                    type="button"
                    class="rf-demo-row"
                    onClick={() => void applyPreset("obs")}
                  >
                    Video from OBS
                  </button>
                  <button
                    type="button"
                    class="rf-demo-row"
                    role="switch"
                    aria-checked={saveMode() === "unconfirmed_once"}
                    onClick={() => setSaveMode(saveMode() === "unconfirmed_once" ? "ok" : "unconfirmed_once")}
                  >
                    <span>Save retry</span>
                    <i class="rf-demo-switch" aria-hidden="true" />
                  </button>
                  <button
                    type="button"
                    class="rf-demo-row"
                    role="switch"
                    aria-checked={signalLost()}
                    onClick={() => setSignalLost(!signalLost())}
                  >
                    <span>Signal lost</span>
                    <i class="rf-demo-switch" aria-hidden="true" />
                  </button>
                </div>
              </details>

              <footer class="rf-demo-foot">
                <span>
                  Sim camera{" "}
                  <span data-rf-camera-now="true" class="rf-num">{cameraClock()}</span>
                </span>
                <span>` to hide</span>
              </footer>
            </aside>
          </Show>
        </div>
      </Show>
    </div>
  );
}
