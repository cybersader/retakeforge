import { pageEvent } from "../../logger";
import { batch, createEffect, createMemo, createSignal, For, Match, on, onCleanup, onMount, untrack, Show, Switch, type JSX } from "solid-js";
import { reviewPortLive, type ReviewPort } from "../../ipc/review";
import { createPrivateReview } from "../../lib/privateReview";
import { createScreenCheck } from "../../lib/screenCheck";
import type { LibrarySource } from "../../lib/librarySource";
import { LibraryShell } from "../library/LibraryShell";
import { capturePortLive, type CapturePort } from "../../ipc/capture";
import { diagPortLive, hasTauriDiagHost } from "../../ipc/diag";
import { pilotFullscreen, StageHttpError, stageLiveStill, stillTransport, type DelayPort, type StageTransport } from "../../ipc/delayLoop";
import { remoteHostPortLive } from "../../ipc/remote";
import type { RemoteSharePort } from "../../ipc/remoteShare";
import type { UpdaterPort } from "../../ipc/updater";
import {
  configurePhysicalRemoteGlobalShortcuts, getPhysicalRemoteGlobalPreference, hasPhysicalRemoteHost, listenPhysicalRemote,
  setPhysicalRemoteGlobalBindings, type PhysicalRemoteEvent, type PhysicalRemoteGlobalRequest,
} from "../../ipc/physicalRemote";
import { canControlPublicStage, suppressedRemoteCodes } from "../../lib/delayRemoteKeys";
import type { GlobalBindResult } from "../../lib/globalKeymap";
import { flightRecorder } from "../../lib/flightRecorder";
import { registerBackHandler } from "../../lib/backNav";
import { IssueCaptureSheet } from "../shared/IssueCaptureSheet";
import { RemoteShareSheet } from "../shared/RemoteShareSheet";
import { UpdateSheet } from "../shared/UpdateSheet";
import { sleepPortLive, type SleepPort } from "../../ipc/sleep";
import { tvClipsPortLive, type TvClipsPort } from "../../ipc/tvClips";
import { browserStartSettings, rememberVideo, type SettingValue, type StartSettings } from "../../ipc/startSettings";
import { createTvClips, TvClipsNote, TvClipsRows } from "./TvClipsSetting";
import { createStageReport } from "../../lib/keepAwake";
import { browserIO, createWakeRestart, gaveUp, waitingFor, type Kept, type WakeIO, type WakeProblem } from "../../lib/wakeRestart";
import { AudioMutedGlyph, CameraChoices, CameraLine, createCameraSetup, type CameraMemory } from "./CameraSetup";
import { createPublicPlayback, type PublicPlayback } from "../../lib/publicPlayback";
import { createMenuPress, LiveMenu } from "./LiveMenu";
import { createStageKeys } from "./stageKeys";
import { LookBackOverlay } from "./LookBackOverlay";
import { RemotePairingSheet } from "./RemotePairingSheet";
import { createRoomSave, currentSaveRange, receiptMessage, SaveReceipt, saveStepLive } from "./SaveControl";
import { browserStage, retryNotice, videoFormatRejected, warmMediaSource, type createStage, type StageDelay, type StageIO, type StageReporter, type StageStatus } from "../../lib/delayStage";
import { streamRun, wholeRange, type SaveState, type SaveStep } from "../../lib/delaySave";
import { createRemoteBridge, type RemoteHostPort } from "../../lib/remoteBridge";
import { MIN_PLAY_MS, type Target } from "../../types/delayLoop";
import type { PublicRemoteState, RemoteControlReply, RemotePlaybackMode, SaveWindow } from "../../types/remote";
import { closedOnTv, confirmsPrivateDisplay, deniesPrivateDisplay, type ReviewReply } from "../../types/review";
import { libraryProblemMessage } from "../../lib/clipLibrary";

const RING_CIRCUMFERENCE = 339.29;
const LIVE_STILL_POLL_MS = 700;
const LIVE_STILL_TTL_MS = 1800;
const LIVE_INSET_AUTOHIDE_MS = 10_000;

type PreviewSetting = SettingValue<"previewBeforeStart">;
type StartMode = SettingValue<"startMode">;
type AdjustSetting = SettingValue<"adjustOnTv">;
export type StartViewMode = SettingValue<"startView">;
export type LiveCornerLifetime = SettingValue<"liveCorner">;

/** Stands where the person made the choice. */
function NotStored(props: { when: boolean; onStartScreen?: boolean }) {
  return <Show when={props.when}>
    <p role="alert" data-rf-not-stored="true" class={props.onStartScreen ? "rf-cap-note" : "rf-window-note"} ref={el => queueMicrotask(() => el.scrollIntoView?.({ block: "nearest" }))}>
      This choice works now, but it could not be saved on this computer. Replay will forget it when you close it.
    </p>
  </Show>;
}

function SettingRows<T extends string>(props: {
  label: string; choices: [value: T, label: string, more?: string][]; value: T; change: (value: T) => void; notStored?: boolean;
}) {
  return <section role="group" aria-label={props.label}>
    <h3>{props.label}</h3>
    <For each={props.choices}>{([value, label, more]) =>
      <button type="button" aria-pressed={props.value === value} onClick={() => props.change(value)}>
        <span>{label}<Show when={more}><small>{more}</small></Show></span>
      </button>}
    </For>
    <NotStored when={!!props.notStored} />
  </section>;
}

function SettingSwitch(props: { label: string; more?: string; on: boolean; disabled?: boolean; change: () => void }) {
  return <button type="button" role="switch" aria-checked={props.on} disabled={props.disabled} onClick={() => props.change()}>
    <span>{props.label}<Show when={props.more}><small>{props.more}</small></Show></span>
    <i class="rf-window-switch" aria-hidden="true" />
  </button>;
}

/** A window over the start screen. Escape and Back close it, and it keeps the arrows of a remote inside. */
function StageWindow(props: { label: string; close: () => void; opened?: (dialog: HTMLDialogElement) => void; children: JSX.Element;
  name: "settings" | "camera" }) {
  return <dialog class="rf-window" data-rf-start-settings={props.name === "settings" ? "true" : undefined}
    data-rf-camera-window={props.name === "camera" ? "true" : undefined} data-overlay="true"
    aria-label={props.label} onCancel={e => { e.preventDefault(); props.close(); }}
    ref={dialog => queueMicrotask(() => {
      if (!dialog.isConnected) return;
      dialog.showModal();
      props.opened?.(dialog);
    })}>
    <header><h2>{props.label}</h2><button type="button" onClick={() => props.close()}>Done</button></header>
    {props.children}
  </dialog>;
}

export interface DelayHost {
  capture: CapturePort;
  review: ReviewPort;
  save: SaveStep;
  remote?: RemoteHostPort;
  remoteShare?: RemoteSharePort;
  updater?: UpdaterPort;
  sleep?: SleepPort;
  tvClips?: TvClipsPort;
  stage(host: HTMLElement): StageIO;
  stillTransport?(): StageTransport;
  fullscreen(action: "read" | "toggle"): Promise<boolean | undefined>;
  library?: LibrarySource;
}

type Playback = Pick<ReturnType<typeof createStage>, "tick" | "stop" | "setSignalLost" | "resume"> & { readonly delay?: number };
const screenNotReady = "This screen is not ready yet. Check the TV or monitor, then try again.";
/** `waking` waits for the screen and the camera after the computer slept. Nothing runs or plays meanwhile. */
type SessionStatus = StageStatus | "identify" | "parked" | "waking";

export function handlePilotFullscreen(event: KeyboardEvent, reviewing: boolean, toggle: () => void) {
  if (event.key !== "F11") return;
  if (typeof document !== "undefined" && document.querySelector("[data-overlay]")) return;
  if (!reviewing && (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey)) return;
  event.preventDefault();
  if (!reviewing && !event.repeat) toggle();
}

export function createDelaySession(port: DelayPort, initial: Target, capture: CapturePort,
  openStage: (target: Target, delay: StageDelay, show: StageReporter, freshStart: boolean, playNowAt?: number) => Playback,
  hidden = () => document.hidden, reviewHost: ReviewPort = reviewPortLive,
  sleep: { port?: SleepPort; io?: WakeIO } = {}, memory: CameraMemory = {}) {
  const [reviewing, setReviewing] = createSignal(false);
  const [reviewRefused, setReviewRefused] = createSignal(false);
  const [deskReviewEligible, setDeskReviewEligible] = createSignal(false);
  const [deskPrivate, setDeskPrivate] = createSignal(false);
  /** The first question about the screen was answered. Until then nobody knows which choices apply here. */
  const [screenAsked, setScreenAsked] = createSignal(false);
  let deskChecked = false;
  let deskCheckInFlight = false;
  /** Names the newest question about the screen. An answer to an older one is ignored. */
  let deskCheck = 0;
  const reviewPort = createScreenCheck(reviewHost);
  const review = createPrivateReview(reviewPort, released => {
    if (!reviewing()) return;
    batch(() => {
      setReviewRefused(true);
      setDeskReviewEligible(false);
      setDeskPrivate(review.displayPrivate()); // A lone TV keeps the settings. Everything else keeps nothing.
    });
    deskChecked = true;
    void transition("camera", released, true);
  });
  const [checkingReview, setCheckingReview] = createSignal(false);
  let target = initial;
  let stage: Playback | undefined;
  let poll: ReturnType<typeof setInterval> | undefined;
  let cameraPoll: ReturnType<typeof setInterval> | undefined;
  const [camera, setCamera] = createSignal(createCameraSetup(capture, memory));
  const [status, showStatus] = createSignal<SessionStatus>("identify");
  const [awakeRefused, setAwakeRefused] = createSignal(false);
  const reportRunning = createStageReport(sleep.port, (sleep.io ?? browserIO).timer, setAwakeRefused);
  function setStatus(next: SessionStatus) {
    if (untrack(status) !== next) pageEvent(`playback_${next}`, next === "unsupported");
    showStatus(next);
    // Everything else is a screen that nobody is meant to watch for hours.
    reportRunning(next === "warming" || next === "gesture" || next === "playing" || next === "waking");
  }
  const [detail, setDetail] = createSignal<string>();
  const [switching, setSwitching] = createSignal(false);
  const [lastDelay, setLastDelay] = createSignal<StageDelay>();
  let lifecycle = 0;
  let parking = false;
  /** Names the newest player. A report from an older one is ignored. */
  let launches = 0;
  let tornDown: Promise<unknown> = Promise.resolve();
  const [wakes, setWakes] = createSignal(0);
  /** Started again after a sleep, and no delayed video has played since. */
  const [afterWake, setAfterWake] = createSignal(false);
  const wake = createWakeRestart(sleep.port, {
    pause() {
      lifecycle++;
      launches++;
      stopPolls();
      const old = stage, lens = camera();
      stage = undefined;
      // OBS may only come back if its connection stays open. A camera is always opened again.
      const release = lens.fromObs() ? undefined : lens.stop();
      tornDown = Promise.allSettled([old?.stop(), release]);
      batch(() => {
        setWakes(n => n + 1);
        setAfterWake(true);
        setDetail(undefined);
        setStatus("waking");
      });
    },
    restart,
    waiting: problem => { setDetail(waitingFor[problem]); },
    giveUp(problem) {
      pageEvent(`wake_${problem}`, true);
      stopRun();
      setDetail(gaveUp(problem));
    },
    playNowAt: () => {
      const chosen = stage?.delay, ceiling = lastDelay();
      return status() === "playing" && chosen !== undefined && ceiling !== undefined && chosen < ceiling ? chosen : undefined;
    },
  }, sleep.io);
  const idle = () => status() === "identify" || status() === "stopped" || status() === "parked";
  const canReview = () => deskPrivate() && idle() && !reviewing() && !switching() && !checkingReview() && review.availability() === "ready";
  const canReviewPlaying = () => status() === "playing" && !reviewing() && !switching() && !checkingReview() && deskReviewEligible() && !camera().busy();
  /** Stays true while the clips are opening, unlike `canReviewPlaying`. */
  const offersClips = () => deskReviewEligible() && !camera().busy();
  /** Whatever ended Live Delay, a person can go back to the start screen and begin again. */
  const ended = () => status() === "stopped" || status() === "unsupported";
  const canSwitch = () => !reviewing() && (ended() ||
    (!camera().fromObs() && status() === "warming" && (camera().reconnecting() || !!retryNotice(detail()))));

  function stopStagePoll() {
    clearInterval(poll);
    poll = undefined;
  }
  function stopPolls() {
    stopStagePoll();
    clearInterval(cameraPoll);
    cameraPoll = undefined;
  }
  function releaseCamera() {
    stopPolls();
    return camera().stop();
  }
  async function restart(kept: Kept, current: () => boolean,
    display: () => Promise<WakeProblem | undefined>): Promise<WakeProblem | undefined> {
    await tornDown;
    if (!current()) return;
    if (hidden()) return "screen";
    // Look at the screen first. A camera is not switched on for a screen that is not there.
    let problem = await display();
    if (problem || !current()) return problem;
    let lens = camera();
    const connected = kept.camera.source === "obs";
    if (kept.camera.source === "direct") {
      if (!await lens.stop()) return "camera";
      if (!current()) return;
      lens = createCameraSetup(capture, memory);
      setCamera(lens);
      const started = await lens.restore(kept.camera);
      if (!current()) { void lens.stop(); return; }
      if (!started) return "camera";
    }
    const seen = await port.step({ op: "describe" }).catch(() => undefined);
    // The camera can take seconds to open. Check the screen again right before the picture starts.
    const ready = seen?.kind === "described" && seen.target.reader === null && !hidden() ? seen.target : undefined;
    problem = !current() ? undefined : ready ? await display() : "screen";
    if (problem || !ready || !current()) {
      if (!connected) void lens.stop();
      return problem;
    }
    target = ready;
    forgetDesk(); // The screen was dark for a moment, so what was seen then does not count.
    if (!lens.fromObs()) cameraPoll = setInterval(checkCamera, 1000);
    launchStage(lens, kept.delay, false, kept.playNowAt);
  }
  function keepRunning(current: ReturnType<typeof createCameraSetup>, delay: StageDelay) {
    const identity = current.identity();
    if (identity) wake.keep({ delay, camera: identity });
    else wake.forget();
  }
  function launchStage(current: ReturnType<typeof createCameraSetup>, delay: StageDelay, freshStart = false, playNowAt?: number) {
    const launch = ++launches;
    keepRunning(current, delay);
    setLastDelay(delay);
    setDetail(undefined);
    setStatus("warming");
    stage = openStage(target, delay, (next, message) => {
      if (launch !== launches || current !== camera() || reviewing() || parking) return;
      if (next === "playing") {
        wake.playing();
        setAfterWake(false);
        // Whatever the delay became, it stays that way: after Saved clips, after a sleep and on the phone.
        const settled = stage?.delay;
        if (settled !== undefined && settled !== lastDelay()) { setLastDelay(settled); keepRunning(current, settled); }
      } else if (next === "unsupported" && message === videoFormatRejected) wake.forget();
      else if (next === "unsupported" || next === "stopped") {
        // Right after a wake the computer can be too busy for a first try.
        if (wake.lost(next === "stopped" ? "screen" : "video")) return;
        if (next === "stopped") wake.interrupted();
        else wake.forget();
      }
      setDetail(message);
      if (next === "unsupported" || next === "stopped") void releaseCamera();
      setStatus(next);
    }, freshStart, playNowAt);
    stage.setSignalLost(current.reconnecting());
    stopStagePoll();
    poll = setInterval(() => void stage?.tick(), 250);
    void stage.tick();
  }
  async function checkCamera() {
    const current = camera();
    const active = await current.check();
    if (current !== camera() || switching()) return;
    if (current.previewing() && status() === "identify") {
      if (!active || current.reconnecting()) await current.releasePreview(true);
      return;
    }
    if (!active) {
      if (reviewing()) {
        clearInterval(cameraPoll);
        cameraPoll = undefined;
        return;
      }
      return interrupt("camera");
    }
    stage?.setSignalLost(current.reconnecting());
  }
  async function resumeParked(delay: StageDelay) {
    if (stage || hidden() || switching() || reviewing() || status() !== "parked") return;
    setSwitching(true);
    const before = lifecycle;
    const current = camera();
    try {
      if (!current.fromObs() && !current.running()) {
        setStatus("stopped");
        return;
      }
      const display = await port.step({ op: "describe" }).catch(() => undefined);
      if (before !== lifecycle || hidden() || current !== camera()) return;
      if (display?.kind !== "described" || display.target.reader !== null) {
        await releaseCamera();
        setStatus("stopped");
        return;
      }
      if (!current.fromObs() && !current.running()) {
        setStatus("stopped");
        return;
      }
      target = display.target;
      setReviewRefused(false);
      if (!current.fromObs() && cameraPoll === undefined) {
        cameraPoll = setInterval(checkCamera, 1000);
      }
      launchStage(current, delay);
    } finally {
      setSwitching(false);
    }
  }
  async function start(delay: StageDelay) {
    if (status() === "parked") return resumeParked(delay);
    if (stage || hidden() || switching() || reviewing() || status() !== "identify") return;
    const current = camera();
    if (current.previewing()) {
      batch(() => {
        if (!current.takePreview()) return;
        cameraPoll = setInterval(checkCamera, 1000);
        launchStage(current, delay, true);
      });
      return;
    }
    if (!current.fromObs()) {
      const before = lifecycle;
      keepRunning(current, delay);
      if (!(await current.start())) {
        if (before === lifecycle) wake.forget();
        return;
      }
      if (before !== lifecycle || current !== camera()) return void current.stop();
      if (hidden() || status() !== "identify") return interrupt();
      cameraPoll = setInterval(checkCamera, 1000);
    } else void current.start(); // From here on, a camera that turns up changes nothing.
    launchStage(current, delay, true);
  }
  /** A person stopped it, or the window is going away. */
  function stop() {
    wake.forget();
    stopRun();
  }
  /** It cannot go on, but nobody asked it to stop. It stays stopped unless the computer slept. */
  function interrupt(problem: WakeProblem = "screen") {
    if (wake.lost(problem)) return;
    stopRun();
    wake.interrupted();
  }
  function stopRun() {
    launches++;
    // Keep the reason of an earlier stop, but not a promise that it comes back by itself.
    if (status() !== "stopped" && status() !== "unsupported") setDetail(undefined);
    setAfterWake(false);
    lifecycle++;
    parking = false;
    setLastDelay(undefined);
    if (reviewing()) {
      void review.close();
      setReviewing(false);
    }
    void releaseCamera();
    void stage?.stop();
    setStatus("stopped");
  }
  /** `quietly` is the regular check. What is on screen stays usable until the answer says otherwise. */
  async function refreshReview(quietly = false) {
    if (!idle()) return;
    if (reviewing()) {
      if (switching()) return;
      // The clips closed while the window was hidden, so the way back is still open.
      if (reviewRefused()) return transition("camera", undefined, true);
      await review.checkAvailability();
      return;
    }
    if (!quietly) setCheckingReview(true);
    try {
      // The stopped report precedes reader release. Wait for that same stop before describing.
      const previous = stage, check = deskCheck;
      if (previous) await Promise.resolve().then(() => previous.stop());
      if (idle() && !reviewing()) {
        const ready = await review.checkAvailability();
        // Live Delay can have started meanwhile. Then the answer is only about that, and `ensureDeskPrivate` reads it.
        if (check !== deskCheck || !idle()) return;
        const avail = review.availability();
        batch(() => {
          setDeskReviewEligible(ready);
          setDeskPrivate(review.displayPrivate());
          deskChecked = review.displayPrivate() || avail !== "initializing";
          if (ready) setReviewRefused(false);
        });
      }
    } finally {
      batch(() => {
        if (!quietly) setCheckingReview(false);
        setScreenAsked(true);
      });
    }
  }
  /** While video plays, the answer says nothing about the clip library. Then only a known problem keeps the clips
   * out of reach, because opening them asks again anyway. */
  const offers = (reply: ReviewReply) => !closedOnTv(reply) &&
    (reply.kind === "ready" ? reply.library_ready : reply.kind !== "disabled" && review.availability() !== "disabled");
  function ensureDeskPrivate() {
    if (deskChecked || deskCheckInFlight || reviewing()) return;
    deskCheckInFlight = true;
    const check = deskCheck;
    void reviewPort.step({ op: "describe" }).then(reply => {
      if (check !== deskCheck) return;
      if (confirmsPrivateDisplay(reply) ||
          ((reply.kind === "blocked" || reply.kind === "rejected") && reply.code === "playback_active")) {
        setDeskPrivate(true);
        setDeskReviewEligible(offers(reply));
        deskChecked = true;
      } else if (deniesPrivateDisplay(reply)) {
        setDeskPrivate(false);
        setDeskReviewEligible(false);
        deskChecked = true;
      }
    }).catch(() => {}).finally(() => { if (check === deskCheck) deskCheckInFlight = false; });
  }
  /** The screen can be another one now, so nothing is private until a new check has answered. */
  function forgetDesk() {
    reviewPort.forget();
    deskCheck++;
    deskChecked = false;
    deskCheckInFlight = false;
    setDeskPrivate(false);
    setDeskReviewEligible(false);
  }
  function revokeDeskPrivate() {
    setDeskPrivate(false);
    setDeskReviewEligible(false);
    deskChecked = true;
  }
  /** The only regular check of the screen. `often` is for windows that show something private. */
  function watchReview(host: Window = window, often = false) {
    const away = () => !idle() && !reviewing();
    // During Live Delay the screen is only watched while something depends on it.
    if (away() && !deskPrivate() && !deskReviewEligible()) return;
    const check = () => {
      if (switching() || checkingReview()) return;
      if (!away()) return void refreshReview(true);
      const asked = deskCheck;
      void reviewPort.step({ op: "describe" }).then(reply => {
        if (!away() || asked !== deskCheck) return;
        if (deniesPrivateDisplay(reply)) revokeDeskPrivate();
        else if (closedOnTv(reply) || (deskPrivate() && (reply.kind === "blocked" || reply.kind === "rejected") &&
          reply.code === "playback_active")) setDeskReviewEligible(offers(reply));
      });
    };
    host.addEventListener("focus", check);
    host.addEventListener("resize", check);
    host.document.addEventListener("visibilitychange", check);
    const timer = host.setInterval(check, often || away() || reviewing() ? 500 : 1000);
    return () => {
      host.clearInterval(timer);
      host.removeEventListener("focus", check);
      host.removeEventListener("resize", check);
      host.document.removeEventListener("visibilitychange", check);
    };
  }
  function saveStateChanged(kind: SaveState["kind"]) {
    if (reviewing()) {
      if (kind === "saved") void review.refresh();
    } else if (kind === "saved" || (kind === "idle" && review.availability() === "initializing")) {
      void refreshReview();
    }
  }
  async function transition(destination: "camera" | "review", releasedMedia?: Promise<void>, revoked = false) {
    if (switching() || hidden()) return;
    setSwitching(true);
    const before = lifecycle;
    try {
      if (destination === "review" && status() === "playing") {
        let precheck: ReviewReply;
        try { precheck = await reviewPort.step({ op: "describe" }); }
        catch { return; }
        if (before !== lifecycle || hidden() || status() !== "playing") return;
        if (deniesPrivateDisplay(precheck)) {
          revokeDeskPrivate();
          return;
        }
        const canPark = (precheck.kind === "ready" && precheck.library_ready) ||
          ((precheck.kind === "blocked" || precheck.kind === "rejected") && precheck.code === "playback_active");
        if (!canPark) return;
        stopStagePoll();
        wake.forget();
        parking = true;
        let stopped = true;
        try {
          stopped = stage ? await stage.stop() : true;
        } finally {
          stage = undefined;
          parking = false;
        }
        if (before !== lifecycle || hidden()) return;
        if (!stopped) {
          await releaseCamera();
          setStatus("stopped");
          return;
        }
        const ready = await review.checkAvailability();
        if (before !== lifecycle || hidden()) return;
        setDeskReviewEligible(ready);
        if (ready) {
          batch(() => {
            setReviewRefused(false);
            setStatus("parked");
            setReviewing(true);
          });
          void review.list();
        } else {
          batch(() => {
            if (review.availability() === "blocked") setReviewRefused(true);
            setStatus("parked");
          });
        }
        return;
      }

      wake.forget();
      if (reviewing()) await (releasedMedia ?? review.close());
      if (before !== lifecycle || hidden()) return;

      const keepCamera = status() === "parked" && (camera().running() || camera().fromObs());
      if (destination === "review" && keepCamera) {
        stopStagePoll();
        const ready = await review.checkAvailability();
        if (before !== lifecycle || hidden() || !idle()) return;
        setDeskReviewEligible(ready);
        if (ready) {
          setReviewRefused(false);
          setReviewing(true);
          void review.list();
        } else if (review.availability() === "blocked") {
          setReviewRefused(true);
        }
        return;
      }

      if (destination === "camera" && keepCamera) {
        if (revoked) {
          setReviewing(false);
          return;
        }
        const resumeDelay = lastDelay();
        if (resumeDelay !== undefined) {
          const display = await port.step({ op: "describe" }).catch(() => undefined);
          if (before !== lifecycle || hidden()) return;
          if (display?.kind !== "described" || display.target.reader !== null) {
            await releaseCamera();
            setStatus("stopped");
            return;
          }
          if (camera().running() || camera().fromObs()) {
            target = display.target;
            setStatus("warming");
            setReviewing(false);
            if (!camera().fromObs() && cameraPoll === undefined) {
              cameraPoll = setInterval(checkCamera, 1000);
            }
            launchStage(camera(), resumeDelay);
            return;
          }
        }
      }

      const [released] = await Promise.all([releaseCamera(), stage?.stop()]);
      stage = undefined;
      setLastDelay(undefined);
      if (before !== lifecycle || hidden()) return;
      if (!released) { setStatus("stopped"); return; }
      if (destination === "review") {
        const ready = await review.checkAvailability();
        if (before !== lifecycle || hidden() || !idle()) return;
        setDeskReviewEligible(ready);
        if (ready) {
          setReviewing(true);
          void review.list();
          return;
        }
      }
      // Stop may precede the first reader or advance its revision. Only describe can confirm idle.
      const display = await port.step({ op: "describe" }).catch(() => undefined);
      if (before !== lifecycle || hidden()) return;
      if (display?.kind !== "described" || display.target.reader !== null) {
        setStatus("stopped");
        setDetail(screenNotReady);
        return;
      }
      target = display.target;
      const next = createCameraSetup(capture, memory);
      if (!reviewing()) void review.close(); // Also drops a check that is still on its way.
      batch(() => {
        if (!revoked) forgetDesk();
        setCamera(next);
        setDetail(undefined);
        setStatus("identify");
        setReviewing(false);
      });
      await next.refresh();
    } finally {
      if (destination === "camera") setReviewing(false);
      setSwitching(false);
    }
  }
  async function switchCamera() { if (canSwitch()) await transition("camera"); }
  /** Stop from the menu. The stopped screen would only ask to go on, so go on at once. The screen is checked again. */
  async function stopToStart() {
    if (reviewing() || switching()) return;
    stop();
    await switchCamera();
  }
  async function openReview() { if (canReview() && !camera().busy()) await transition("review"); }
  async function openReviewPlaying() { if (canReviewPlaying()) await transition("review"); }
  async function backToCamera() { if (reviewing()) await transition("camera"); }
  return { screenAsked, onlyTv: reviewPort.onlyTv, screenChanged: reviewPort.forget, camera, status, detail, awakeRefused, lastDelay, start, stop, interrupt, wakes, afterWake, shown: wake.hurry, checkCamera, switchCamera, canSwitch, ended, switching, resume: () => stage?.resume(),
    review, reviewing, reviewRefused, idle, canReview, canReviewPlaying, deskPrivate, ensureDeskPrivate, revokeDeskPrivate,
    refreshReview, watchReview, saveStateChanged, openReview, openReviewPlaying, backToCamera, stopToStart, offersClips };
}

export function DelayStage(props: {
  port: DelayPort;
  expected: Target;
  host?: Partial<DelayHost>;
  previewBeforeStart?: PreviewSetting;
  startMode?: StartMode;
  contained?: boolean;
  startView?: () => StartViewMode;
  /** Fixtures only: overrides the setting and the private Desk check. */
  adjustClips?: boolean;
  onStartViewChange?: (mode: StartViewMode) => void;
  /** What was chosen before. Without it, this browser keeps the choices. */
  settings?: StartSettings;
}) {
  let host!: HTMLDivElement;
  const capturePort = props.host?.capture ?? capturePortLive;
  const reviewPort = props.host?.review ?? reviewPortLive;
  const saveStep = props.host?.save ?? saveStepLive;
  const remotePort = props.host?.remote ?? remoteHostPortLive;
  const openStageIO = props.host?.stage ?? browserStage;
  const fullscreenHost = props.host?.fullscreen ?? pilotFullscreen;
  const [player, setPlayer] = createSignal<PublicPlayback>();
  /** The newest player and where its video comes from. */
  const [shows, setShows] = createSignal<{ playback: PublicPlayback; from: SettingValue<"videoFrom"> }>();
  const [heldReader, setHeldReader] = createSignal(false);
  const [stageTransport, setStageTransport] = createSignal<StageTransport>();
  const [hadFrame, setHadFrame] = createSignal(false);
  // A fixture that fixes a choice does not store it either.
  const settings = props.settings ?? browserStartSettings({ previewBeforeStart: props.previewBeforeStart, startMode: props.startMode },
    props.startView ? ["liveCorner", "videoFrom"] : []);
  const previewSetting = () => settings.get("previewBeforeStart");
  const startMode = () => settings.get("startMode");
  // Nobody else watches a private Desk screen, so the TV setting does not limit it.
  const mayAdjust = () => props.adjustClips ?? ((deskPrivate() && !onlyTv()) || settings.get("adjustOnTv") === "on");
  const duration = (): StageDelay => settings.get("delaySeconds") === "45" ? 45000 : 12000;
  function chooseDuration(ms: 12000 | 45000) {
    if (ms !== duration() || settings.notStored("delaySeconds")) settings.set("delaySeconds", ms === 45000 ? "45" : "12");
  }
  const [settingsOpen, setSettingsOpen] = createSignal(false);
  const [cameraOpen, setCameraOpen] = createSignal(false);
  const [visible, setVisible] = createSignal(!document.hidden);
  let moreTrigger: HTMLButtonElement | undefined;
  const activeStartView = () => props.startView ? props.startView() : settings.get("startView");
  function updateStartView(next: StartViewMode) {
    if (props.onStartViewChange) props.onStartViewChange(next);
    else settings.set("startView", next);
  }
  const liveCornerLifetime = () => settings.get("liveCorner");
  const [heldStill, setHeldStill] = createSignal<{ url: string; seq: string; ptsMs: number }>();
  const [liveStill, setLiveStill] = createSignal<{ url: string; seq: string; ptsMs: number; blob: Blob }>();
  const [liveInsetHidden, setLiveInsetHidden] = createSignal(false);
  const [liveStillUnsupported, setLiveStillUnsupported] = createSignal(false);
  const [chromeHidden, setChromeHidden] = createSignal(false);
  function clearHeldStill() {
    const prev = heldStill();
    if (prev) {
      setHeldStill(undefined);
      URL.revokeObjectURL(prev.url);
    }
  }
  function clearLiveStill() {
    const prev = liveStill();
    if (prev) {
      setLiveStill(undefined);
      URL.revokeObjectURL(prev.url);
    }
  }
  function clearAllLiveStills() {
    clearHeldStill();
    clearLiveStill();
  }
  const room = createRoomSave(props.port, () => status() === "playing" && !player()?.shield(), saveStep,
    () => status() === "stopped" || status() === "unsupported" || status() === "identify", () => status() === "parked");
  const { screenAsked, onlyTv, screenChanged, camera, status, detail, awakeRefused, lastDelay, start, stop, interrupt, wakes, afterWake, shown, checkCamera, switchCamera, canSwitch, ended, switching, resume,
    review, reviewing, reviewRefused, idle, canReview, canReviewPlaying, deskPrivate, ensureDeskPrivate, revokeDeskPrivate,
    refreshReview, watchReview, saveStateChanged, openReview, openReviewPlaying, backToCamera, stopToStart, offersClips } = createDelaySession(
    props.port, props.expected, capturePort,
    (target, delay, show, freshStart, playNowAt) => {
      const io = openStageIO(host);
      setStageTransport(io);
      setHeldReader(freshStart && heldMode());
      setStartedNow(false);
      const playback = createPublicPlayback(room.playbackPort, target, delay, io, show,
        () => !!camera().audioLabel(), heldReader() || playNowAt !== undefined ? "held" : "buffered", playNowAt);
      setPlayer(playback);
      setShows({ playback, from: camera().fromObs() ? "obs" : "auto" });
      return playback;
    }, () => document.hidden, reviewPort, { port: props.host ? props.host.sleep : sleepPortLive },
    { obsSeen: settings.get("videoFrom") === "obs" });
  // Only video that really arrives counts, so looking around in the camera window changes nothing.
  createEffect(() => {
    const now = shows();
    if (now && (status() === "playing" || (status() === "warming" && typeof now.playback.warmup() === "object"))) rememberVideo(settings, now.from);
  });
  const heldMode = () => deskPrivate() && activeStartView() === "held_frame";
  const timing = () => heldMode() ? startMode() : "auto";
  // The camera picture is only for a screen that nobody else sees. Until that is known, a start screen that
  // depends on it is not drawn yet, because it would show something else first and then jump.
  const [waited, setWaited] = createSignal(false);
  const waitTimer = setTimeout(() => setWaited(true), 1000);
  onCleanup(() => clearTimeout(waitTimer));
  // The live picture before the start is also only there for a camera, so it waits for the first search as well.
  const screenEmpty = () => !props.startView && !waited() && status() === "identify" && activeStartView() === "held_frame" &&
    ((!screenAsked() && (startMode() === "manual" || previewSetting() === "desk")) ||
      (previewSetting() === "desk" && deskPrivate() && !camera().searched()));
  const previewEligible = () => status() === "identify" && previewSetting() === "desk" && heldMode() &&
    !!camera().choice() && !camera().probing() &&
    !switching() && !reviewing() && visible() && !liveStillUnsupported();
  const previewActive = () => previewEligible() && camera().previewing();
  const elapsed = () => {
    const progress = player()?.warmup();
    return typeof progress === "object" ? progress.bufferedMs : progress === "waiting" ? 0 : player()?.delay ?? 0;
  };
  const seconds = (ms: number) => { const n = Math.max(1, Math.ceil(ms / 1000)); return `${n} ${n === 1 ? "second" : "seconds"}`; };
  /** False while the camera or OBS sends nothing. Then there is nothing to count. */
  const arriving = () => player()?.warmup() !== "waiting";
  /** Counts to the delay that a person has already chosen with Start now, if the video had to begin again. */
  const left = () => {
    const progress = player()?.warmup();
    return typeof progress === "object" ? progress.requiredMs - progress.bufferedMs : 0;
  };
  /** Start now was used for this start, so its button does not come back. */
  const [startedNow, setStartedNow] = createSignal(false);
  /** The player has taken the press, and its delay is fixed. Before that, nothing is promised. */
  const accepted = () => hasPlayed() || (player()?.delay ?? 0) < (lastDelay() ?? 0);
  /** Once it has played, the delay is what it is, also when the video has to begin again. */
  const [hasPlayed, setHasPlayed] = createSignal(false);
  createEffect(() => {
    const now = status();
    if (now === "playing") setHasPlayed(true);
    else if (now === "identify" || now === "stopped" || now === "unsupported") setHasPlayed(false);
  });
  /** The words over the picture that stands still. */
  const countsDown = () => arriving() && (timing() !== "manual" || startedNow() || accepted() || elapsed() >= 40000);
  const holdTitle = () => !arriving() ? warming().label
    : countsDown() ? `The delayed video starts in about ${seconds(left())}` : "Press Start now when you want to begin";
  const holdMore = () => !arriving() ? warming().sub
    : heldStill() ? "This is the first picture. It starts to move when the delayed video begins." : "";
  function beginDelay() {
    if (screenEmpty() || !camera().canStart() || switching() || document.hidden) return;
    batch(() => {
      const still = previewActive() && liveStill();
      if (still) {
        // Transfer the displayed URL, not the next network response, to the frozen canvas.
        setHeldStill(still);
        setLiveStill({ ...still, url: URL.createObjectURL(still.blob) });
      }
      void start(timing() === "manual" ? 45000 : duration());
    });
  }
  const tvClips = createTvClips(props.host ? props.host.tvClips : tvClipsPortLive, () => { screenChanged(); void refreshReview(); });
  createEffect(() => { if (settingsOpen()) void tvClips.read(); });
  // Names on the sharing sheet were allowed for the screens of that moment only.
  createEffect(on(() => `${review.closedOnTv()} ${onlyTv()}`, () => setShareSheetOpen(false), { defer: true }));
  let settingsFromNote = false;
  function openTvClipsSetting() {
    settingsFromNote = true;
    setSettingsOpen(true);
  }
  function closeSettings() {
    setSettingsOpen(false);
    // The note goes away once the clips are allowed. Then the next useful button is Start.
    const back = settingsFromNote ? document.querySelector<HTMLElement>("[data-rf-tv-clips-open]") ??
      document.querySelector<HTMLElement>("[data-rf-start-delay]") : undefined;
    settingsFromNote = false;
    (back ?? moreTrigger)?.focus();
  }
  let cameraButton: HTMLElement | null | undefined;
  function openCamera() {
    cameraButton = host.parentElement?.querySelector<HTMLElement>("[data-rf-change-camera]");
    setCameraOpen(true);
    camera().listForWindow();
  }
  /** A test that goes on without its window would lock Start without saying why. */
  function closeCamera() {
    setCameraOpen(false);
    void camera().stopTest();
    cameraButton?.focus();
  }
  createEffect(() => { if (cameraOpen() && (status() !== "identify" || reviewing())) setCameraOpen(false); });
  const [fullscreen, setFullscreen] = createSignal<boolean>();
  const [moreMenuOpen, setMoreMenuOpen] = createSignal(false);
  const [issueSheetOpen, setIssueSheetOpen] = createSignal(false);
  const [pairingSheetOpen, setPairingSheetOpen] = createSignal(false);
  const [shareSheetOpen, setShareSheetOpen] = createSignal(false);
  const [updateSheetOpen, setUpdateSheetOpen] = createSignal(false);
  const [remoteEnabled, setRemoteEnabled] = createSignal(false);
  const [connectedRemotes, setConnectedRemotes] = createSignal(0);
  const [remoteEpoch, setRemoteEpoch] = createSignal("1");
  const [activeRemoteSaveOp, setActiveRemoteSaveOp] = createSignal<string | null>(null);
  let toggling = false;
  function applyRemoteStatus(reply: Extract<RemoteControlReply, { kind: "status" }>) {
    setRemoteEnabled(reply.enabled);
    setConnectedRemotes(reply.connected_count);
    setRemoteEpoch(reply.revocation_epoch);
  }
  const canControl = () => canControlPublicStage(status(), player(), reviewing());
  /** A jump covers the picture for a moment. The phone keeps its buttons, and a press then waits for the picture. */
  const settling = () => (status() === "playing" || backToLive()) && !!player() && !reviewing();
  /** After Look-Back the live picture starts again, which takes a moment. If it takes longer, or the camera is
   * gone, the phone says so. */
  const [leftLookBack, setLeftLookBack] = createSignal(false);
  let forgetLookBack: ReturnType<typeof setTimeout> | undefined;
  onCleanup(() => clearTimeout(forgetLookBack));
  createEffect(() => {
    if (player()?.mode() !== "returning") return;
    clearTimeout(forgetLookBack);
    setLeftLookBack(true);
    forgetLookBack = setTimeout(() => setLeftLookBack(false), 1000);
  });
  const backToLive = () => status() === "warming" && leftLookBack() && !camera().reconnecting() && !retryText();
  /** After a press on Live, the last picture and the controls stay until Live plays, for a few seconds at most. From then
   * on, and as soon as nothing arrives any more, the waiting screen says what is going on, as it always does. */
  const [comingBack, setComingBack] = createSignal(false);
  createEffect(() => {
    const mode = player()?.mode(), now = status();
    if (mode === "returning") setComingBack(true);
    else if (now !== "warming" || camera().reconnecting() || retryText() || player()?.warmup() === "waiting") setComingBack(false);
  });
  createEffect(() => {
    if (!comingBack()) return;
    const timer = setTimeout(() => setComingBack(false), 4000);
    onCleanup(() => clearTimeout(timer));
  });
  createEffect(on(comingBack, (now, before) => { if (before && !now && status() === "warming") pageEvent("held_picture_ended", true); }));
  const onStage = () => status() === "playing" || (status() === "warming" && comingBack() && !camera().reconnecting() && !retryText());
  const clipsButton = createMemo<boolean>(before => onStage() && status() !== "playing" ? before : canReviewPlaying(), false);
  const [menuWanted, setMenuWanted] = createSignal(false);
  const [menuRefused, setMenuRefused] = createSignal(false);
  /** Set after Stop in the menu, so the start screen can say what happened. */
  const [justStopped, setJustStopped] = createSignal(false);
  /** The menu only lies over the delayed picture. A phone that looks back, or a lost picture, closes it. */
  const menuFits = () => status() === "playing" && !reviewing() && player()?.mode() === "live" &&
    !issueSheetOpen() && !pairingSheetOpen() && !shareSheetOpen() && !settingsOpen();
  const menuOpen = () => menuWanted() && menuFits();
  createEffect(() => { if (menuWanted() && !menuFits()) setMenuWanted(false); });
  createEffect(() => { if (status() !== "stopped" && status() !== "identify") setJustStopped(false); });
  const clipsNote = () => offersClips() && !menuRefused() ? undefined
    : review.closedOnTv() ? "Saved clips stay closed while a TV is the only screen. You can allow them in the settings on the start screen."
    : deskPrivate() ? (review.libraryProblem() && libraryProblemMessage[review.libraryProblem()!]) || "Saved clips cannot open right now."
      : "Saved clips are private, so they do not open on this screen.";
  const menuPress = createMenuPress();
  let lookBackBack: (() => boolean) | undefined;
  let presses: { wait(run: () => void): void; rewindNow(): void } | undefined, backs = 0;
  const stageKeys = createStageKeys({
    whole: !props.contained,
    screen: createMemo(() => {
      if (reviewing() && idle()) return "clips";
      if (screenEmpty()) return "empty";
      if (moreMenuOpen()) return "more";
      if (settingsOpen() || cameraOpen() || pairingSheetOpen() || issueSheetOpen() || updateSheetOpen() || shareSheetOpen()) return "window";
      if (menuOpen()) return "menu";
      const now = status();
      if (now === "warming" && onStage()) return "returning";
      return now === "waking" ? "warming" : now === "unsupported" ? "stopped" : now;
    }),
    pickDelay(arrow) {
      if (timing() === "manual") return false;
      chooseDuration(arrow === "left" ? 12000 : 45000);
      return true;
    },
  });
  async function clipsFromMenu() {
    await openReviewPlaying();
    // The screen is asked again before it closes the delayed video. If the answer is no, the menu says so.
    if (menuOpen()) setMenuRefused(true);
  }
  function stopFromMenu() {
    setMenuWanted(false);
    void stopToStart();
    setJustStopped(status() === "stopped");
  }
  /** The last picture stays while another one loads, so a press then counts too. */
  const canUsePhysicalInput = () => onStage() && !!player() && !reviewing() && !(
    settingsOpen() || cameraOpen() || pairingSheetOpen() || issueSheetOpen() || updateSheetOpen() || moreMenuOpen() || shareSheetOpen() ||
    Boolean(document.querySelector("[data-overlay], dialog[open]")));
  const physicalHost = !props.host && hasPhysicalRemoteHost();
  const [remoteRequest, setRemoteRequest] = createSignal<PhysicalRemoteGlobalRequest>();
  const globalRemote = () => remoteRequest()?.enabled ?? false;
  const [bindings, setBindings] = createSignal<GlobalBindResult[]>([]);
  const [shortcutNotice, setShortcutNotice] = createSignal("");
  /** What the next start would use. Unknown while a change is on its way. */
  const [remoteStored, setRemoteStored] = createSignal<boolean>();
  let remoteReads = 0;
  async function readRemoteStored() {
    const id = ++remoteReads, stored = await getPhysicalRemoteGlobalPreference().catch(() => undefined);
    if (id === remoteReads) setRemoteStored(stored?.enabled);
  }
  const suppressedCodes = createMemo(() => suppressedRemoteCodes(bindings()));
  let physicalInput: ((event: PhysicalRemoteEvent) => void) | undefined;
  onMount(() => {
    if (!physicalHost) return;
    let disposed = false;
    onCleanup(() => { disposed = true; });
    void getPhysicalRemoteGlobalPreference().catch(() => ({ enabled: false })).then(({ enabled }) => {
      if (disposed) return;
      setRemoteStored(enabled);
      setRemoteRequest({ enabled, persist: false });
    });
  });
  function toggleGlobalRemote() {
    const enabled = !globalRemote();
    remoteReads++;
    setRemoteStored(undefined);
    setRemoteRequest({ enabled });
    // Off must persist even if the listener was still starting or failed to connect.
    if (!enabled) void setPhysicalRemoteGlobalBindings({ enabled: false }).catch(() => {
      if (!globalRemote()) setShortcutNotice("The media keys still belong to Replay. Close Replay to use them in other programs.");
    }).finally(readRemoteStored);
  }
  createEffect(() => {
    const request = remoteRequest();
    if (!request?.enabled) return;
    let disposed = false, requested = false;
    let stop: (() => void) | undefined;
    setShortcutNotice("Waiting for the computer to give Replay the buttons.");
    function update(results: GlobalBindResult[]) {
      if (disposed) return;
      setBindings(results);
      setShortcutNotice("");
    }
    async function connect(request: PhysicalRemoteGlobalRequest) {
      const unlisten = await listenPhysicalRemote(event => {
        if (!disposed && globalRemote() && suppressedCodes().size > 0) physicalInput?.(event);
      }, update);
      if (disposed) { unlisten(); return; }
      stop = unlisten;
      requested = true;
      const reply = await setPhysicalRemoteGlobalBindings(request);
      update(reply.results);
    }
    void connect(request).catch(() => {
      if (!disposed) setShortcutNotice("The remote buttons could not be set up. Turn this off and on again.");
    }).finally(() => { if (!disposed) void readRemoteStored(); });
    onCleanup(() => {
      disposed = true;
      stop?.();
      setBindings([]);
      setShortcutNotice("");
      // Unmount while still On releases OS keys, not the user's saved opt-in.
      if (requested && globalRemote()) {
        void setPhysicalRemoteGlobalBindings({ enabled: false, persist: false }).catch(() => {});
      }
    });
  });
  const remoteBridge = createRemoteBridge({
    port: remotePort,
    stage: {
      canControl,
      // On the way back to Live the picture starts again for a moment.
      settling: () => settling() || (status() === "warming" && !!player() && !reviewing()),
      entryWaits: () => !!player()?.entryWaits(),
      backs: () => backs,
      togglePause: () => { room.otherInput(); player()?.togglePause(); },
      setPaused: paused => { room.otherInput(); if (player()?.paused() !== paused) player()?.togglePause(); },
      rewind10s: () => { room.otherInput(); presses?.rewindNow(); },
      setSpeed: speed => { room.otherInput(); player()?.setSpeed(speed); },
      returnLive: () => { room.otherInput(); player()?.returnLive(); },
      async saveFrozenIntent(intent) {
        setActiveRemoteSaveOp(intent.operation_id);
        try {
          const outcome = await room.saveFrozenIntent(intent);
          if (outcome.kind === "saved") {
            saveStateChanged("saved");
          }
          return outcome;
        } finally {
          setActiveRemoteSaveOp(cur => (cur === intent.operation_id ? null : cur));
        }
      },
    },
  });
  createEffect(() => {
    room.watchRemote(remoteEnabled() || connectedRemotes() > 0);
  });
  createEffect(() => {
    const s = status();
    const p = player();
    const src = room.source();
    const saveSt = room.state();
    const reconnecting = camera().reconnecting();
    const mode: RemotePlaybackMode =
      (s === "playing" || backToLive()) && p
        ? (p.mode() === "replay" || p.mode() === "entering" ? "look_back" : "live_delay")
        : s === "warming" || s === "waking"
          ? "warming"
          : s === "stopped" || s === "unsupported"
            ? "stopped"
            : "idle";
    const bounds = p?.bounds();
    const lookbackOffsetMs =
      mode === "look_back" && p && bounds
        ? Math.max(0, Math.round(bounds.wall_ms - p.cursor()))
        : null;
    // The same part as the Save button on this screen: the chosen one, or else the last 6 seconds.
    const computedRange = s === "playing" && p && src ? wholeRange(src.bounds, currentSaveRange(room, p)) : undefined;
    const saveWindow: SaveWindow | null = computedRange && src
      ? {
          station_id: computedRange.station_id,
          session_id: computedRange.session_id,
          source_id: computedRange.source_id,
          run: streamRun(src.plan.range.axis.fence),
          source_mode: computedRange.source_mode,
          start_ms: computedRange.start_ms,
          end_ms: computedRange.end_ms,
          available_ms: computedRange.end_ms - computedRange.start_ms,
          revision: computedRange.revision,
        }
      : null;
    const nextState: PublicRemoteState = {
      station_label: "Display 1",
      mode,
      configured_delay_ms: p?.delay ?? lastDelay() ?? 12_000,
      lookback_offset_ms: lookbackOffsetMs,
      paused: p?.paused() ?? false,
      speed: p?.speed() ?? 1,
      can_control: settling(),
      can_save: saveSt.kind !== "hidden" && Boolean(saveWindow) && !reviewing(),
      save_window: saveWindow,
      active_save_op: activeRemoteSaveOp(),
      // Also when nothing arrives yet, or only video that cannot be played.
      signal_lost: reconnecting || (mode === "warming" && (p?.warmup() === "waiting" || !!retryText())),
      revocation_epoch: remoteEpoch(),
      state_seq: "0",
    };
    remoteBridge.pushState(nextState);
  });
  createEffect(() => {
    if (!deskPrivate()) {
      setSettingsOpen(false);
      setMoreMenuOpen(false);
      if (issueSheetOpen()) {
        flightRecorder.recordAction("sheet_revoked");
        setIssueSheetOpen(false);
      }
      if (pairingSheetOpen()) {
        setPairingSheetOpen(false);
      }
      if (shareSheetOpen()) {
        setShareSheetOpen(false);
      }
      if (updateSheetOpen()) {
        setUpdateSheetOpen(false);
      }
    }
  });
  createEffect(() => {
    if (!idle() && updateSheetOpen()) {
      setUpdateSheetOpen(false);
    }
  });
  function triggerIssueCapture() {
    if (deskPrivate()) {
      setSettingsOpen(false); // These two lie above every other window and would lock it.
      if (cameraOpen()) closeCamera();
      setIssueSheetOpen(true);
      return;
    }
    // Fail-closed on Room TV or unverified displays: freeze one bounded pending incident
    // in RAM for later recovery on verified Desk without showing any UI on Room TV.
    flightRecorder.freezePendingMirrored();
    if (hasTauriDiagHost()) {
      void diagPortLive
        .freeze()
        .then(reply => {
          if (reply.kind === "frozen") {
            void diagPortLive.discard(reply.freeze_id).catch(() => {});
          }
        })
        .catch(() => {});
    }
  }
  async function toggleFullscreen() {
    if (toggling || reviewing()) return;
    toggling = true;
    const next = await fullscreenHost("toggle");
    if (next !== undefined) setFullscreen(next);
    toggling = false;
  }
  // Only a person can start the stream in OBS again.
  const obsHelp = () => afterWake() && camera().fromObs()
    ? "If the video does not come back, stop and start streaming in OBS." : "";
  const formatHelp = () => detail() === videoFormatRejected && camera().fromObs()
    ? "In OBS, use 30 fps, a 1-second keyframe interval, no B-frames and 48 kHz stereo audio."
    : "";
  // Set while Live Delay waits before it starts the player again, or while the video format does not fit.
  const retryText = () => retryNotice(detail());
  const holding = () => status() === "warming" && heldReader() && !camera().reconnecting() && !retryText();
  const warming = createMemo(() => {
    if (status() === "waking") {
      return { indeterminate: true, label: "The computer was asleep. Starting Live Delay again.",
        need: 0, have: 0, left: 0, ratio: 0, sub: detail() ?? "" };
    }
    const notice = player()?.notice();
    const progress = player()?.warmup();
    const reconnecting = camera().reconnecting();
    if (reconnecting) {
      return { indeterminate: true, label: "Video disconnected. Reconnecting…", need: 0, have: 0, left: 0, ratio: 0, sub: obsHelp() };
    }
    const retry = retryText();
    if (retry) {
      return { indeterminate: true, label: retry, need: 0, have: 0, left: 0, ratio: 0, sub: formatHelp() };
    }
    if (notice) {
      return { indeterminate: true, label: notice, need: 0, have: 0, left: 0, ratio: 0, sub: "" };
    }
    if (progress && typeof progress === "object" && progress.requiredMs > 0) {
      const need = Math.ceil(progress.requiredMs / 1000);
      const have = Math.min(Math.floor(progress.bufferedMs / 1000), need);
      const left = Math.max(1, Math.ceil((progress.requiredMs - progress.bufferedMs) / 1000));
      const ratio = Math.max(0, Math.min(1, progress.bufferedMs / progress.requiredMs));
      return { indeterminate: false, need, have, ratio,
        left, label: `Live Delay starts in about ${left} ${left === 1 ? "second" : "seconds"}`,
        sub: `The video is arriving. It will play ${(player()?.delay ?? 12000) / 1000} seconds late, and a little extra is collected first so it runs smoothly.` };
    }
    if (progress === "waiting") {
      return {
        indeterminate: true,
        ...(camera().fromObs()
          ? { label: "No video is coming from OBS yet",
              sub: obsHelp() || "On the computer, open OBS and press Start Streaming. The picture then starts here by itself." }
          : { label: "Waiting for the camera", sub: "If this takes long, check that its cable is plugged in at both ends." }),
        need: 0, have: 0, left: 0, ratio: 0,
      };
    }
    return { indeterminate: true, label: "Starting delayed video…", need: 0, have: 0, left: 0, ratio: 0, sub: "" };
  });
  createEffect(() => {
    const s = status();
    if (s === "playing") {
      if (untrack(heldReader)) setStartedNow(untrack(accepted));
      // A start that hides its picture again returns to the plain waiting screen, not to a blurred still.
      const settled = setTimeout(() => {
        setHadFrame(true);
        setHeldReader(false); // From here on Live Delay returns to the chosen delay by itself.
      }, 1000);
      onCleanup(() => clearTimeout(settled));
      clearHeldStill();
      if (liveCornerLifetime() === "buffering_only") {
        setLiveInsetHidden(true);
        clearLiveStill();
      } else if (liveCornerLifetime() === "hide_10s" && !liveInsetHidden()) {
        const timer = setTimeout(() => {
          setLiveInsetHidden(true);
          clearLiveStill();
        }, LIVE_INSET_AUTOHIDE_MS);
        onCleanup(() => clearTimeout(timer));
      }
    } else if (s === "warming") {
      if (!untrack(onStage)) setChromeHidden(false);
      ensureDeskPrivate();
    } else if (s === "identify" || s === "stopped" || s === "parked" || s === "unsupported" || s === "waking") {
      setHadFrame(false);
      setChromeHidden(false);
      untrack(clearAllLiveStills);
      setLiveInsetHidden(false);
      setLiveStillUnsupported(false);
      setStageTransport(undefined);
    }
  });
  createEffect(() => {
    if (camera().reconnecting()) untrack(clearAllLiveStills);
  });
  const liveCornerEligible = () =>
    deskPrivate() &&
    activeStartView() === "held_frame" &&
    !reviewing() &&
    !liveStillUnsupported() &&
    !camera().reconnecting() &&
    (status() === "warming" || status() === "playing");
  createEffect(() => {
    const current = camera();
    if (!previewEligible()) {
      if (current.previewing()) void current.releasePreview();
      return;
    }
    if (current.previewing()) {
      const poll = setInterval(checkCamera, 1000);
      onCleanup(() => clearInterval(poll));
    } else if (current.canStart() && !current.message()) {
      // Let an acknowledged Stop finish the pending choice or probe first.
      const timer = setTimeout(() => {
        if (current === camera() && previewEligible()) void current.startPreview();
      }, 0);
      onCleanup(() => clearTimeout(timer));
    }
  });
  createEffect(() => {
    const preview = previewActive();
    const transport = preview ? (props.host?.stillTransport ?? stillTransport)() : stageTransport();
    const eligible = preview || liveCornerEligible();
    const hiddenNow = status() === "playing" && liveInsetHidden();
    const shouldPoll = !!transport && eligible && !hiddenNow;
    if (!eligible) untrack(clearAllLiveStills);
    else if (hiddenNow) clearLiveStill();
    if (!shouldPoll) return;
    const ac = new AbortController();
    let inFlight = false;
    let lastFreshAt = performance.now();
    function enforceFreshness() {
      if (performance.now() - lastFreshAt > LIVE_STILL_TTL_MS) {
        clearLiveStill();
      }
    }
    async function pollOnce() {
      if (ac.signal.aborted) return;
      if (inFlight) {
        enforceFreshness();
        return;
      }
      inFlight = true;
      try {
        const still = await stageLiveStill(transport!, ac.signal);
        if (ac.signal.aborted) return;
        lastFreshAt = performance.now();
        const blob = new Blob([still.bytes.slice()], { type: "image/jpeg" });
        if (status() === "warming" && heldReader() && !heldStill()) {
          setHeldStill({ url: URL.createObjectURL(blob), seq: still.seq, ptsMs: still.ptsMs });
        }
        const prev = liveStill();
        if (!prev || prev.seq !== still.seq || prev.ptsMs !== still.ptsMs) {
          const nextUrl = URL.createObjectURL(blob);
          setLiveStill({ url: nextUrl, seq: still.seq, ptsMs: still.ptsMs, blob });
          if (prev) URL.revokeObjectURL(prev.url);
        }
      } catch (error) {
        if (ac.signal.aborted) return;
        if (error instanceof StageHttpError) {
          if (error.status === 403) {
            revokeDeskPrivate();
            clearAllLiveStills();
            return;
          }
          if (error.status === 422) {
            setLiveStillUnsupported(true);
            clearAllLiveStills();
            return;
          }
          if (error.status === 404 || error.status === 409) {
            clearLiveStill();
            return;
          }
        }
        enforceFreshness();
      } finally {
        inFlight = false;
      }
    }
    void pollOnce();
    const timer = setInterval(() => void pollOnce(), LIVE_STILL_POLL_MS);
    onCleanup(() => {
      clearInterval(timer);
      ac.abort();
    });
  });
  // Not while the camera window is open, because a person is choosing there.
  createEffect(() => {
    const current = camera();
    if (status() !== "identify" || reviewing() || cameraOpen() || switching() || !visible() || !current.searched()) return;
    const timer = setInterval(() => void current.look(), 1000);
    onCleanup(() => clearInterval(timer));
  });
  // An OK that is on its way was meant for the picture before.
  createEffect(on(() => camera().moves(), count => { if (count) stageKeys.changed(); }));
  /** What the next press does, for someone with keys or a remote. */
  const keyHint = () => {
    if (onStage() || screenEmpty() || !stageKeys.keys() || moreMenuOpen() || settingsOpen() || cameraOpen() || pairingSheetOpen() || shareSheetOpen() || updateSheetOpen() || issueSheetOpen()) return "";
    const s = status(), on = stageKeys.selected();
    if (s === "identify") {
      const canStart = camera().canStart() && !switching();
      const clips = canReview() && !camera().busy();
      const down = canStart ? " Down goes back to Start." : clips ? " Down goes to the saved clips." : "";
      if (on === "start") return `OK starts.${timing() === "manual" ? "" : " Left or right picks 12 or 45 seconds."}${camera().legacy() ? "" : " Up goes to the camera."}${clips ? " Down goes to the saved clips." : ""}`;
      if (on === "clips") return `OK opens the saved clips.${canStart ? " Up goes back to Start." : camera().legacy() ? "" : " Up goes to the camera."}`;
      if (on === "camera") return `OK opens the camera choices.${down}`;
      return "OK presses the white button. The arrows go to another one.";
    }
    if ((s === "warming" || s === "waking") && on === "stop") return "You do not need to press anything. OK stops Live Delay.";
    return "";
  };
  const receiptActive = () =>
    onStage() && !!receiptMessage(room.state(), room.continuity());
  const topRightOccupied = () =>
    onStage() && !chromeHidden() && !receiptActive() &&
    (clipsButton() || (liveCornerEligible() && liveInsetHidden()));
  createEffect(on([status, reviewing], ([next, open], previous) => {
    if (!open && !(previous?.[1] && reviewRefused()) && !(next === "parked" && reviewRefused())) void refreshReview();
  }));
  createEffect(() => {
    const dispose = watchReview(window, issueSheetOpen() || pairingSheetOpen() || shareSheetOpen() || updateSheetOpen() || previewEligible());
    if (dispose) onCleanup(dispose);
  });
  createEffect(on(room.state, state => saveStateChanged(state.kind)));
  // A Save that was running when the computer slept may have lost its answer. Ask about that same
  // Save again, so it ends as saved or as a failure without a person.
  let saveChecks = 0;
  createEffect(on(wakes, count => { if (count) saveChecks = 3; }));
  createEffect(on([room.state, wakes], ([state]) => {
    if (state.kind !== "retry" && state.kind !== "saving") saveChecks = 0; // Later Saves are not about this sleep.
    if (state.kind !== "retry" || saveChecks <= 0) return;
    const again = setTimeout(() => { saveChecks--; void room.client.retry(); }, 2000);
    onCleanup(() => clearTimeout(again));
  }));
  onMount(() => {
    void camera().refresh();
    void remoteBridge.start();
    const pollRemoteStatus = () => {
      void remotePort.control({ op: "status" }).then(reply => {
        if (reply.kind === "status") applyRemoteStatus(reply);
      }).catch(() => {});
    };
    pollRemoteStatus();
    const remoteStatusTimer = setInterval(() => {
      if (remoteEnabled() || connectedRemotes() > 0 || props.host?.remote) {
        pollRemoteStatus();
      }
    }, 2000);
    void fullscreenHost("read").then(value => { if (fullscreen() === undefined) setFullscreen(value); });
    const warmTimer = setTimeout(() => {
      if (typeof MediaSource !== "undefined") warmMediaSource(mime => MediaSource.isTypeSupported(mime));
    }, 0);
    const life = new AbortController();
    const options = { signal: life.signal };
    const stopDomWatch = flightRecorder.startDomWatch();
    void flightRecorder.syncClock();
    const unregisterBack = registerBackHandler(form => {
          if (moreMenuOpen()) {
            setMoreMenuOpen(false);
            moreTrigger?.focus();
            return true;
          }
          if (settingsOpen()) {
            closeSettings();
            return true;
          }
          if (cameraOpen()) {
            closeCamera();
            return true;
          }
          if (pairingSheetOpen()) {
            setPairingSheetOpen(false);
            return true;
          }
          if (shareSheetOpen()) {
            setShareSheetOpen(false);
            return true;
          }
          if (updateSheetOpen()) {
            setUpdateSheetOpen(false);
            return true;
          }
          if (issueSheetOpen()) {
            setIssueSheetOpen(false);
            return true;
          }
          if (reviewing()) {
            backToCamera();
            return true;
          }
          if (menuOpen()) {
            if (menuPress.isSecondForm(form)) return true;
            menuPress.used(form);
            setMenuWanted(false);
            return true;
          }
          if (onStage() && player()) {
            // One press does one thing: leave Look-Back, or hide the controls, or open the menu. Several quick
            // presses out of Look-Back end at Live, because the first second of the new picture opens nothing.
            const second = menuPress.isSecondForm(form);
            backs++;
            const done = lookBackBack?.();
            if (second) return true;
            menuPress.used(form);
            if (!done && stageKeys.settled()) {
              setMenuRefused(false);
              setMenuWanted(true);
            }
            return true;
          }
          // A stray press must never end practice. While Live Delay starts, only Stop can stop it.
          return false;
        });
    window.addEventListener("keydown", event => {
      if ((event.ctrlKey || event.metaKey) && event.shiftKey && event.code === "KeyI" && !event.altKey) {
        event.preventDefault();
        if (!event.repeat && !reviewing()) triggerIssueCapture();
        return;
      }
      handlePilotFullscreen(event, reviewing(), toggleFullscreen);
    }, options);
    document.addEventListener("fullscreenchange", () => {
      void fullscreenHost("read").then(value => { if (value !== undefined) setFullscreen(value); });
    }, options);
    document.addEventListener("visibilitychange", () => {
      // Hiding still clears the gallery immediately. While visible the review
      // watcher revalidates the display without throwing away a draft.
      setVisible(!document.hidden);
      if (status() !== "identify" && (document.hidden || !reviewing())) interrupt();
      if (!document.hidden) shown();
    }, options);
    document.addEventListener("freeze", () => interrupt(), options);
    document.addEventListener("resume", () => interrupt(), options);
    window.addEventListener("pagehide", stop, options);
    window.addEventListener("pageshow", event => { if (event.persisted) stop(); }, options);
    onCleanup(() => {
      unregisterBack();
      clearInterval(remoteStatusTimer);
      remoteBridge.close();
      stopDomWatch();
      clearTimeout(warmTimer);
      life.abort();
      clearAllLiveStills();
      stop();
    });
  });
  return (
    <Show
      when={!reviewing() || !idle()}
      fallback={
        <LibraryShell
          controller={review}
          source={props.host?.library}
          remoteSharePort={props.host?.remoteShare}
          onBack={backToCamera}
        />
      }
    >
    <main ref={stageKeys.attach} data-rf-keys={stageKeys.keys() ? "true" : undefined} class={props.contained ? "rf-capture absolute inset-0" : "rf-capture fixed inset-0"}>
      <div class="absolute inset-0" ref={host} />
      <Show when={onStage() && player()} keyed>
        {playback => (
          <LookBackOverlay
            player={playback}
            room={room}
            canControl={canUsePhysicalInput}
            suppressedCodes={suppressedCodes()}
            bindPhysicalInput={handler => { physicalInput = handler; }}
            adjust={mayAdjust}
            audioLabel={camera().audioLabel()}
            bindBack={handler => { lookBackBack = handler; }}
            bindPresses={next => { presses = next; }}
            menuOpen={menuOpen}
            startByKeys={stageKeys.pressed()}
            onChromeHiddenChange={setChromeHidden}
            starting={() => status() !== "playing"}
            picture={() => host.lastElementChild}
          />
        )}
      </Show>
      <Show when={onStage() && !receiptActive() && (clipsButton() || (liveCornerEligible() && liveInsetHidden()))}>
        <div class="rf-stage-actions" data-rf-stage-actions="true" inert={chromeHidden() || menuOpen()}>
          <Show when={liveCornerEligible() && liveInsetHidden()}>
            <button
              type="button"
              class="rf-stage-action-btn"
              data-rf-live-show="true"
              onClick={() => setLiveInsetHidden(false)}
            >
              Show live
            </button>
          </Show>
          <Show when={clipsButton()}>
            <button
              type="button"
              data-rf-saved-clips="true"
              class="rf-stage-action-btn"
              onClick={() => presses?.wait(() => void openReviewPlaying())}
            >
              Saved clips
            </button>
          </Show>
        </div>
      </Show>
      <Show when={!onStage() && !screenEmpty()}>
        <Show when={holding() && heldStill()}>{still => (
          <img
            class="rf-held-frame"
            src={still().url}
            alt=""
            aria-hidden="true"
            data-rf-held-frame="true"
            data-seq={still().seq}
            data-pts-ms={String(still().ptsMs)}
          />
        )}</Show>
        <div class="rf-capture-slate absolute inset-0 grid content-center-safe justify-items-center overflow-auto px-5 py-6 text-center sm:px-6 sm:py-8"
          data-fr="rf-capture-slate"
          data-preview={status() === "identify" && heldMode() && previewSetting() === "desk" && !camera().fromObs() ? "true" : undefined}
          data-frame={hadFrame() && status() === "warming" && !camera().reconnecting() ? "true" : undefined}
          data-held={holding() && !!heldStill() ? "true" : undefined}
          role="status">
          <Show when={
            (status() === "identify" && fullscreen() !== undefined) ||
            (deskPrivate() && (status() === "identify" || status() === "stopped" || status() === "unsupported" || !!camera().message()))
          }>
            <div class="rf-cap-top-actions">
              <Show when={status() === "identify" && fullscreen() !== undefined}>
                <button
                  type="button"
                  class="rf-cap-fullscreen"
                  aria-keyshortcuts="F11"
                  title={fullscreen() ? "Exit fullscreen (F11)" : "Enter fullscreen (F11)"}
                  onClick={toggleFullscreen}
                >
                  <svg class="rf-cap-fullscreen-icon" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6"
                    stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                    <Show when={fullscreen()} fallback={
                      <path d="M2.5 6V2.5H6M10 2.5h3.5V6M13.5 10v3.5H10M6 13.5H2.5V10" />
                    }>
                      <path d="M6 2.5V6H2.5M10 6V2.5M10 6h3.5M13.5 10H10v3.5M2.5 10H6v3.5" />
                    </Show>
                  </svg>
                  <span>{fullscreen() ? "Exit fullscreen" : "Fullscreen"}</span>
                </button>
              </Show>
              <Show when={deskPrivate() && (status() === "identify" || status() === "stopped" || status() === "unsupported" || !!camera().message())}>
                <div
                  class="rf-cap-more"
                  data-rf-more-menu="true"
                  onKeyDown={e => {
                    if (e.key !== "Escape" || !moreMenuOpen()) return;
                    e.stopPropagation();
                    setMoreMenuOpen(false);
                  }}
                >
                  <button
                    type="button"
                    class="rf-cap-more-btn"
                    data-rf-more-trigger="true"
                    ref={moreTrigger}
                    aria-label="More options"
                    aria-haspopup="menu"
                    aria-expanded={moreMenuOpen()}
                    title="More options"
                    onClick={() => setMoreMenuOpen(open => !open)}
                  >
                    <svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true" class="rf-cap-more-icon">
                      <circle cx="3.2" cy="8" r="1.25" />
                      <circle cx="8" cy="8" r="1.25" />
                      <circle cx="12.8" cy="8" r="1.25" />
                    </svg>
                  </button>
                  <Show when={moreMenuOpen()}>
                    <div class="rf-cap-more-popover" role="menu">
                      <Show when={status() === "identify"}>
                        <button type="button" role="menuitem" class="rf-cap-more-item" data-rf-start-settings-trigger="true"
                          onClick={() => { setMoreMenuOpen(false); setSettingsOpen(true); }}>Settings</button>
                      </Show>
                      <button
                        type="button"
                        role="menuitem"
                        class="rf-cap-more-item"
                        data-rf-pair-phone-trigger="true"
                        onClick={() => {
                          setMoreMenuOpen(false);
                          if (deskPrivate()) setPairingSheetOpen(true);
                        }}
                      >
                        <span>Use a phone as the remote</span>
                        <Show when={connectedRemotes() > 0}>
                          <span class="rf-cap-more-shortcut rf-num">{connectedRemotes()}</span>
                        </Show>
                      </button>
                      <button
                        type="button"
                        role="menuitem"
                        class="rf-cap-more-item"
                        data-rf-report-issue-trigger="true"
                        onClick={() => {
                          setMoreMenuOpen(false);
                          triggerIssueCapture();
                        }}
                      >
                        <span>Report a problem</span>
                        <span class="rf-cap-more-shortcut">Ctrl+Shift+I</span>
                      </button>
                      <button
                        type="button"
                        role="menuitem"
                        class="rf-cap-more-item"
                        data-rf-remote-share-trigger="true"
                        onClick={() => {
                          setMoreMenuOpen(false);
                          if (deskPrivate()) setShareSheetOpen(true);
                        }}
                      >
                        <span>Share clips</span>
                      </button>
                      <button
                        type="button"
                        role="menuitem"
                        class="rf-cap-more-item"
                        data-rf-updates-trigger="true"
                        disabled={!idle()}
                        onClick={() => {
                          setMoreMenuOpen(false);
                          if (deskPrivate() && idle()) setUpdateSheetOpen(true);
                        }}
                      >
                        <span>Updates</span>
                      </button>
                    </div>
                  </Show>
                </div>
              </Show>
            </div>
          </Show>
          <div class="rf-cap-setup grid w-full max-w-xl min-w-0 justify-items-center gap-8">
          <Switch>
            <Match when={status() === "identify"}>
              <div class="rf-cap-header grid justify-items-center gap-2.5">
                <h1 class="rf-cap-title">This screen shows the camera {timing() === "manual" ? "with a delay" : `${duration() / 1000} seconds late`}</h1>
                <p class="rf-cap-lead">Do something in front of the camera, then look at the screen to see it.</p>
                <p class="rf-cap-corner" data-rf-corner="true">If you can read this on the TV, the TV is connected.{justStopped() ? " Live Delay is stopped." : ""}</p>
              </div>
              <Show when={heldMode() && previewSetting() === "desk" && !camera().fromObs()}>
                <div class="rf-live-preview-frame" data-rf-preview-frame="true">
                  <Show
                    when={previewActive() && liveStill()}
                    fallback={
                      <span class="rf-preview-placeholder">
                        {!camera().choice() ? camera().line() : camera().message() ? "No picture is coming from the camera" : "Connecting to the camera"}
                      </span>
                    }
                  >{still => (
                    <>
                      <img class="rf-live-preview" data-rf-live-preview="true" data-seq={still().seq}
                        data-pts-ms={still().ptsMs} src={still().url} alt="Live camera" />
                      <span class="rf-preview-label">
                        <i class="rf-live-inset-dot" aria-hidden="true" />
                        Live now
                      </span>
                    </>
                  )}</Show>
                </div>
              </Show>
              <Show when={camera()} keyed>{setup => <CameraLine setup={setup} open={openCamera} windowOpen={cameraOpen()} />}</Show>
              <div class="rf-cap-start flex flex-wrap items-center justify-center gap-3">
                <Show when={timing() !== "manual"}>
                  <div class="rf-cap-seg" role="group" aria-label="How late the picture is" data-rf-duration="true">
                    <For each={[12000, 45000] as const}>{ms =>
                      <button type="button" data-rf-delay-ms={ms} aria-pressed={duration() === ms}
                        onClick={() => chooseDuration(ms)}>{ms / 1000} seconds late</button>}
                    </For>
                  </div>
                </Show>
                <button class="rf-cap-btn rf-cap-btn--emphasis" data-rf-start-delay="true" data-rf-first="true"
                  disabled={!camera().canStart() || switching()} onClick={beginDelay}>Start Live Delay</button>
              </div>
              <NotStored when={timing() !== "manual" && settings.notStored("delaySeconds")} onStartScreen />
            </Match>
            <Match when={holding() && heldMode() && (!!heldStill() || timing() !== "auto")}>
              <div class="rf-holding" data-rf-holding="true">
                <p class="rf-hold-title rf-num" data-rf-elapsed={Math.round(elapsed())}
                  data-widest={countsDown() ? "The delayed video starts in about 45 seconds" : undefined}><span>{holdTitle()}</span></p>
                <Show when={holdMore()}><p class="rf-hold-more">{holdMore()}</p></Show>
                <div class="rf-hold-controls">
                  <Show when={timing() !== "auto" && !startedNow()}>
                    <button type="button" data-rf-play-now="true" class="rf-cap-btn rf-cap-btn--emphasis rf-num"
                      disabled={elapsed() < MIN_PLAY_MS || !player()?.warmup()} onClick={() => player()?.playNow()}>{
                      !arriving() ? "Start now" : elapsed() < MIN_PLAY_MS ? `You can start in ${seconds(MIN_PLAY_MS - elapsed())}`
                        // The player fixes the delay when the press arrives there, a moment after this number was drawn.
                        : `Start now, about ${Math.round(elapsed() / 1000)} seconds late`}</button>
                  </Show>
                  <button type="button" data-rf-hold-stop="true" data-rf-stop="true" data-rf-first="true" class="rf-cap-btn rf-cap-btn--quiet" onClick={stop}>Stop</button>
                </div>
              </div>
            </Match>
            <Match when={status() === "warming" || status() === "waking"}>
              <div class="grid justify-items-center gap-5">
                <div class="rf-ring" classList={{ "rf-ring--indeterminate": warming().indeterminate }}
                  role="progressbar" aria-label={warming().indeterminate ? warming().label : "Buffering delayed video"}
                  aria-valuemin={warming().indeterminate ? undefined : 0}
                  aria-valuemax={warming().indeterminate ? undefined : warming().need}
                  aria-valuenow={warming().indeterminate ? undefined : warming().have}
                  aria-valuetext={warming().indeterminate ? warming().sub || warming().label : `${warming().have} of ${warming().need} seconds ready`}>
                  <svg viewBox="0 0 120 120" aria-hidden="true">
                    <circle class="rf-ring-track" cx="60" cy="60" r="54" />
                    <circle class="rf-ring-fill" cx="60" cy="60" r="54" transform="rotate(-90 60 60)"
                      stroke-dasharray={warming().indeterminate ? `84.8 ${RING_CIRCUMFERENCE}` : String(RING_CIRCUMFERENCE)}
                      stroke-dashoffset={warming().indeterminate ? 0 : RING_CIRCUMFERENCE * (1 - warming().ratio)}
                      style={{ opacity: warming().indeterminate || warming().ratio > 0 ? 1 : 0 }} />
                  </svg>
                  <Show when={!warming().indeterminate}>
                    <span class="rf-ring-readout rf-num">
                      <strong>{warming().left}</strong>
                      <span>{warming().left === 1 ? "second" : "seconds"}</span>
                    </span>
                  </Show>
                </div>
                <div class="grid justify-items-center gap-1">
                  <p class="rf-cap-say rf-num font-medium text-media-text">{warming().label}</p>
                  <Show when={warming().sub}>
                    <p class="rf-cap-sub rf-num text-media-text-secondary">{warming().sub}</p>
                  </Show>
                </div>
                <button class="rf-cap-btn rf-cap-btn--quiet" data-rf-stop="true" data-rf-first="true" onClick={stop}>Stop</button>
              </div>
            </Match>
            <Match when={status() === "gesture"}>
              <button class="rf-cap-btn rf-cap-btn--emphasis" data-rf-first="true" onClick={resume}>{camera().audioLabel() ? "Play video" : "Play with sound"}</button>
            </Match>
            <Match when={status() === "unsupported"}>
              <div class="grid justify-items-center gap-3">
                <p class="text-2xl font-medium text-media-text">{detail() ?? "Live Delay is unavailable on this setup."}</p>
                <Show when={formatHelp()}>
                  <p class="text-base text-media-text-secondary">{formatHelp()}</p>
                </Show>
              </div>
            </Match>
            <Match when={status() === "parked"}>
              <div class="grid justify-items-center gap-3">
                <p class="text-2xl font-medium text-media-text">Camera is still live.</p>
                <p class="text-base text-media-text-secondary">Resume Live Delay when you are ready, or stop the camera.</p>
              </div>
              <div class="flex flex-wrap justify-center gap-3">
                <button
                  class={lastDelay() === 45000 ? "rf-cap-btn rf-cap-btn--start" : "rf-cap-btn rf-cap-btn--emphasis"}
                  data-rf-first={lastDelay() === 45000 ? undefined : "true"}
                  disabled={switching()}
                  onClick={() => start(12000)}
                >
                  Resume 12-second delay
                </button>
                <button
                  class={lastDelay() === 45000 ? "rf-cap-btn rf-cap-btn--emphasis" : "rf-cap-btn rf-cap-btn--start"}
                  data-rf-first={lastDelay() === 45000 ? "true" : undefined}
                  disabled={switching()}
                  onClick={() => start(45000)}
                >
                  Resume 45-second delay
                </button>
                <button class="rf-cap-btn rf-cap-btn--quiet" disabled={switching()} onClick={stop}>
                  Stop camera
                </button>
              </div>
            </Match>
            <Match when={status() === "stopped" && detail()}>
              <div class="grid justify-items-center gap-2">
                <p class="rf-cap-alert text-xl font-medium" role="alert">
                  <span class="rf-cap-alert-dot" aria-hidden="true" />
                  <span>{detail()}</span>
                </p>
              </div>
            </Match>
            <Match when={status() === "stopped"}>
              <p class="text-2xl font-medium text-media-text">Live Delay stopped.</p>
            </Match>
          </Switch>
          <Show when={idle() && reviewRefused() && !review.closedOnTv()}>
            <p class="rf-cap-alert" role="alert">
              <span class="rf-cap-alert-dot" aria-hidden="true" />
              <span>Review closed. A private, idle display is required.</span>
            </p>
          </Show>
          <Show when={canReview()}>
            <button class="rf-cap-btn rf-cap-btn--quiet rf-num" data-rf-review-clips="true" disabled={camera().busy()} onClick={openReview}>
              Saved clips ({review.savedCount()})
            </button>
          </Show>
          <Show when={deskPrivate() && idle() && review.closedOnTv()}><TvClipsNote open={openTvClipsSetting} /></Show>
          <Show when={deskPrivate() && idle() && review.libraryProblem()}>{problem =>
            <p class="max-w-prose text-sm text-media-text-secondary" data-rf-library-problem={problem()}>
              {libraryProblemMessage[problem()]}
            </p>
          }</Show>
          <Show when={awakeRefused() && (status() === "identify" || status() === "stopped")}>
            <p class="max-w-prose text-sm text-media-text-secondary" data-rf-awake-refused="true">
              Replay could not keep this screen on. Turn off screen blanking and sleep in the computer's settings.
            </p>
          </Show>
          <Show when={canSwitch()}>
            <Show when={ended()} fallback={
              <button class="rf-cap-btn" disabled={switching()} onClick={switchCamera}>Change camera</button>
            }>
              <div class="grid justify-items-center gap-3">
                <button class="rf-cap-btn rf-cap-btn--emphasis" data-rf-start-again="true" data-rf-first="true" disabled={switching()} onClick={switchCamera}>Start again</button>
                <p class="text-base text-media-text-secondary">You can check the screen again before it starts.</p>
              </div>
            </Show>
          </Show>
          <Show when={status() === "warming" || status() === "gesture"}>
            <Show when={camera().audioLabel()}><p class="rf-cap-audio-chip"><AudioMutedGlyph /><span>{camera().audioLabel()}</span></p></Show>
          </Show>
          <Show when={status() !== "identify" && camera().stopFailed()}>
            <button class="rf-cap-btn" onClick={camera().stop}>Retry stop</button>
          </Show>
          <Show when={status() !== "identify" && status() !== "waking" && camera().message()}>
            <p class="rf-cap-alert" role="alert">
              <span class="rf-cap-alert-dot" aria-hidden="true" />
              <span>{camera().message()}</span>
            </p>
          </Show>
          </div>
        </div>
      </Show>
      <Show when={liveCornerEligible() && !liveInsetHidden() && liveStill()}>{still => (
        <aside
          class="rf-live-inset"
          data-fr="rf-live-inset"
          data-rf-live-inset="true"
          ref={element => queueMicrotask(() => {
            if (!element.isConnected || status() !== "warming" || matchMedia("(prefers-reduced-motion: reduce)").matches) return;
            const rect = element.getBoundingClientRect();
            const full = host.getBoundingClientRect();
            element.animate([{ transform: `translate(${full.left - rect.left}px, ${full.top - rect.top}px) scale(${full.width / rect.width}, ${full.height / rect.height})` },
              { transform: "none" }], { duration: 450, easing: "ease-out" });
          })}
          data-offset={topRightOccupied() ? "true" : undefined}
          data-receipt={receiptActive() ? "true" : undefined}
          data-quiet={onStage() && chromeHidden() ? "true" : undefined}
          data-seq={still().seq}
          data-pts-ms={String(still().ptsMs)}
          aria-label="Live camera preview"
        >
          <img class="rf-live-inset-img" src={still().url} alt="Live camera" />
          <div class="rf-live-inset-bar">
            <span class="rf-live-inset-label">
              <i class="rf-live-inset-dot" aria-hidden="true" />
              Live now
            </span>
            <Show when={status() === "playing"}>
              <button
                type="button"
                class="rf-live-inset-hide"
                onClick={() => setLiveInsetHidden(true)}
              >
                Hide live
              </button>
            </Show>
          </div>
        </aside>
      )}</Show>
      <Show when={deskPrivate() && settingsOpen()}>
        <StageWindow name="settings" label="Settings" close={closeSettings} opened={dialog => {
          // On the choice that is already set, so an OK too many changes nothing.
          if (settingsFromNote) dialog.querySelector<HTMLElement>('[data-rf-tv-clips] [aria-pressed="true"]')?.focus();
        }}>
          <Show when={settings.unreadable()}>
            <p class="rf-window-note" data-rf-settings-unreadable="true">Replay could not read what you chose before, so it starts with the normal settings. Save always keeps the last 6 seconds until you choose something else below.</p>
          </Show>
          <SettingRows<StartViewMode> label="While the delayed video gets ready" value={activeStartView()} change={updateStartView}
            notStored={settings.notStored("startView")}
            choices={[["ring", "Show a countdown"],
              ["held_frame", "Show the camera picture", "The first picture stands still, and the live camera is in the corner."]]} />
          {/* These three do nothing with the countdown. What was chosen stays stored and works again with the picture. */}
          <Show when={activeStartView() === "held_frame"}>
            <div class="rf-window-inner" data-rf-picture-settings="true">
              <SettingRows<StartMode> label="When does the delayed video start?" value={startMode()} notStored={settings.notStored("startMode")}
                change={value => settings.set("startMode", value)}
                choices={[["auto", "By itself"], ["early_play", "By itself, or earlier when I press Start now"],
                  ["manual", "When I press Start now", "The time you wait becomes the delay. It starts after 45 seconds at the latest."]]} />
              <SettingRows<LiveCornerLifetime> label="How long does the live picture stay in the corner?" value={liveCornerLifetime()} change={value => settings.set("liveCorner", value)}
                notStored={settings.notStored("liveCorner")}
                choices={[["buffering_only", "Until the delayed video starts"], ["hide_10s", "10 seconds longer"], ["stay_up", "Until I hide it"]]} />
              <section>
                <SettingSwitch label="Show the live camera before the start" on={previewSetting() === "desk"}
                  change={() => settings.set("previewBeforeStart", previewSetting() === "desk" ? "off" : "desk")} />
                <NotStored when={settings.notStored("previewBeforeStart")} />
              </section>
            </div>
          </Show>
          <SettingRows<AdjustSetting> label="Saving a clip on the TV" value={settings.get("adjustOnTv")} notStored={settings.notStored("adjustOnTv")}
            change={value => settings.set("adjustOnTv", value)}
            choices={[["on", "People can choose which part to save"], ["off", "Save always keeps the last 6 seconds"]]} />
          <Show when={tvClips.available()}><TvClipsRows setting={tvClips} /></Show>
          <Show when={physicalHost}>
            <section aria-label="Remote">
              <SettingSwitch label="Use the remote while another window is in front"
                more="Replay then keeps the media keys and F13 to F16 for itself, so other programs do not get them."
                on={globalRemote()} disabled={!remoteRequest()} change={toggleGlobalRemote} />
              <p role="status" class="rf-window-note">
                {shortcutNotice() || (globalRemote() ? `${suppressedCodes().size} of ${bindings().length} remote buttons are ready.` : "")}
              </p>
              <NotStored when={remoteStored() !== undefined && remoteStored() !== globalRemote()} />
              <Show when={bindings().some(result => result.configurable)}>
                <button type="button" class="rf-cap-btn rf-window-wide" onClick={() => void configurePhysicalRemoteGlobalShortcuts().catch(() =>
                  setShortcutNotice("The shortcut settings of the computer could not be opened."))}>Open the computer's shortcut settings</button>
              </Show>
            </section>
          </Show>
        </StageWindow>
      </Show>
      <Show when={status() === "identify" && cameraOpen() && camera()} keyed>{setup =>
        <StageWindow name="camera" label="Camera" close={closeCamera}><CameraChoices setup={setup} /></StageWindow>}
      </Show>
      <Show when={deskPrivate() && pairingSheetOpen()}>
        <RemotePairingSheet
          open={true}
          port={remotePort}
          onStatusChange={applyRemoteStatus}
          onClose={() => {
            setPairingSheetOpen(false);
            queueMicrotask(() => moreTrigger?.focus());
          }}
        />
      </Show>
      <Show when={deskPrivate() && shareSheetOpen()}>
        <RemoteShareSheet
          open={true}
          port={props.host?.remoteShare}
          onClose={() => {
            setShareSheetOpen(false);
            queueMicrotask(() => moreTrigger?.focus());
          }}
        />
      </Show>
      <Show when={deskPrivate() && idle() && updateSheetOpen()}>
        <UpdateSheet
          open={true}
          port={props.host?.updater}
          onClose={() => {
            setUpdateSheetOpen(false);
            queueMicrotask(() => moreTrigger?.focus());
          }}
        />
      </Show>
      <Show when={deskPrivate() && issueSheetOpen()}>
        <IssueCaptureSheet
          open={true}
          launcher={hasTauriDiagHost() ? "replay" : "browser_sandbox"}
          onClose={() => setIssueSheetOpen(false)}
        />
      </Show>
      <Show when={keyHint()}>{hint => <p class="rf-cap-keys" data-rf-key-hint="true">{hint()}</p>}</Show>
      <Show when={menuOpen()}>
        <LiveMenu clipsNote={clipsNote()} onKeep={() => setMenuWanted(false)} onClips={() => void clipsFromMenu()} onStop={stopFromMenu} />
      </Show>
      <Show when={camera().obsWaited() && (status() === "warming" || status() === "playing")}>
        <p role="status" class="rf-obs-waited" data-rf-obs-waited="true">OBS wants to send its video. To use it, stop Live Delay, then press Start Streaming in OBS again.</p>
      </Show>
      <SaveReceipt room={room} />
    </main>
    </Show>
  );
}
