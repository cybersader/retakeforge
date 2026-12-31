import { pageEvent } from "../../logger";
import { batch, createEffect, createMemo, createSignal, For, Match, on, onCleanup, onMount, untrack, Show, Switch, type JSX } from "solid-js";
import { reviewPortLive, type ReviewPort } from "../../ipc/review";
import { createPrivateReview } from "../../lib/privateReview";
import { createScreenCheck } from "../../lib/screenCheck";
import type { LibrarySource } from "../../lib/librarySource";
import { LibraryShell } from "../library/LibraryShell";
import { capturePortLive, type CapturePort } from "../../ipc/capture";
import { diagPortLive, hasTauriDiagHost } from "../../ipc/diag";
import { pilotFullscreen, type DelayPort } from "../../ipc/delayLoop";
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
import { browserStartSettings, delayFrom, rememberDelay, rememberVideo, type SettingValue, type StartSettings } from "../../ipc/startSettings";
import { createTvClips, TvClipsNote, TvClipsRows } from "./TvClipsSetting";
import { createStageReport } from "../../lib/keepAwake";
import { browserIO, createWakeRestart, gaveUp, waitingFor, type CameraIdentity, type Kept, type WakeIO, type WakeProblem } from "../../lib/wakeRestart";
import { AudioMutedGlyph, CameraButton, CameraChoices, CameraNeeds, createCameraSetup, knowsCameraByPort, permissionHelp, type CameraMemory, type RestoreResult } from "./CameraSetup";
import { createLiveVideo, type LiveState } from "../../lib/liveVideo";
import { onScreensChanged } from "../../ipc/screens";
import { logBegan, logLive, logPress, logScreen, logUndo, logUndoFailed, sourceOf, type LiveOff, type PressSource, type StartScreen } from "../../lib/startLog";
import { Rehearsal } from "./Rehearsal";
import { createHints } from "../../lib/hint";
import { seconds, StartBar } from "./StartBar";
import { UNDO_MS, undoTime, type Before } from "../../lib/undo";
import { createPublicPlayback, type PublicPlayback } from "../../lib/publicPlayback";
import { createMenuPress, LiveMenu } from "./LiveMenu";
import { createStageKeys } from "./stageKeys";
import { LookBackOverlay } from "./LookBackOverlay";
import { remoteWayRules, type RemoteWay } from "../../lib/remoteWays";
import { RemotePairingSheet } from "./RemotePairingSheet";
import { createRoomSave, currentSaveRange, receiptMessage, SaveReceipt, saveStepLive } from "./SaveControl";
import { browserStage, retryNotice, videoFormatRejected, warmMediaSource, type createStage, type GoOn, type StageDelay, type StageIO, type StageReporter, type StageStatus } from "../../lib/delayStage";
import { streamRun, wholeRange, type SaveState, type SaveStep } from "../../lib/delaySave";
import { createRemoteBridge, type RemoteHostPort } from "../../lib/remoteBridge";
import { MAX_PLAY_MS, MIN_PLAY_MS, wholeSeconds, type Target } from "../../types/delayLoop";
import type { PublicRemoteState, RemoteControlReply, RemotePlaybackMode, SaveWindow } from "../../types/remote";
import { closedOnTv, confirmsPrivateDisplay, deniesPrivateDisplay, type ReviewReply } from "../../types/review";
import { libraryProblemMessage } from "../../lib/clipLibrary";

const RING_CIRCUMFERENCE = 339.29;
/** The live picture leaves the corner this long after the delayed video began. */
const CORNER_MS = 10_000;
/** If the delayed video was lost, the live picture comes back after it has played this long without a break. */
const CORNER_WAITS_MS = 5000;
/** If the video is lost again this soon after that, the live picture may be the reason. Then it stays away until the next start. */
const CORNER_PROVES_MS = 10_000;
const CORNER_FADES_MS = 400;

type AdjustSetting = SettingValue<"adjustOnTv">;
type RemoteButtonsSetting = SettingValue<"remoteButtons">;

/** Stands where the person made the choice. */
function NotStored(props: { when: boolean }) {
  return <Show when={props.when}>
    <p role="alert" data-rf-not-stored="true" class="rf-window-note" ref={el => queueMicrotask(() => el.scrollIntoView?.({ block: "nearest" }))}>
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
  fullscreen(action: "read" | "toggle"): Promise<boolean | undefined>;
  library?: LibrarySource;
}

type Playback = Pick<ReturnType<typeof createStage>, "tick" | "stop" | "setSignalLost" | "resume"> & { readonly delay?: number };
const screenNotReady = "This screen is not ready yet. Check the TV or monitor, then try again.";
/** Limit how long Start again waits for a prior teardown or camera listing so buttons never stay locked. */
export const TEARDOWN_WAIT_MS = 5000;
/** `waking` waits for the screen and the camera after the computer slept. Nothing runs or plays meanwhile. */
type SessionStatus = StageStatus | "identify" | "parked" | "waking";
type StopReason = "camera" | "screen" | "sleep" | "user" | "other";
interface StoppedRun {
  camera: CameraIdentity;
  delay: StageDelay;
  knownByPort: boolean;
  reason: StopReason;
  neverStarted: boolean;
  permissionDenied: boolean;
}

export function handlePilotFullscreen(event: KeyboardEvent, reviewing: boolean, toggle: () => void) {
  if (event.key !== "F11") return;
  if (typeof document !== "undefined" && document.querySelector("[data-overlay]")) return;
  if (!reviewing && (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey)) return;
  event.preventDefault();
  if (!reviewing && !event.repeat) toggle();
}

export function createDelaySession(port: DelayPort, initial: Target, capture: CapturePort,
  openStage: (target: Target, delay: StageDelay, show: StageReporter, freshStart: boolean, playNowAt?: number, from?: GoOn) => Playback,
  hidden = () => document.hidden, reviewHost: ReviewPort = reviewPortLive,
  sleep: { port?: SleepPort; io?: WakeIO } = {}, memory: CameraMemory = {}, menuShowing = () => false, settings?: StartSettings) {
  const [reviewing, setReviewing] = createSignal(false);
  const [reviewRefusedKind, setReviewRefusedKind] = createSignal<"closed" | "blocked" | false>(false);
  const reviewRefused = () => Boolean(reviewRefusedKind());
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
      setReviewRefusedKind("closed");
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
  const [camera, setCamera] = createSignal(createCameraSetup(capture, memory, settings));
  const [status, showStatus] = createSignal<SessionStatus>("identify");
  const io = sleep.io ?? browserIO;
  const [awakeRefused, setAwakeRefused] = createSignal(false);
  const reportRunning = createStageReport(sleep.port, io.timer, setAwakeRefused);
  function setStatus(next: SessionStatus) {
    if (untrack(status) !== next) pageEvent(`playback_${next}`, next === "unsupported");
    showStatus(next);
    // Everything else is a screen that nobody is meant to watch for hours.
    reportRunning(next === "warming" || next === "gesture" || next === "playing" || next === "waking");
  }
  const [detail, setDetail] = createSignal<string>();
  const [switching, setSwitching] = createSignal(false);
  const [lastDelay, setLastDelay] = createSignal<StageDelay>();
  const [stoppedRun, setStoppedRun] = createSignal<StoppedRun>();
  const [retryNote, setRetryNote] = createSignal("");
  let lifecycle = 0;
  let parking = false;
  /** Names the newest player. A report from an older one is ignored. */
  let launches = 0;
  let tornDown: Promise<unknown> = Promise.resolve();
  function chainTeardown(...promises: (Promise<unknown> | undefined)[]) {
    const prev = tornDown;
    tornDown = Promise.allSettled([prev, ...promises]);
    return tornDown;
  }
  function waitForTeardown(work: Promise<unknown>): Promise<boolean> {
    return new Promise<boolean>(resolve => {
      let done = false;
      const cancel = io.timer(TEARDOWN_WAIT_MS, () => {
        if (done) return;
        done = true;
        resolve(false);
      });
      void work.finally(() => {
        if (done) return;
        done = true;
        cancel();
        resolve(true);
      });
    });
  }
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
      chainTeardown(old?.stop(), release);
      batch(() => {
        setWakes(n => n + 1);
        setAfterWake(true);
        setDetail(undefined);
        setStatus("waking");
      });
    },
    restart,
    // Whatever the delay became, it comes back after exactly that time.
    playNowAt: () => status() === "playing" ? stage?.delay : undefined,
    waiting: problem => { setDetail(waitingFor[problem]); },
    giveUp(problem) {
      pageEvent(`wake_${problem}`, true);
      stopRun("sleep");
      setDetail(gaveUp(problem));
    },
  }, sleep.io);
  const idle = () => status() === "identify" || status() === "stopped" || status() === "parked";
  const canReview = () => deskPrivate() && idle() && !reviewing() && !switching() && !checkingReview() && review.availability() === "ready";
  const reviewPicture = () => status() === "playing" || (status() === "warming" && menuShowing());
  const canReviewPlaying = () => reviewPicture() && !reviewing() && !switching() && !checkingReview() && deskReviewEligible() && !camera().busy();
  /** Stays true while the clips are opening, unlike `canReviewPlaying`. */
  const offersClips = () => deskReviewEligible() && !camera().busy();
  /** Whatever ended Live Delay, a person can go back to the start screen and begin again. */
  const ended = () => status() === "stopped" || status() === "unsupported";
  const canSwitch = () => !reviewing() && (ended() ||
    (!camera().fromObs() && status() === "warming" && (camera().reconnecting() || !!retryNotice(detail()))));
  const canDirectRestart = () => {
    const run = stoppedRun();
    return status() === "stopped" && !reviewing() && !camera().stopFailed()
      && !!run && run.reason === "camera" && run.camera.source === "direct" && run.knownByPort;
  };
  function captureStopped(reason: StopReason, fallbackDelay?: StageDelay): StoppedRun | undefined {
    const current = camera();
    const id = current.identity();
    const delay = stage?.delay ?? lastDelay() ?? fallbackDelay;
    if (!id || delay === undefined) return undefined;
    const knownByPort = id.source === "direct" && knowsCameraByPort(current.catalog()?.system);
    const neverStarted = id.source === "direct" && !current.everOpened();
    const msg = current.message();
    const permissionDenied = id.source === "direct" &&
      (msg.startsWith("The camera did not open.") || msg.includes("Camera access was denied"));
    return { camera: id, delay, knownByPort, reason, neverStarted, permissionDenied };
  }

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
      lens = createCameraSetup(capture, memory, settings);
      setCamera(lens);
      const started = await lens.restore(kept.camera);
      if (!current()) { chainTeardown(lens.stop()); return; }
      if (!started) return "camera";
    }
    const seen = await port.step({ op: "describe" }).catch(() => undefined);
    // The camera can take seconds to open. Check the screen again right before the picture starts.
    const ready = seen?.kind === "described" && seen.target.reader === null && !hidden() ? seen.target : undefined;
    problem = !current() ? undefined : ready ? await display() : "screen";
    if (problem || !ready || !current()) {
      if (!connected) chainTeardown(lens.stop());
      return problem;
    }
    target = ready;
    forgetDesk(); // The screen was dark for a moment, so what was seen then does not count.
    if (!lens.fromObs()) cameraPoll = setInterval(checkCamera, 1000);
    launchStage(lens, kept.delay, false, kept.playNowAt ?? kept.delay);
  }
  function keepRunning(current: ReturnType<typeof createCameraSetup>, delay: StageDelay) {
    const identity = current.identity();
    if (identity) wake.keep({ delay, camera: identity });
    else wake.forget();
  }
  function launchStage(current: ReturnType<typeof createCameraSetup>, delay: StageDelay, freshStart = false, playNowAt?: number, from?: GoOn) {
    const launch = ++launches;
    keepRunning(current, delay);
    setStoppedRun(undefined);
    setRetryNote("");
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
      if (next === "unsupported" || next === "stopped") {
        if (status() !== "stopped" && status() !== "unsupported") {
          setStoppedRun(captureStopped(next === "stopped" ? "screen" : "other"));
          setRetryNote("");
        }
        chainTeardown(releaseCamera());
      }
      setDetail(message);
      setStatus(next);
    }, freshStart, playNowAt, from);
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
        stopRun("camera", delay);
        return;
      }
      const display = await port.step({ op: "describe" }).catch(() => undefined);
      if (before !== lifecycle || hidden() || current !== camera()) return;
      if (display?.kind !== "described" || display.target.reader !== null) {
        stopRun("screen", delay);
        setDetail(screenNotReady);
        return;
      }
      if (!current.fromObs() && !current.running()) {
        stopRun("camera", delay);
        return;
      }
      target = display.target;
      setReviewRefusedKind(false);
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
    stopRun("user");
  }
  /** It cannot go on, but nobody asked it to stop. It stays stopped unless the computer slept. */
  function interrupt(problem: WakeProblem = "screen") {
    if (wake.lost(problem)) return;
    stopRun(problem === "camera" ? "camera" : "screen");
    wake.interrupted();
  }
  function stopRun(reason: StopReason = "other", fallbackDelay?: StageDelay) {
    launches++;
    // Keep the reason of an earlier stop, but not a promise that it comes back by itself.
    if (status() !== "stopped" && status() !== "unsupported") {
      setDetail(undefined);
      setStoppedRun(reason === "user" ? undefined : captureStopped(reason, fallbackDelay));
      setRetryNote("");
    }
    setAfterWake(false);
    lifecycle++;
    parking = false;
    setLastDelay(undefined);
    if (reviewing()) {
      void review.close();
      setReviewing(false);
    }
    const old = stage;
    stage = undefined;
    chainTeardown(old?.stop(), releaseCamera());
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
      else await tornDown;
      if (idle() && !reviewing()) {
        const ready = await review.checkAvailability();
        // Live Delay can have started meanwhile. Then the answer is only about that, and `ensureDeskPrivate` reads it.
        if (check !== deskCheck || !idle()) return;
        const avail = review.availability();
        batch(() => {
          setDeskReviewEligible(ready);
          setDeskPrivate(review.displayPrivate());
          deskChecked = review.displayPrivate() || avail !== "initializing";
          if (ready) setReviewRefusedKind(false);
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
  /** The screens changed. If this one is private again, everything for a private screen comes back, also during Live Delay. */
  function lookAgain() {
    if (idle() || reviewing()) return void refreshReview(true);
    deskChecked = false;
    ensureDeskPrivate();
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
      if (destination === "review" && reviewPicture()) {
        let precheck: ReviewReply;
        try { precheck = await reviewPort.step({ op: "describe" }); }
        catch { return; }
        if (before !== lifecycle || hidden() || !reviewPicture()) return;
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
            setReviewRefusedKind(false);
            setStatus("parked");
            setReviewing(true);
          });
          void review.list();
        } else {
          batch(() => {
            if (review.availability() === "blocked") setReviewRefusedKind("blocked");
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
          setReviewRefusedKind(false);
          setReviewing(true);
          void review.list();
        } else if (review.availability() === "blocked") {
          setReviewRefusedKind("blocked");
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
      const next = createCameraSetup(capture, memory, settings);
      if (!reviewing()) void review.close(); // Also drops a check that is still on its way.
      batch(() => {
        if (!revoked) forgetDesk();
        setCamera(next);
        setStoppedRun(undefined);
        setRetryNote("");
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
  /** Gives the reader back and keeps the camera and its video, so everything can be put back. */
  async function letGo() {
    const before = ++lifecycle, old = stage;
    launches++;
    parking = false;
    wake.forget();
    stopPolls();
    stage = undefined;
    const released = old ? await old.stop() : true;
    if (before !== lifecycle || hidden()) return false;
    const display = await port.step({ op: "describe" }).catch(() => undefined);
    if (before !== lifecycle || hidden()) return false;
    if (!released || display?.kind !== "described" || display.target.reader !== null) return false;
    target = display.target;
    return camera().fromObs() || camera().running();
  }
  /** Back to the start screen, with the same camera. If that is not possible, it is opened again. */
  async function toStart() {
    if (reviewing() || switching()) return;
    setSwitching(true);
    const kept = await letGo().catch(() => false);
    if (!kept) {
      setSwitching(false);
      if (hidden()) return;
      stop();
      return switchCamera();
    }
    batch(() => {
      setLastDelay(undefined);
      setDetail(undefined);
      setAfterWake(false);
      camera().keepOpen();
      setStatus("identify");
      setSwitching(false);
    });
  }
  /** Undo is putting Live Delay back, so the camera belongs to it already. */
  const [goingOn, setGoingOn] = createSignal(false);
  /** Goes on where a press ended it. False if the camera or the screen is not there any more. */
  async function goOn(delay: StageDelay, from: GoOn) {
    if (reviewing() || switching() || hidden()) return false;
    const lens = camera();
    batch(() => { setGoingOn(true); setSwitching(true); });
    try {
      if (!await letGo().catch(() => false) || lens !== camera()) return false;
      batch(() => {
        if (lens.previewing()) lens.takePreview();
        if (!lens.fromObs()) cameraPoll = setInterval(checkCamera, 1000);
        else void lens.start();
        launchStage(lens, delay, !from.play, undefined, from);
      });
      return true;
    } finally { batch(() => { setSwitching(false); setGoingOn(false); }); }
  }
  function restartNoteFor(result: Exclude<RestoreResult, { kind: "started" | "unprovable" }>): string {
    if (result.kind === "list_slow") return "The cameras are taking too long to answer. Wait a moment, then press Start again.";
    if (result.kind === "list_failed") {
      if (result.reason === "denied") return "Camera access was denied. Check your permissions, then press Start again.";
      if (result.reason === "busy") return "The cameras do not answer right now. Wait a moment, then press Start again.";
      return "Could not check the cameras right now. Press Start again.";
    }
    if (result.kind === "missing") return "That camera is not connected. Plug it in, then press Start again.";
    switch (result.reason) {
      case "busy": return "The camera is in use. Close the other app, then press Start again.";
      case "denied": return "Camera access was denied. Check your permissions, then press Start again.";
      case "stale_catalog": return "The camera list changed. Press Start again.";
      case "unsupported_mode": return "Live Delay cannot use this camera setting. Choose another camera.";
      case "device_unavailable": return "The camera did not answer. Check its cable, then press Start again.";
      default: return "The camera could not start. Press Start again, or choose another camera.";
    }
  }
  function abandonOpened(lens: ReturnType<typeof createCameraSetup>) {
    const stopping = lens.stop().then(ok => {
      if (!ok && lens.stopFailed() && (status() === "stopped" || status() === "unsupported" || status() === "waking")) {
        setCamera(lens);
      }
      return ok;
    }, () => false);
    chainTeardown(stopping);
    return waitForTeardown(stopping);
  }
  async function startAgain(onPrepared?: () => void) {
    if (switching() || hidden() || reviewing() || !ended()) return;
    if (!canDirectRestart()) return switchCamera();
    const run = stoppedRun();
    if (!run || run.camera.source !== "direct" || !run.knownByPort) return switchCamera();
    setSwitching(true);
    const before = lifecycle;
    forgetDesk();
    let screenMoved = false;
    const stopWatchingScreens = onScreensChanged(() => {
      screenMoved = true;
      forgetDesk();
    });
    let switchedToStart = false;
    try {
      const cleaned = await waitForTeardown(tornDown);
      if (before !== lifecycle || hidden()) return;
      if (!cleaned) {
        setRetryNote("The old camera is still closing. Wait a moment, then press Start again.");
        if (!screenMoved) void refreshReview(true);
        return;
      }
      const readyBefore = await port.step({ op: "describe" }).catch(() => undefined);
      if (before !== lifecycle || hidden()) return;
      if (readyBefore?.kind !== "described" || readyBefore.target.reader !== null) {
        setDetail(screenNotReady);
        if (!screenMoved) void refreshReview(true);
        return;
      }
      const next = createCameraSetup(capture, memory, settings);
      const outcome = await next.restoreForRestart(run.camera, io.timer, TEARDOWN_WAIT_MS);
      if (before !== lifecycle || hidden()) {
        if (outcome.kind === "started") await abandonOpened(next);
        else chainTeardown(next.stop());
        return;
      }
      if (outcome.kind === "unprovable") {
        chainTeardown(next.stop());
        switchedToStart = true;
        return;
      }
      if (outcome.kind !== "started") {
        chainTeardown(next.stop());
        setRetryNote(restartNoteFor(outcome));
        if (!screenMoved) void refreshReview(true);
        return;
      }
      // Re-check both the stage display and privacy right before starting video.
      forgetDesk();
      const checkBefore = deskCheck;
      const [seen, screen] = await Promise.all([
        port.step({ op: "describe" }).catch(() => undefined),
        reviewPort.step({ op: "describe" }).catch(() => undefined),
      ]);
      if (before !== lifecycle || hidden()) {
        await abandonOpened(next);
        return;
      }
      if (seen?.kind !== "described" || seen.target.reader !== null) {
        setDetail(screenNotReady);
        await abandonOpened(next);
        return;
      }
      const isPrivate = !screenMoved && checkBefore === deskCheck && !!screen && confirmsPrivateDisplay(screen);
      target = seen.target;
      batch(() => {
        setDeskPrivate(isPrivate);
        setDeskReviewEligible(isPrivate && offers(screen!));
        deskChecked = true;
        setReviewRefusedKind(false);
        setCamera(next);
        setStoppedRun(undefined);
        setRetryNote("");
        onPrepared?.();
        cameraPoll = setInterval(checkCamera, 1000);
        launchStage(next, run.delay, true);
      });
    } finally {
      stopWatchingScreens();
      setSwitching(false);
    }
    if (switchedToStart) return switchCamera();
  }
  async function switchCamera() { if (canSwitch()) await transition("camera"); }
  async function openReview() { if (canReview() && !camera().busy()) await transition("review"); }
  async function openReviewPlaying() { if (canReviewPlaying()) await transition("review"); }
  async function backToCamera() { if (reviewing()) await transition("camera"); }
  return { screenAsked, onlyTv: reviewPort.onlyTv, screenChanged: reviewPort.forget, camera, status, detail, awakeRefused, lastDelay, stoppedRun, retryNote, canDirectRestart, startAgain, start, stop, interrupt, wakes, afterWake, shown: wake.hurry, checkCamera, switchCamera, canSwitch, ended, switching, resume: () => stage?.resume(),
    review, reviewing, reviewRefused, reviewRefusedKind, idle, canReview, canReviewPlaying, deskPrivate, ensureDeskPrivate, lookAgain, revokeDeskPrivate,
    refreshReview, watchReview, saveStateChanged, openReview, openReviewPlaying, backToCamera, toStart, goOn, goingOn, offersClips };
}

export function DelayStage(props: {
  port: DelayPort;
  expected: Target;
  host?: Partial<DelayHost>;
  /** Fixtures only: these choices count here, and nothing is stored. */
  fixed?: Parameters<typeof browserStartSettings>[0];
  contained?: boolean;
  /** Fixtures only: overrides the setting and the private Desk check. */
  adjustClips?: boolean;
  /** Fixtures only: Undo ends after this time already. With 0 a demo that begins in the middle offers none, so Back has its later meaning at once. */
  undoMs?: number;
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
  const [hadFrame, setHadFrame] = createSignal(false);
  // A fixture that fixes a choice does not store it either.
  const settings = props.settings ?? browserStartSettings(props.fixed, props.fixed ? ["liveBeforeStart", "liveCorner", "videoFrom", "learnedHints"] : []);
  // Nobody else watches a private Desk screen, so the TV setting does not limit it.
  const mayAdjust = () => props.adjustClips ?? ((deskPrivate() && !onlyTv()) || settings.get("adjustOnTv") === "on");
  const [settingsOpen, setSettingsOpen] = createSignal(false);
  const [cameraOpen, setCameraOpen] = createSignal(false);
  const [visible, setVisible] = createSignal(!document.hidden);
  let moreTrigger: HTMLButtonElement | undefined;
  let liveHost!: HTMLDivElement;
  const [liveState, setLiveState] = createSignal<LiveState>("none");
  /** This computer cannot play the live picture. The player asks again by itself, because OBS can change its video. */
  const liveUnsupported = () => liveState() === "unsupported";
  /** The live picture is on its way out of the corner, or it has left. `lost` means that it may come back, and
   * `away` that somebody has put it away until they want it again. */
  const [corner, setCorner] = createSignal<"on" | "leaving" | "gone" | "lost" | "away">("on");
  /** When its time in the corner is over, and when it last came back. */
  let cornerEnds: number | undefined, cornerBack = -Infinity;
  let heldClosed = false;
  /** Somebody who keeps the live picture in the corner can put it away for the moment. Undefined if there is nothing to put away. */
  const putAway = () => settings.get("liveCorner") !== "stay_up" || !deskPrivate() ? undefined : corner() === "away" ? "away" : corner() === "on" ? "shown" : undefined;
  function toggleLive() { setCorner(now => now === "away" ? "on" : "away"); }
  /** The picture of the held moment. */
  const [heldPicture, setHeldPicture] = createSignal<HTMLCanvasElement>();
  /** Play was pressed before there was enough video for it. */
  const [pressedEarly, setPressedEarly] = createSignal(false);
  const [chromeHidden, setChromeHidden] = createSignal(false);
  /** What the live picture shows right now stands still behind the button. */
  function holdPicture() {
    const now = liveHost.lastElementChild;
    if (liveState() !== "showing" || !(now instanceof HTMLVideoElement || now instanceof HTMLCanvasElement)) return;
    const [width, height] = now instanceof HTMLVideoElement ? [now.videoWidth, now.videoHeight] : [now.width, now.height];
    if (!width || !height) return;
    const picture = document.createElement("canvas");
    Object.assign(picture, { width, height, className: "rf-held-frame" });
    picture.setAttribute("aria-hidden", "true");
    picture.getContext("2d")?.drawImage(now, 0, 0, width, height);
    setHeldPicture(picture);
  }
  const hints = createHints(settings, () => visible() && !sheetOpen() && !moreMenuOpen());
  const room = createRoomSave(props.port, () => status() === "playing" && !player()?.shield(), saveStep,
    () => status() === "stopped" || status() === "unsupported" || status() === "identify", () => status() === "parked", hints);
  const { screenAsked, onlyTv, screenChanged, camera, status, detail, awakeRefused, lastDelay, stoppedRun, retryNote, canDirectRestart, startAgain, start, stop, interrupt, wakes, afterWake, shown, checkCamera, switchCamera, canSwitch, ended, switching, resume,
    review, reviewing, reviewRefused, reviewRefusedKind, idle, canReview, canReviewPlaying, deskPrivate, ensureDeskPrivate, lookAgain, revokeDeskPrivate,
    refreshReview, watchReview, saveStateChanged, openReview, openReviewPlaying, backToCamera, toStart, goOn, goingOn, offersClips } = createDelaySession(
    props.port, props.expected, capturePort,
    (target, delay, show, freshStart, playNowAt, from) => {
      const io = openStageIO(host);
      setHeldReader(freshStart);
      const playback = createPublicPlayback(room.playbackPort, target, delay, io, show,
        () => !!camera().audioLabel(), heldReader() || playNowAt !== undefined || from ? "held" : "buffered", playNowAt, from);
      // Everything that a person presses for Live goes through here: the button, Back and the phone. The way back by itself does not.
      const { returnLive } = playback;
      playback.returnLive = () => {
        if (playback.mode() === "replay") {
          logPress("back_to_live", pressFrom(), "look_back", playback.delay);
          offerUndo({ screen: "look_back", cursor: playback.cursor(), paused: playback.paused(), speed: playback.speed() });
        }
        returnLive();
      };
      setPlayer(playback);
      setShows({ playback, from: camera().fromObs() ? "obs" : "auto" });
      return playback;
    }, () => document.hidden, reviewPort, { port: props.host ? props.host.sleep : sleepPortLive },
    { obsSeen: settings.get("videoFrom") === "obs" }, () => menuOpen(), settings);
  // Only video that really arrives counts, so looking around in the camera window changes nothing.
  createEffect(() => {
    const now = shows();
    if (now && (status() === "playing" || (status() === "warming" && typeof now.playback.warmup() === "object"))) rememberVideo(settings, now.from);
  });
  // The picture of the camera is only for a screen that nobody else sees. Until that is known, nothing is drawn,
  // because it would show something else first and then jump.
  const [waited, setWaited] = createSignal(false);
  const waitTimer = setTimeout(() => setWaited(true), 1000);
  onCleanup(() => clearTimeout(waitTimer));
  const liveBefore = () => settings.get("liveBeforeStart") === "on";
  const screenEmpty = () => !waited() && status() === "identify" && (!screenAsked() || !camera().searched());
  const beforeStart = () => status() === "identify" && liveBefore() && deskPrivate() &&
    (!switching() || goingOn()) && !reviewing() && visible();
  /** The camera opens before the start. OBS needs nothing like that. */
  const previewEligible = () => beforeStart() && !!camera().choice() && !camera().probing();
  /** Somebody may see the camera as it is now, and there is a place for it. The desktop side checks the screen as well. */
  const liveOn = createMemo(() => beforeStart() ? camera().fromObs() || camera().previewing()
    : (status() === "warming" || status() === "playing") && deskPrivate() && !reviewing() && visible() &&
      !camera().reconnecting() && corner() !== "gone" && corner() !== "lost" && corner() !== "away");
  const liveOff = (): LiveOff => !visible() ? "hidden" : !deskPrivate() ? "shared"
    : reviewing() ? "clips" : status() === "identify" ? liveBefore() ? "camera" : "setting"
    : camera().reconnecting() ? "camera" : corner() === "on" || corner() === "leaving" ? "ended"
    : corner() === "lost" || status() === "warming" && !goingOn() ? "recovery" : corner() === "away" ? "press" : "time";
  createEffect(on(liveOn, (now, before) => { if (now !== !!before) logLive(now ? undefined : untrack(liveOff)); }));
  const elapsed = () => {
    const progress = player()?.warmup();
    return typeof progress === "object" ? progress.bufferedMs : progress === "waiting" ? 0 : player()?.delay ?? 0;
  };
  /** When a held moment starts by itself. At a high bitrate the buffer holds less, and then this is earlier. */
  const latest = () => {
    const progress = player()?.warmup(), most = lastDelay() ?? MAX_PLAY_MS;
    return typeof progress === "object" && !pressedEarly() ? Math.min(most, progress.requiredMs) : most;
  };
  /** False while the camera or OBS sends nothing. Then there is nothing to count. */
  const arriving = () => player()?.warmup() !== "waiting";
  /** What Undo would put back, and until when. */
  const [undoable, setUndoable] = createSignal<Before>();
  const [undoNote, setUndoNote] = createSignal("");
  let undoEnds: ReturnType<typeof setTimeout> | undefined, noteEnds: ReturnType<typeof setTimeout> | undefined;
  /** The phone says so itself, and everything else is an event of this window. */
  let byPhone = false;
  const pressFrom = (event?: Event): PressSource => byPhone ? "phone" : sourceOf(event ?? window.event);
  function noUndo() { clearTimeout(undoEnds); setUndoable(undefined); }
  type Unsaid<T> = T extends unknown ? Omit<T, "delaySeconds"> : never;
  function offerUndo(what: Unsaid<Before>) {
    const before = { ...what, delaySeconds: settings.get("delaySeconds") } as Before, ms = Math.min(undoTime(before), props.undoMs ?? Infinity);
    noUndo();
    setUndoNote("");
    if (!ms) return;
    setUndoable(before);
    undoEnds = setTimeout(noUndo, ms);
  }
  function tell(text: string) {
    clearTimeout(noteEnds);
    setUndoNote(text);
    noteEnds = setTimeout(() => setUndoNote(""), 7000);
  }
  onCleanup(() => { clearTimeout(undoEnds); clearTimeout(noteEnds); });
  /** What a press is about to change, or nothing if it could not be put back. */
  function current(): Unsaid<Before> | undefined {
    const now = player(), moment = now?.heldMoment();
    if (status() === "identify") return { screen: "live" };
    if (!now || !moment) return;
    if (holding() && arriving()) return { screen: "held", moment, latest: lastDelay() ?? MAX_PLAY_MS, ends: latest(), waited: elapsed(), same: sameTime(), picture: heldPicture() };
    if (status() === "playing" && (now.mode() === "live" || wayRules().menuInLookBack)) return { screen: "playing", moment, delay: now.delay, corner: corner() === "on" || corner() === "lost" };
  }
  /** The picture stays on the page, hidden, as long as Undo can need it. WebKit does not draw one again that was away. */
  const still = createMemo(() => {
    const before = undoable();
    return deskPrivate() ? heldPicture() ?? (before?.screen === "held" ? before.picture : undefined) : undefined;
  });
  createEffect(() => {
    const picture = still(), on = holding();
    picture?.toggleAttribute("data-rf-held-frame", on);
    if (picture) picture.style.visibility = on ? "visible" : "hidden";
  });
  /** Takes the last press back. Whatever cannot be put back is said, and nothing pretends to be the old picture. */
  function undo(event?: Event) {
    const before = undoable();
    if (!before || switching()) return false;
    // Whatever still waits for the picture was pressed for a screen that Undo takes away.
    presses?.drop();
    backs++;
    const at = screenNow();
    // In one step, or the camera would be released between the offer that ends and the picture that comes back.
    batch(() => putBack(before, at, event));
    return true;
  }
  /** The delay that Undo wants back. At a higher bitrate the buffer may not hold it any more, and then the true one is named. */
  let late: number | undefined;
  createEffect(() => {
    const now = status(), delay = player()?.delay;
    if (now === "identify" || now === "stopped") late = undefined;
    if (now !== "playing" || late === undefined || !delay) return;
    if (wholeSeconds(delay) !== wholeSeconds(late)) tell(`Live Delay is now ${seconds(delay)} late.`);
    late = undefined;
  });
  function putBack(before: Before, at: StartScreen, event?: Event) {
    if (before.screen === "held") { setHeldPicture(before.picture); heldClosed = !before.picture; setSameTime(before.same); }
    noUndo();
    setPressedEarly(false);
    logPress("undo", pressFrom(event), at, before.screen === "held" ? before.latest : before.screen === "playing" ? before.delay : 0);
    logUndo(at, before.screen);
    if (settings.get("delaySeconds") !== before.delaySeconds) settings.set("delaySeconds", before.delaySeconds);
    if (before.screen === "live") void toStart();
    else if (before.screen === "look_back") setLookBackWanted(before);
    else {
      const held = before.screen === "held";
      if (held) pressedPlay = false;
      const gone = () => {
        logPress("undo", "itself", screenNow(), 0, "gone");
        logUndoFailed("gone");
        setHeldPicture(undefined);
        heldClosed = !deskPrivate();
        tell(held ? "That moment is gone. A new one is held." : "That video is gone, so Live Delay begins again.");
      };
      // Before the player starts, or the live picture would close and open again.
      setCorner(held || before.corner ? "on" : "gone");
      late = held ? undefined : before.delay;
      void goOn(held ? before.latest : before.delay, { ...before.moment, play: !held, gone }).then(done => {
        if (done) return;
        setCorner("on");
        logPress("undo", "itself", screenNow(), 0, "camera");
        logUndoFailed("camera");
        setHeldPicture(undefined);
        tell("This could not be undone.");
        void toStart();
      });
    }
  }
  const [lookBackWanted, setLookBackWanted] = createSignal<Extract<Before, { screen: "look_back" }>>();
  // The delayed picture needs a moment after Look-Back. A press on Undo waits for it.
  createEffect(() => {
    const wanted = lookBackWanted(), now = player();
    if (!wanted) return;
    // The way back to Live can take some seconds, and then the video begins again by itself.
    if (status() !== "playing" && status() !== "warming") return void setLookBackWanted(undefined);
    if (status() !== "playing" || !now || now.mode() !== "live" || now.shield()) return;
    if (now.lookBackAt(wanted)) setLookBackWanted(undefined);
  });
  createEffect(() => {
    if (!lookBackWanted()) return;
    const late = setTimeout(() => setLookBackWanted(undefined), UNDO_MS);
    onCleanup(() => clearTimeout(late));
  });
  // Something else happened, so the press before is not the last thing any more.
  createEffect(on(() => `${status()} ${player()?.mode()}`, () => {
    const before = untrack(undoable), s = status(), mode = player()?.mode();
    if (!before) return;
    if (s === "stopped" || s === "unsupported" || s === "parked" || s === "waking" || (s === "playing" && mode === "entering")) noUndo();
  }));
  createEffect(() => { if (reviewing() || !visible()) noUndo(); });
  // After Stop, the video that Undo needs comes from the camera that is still open. Another source, a camera that was
  // closed, or the choice not to show it ends the offer, and the camera is released at once.
  createEffect(on(() => [camera(), camera().fromObs(), camera().device()?.device_id, camera().mode()?.mode_id, camera().deinterlace(), settings.get("liveBeforeStart")].map((v, i) => i ? v : camera()),
    (now, before) => { if (before && untrack(undoable) && untrack(status) === "identify" && now.some((v, i) => v !== before[i])) noUndo(); }));
  createEffect(() => {
    const before = undoable();
    if (before && (before.screen === "held" || before.screen === "playing") && status() === "identify" && !switching() &&
      !camera().fromObs() && !camera().previewing()) noUndo();
  });
  /** After Stop on a screen that others may see, the camera stays open as long as Undo is offered, and no longer. */
  const keptForUndo = createMemo(() => { const before = undoable(); return !!before && before.screen !== "live" && status() === "identify" && visible(); });
  const screenNow = (): StartScreen => status() === "identify" ? "live" : holding() ? "held"
    : status() === "playing" ? player()?.mode() === "live" ? "playing" : "look_back" : "other";
  createEffect(on(screenNow, (now, before) => { if (before) logScreen(before, now, untrack(() => player()?.delay)); }));
  /** Holds this moment. It plays when somebody presses, or by itself after `latest`. */
  function hold(press: "start" | "same", latest: number, event?: Event) {
    const ready = !screenEmpty() && camera().canStart() && !switching() && !document.hidden;
    logPress(press, sourceOf(event), screenNow(), latest, ready ? "none" : "not_ready");
    if (!ready) return;
    offerUndo({ screen: "live" });
    pressedPlay = false;
    heldClosed = !deskPrivate(); // A screen that becomes private later has no picture of this moment.
    batch(() => {
      setHeldPicture(undefined);
      holdPicture();
      setPressedEarly(false);
      setSameTime(press === "same");
      setCorner("on");
      void start(latest);
    });
  }
  /** "Same as before" was pressed, so it starts by itself at a time that somebody knows. */
  const [sameTime, setSameTime] = createSignal(false);
  /** No video has arrived yet, so there is no moment to play from. The first answer always takes a little. */
  const [noMoment, setNoMoment] = createSignal(false);
  createEffect(() => {
    if (!holding() || (arriving() && player()?.heldMoment())) return void setNoMoment(false);
    const timer = setTimeout(() => setNoMoment(true), 400);
    onCleanup(() => clearTimeout(timer));
  });
  let pressedPlay = false;
  function play(event?: Event) {
    if (pressedEarly() || !player()?.heldMoment()) return;
    pressedPlay = true;
    hints.learned("play");
    const early = !arriving() || elapsed() < MIN_PLAY_MS;
    logPress("play", sourceOf(event), screenNow(), elapsed(), early ? "too_early" : "none");
    const before = current();
    if (before) offerUndo(before);
    setPressedEarly(early);
    player()?.playNow();
  }
  function stopHere(event?: Event) {
    if (keyHint()) hints.learned("stop");
    logPress("stop", sourceOf(event), screenNow(), player()?.delay);
    const before = current();
    // Without a moment there is nothing to put back, and an older offer does not belong to this press.
    if (before) offerUndo(before); else noUndo();
    void toStart();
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
  const sheetOpen = () => settingsOpen() || cameraOpen() || pairingSheetOpen() || issueSheetOpen() || updateSheetOpen() || shareSheetOpen();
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
  const remoteWay = (): RemoteWay => settings.get("remoteButtons");
  const wayRules = () => remoteWayRules(remoteWay());
  const [menuWanted, setMenuWanted] = createSignal(false);
  const [confirmStop, setConfirmStop] = createSignal(false);
  const [menuUndoOffered, setMenuUndoOffered] = createSignal(false);
  const [menuRefused, setMenuRefused] = createSignal(false);
  /** Only an already open menu can stay over the waiting screen during a player restart. */
  const menuFits = (open: boolean) => (status() === "playing" || (open && status() === "warming" &&
    !camera().reconnecting() && !detail() && player()?.warmup() !== "waiting")) && !reviewing() &&
    (wayRules().menuInLookBack || player()?.mode() === "live") &&
    !issueSheetOpen() && !pairingSheetOpen() && !shareSheetOpen() && !settingsOpen();
  const menuOpen: () => boolean = createMemo<boolean>(before => menuWanted() && menuFits(before), false);
  function closeMenu() {
    setConfirmStop(false);
    setMenuWanted(false);
    setMenuUndoOffered(false);
  }
  function openMenu() {
    setMenuRefused(false);
    setConfirmStop(false);
    setMenuUndoOffered(Boolean(undoable()) && wayRules().undoInMenu);
    setMenuWanted(true);
  }
  createEffect(() => {
    if (!menuWanted()) return;
    if (!menuOpen()) return void closeMenu();
    if (status() !== "warming") return;
    const timer = setTimeout(() => closeMenu(), 4000);
    onCleanup(() => clearTimeout(timer));
  });
  const clipsButton = createMemo<boolean>(before => onStage() && status() !== "playing" ? before : canReviewPlaying(), false);
  const clipsNote = () => offersClips() && !menuRefused() ? undefined
    : review.closedOnTv() ? "Saved clips stay closed while a TV is the only screen. You can allow them in the settings on the start screen."
    : deskPrivate() ? (review.libraryProblem() && libraryProblemMessage[review.libraryProblem()!]) || "Saved clips cannot open right now."
      : "Saved clips are private, so they do not open on this screen.";
  const menuPress = createMenuPress();
  let lookBackBack: (() => boolean) | undefined;
  /** Presses of Back that are closer together belong to one wish. */
  const BACKS_IN_A_ROW_MS = 600;
  let lastBack = -Infinity;
  let presses: { wait(run: () => void): void; drop(): boolean; rewindNow(): void; reveal(keys: boolean): void } | undefined, backs = 0;
  const stageKeys = createStageKeys({
    whole: !props.contained,
    remoteWay,
    screen: createMemo(() => {
      if (reviewing() && idle()) return "clips";
      if (screenEmpty()) return "empty";
      if (moreMenuOpen()) return "more";
      if (sheetOpen()) return "window";
      if (menuOpen()) return confirmStop() ? "confirm" : "menu";
      const now = status();
      if (now === "warming" && onStage()) return "returning";
      return now === "waking" ? "warming" : now === "unsupported" ? "stopped" : now;
    }),
  });
  async function clipsFromMenu() {
    await openReviewPlaying();
    // The screen is asked again before it closes the delayed video. If the answer is no, the menu says so.
    if (menuOpen()) setMenuRefused(true);
  }
  function stopFromMenu() {
    logPress("stop", pressFrom(), screenNow(), player()?.delay);
    const before = current();
    if (before) offerUndo(before); else noUndo();
    closeMenu();
    void toStart();
  }
  /** The last picture stays while another one loads, so a press then counts too. */
  const canUsePhysicalInput = () => onStage() && !!player() && !reviewing() && !(
    sheetOpen() || moreMenuOpen() ||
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
      returnLive: () => { room.otherInput(); byPhone = true; try { player()?.returnLive(); } finally { byPhone = false; } },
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
      configured_delay_ms: p?.delay ?? lastDelay() ?? MAX_PLAY_MS,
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
        sub: `The video is arriving. It will play ${Math.round((player()?.delay ?? MAX_PLAY_MS) / 1000)} seconds late${progress.requiredMs > (player()?.delay ?? 0) ? ", and a little extra is collected first so it runs smoothly" : ""}.` };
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
      // A start that hides its picture again returns to the plain waiting screen, not to a blurred still.
      const settled = setTimeout(() => setHadFrame(true), 1000);
      if (untrack(heldReader)) logBegan(pressedPlay, untrack(() => player()?.delay));
      setHeldReader(false); // From here on Live Delay returns to the chosen delay by itself, without buttons.
      onCleanup(() => clearTimeout(settled));
      setHeldPicture(undefined);
      const late = untrack(() => player()?.delay);
      if (late) untrack(() => rememberDelay(settings, late));
      const stays = untrack(() => settings.get("liveCorner"));
      const now = performance.now(), place = untrack(corner);
      cornerEnds ??= stays === "stay_up" ? Infinity : now + CORNER_MS;
      const left = cornerEnds - now;
      const back = place === "lost" && left > CORNER_WAITS_MS ? setTimeout(() => { cornerBack = performance.now(); setCorner("on"); }, CORNER_WAITS_MS) : undefined;
      const leave = place !== "gone" && left < Infinity ? setTimeout(() => setCorner(now => now === "on" ? "leaving" : "gone"), Math.max(0, left)) : undefined;
      onCleanup(() => { clearTimeout(back); clearTimeout(leave); });
    } else if (s === "warming") {
      if (!untrack(onStage)) setChromeHidden(false);
      ensureDeskPrivate();
      // The delayed video comes first. If it was lost with a second picture on the screen, it comes back alone.
      if (untrack(hadFrame) && !untrack(onStage) && !untrack(goingOn) && untrack(corner) !== "gone" && untrack(corner) !== "away")
        setCorner(performance.now() - cornerBack < CORNER_PROVES_MS ? "gone" : "lost");
    } else if (s === "identify" || s === "stopped" || s === "parked" || s === "unsupported" || s === "waking") {
      setHadFrame(false);
      setChromeHidden(false);
      setHeldPicture(undefined);
      setPressedEarly(false);
      setCorner("on");
      cornerEnds = undefined; cornerBack = -Infinity;
    }
  });
  createEffect(() => {
    if (corner() !== "leaving") return;
    const gone = setTimeout(() => setCorner("gone"), CORNER_FADES_MS);
    onCleanup(() => clearTimeout(gone));
  });
  createEffect(() => {
    const current = camera();
    if (!previewEligible()) {
      if (current.previewing() && !keptForUndo() && !goingOn()) void current.releasePreview();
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
    if (!liveOn()) return;
    const live = createLiveVideo(openStageIO(liveHost), next => {
      setLiveState(next);
      if (next === "denied") revokeDeskPrivate();
    });
    onCleanup(() => { live.stop(); setLiveState("none"); });
  });
  // The camera was not open before the start, so the held moment has no picture until the first one arrives.
  createEffect(() => { if (holding() && deskPrivate() && liveState() === "showing" && !heldClosed && !untrack(heldPicture)) untrack(holdPicture); });
  /** The held picture is gone for good. A later one would not show the held moment. */
  function closeHeldPicture() {
    heldClosed = true;
    setHeldPicture(undefined);
    setUndoable(before => before?.screen === "held" ? { ...before, picture: undefined } : before);
  }
  createEffect(() => { if (!deskPrivate()) closeHeldPicture(); });
  // The live player empties itself then. Nothing that was drawn from it may stay either.
  onCleanup(onScreensChanged(closeHeldPicture));
  // It can take a moment until the system knows all about a change.
  let looks: ReturnType<typeof setTimeout>[] = [];
  onCleanup(onScreensChanged(() => {
    looks.forEach(clearTimeout);
    looks = [200, 1000, 3000].map(ms => setTimeout(lookAgain, ms));
  }));
  onCleanup(() => looks.forEach(clearTimeout));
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
  const enoughRoom = matchMedia("(min-width: 1000px) and (min-height: 640px)");
  const [fits, setFits] = createSignal(enoughRoom.matches);
  const resized = () => setFits(enoughRoom.matches);
  enoughRoom.addEventListener("change", resized);
  onCleanup(() => enoughRoom.removeEventListener("change", resized));
  const keyHint = hints.during(() => {
    if (!fits() || onStage() || screenEmpty() || !stageKeys.keys()) return;
    const s = status(), on = stageKeys.selected();
    if ((s === "warming" || s === "waking") && !holding() && on === "stop") return "stop";
  });
  const receiptActive = () =>
    onStage() && !!receiptMessage(room.state(), room.continuity());
  /** One short sentence for a dark screen. Whatever somebody has to do stands above the buttons instead. */
  const whyDark = () => !deskPrivate() ? "Others may see this screen, so the live picture stays off."
    : liveUnsupported() ? "This computer cannot show the live picture."
    : status() === "identify" && liveBefore() && !!camera().choice() && !camera().message() && liveState() !== "showing" ? "Connecting to the camera" : "";
  createEffect(on([status, reviewing], ([next, open], previous) => {
    if (!open && !(previous?.[1] && reviewRefused()) && !(next === "parked" && reviewRefused())) void refreshReview();
  }));
  createEffect(() => {
    const dispose = watchReview(window, issueSheetOpen() || pairingSheetOpen() || shareSheetOpen() || updateSheetOpen() || liveOn());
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
          const inARow = performance.now() - lastBack < BACKS_IN_A_ROW_MS;
          lastBack = performance.now();
          if (remoteWay() === "as_now") {
            if (undoable()) {
              // A press that still waits is the newest thing somebody did, so Back takes that back first.
              // Several quick presses out of Look-Back mean Live. Only a press on its own takes the one before back.
              if (!menuPress.isSecondForm(form)) {
                menuPress.used(form);
                const dropped = presses?.drop();
                if (remoteBridge.waiting()) backs++; // The same for a press from a phone.
                else if (!dropped && !inARow) undo();
              }
              return true;
            }
            if (menuOpen()) {
              if (menuPress.isSecondForm(form)) return true;
              menuPress.used(form);
              hints.learned("menu");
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
          }
          if (menuOpen()) {
            if (menuPress.isSecondForm(form)) return true;
            menuPress.used(form);
            hints.learned("menu");
            closeMenu();
            return true;
          }
          // On Start and Held screens, Back always undoes in every remote layout.
          if (undoable() && !onStage()) {
            if (!menuPress.isSecondForm(form)) {
              menuPress.used(form);
              const dropped = presses?.drop();
              if (remoteBridge.waiting()) backs++;
              else if (!dropped && !inARow) undo();
            }
            return true;
          }
          if (onStage() && player()) {
            // One press does one thing. Dual-form remotes (e.g. BrowserBack + side button) count once.
            const second = menuPress.isSecondForm(form);
            backs++;
            if (second) return true;
            menuPress.used(form);
            lookBackBack?.();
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
      stop();
    });
  });
  function handleStartAgain() {
    void startAgain(() => {
      noUndo();
      pressedPlay = false;
      heldClosed = !deskPrivate();
      setHeldPicture(undefined);
      setPressedEarly(false);
      setSameTime(true);
      setCorner("on");
    });
  }
  const reviewClosedMessage = () => reviewRefusedKind() === "blocked"
    ? "The clips could not open. Clips open only on a private screen."
    : "The screen changed, so the clips were closed. Clips open only on a private screen.";
  const stoppedHeadline = () => {
    if (status() === "unsupported") return detail() ?? "Live Delay is unavailable on this setup.";
    if (detail()) return detail()!;
    const run = stoppedRun();
    if (run?.reason === "camera") {
      return run.neverStarted ? "The camera did not start." : "The camera stopped sending video.";
    }
    return "Live Delay stopped.";
  };
  const stoppedAction = (): { text: string; awake?: boolean } | undefined => {
    if (retryNote()) return { text: retryNote() };
    if (status() === "unsupported" && formatHelp()) return { text: formatHelp() };
    const run = stoppedRun();
    if (run?.reason === "camera" && run.camera.source === "direct" && !run.knownByPort) {
      const perm = run.permissionDenied ? permissionHelp(camera().catalog()?.system) : "";
      return {
        text: perm
          ? `${perm} Start again opens the start screen.`
          : "Start again opens the start screen so you can choose a camera.",
      };
    }
    if (awakeRefused() && (run?.reason === "screen" || run?.reason === "sleep")) {
      return {
        text: "Replay could not keep this screen on. Turn off screen blanking and sleep in the computer's settings.",
        awake: true,
      };
    }
    if (camera().stopFailed()) {
      return { text: "Could not confirm that the camera stopped. Try stopping it again." };
    }
    if (reviewRefused() && !review.closedOnTv()) {
      return { text: reviewClosedMessage() };
    }
    return undefined;
  };
  /** What somebody has to know while nothing runs. */
  const idleNotes = () => <>
    <Show when={idle() && reviewRefused() && !review.closedOnTv()}>
      <p class="rf-cap-alert" role="alert">
        <span class="rf-cap-alert-dot" aria-hidden="true" />
        <span>{reviewClosedMessage()}</span>
      </p>
    </Show>
    <Show when={deskPrivate() && idle() && review.closedOnTv()}><TvClipsNote open={openTvClipsSetting} /></Show>
    <Show when={deskPrivate() && idle() && review.libraryProblem()}>{problem =>
      <p class="max-w-prose text-sm text-media-text-secondary" data-rf-library-problem={problem()}>
        {libraryProblemMessage[problem()]}
      </p>
    }</Show>
    <Show when={awakeRefused() && status() === "identify"}>
      <p class="max-w-prose text-sm text-media-text-secondary" data-rf-awake-refused="true">
        Replay could not keep this screen on. Turn off screen blanking and sleep in the computer's settings.
      </p>
    </Show>
  </>;
  return (
    <Show
      when={!reviewing() || !idle()}
      fallback={
        <LibraryShell
          hints={hints}
          controller={review}
          source={props.host?.library}
          remoteSharePort={props.host?.remoteShare}
          remoteWay={remoteWay}
          onBack={backToCamera}
        />
      }
    >
    <main ref={stageKeys.attach} data-rf-keys={stageKeys.keys() ? "true" : undefined} class={props.contained ? "rf-capture absolute inset-0" : "rf-capture fixed inset-0"}>
      <div class="absolute inset-0" ref={host} />
      <Show when={holding()}><Rehearsal /></Show>
      <Show when={still()} keyed>{picture => picture}</Show>
      <div class="rf-live-room"><div class="rf-live" data-rf-live-host="true" data-fr="rf-live-inset" data-showing={liveState() === "showing" ? "true" : undefined}
        data-place={status() === "identify" ? "full" : corner() === "on" ? "corner" : "leaving"}
        data-receipt={receiptActive() ? "true" : undefined}>
        <div class="rf-live-picture" ref={liveHost} />
        <Show when={status() !== "identify" && liveState() === "showing"}><span class="rf-live-label">Live</span></Show>
      </div></div>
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
            remoteWay={remoteWay}
            openMenu={openMenu}
            startByKeys={stageKeys.pressed()}
            onChromeHiddenChange={setChromeHidden}
            starting={() => status() !== "playing"}
            picture={() => host.lastElementChild}
          />
        )}
      </Show>
      <Show when={onStage() && !receiptActive() && (clipsButton() || !!putAway())}>
        <div class="rf-stage-actions" data-rf-stage-actions="true" inert={chromeHidden() || menuOpen()}>
          <Show when={putAway()}>{now =>
            <button type="button" data-rf-live-toggle="true" class="rf-stage-action-btn" onClick={toggleLive}>{now() === "shown" ? "Hide live" : "Show live"}</button>}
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
      <Show when={!screenEmpty() && !onStage() && (
        (status() === "identify" && fullscreen() !== undefined) ||
        (deskPrivate() && (status() === "identify" || status() === "stopped" || status() === "unsupported" || !!camera().message())))
      }>
        <div class="rf-cap-top-actions">
          <Show when={(status() === "identify" || ended()) && canReview()}>
            <button type="button" class="rf-cap-fullscreen rf-num" data-rf-review-clips="true" disabled={camera().busy()} onClick={openReview}>
              Saved clips ({review.savedCount()})
            </button>
          </Show>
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
                  <button type="button" role="menuitem" class="rf-cap-more-item" data-rf-hints-again="true"
                    onClick={() => { setMoreMenuOpen(false); moreTrigger?.focus(); hints.again(); }}>Show the hints again</button>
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
      <Show when={(status() === "identify" && !screenEmpty()) || holding()}>
        <StartBar held={holding()} why={whyDark()} canStart={camera().canStart() && !switching()}
          start={event => hold("start", MAX_PLAY_MS, event)}
          last={delayFrom(settings.get("delaySeconds"))} same={event => hold("same", delayFrom(settings.get("delaySeconds"))!, event)}
          waited={noMoment() ? undefined : arriving() ? elapsed() : 0} latest={latest()} hints={hints} arriving={arriving()} sameTime={sameTime()}
          waiting={camera().fromObs() ? "No video is coming from OBS yet. Press Start Streaming there." : "Waiting for the camera"}
          pressed={pressedEarly()} play={play} stop={stopHere}
          camera={<CameraButton setup={camera()} open={openCamera} />}
          notes={<Show when={!holding()}>
            <CameraNeeds setup={camera()} windowOpen={cameraOpen()} />
            {idleNotes()}
          </Show>} />
      </Show>
      <Show when={ended()}>
        <div class="rf-start" data-fr="rf-capture-slate" data-rf-stopped="true" role="status">
          <div class="rf-start-foot">
            <div class="rf-start-notes">
              <p class="rf-start-stopped-title" data-rf-stopped-title="true">{stoppedHeadline()}</p>
              <Show when={stoppedAction()}>{line =>
                <p class="rf-start-stopped-note" role={retryNote() ? "alert" : undefined}
                  data-rf-awake-refused={line().awake ? "true" : undefined}>{line().text}</p>
              }</Show>
            </div>
            <div class="rf-start-bar" data-rf-row="true">
              <button type="button" class="rf-cap-btn rf-cap-btn--emphasis" data-rf-start-again="true" data-rf-first="true"
                disabled={switching()} onClick={handleStartAgain}>Start again</button>
              <Show when={canDirectRestart()}>
                <button type="button" class="rf-cap-btn rf-start-quiet" data-rf-choose-camera="true"
                  disabled={switching()} onClick={switchCamera}>Choose another camera</button>
              </Show>
              <Show when={camera().stopFailed()}>
                <button type="button" class="rf-cap-btn rf-start-quiet" onClick={camera().stop}>Retry stop</button>
              </Show>
            </div>
          </div>
        </div>
      </Show>
      <Show when={!onStage() && status() !== "identify" && !holding() && !ended()}>
        <div class="rf-capture-slate absolute inset-0 grid content-center-safe justify-items-center overflow-auto px-5 py-6 text-center sm:px-6 sm:py-8"
          data-fr="rf-capture-slate" inert={menuOpen()}
          data-frame={hadFrame() && status() === "warming" && !camera().reconnecting() ? "true" : undefined}
          role="status">
          <div class="rf-cap-setup grid w-full max-w-xl min-w-0 justify-items-center gap-8">
          <Switch>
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
                <button class="rf-cap-btn rf-cap-btn--quiet" data-rf-stop="true" data-rf-first={menuOpen() ? undefined : "true"} onClick={stopHere}>Stop</button>
              </div>
            </Match>
            <Match when={status() === "gesture"}>
              <button class="rf-cap-btn rf-cap-btn--emphasis" data-rf-first="true" onClick={resume}>{camera().audioLabel() ? "Play video" : "Play with sound"}</button>
            </Match>
            <Match when={status() === "parked"}>
              <div class="grid justify-items-center gap-3">
                <p class="text-2xl font-medium text-media-text">Camera is still live.</p>
                <p class="text-base text-media-text-secondary">Resume Live Delay when you are ready, or stop the camera.</p>
              </div>
              <div class="flex flex-wrap justify-center gap-3">
                <button class="rf-cap-btn rf-cap-btn--emphasis rf-num" data-rf-first="true" data-rf-go-on="true" disabled={switching()}
                  onClick={() => start(lastDelay() ?? MAX_PLAY_MS)}>Go on, {seconds(lastDelay() ?? MAX_PLAY_MS)} late</button>
                <button class="rf-cap-btn rf-cap-btn--quiet" disabled={switching()} onClick={stop}>
                  Stop camera
                </button>
              </div>
            </Match>
          </Switch>
          {idleNotes()}
          <Show when={canReview()}>
            <button class="rf-cap-btn rf-cap-btn--quiet rf-num" data-rf-review-clips="true" disabled={camera().busy()} onClick={openReview}>
              Saved clips ({review.savedCount()})
            </button>
          </Show>
          <Show when={canSwitch()}>
            <button class="rf-cap-btn" disabled={switching()} onClick={switchCamera}>Change camera</button>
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
      <Show when={deskPrivate() && settingsOpen()}>
        <StageWindow name="settings" label="Settings" close={closeSettings} opened={dialog => {
          // On the choice that is already set, so an OK too many changes nothing.
          if (settingsFromNote) dialog.querySelector<HTMLElement>('[data-rf-tv-clips] [aria-pressed="true"]')?.focus();
        }}>
          <Show when={settings.unreadable()}>
            <p class="rf-window-note" data-rf-settings-unreadable="true">Replay could not read what you chose before, so it starts with the normal settings. Save always keeps the last 6 seconds until you choose something else below.</p>
          </Show>
          <section aria-label="Live picture">
            <SettingSwitch label="Show the camera before the start" more="Replay then opens the camera with its window. Others never see this picture."
              on={liveBefore()} change={() => settings.set("liveBeforeStart", liveBefore() ? "off" : "on")} />
            <NotStored when={settings.notStored("liveBeforeStart")} />
            <SettingSwitch label="Keep the live picture in the corner" more="Otherwise it leaves a few seconds after the delayed video begins."
              on={settings.get("liveCorner") === "stay_up"} change={() => settings.set("liveCorner", settings.get("liveCorner") === "stay_up" ? "hide_10s" : "stay_up")} />
            <NotStored when={settings.notStored("liveCorner")} />
          </section>
          <SettingRows<AdjustSetting> label="Saving a clip on the TV" value={settings.get("adjustOnTv")} notStored={settings.notStored("adjustOnTv")}
            change={value => settings.set("adjustOnTv", value)}
            choices={[["on", "People can choose which part to save"], ["off", "Save always keeps the last 6 seconds"]]} />
          <SettingRows<RemoteButtonsSetting> label="Remote buttons (experimental)" value={settings.get("remoteButtons")} notStored={settings.notStored("remoteButtons")}
            change={value => settings.set("remoteButtons", value)}
            choices={[["as_now", "As now"], ["back_replays", "Back replays"], ["left_replays", "Left replays"]]} />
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
      <Show when={!screenEmpty()}><div class="rf-undo" data-rf-undo-place="true">
        <Show when={undoNote()}><p class="rf-undo-note" role="status" data-rf-undo-note="true">{undoNote()}</p></Show>
        <button type="button" class="rf-cap-btn rf-start-quiet rf-undo-button" data-rf-undo="true" data-on={undoable() ? "true" : undefined}
          disabled={!undoable()} inert={!undoable()} onClick={undo}>
          {onStage() && wayRules().undoInMenu ? "Undo (Up, Up, OK)" : "Undo"}
        </button>
      </div></Show>
      <Show when={keyHint()}><p class="rf-cap-keys" data-rf-key-hint="true">You do not need to press anything. OK stops Live Delay.</p></Show>
      <Show when={menuOpen()}>
        <LiveMenu
          hints={hints}
          remoteWay={remoteWay()}
          confirmStop={confirmStop()}
          onAskStop={() => setConfirmStop(true)}
          undoOffered={menuUndoOffered()}
          undoActive={() => Boolean(undoable())}
          onUndo={() => { closeMenu(); undo(); }}
          reveal={() => presses?.reveal(stageKeys.keys())}
          clipsNote={clipsNote()}
          live={putAway()}
          onLive={() => { toggleLive(); closeMenu(); }}
          onKeep={closeMenu}
          onClips={() => void clipsFromMenu()}
          onStop={stopFromMenu}
        />
      </Show>
      <Show when={camera().obsWaited() && (status() === "warming" || status() === "playing")}>
        <p role="status" class="rf-obs-waited" data-rf-obs-waited="true">OBS wants to send its video. To use it, stop Live Delay, then press Start Streaming in OBS again.</p>
      </Show>
      <SaveReceipt room={room} />
    </main>
    </Show>
  );
}
