import { batch, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import { isU64 } from "../../types/delayLoop";
import type { CapturePort } from "../../ipc/capture";
import type { CameraIdentity } from "../../lib/wakeRestart";
import type { CaptureDeviceDto, CaptureModeDto, CaptureReply, CaptureRequest, ProbeIssue, ProbeReply, U64 } from "../../types/capture";

type Catalog = Extract<CaptureReply, { kind: "devices" }>;
type Status = Extract<CaptureReply, { kind: "status" }>;
type Rejection = Extract<CaptureReply, { kind: "rejected" }>;
const rejection: Record<Rejection["reason"], string> = {
  denied: "Camera access was denied. Check your permissions.",
  stale_catalog: "The camera list changed. Check your choice and start again.",
  stale_run: "The camera or its connection changed. Close Replay and open it again.",
  device_unavailable: "The camera does not answer. Check its cable, then choose “Look for cameras again”.",
  unsupported_mode: "Live Delay cannot use this picture quality. Choose another one under “Change camera”.",
  unsupported_platform: "Camera capture is not available on this computer.",
  busy: "The camera is in use. Close the other app and try again.",
  unavailable: "Could not connect to the video source. Try again.",
};

const timing = "Live Delay cannot use this picture quality with your camera. Choose another quality or another camera.";
const advice: Record<ProbeIssue, string> = {
  frame_rate_drop: "The picture was not smooth during the test. Try brighter lighting or another camera.",
  gop_too_short: timing,
  gop_too_long: timing,
  stream_interrupted: "The camera disconnected during the test. Check its cable at both ends.",
  incompatible_stream: "Live Delay cannot use this kind of picture. Choose another picture quality, or use the video from OBS.",
  encoder_unavailable: "This computer cannot process the camera picture. Use the video from OBS instead.",
  hdmi_not_mirrored: "If you use a TV, set it to show the same picture as this computer and choose Fullscreen.",
};

// Never surface raw driver diagnostics, attempt reasons or the report as user-facing copy.
export function probeText(result: ProbeReply) {
  if (result.state === "running") return `Testing the camera, ${result.elapsed_secs} of ${result.target_secs} seconds.`;
  if (result.state === "failed") {
    const issue = result.issues.find(code => code !== "hdmi_not_mirrored") ?? result.issues[0];
    return issue ? advice[issue] : "The camera test did not succeed. Choose another picture quality or another camera.";
  }
  if (result.state !== "passed" && result.state !== "fallback") return "";
  const fps = result.measured_fps_x100 === null ? "" : ` at ${(result.measured_fps_x100 / 100).toFixed(1)} fps`;
  const verdict = `The camera works${fps}.` + (result.state === "passed" ? "" : " This computer has to work harder for it, so close programs that you do not need.");
  const mirror = result.hdmi_mirror_ready === false || result.issues.includes("hdmi_not_mirrored");
  return verdict + (mirror ? ` ${advice.hdmi_not_mirrored}` : "");
}

// Device descriptions and diagnostics may contain driver names or local paths.
export function cameraName(device: CaptureDeviceDto, index: number) {
  const name = device.name.trim();
  return !name || /\/dev\/|v4l2|ffmpeg|flv|[\xB7\u{2022}\u{2219}\u{2014}]|\bstation\b/iu.test(name) ? `Camera ${index + 1}` : name;
}
/** The names of a whole list. Two cameras with the same name get a number, in the order of the list. */
export function cameraNames(devices: readonly CaptureDeviceDto[]) {
  const names = devices.map(cameraName);
  return names.map((name, i) => names.indexOf(name) === names.lastIndexOf(name) ? name
    : `${name} (${names.slice(0, i + 1).filter(other => other === name).length})`);
}
function recommended(device: CaptureDeviceDto) {
  return device.modes.find(m => m.supported && m.width === 1920 && m.height === 1080 && m.fps_num === 30 * m.fps_den)
    ?? device.modes.find(m => m.supported);
}
function formatName(mode: CaptureModeDto, index: number) {
  switch (mode.pixel_format.toLowerCase()) {
    case "h264": return "H.264";
    case "mjpeg": return "MJPEG";
    case "uyvy422": return "Uncompressed UYVY";
    case "yuyv422": return "Uncompressed 4:2:2";
    case "nv12": return "Uncompressed 4:2:0";
    default: return `Format ${index + 1}`;
  }
}
export function modeName(mode: CaptureModeDto, modes: readonly CaptureModeDto[] = []) {
  const fps = Number((mode.fps_num / mode.fps_den).toFixed(2));
  const similar = modes.filter(m => m.height === mode.height && m.fps_num * mode.fps_den === mode.fps_num * m.fps_den);
  const size = similar.some(m => m.width !== mode.width) ? `${mode.width} x ${mode.height}` : `${mode.height}p`;
  const format = similar.length > 1 ? ` (${formatName(mode, similar.indexOf(mode))})` : "";
  const trial = mode.pixel_format === "auto" ? " (test it first)" : "";
  return `${size} at ${fps} fps${format}${trial}${mode.supported ? "" : ", not supported yet"}`;
}
function active(reply: Status) {
  return reply.state === "opening" || reply.state === "warming" || reply.state === "streaming" || reply.state === "lost";
}

/** Lives with DelayStage, not the Identify slate that unmounts when playback begins. */
export function createCameraSetup(port: CapturePort) {
  const [catalog, setCatalog] = createSignal<Catalog>();
  const [legacy, setLegacy] = createSignal(false);
  const [device, setDevice] = createSignal<CaptureDeviceDto>();
  const [mode, chooseMode] = createSignal<CaptureModeDto>();
  /** True until a person picks a picture quality. Then the recommended one is used. */
  const [automatic, setAutomatic] = createSignal(true);
  const [backup, chooseBackup] = createSignal(false);
  const [probe, setProbe] = createSignal<ProbeReply>();
  const probing = () => probe()?.state === "running";
  let probePoll: ReturnType<typeof setInterval> | undefined;
  let startingProbe: Promise<boolean> | undefined;
  const [busy, setBusy] = createSignal(false);
  const [message, setMessage] = createSignal("");
  const [status, setStatus] = createSignal<Status>();
  const [previewing, setPreviewing] = createSignal(false);
  const [running, setRunning] = createSignal(false);
  const reconnecting = () => status()?.state === "lost";
  const [stopFailed, setStopFailed] = createSignal(false);
  let owned: U64 | undefined;
  let releasing: Promise<boolean> | undefined;
  let closed = false, checking = false;
  /** False until the first search has ended. Then there is nothing to choose from yet. */
  const [searched, setSearched] = createSignal(false);
  /** One line of work for the camera. Everything in it runs one after the other and reads the state when it runs. */
  let line: Promise<unknown> | undefined;
  let closing: Promise<boolean> | undefined;
  /** Names the test that somebody still wants. */
  let wantedTest = 0;
  function inLine<T>(work: () => Promise<T>) {
    const turn = (line ?? Promise.resolve()).then(work);
    const end: Promise<unknown> = turn.catch(() => {}).then(() => { if (line === end) line = undefined; });
    line = end;
    return turn;
  }
  /** A press that needs the camera. It runs at once if nothing else uses it, and otherwise at its place in the line. */
  async function press(work: () => unknown) {
    const act = async () => { if (!locked()) await work(); };
    if (!line && !closing && !previewing()) return act();
    return inLine(async () => { if (await releasePreview()) await act(); });
  }

  const locked = () => closed || busy() || probing() || owned !== undefined || legacy();
  function chooseDevice(next?: CaptureDeviceDto) {
    batch(() => {
      setDevice(next);
      chooseMode(next && recommended(next));
      setAutomatic(true);
    });
  }
  function clearFeedback() {
    setProbe(undefined);
    setMessage("");
  }
  /** A camera, and with it not the video from OBS. */
  const selectDevice = (next?: CaptureDeviceDto) => press(() => {
    // The list was read again meanwhile, and this camera belongs to the one before it.
    if (next && !catalog()?.devices.includes(next)) return;
    clearFeedback();
    chooseBackup(false);
    chooseDevice(next);
  });
  /** Without a mode, the app picks the recommended one again. */
  const setMode = (next?: CaptureModeDto) => press(() => {
    const camera = device();
    // Another camera was chosen meanwhile, and this quality belongs to the one before it.
    if (next && !camera?.modes.includes(next)) return;
    clearFeedback();
    batch(() => {
      setAutomatic(!next);
      chooseMode(next ?? (camera && recommended(camera)));
    });
  });
  const setBackup = (next: boolean) => press(() => {
    clearFeedback();
    chooseBackup(next);
  });
  async function load() {
    setProbe(undefined);
    setCatalog(undefined);
    chooseBackup(false);
    chooseDevice();
    const reply = await port.step({ op: "list" });
    if (closed) return;
    if (reply.kind === "disabled") {
      setMessage("");
      setLegacy(true);
      return;
    }
    if (reply.kind !== "devices") {
      setMessage(reply.kind === "rejected" ? rejection[reply.reason] : rejection.unavailable);
      return;
    }
    setCatalog(reply);
    chooseDevice(reply.devices.find(recommended) ?? reply.devices[0]);
  }
  const refresh = () => press(async () => {
    // In one step, so the button that was pressed is not taken away and drawn again.
    const loading = batch(() => {
      setBusy(true);
      setMessage("");
      return load();
    });
    try { await loading; }
    catch { setMessage("The cameras could not be listed. Choose “Look for cameras again”."); }
    finally { batch(() => { setSearched(true); setBusy(false); }); }
  });
  function choice(): CaptureRequest & { op: "start" } | undefined {
    const list = catalog(), camera = device(), setting = mode();
    if (!list) return;
    if (backup()) {
      if (!list.obs_backup_available) return;
      return { op: "start", catalog_epoch: list.catalog_epoch, device_id: "", mode_id: "",
        audio_mode: "real_paired", source_kind: "obs_backup" };
    }
    if (!camera || !list.devices.includes(camera) || !setting?.supported || !camera.modes.includes(setting)) return;
    return { op: "start", catalog_epoch: list.catalog_epoch, device_id: camera.device_id, mode_id: setting.mode_id,
      audio_mode: "silent_synthetic", source_kind: "direct" };
  }
  /** What is chosen now, in a form that can be found again after the computer slept. */
  function identity(): CameraIdentity | undefined {
    if (legacy()) return { source: "legacy" };
    const chosen = choice();
    if (!chosen) return;
    return chosen.source_kind === "obs_backup" ? { source: "obs_backup" }
      : { source: "direct", device_id: chosen.device_id, mode_id: chosen.mode_id, name: device()!.name };
  }
  /** Start exactly this camera with exactly this setting. Never fall back to another one. */
  async function restore(wanted: CameraIdentity) {
    await refresh();
    if (closed || legacy() !== (wanted.source === "legacy")) return false;
    if (wanted.source === "legacy") return true;
    if (wanted.source === "obs_backup") {
      if (locked() || !catalog()?.obs_backup_available) return false;
      chooseBackup(true);
    } else {
      const same = catalog()?.devices.filter(d => d.device_id === wanted.device_id && d.name === wanted.name) ?? [];
      const setting = same[0]?.modes.find(m => m.mode_id === wanted.mode_id && m.supported);
      if (locked() || same.length !== 1 || !setting) return false;
      setDevice(same[0]);
      chooseMode(setting);
    }
    return start();
  }
  const canStart = () => !closed && !busy() && !probing() && !stopFailed() && (previewing() || (owned === undefined && !status())) && (legacy() || !!choice());
  const showProbe = () => !legacy() && choice()?.source_kind === "direct";
  function emptyMessage() {
    const list = catalog();
    if (!list || list.devices.length || backup()) return "";
    return list.obs_backup_available
      ? "Plug in a camera and choose “Look for cameras again”, or choose the video from OBS under “Change camera”."
      : "Plug in a camera and choose “Look for cameras again”.";
  }
  /** The one line about the camera on the start screen. It only names a camera that can be started. */
  function cameraLine(): string {
    if (legacy()) return "Video from OBS";
    if (!catalog()) return busy() || !message() ? "Looking for cameras" : "No camera is ready";
    if (backup()) return "Video from OBS";
    const camera = device();
    if (!camera) return "No camera was found";
    const devices = catalog()!.devices, name = cameraNames(devices)[devices.indexOf(camera)];
    if (probing()) return `${name}, the camera test is still running`;
    return choice() ? `${name}, without sound` : `Live Delay cannot use ${name}`;
  }
  /** Someone has to act before a camera can start. */
  const searchHelps = () => !legacy() && !backup() && !probing() && !stopFailed() &&
    (searching() || (!busy() && (!!message() || (!!catalog() && !choice()))));
  /** Looking again, after a first search. The button stays, so nobody loses their place. */
  const searching = () => searched() && busy() && !catalog();
  /** Whatever could not be stopped before. Without this, Start would stay locked. */
  const stopAgain = () => probing() ? cancelProbe() : releasePreview();
  function audioLabel() {
    const audio = status()?.audio_provenance ?? choice()?.audio_mode;
    return audio === "silent_synthetic" ? "No camera audio" : "";
  }
  async function stopOwned(request: Extract<CaptureRequest, { op: "stop" | "probe_cancel" }>) {
    if (stopFailed()) setMessage("");
    setStopFailed(false);
    for (let attempt = 0; attempt < 2; attempt++) {
      if (attempt) await new Promise(resolve => setTimeout(resolve, 150));
      try {
        const reply = await port.step(request);
        const ended = request.op === "stop"
          ? reply.kind === "status" && (reply.state === "idle" || (reply.state === "stopped" && reply.run_id === request.run_id))
          : reply.kind === "probe" && (reply.state === "idle" || (reply.state !== "running" && reply.probe_id === request.probe_id));
        if (ended || reply.kind === "disabled" || (reply.kind === "rejected" && reply.reason === "stale_run")) {
          if (request.op === "probe_cancel") {
            setProbe(undefined);
            if (reply.kind === "disabled") setLegacy(true);
          } else {
            owned = undefined;
            setStatus(undefined);
            setRunning(false);
          }
          return true;
        }
        if (reply.kind !== "rejected" || (reply.reason !== "busy" && reply.reason !== "unavailable")) break;
      } catch { /* Retry only the ID returned by our own start. */ }
    }
    setStopFailed(true);
    setMessage(request.op === "probe_cancel" ? "It is not certain that the camera test stopped. Try to stop it again."
      : "Could not confirm that the camera stopped. Try stopping it again.");
    return false;
  }
  function release() {
    if (releasing) return releasing;
    // Do not let Switch camera replace this controller before a late start can release its ID.
    if (startingProbe) return startingProbe.then(cancelProbe);
    if (owned === undefined) return cancelProbe();
    releasing = stopOwned({ op: "stop", run_id: owned }).finally(() => { releasing = undefined; });
    return releasing;
  }
  function stopPolling() {
    clearInterval(probePoll);
    probePoll = undefined;
  }
  function cancelProbe() {
    const id = probe()?.probe_id;
    if (!probing() || !isU64(id)) return Promise.resolve(true);
    if (releasing) return releasing;
    stopPolling();
    setBusy(true);
    releasing = stopOwned({ op: "probe_cancel", probe_id: id }).finally(() => {
      releasing = undefined;
      setBusy(false);
    });
    return releasing;
  }
  /** Also a test that is only just starting, or that still waits for its turn. */
  function stopTest() {
    wantedTest++;
    return startingProbe ? startingProbe.then(cancelProbe) : cancelProbe();
  }
  async function pollProbe() {
    let deadline: ReturnType<typeof setTimeout> | undefined;
    try {
      return await Promise.race([
        port.step({ op: "probe_status" }),
        new Promise<null>(resolve => { deadline = setTimeout(() => resolve(null), 5000); }),
      ]);
    } catch { return undefined; }
    finally { clearTimeout(deadline); }
  }
  function watchProbe(id: U64) {
    let pending = false, missed = false;
    const timer = setInterval(async () => {
      if (pending) return;
      pending = true;
      const reply = await pollProbe();
      pending = false;
      // A cancelled check may still have one reply in flight. Never adopt a successor.
      if (probePoll !== timer) return;
      if (reply?.kind === "disabled" || (reply?.kind === "probe" && reply.state === "idle")) {
        stopPolling();
        setProbe(undefined);
        if (reply.kind === "disabled") setLegacy(true);
        else setMessage("The camera test ended without a result. Try again.");
        return;
      }
      if (reply?.kind === "probe" && reply.probe_id === id) {
        missed = false;
        if (reply.state !== "running") stopPolling();
        setProbe(reply.state === "cancelled" ? undefined : reply);
        return;
      }
      if (!missed && (reply === undefined || (reply?.kind === "rejected" && (reply.reason === "busy" || reply.reason === "unavailable")))) {
        missed = true;
        return;
      }
      setMessage("The camera test could not be confirmed. Try again.");
      await cancelProbe();
    }, 1000);
    probePoll = timer;
  }
  async function startProbe() {
    const test = ++wantedTest;
    let started = false;
    await press(async () => { if (test === wantedTest) started = await runProbe(); });
    return started;
  }
  async function runProbe() {
    const request = choice();
    if (!canStart() || legacy() || request?.source_kind !== "direct") return false;
    setBusy(true);
    clearFeedback();
    startingProbe = beginProbe(request);
    try { return await startingProbe; }
    finally {
      startingProbe = undefined;
      setBusy(false);
    }
  }
  async function beginProbe({ catalog_epoch, device_id, mode_id }: Extract<CaptureRequest, { op: "start" }>) {
    try {
      const reply = await port.step({ op: "probe_start", catalog_epoch, device_id, mode_id, duration_secs: 60 });
      if (reply.kind === "disabled") {
        setLegacy(true);
        return false;
      }
      if (reply.kind === "rejected") {
        setMessage(rejection[reply.reason]);
        if (!closed && reply.reason === "stale_catalog") await load();
        return false;
      }
      if (reply.kind !== "probe" || !isU64(reply.probe_id) || reply.state === "idle") {
        setMessage(rejection.unavailable);
        return false;
      }
      setProbe(reply);
      if (closed) return false;
      if (reply.state === "running") watchProbe(reply.probe_id);
      return true;
    } catch {
      setMessage(rejection.unavailable);
      return false;
    }
  }
  const startPreview = () => inLine(async () =>
    !previewing() && choice()?.source_kind === "direct" && !message() && start(true));
  // A preview is an owned capture, not a second device lease. Only an explicit
  // handoff may keep that run alive when setup leaves the screen.
  function takePreview() {
    if (!previewing() || !canStart()) return false;
    setPreviewing(false);
    return true;
  }
  function releasePreview(lost = false): Promise<boolean> {
    if (!previewing() && !(stopFailed() && owned !== undefined)) return closing ?? releasing ?? Promise.resolve(true);
    closing = closePreview(lost).finally(() => { closing = undefined; });
    return closing;
  }
  async function closePreview(lost: boolean) {
    batch(() => { setBusy(true); setPreviewing(false); });
    const released = await release();
    batch(() => {
      if (released) {
        setStatus(undefined);
        if (lost) setMessage("The camera stopped. Check its cable at both ends, then choose “Look for cameras again”.");
      }
      setBusy(false);
    });
    return released;
  }
  async function start(preview = false) {
    if (!canStart() || previewing()) return false;
    if (legacy()) return true;
    const request = choice()!;
    setBusy(true);
    if (!preview) clearFeedback();
    try {
      const reply = await port.step(request);
      if (reply.kind === "rejected") {
        setMessage(rejection[reply.reason]);
        // Refresh the choices, never replay the user's click against a new catalog.
        if (!closed && reply.reason === "stale_catalog") await load();
        return false;
      }
      if (reply.kind !== "status" || !isU64(reply.run_id) || reply.source_kind !== request.source_kind) {
        setMessage(rejection.unavailable);
        return false;
      }
      if (!active(reply)) {
        setMessage(rejection.device_unavailable);
        return false;
      }
      owned = reply.run_id;
      if (closed) {
        await release();
        return false;
      }
      setStatus(reply);
      setRunning(true);
      setPreviewing(preview);
      return true;
    } catch {
      setMessage(rejection.unavailable);
      return false;
    } finally { setBusy(false); }
  }
  async function check() {
    if (closed || checking || owned === undefined) return true;
    const checkingRun = owned;
    checking = true;
    try {
      const reply = await port.step({ op: "status" });
      if (closed || owned !== checkingRun || releasing) return true;
      if (reply.kind === "status" && reply.run_id === owned && reply.state === "stopped") {
        owned = undefined;
        setStatus(reply);
        setRunning(false);
        setMessage("Video stopped. Check the connection and choose a camera again.");
        return false;
      }
      if (reply.kind !== "status" || reply.run_id !== owned || reply.source_kind !== status()?.source_kind || !active(reply)) {
        setRunning(false);
        setMessage("Video disconnected. Check the connection, then start again.");
        return false;
      }
      setStatus(reply);
      return true;
    } catch {
      if (owned !== checkingRun || releasing) return true;
      if (!closed) {
        setRunning(false);
        setMessage("Could not check the video connection.");
      }
      return closed;
    } finally { checking = false; }
  }
  function stop() {
    closed = true;
    setPreviewing(false);
    setRunning(false);
    return release();
  }
  return { catalog, legacy, device, selectDevice, mode, setMode, automatic, line: cameraLine, searchHelps, searched, searching, stopAgain, backup, setBackup, busy, message,
    canStart, emptyMessage, audioLabel, refresh, start, check, stop, reconnecting, stopFailed, running,
    showProbe, probe, probing, startProbe, cancelProbe, stopTest, choice, identity, restore, startPreview, takePreview, releasePreview, previewing };
}

const failure: Record<ProbeIssue, readonly [label: string, fix: string]> = {
  frame_rate_drop: ["The picture was not smooth", "Try brighter lighting or another camera."],
  gop_too_short: ["This picture quality does not work", "Choose another quality or another camera."],
  gop_too_long: ["This picture quality does not work", "Choose another quality or another camera."],
  stream_interrupted: ["The camera disconnected", "Check its cable at both ends."],
  incompatible_stream: ["This kind of picture does not work", "Choose another picture quality, or use the video from OBS."],
  encoder_unavailable: ["This computer cannot use the camera", "Use the video from OBS instead."],
  hdmi_not_mirrored: ["The test did not succeed", "Choose another quality or another camera."],
};

function CopyDetails(props: { report: string }) {
  const [label, setLabel] = createSignal("Copy details");
  let reset: ReturnType<typeof setTimeout> | undefined;
  let closed = false;
  onCleanup(() => { closed = true; clearTimeout(reset); });
  async function copy() {
    try {
      await navigator.clipboard.writeText(props.report);
      setLabel("Copied");
    } catch { setLabel("Clipboard unavailable"); }
    clearTimeout(reset);
    if (!closed) reset = setTimeout(() => setLabel("Copy details"), 2500);
  }
  return <button type="button" class="rf-cap-link" onClick={copy} aria-live="polite">{label()}</button>;
}

function CloseGlyph() {
  return (
    <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8"
      stroke-linecap="round" aria-hidden="true">
      <path d="M4 4l8 8M12 4l-8 8" />
    </svg>
  );
}

function RetryGlyph() {
  return (
    <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8"
      stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
      <path d="M13 8a5 5 0 1 1-1.6-3.7M13 3v3h-3" />
    </svg>
  );
}

export function AudioMutedGlyph() {
  return (
    <svg class="rf-cap-meta-icon" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6"
      stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
      <path d="M8.5 3.2L5.2 6H2.8a.8.8 0 0 0-.8.8v2.4a.8.8 0 0 0 .8.8h2.4l3.3 2.8V3.2z" />
      <path d="M11.3 6.2l3 3.6M14.3 6.2l-3 3.6" />
    </svg>
  );
}

function CameraGlyph() {
  return (
    <svg class="rf-cap-camera-icon" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5"
      stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
      <rect x="1.8" y="4.4" width="8.8" height="7.2" rx="1.4" />
      <path d="M10.6 7.2l3.6-2v5.6l-3.6-2" />
    </svg>
  );
}

function probeFailureIssue(result: ProbeReply | undefined): ProbeIssue | undefined {
  const issues = result?.issues ?? [];
  return issues.find(code => code !== "hdmi_not_mirrored");
}

function CheckCamera(props: {
  setup: ReturnType<typeof createCameraSetup>;
  pending: () => "starting" | "stopping" | undefined;
  setPending: (next?: "starting" | "stopping") => void;
}) {
  const setup = props.setup;
  let armedAt = 0;

  const view = () => {
    const state = setup.probe()?.state;
    if (state === "running") return props.pending() === "stopping" ? "stopping" : "running";
    if (props.pending() === "starting") return "starting";
    if (state === "passed" || state === "fallback") return "ready";
    return state === "failed" ? "failed" : "idle";
  };

  const label = () => {
    const result = setup.probe();
    switch (view()) {
      case "starting": return "Starting the test";
      case "running": return `Testing, ${result!.elapsed_secs} of ${result!.target_secs} seconds`;
      case "stopping": return "Stopping the test";
      case "ready": return result!.measured_fps_x100 === null
        ? "The camera works"
        : `The camera works (${(result!.measured_fps_x100 / 100).toFixed(1)} fps)`;
      case "failed": {
        const issue = probeFailureIssue(result);
        return issue ? failure[issue][0] : "The test did not succeed";
      }
      default: return "Test the camera";
    }
  };

  const fill = () => {
    const result = setup.probe();
    if (result?.state !== "running" || result.target_secs <= 0) return 0;
    return Math.max(0, Math.min(1, result.elapsed_secs / result.target_secs));
  };

  async function press() {
    if (props.pending()) return;
    if (setup.probing()) {
      if (performance.now() - armedAt < 600) return;
      props.setPending("stopping");
      try { await setup.cancelProbe(); } finally { props.setPending(); }
      return;
    }
    props.setPending("starting");
    try { await setup.startProbe(); } finally {
      armedAt = performance.now();
      props.setPending();
    }
  }

  const spoken = () => {
    const result = setup.probe();
    return result && result.state !== "running" ? probeText(result) : "";
  };

  return <>
    <button
      type="button"
      class="rf-cap-btn rf-cap-check rf-num"
      data-rf-camera-check="true"
      data-view={view()}
      data-rf-probe-fill={fill().toFixed(3)}
      style={{ "--p": fill() }}
      onClick={press}
      aria-label={view() === "running"
        ? `Stop the camera test. ${label()}`
        : view() === "ready" || view() === "failed"
          ? `${spoken()} Test again`
          : undefined}
    >
      <span class="rf-cap-check-lead" aria-hidden="true">
        <Show when={view() === "ready" || view() === "failed"} fallback={
          <svg class="rf-cap-check-ring" viewBox="0 0 16 16">
            <circle cx="8" cy="8" r="6" />
            <path d="M8 2a6 6 0 0 1 6 6" />
          </svg>
        }>
          <span class="rf-cap-check-dot" />
        </Show>
      </span>
      <span class="rf-cap-check-label">{label()}</span>
      <span class="rf-cap-check-trail" aria-hidden="true">
        <Show when={view() === "running"}><CloseGlyph /></Show>
        <Show when={view() === "failed"}><RetryGlyph /></Show>
      </span>
    </button>
    <Show when={view() === "running"}>
      <span
        class="sr-only"
        role="progressbar"
        aria-label="Camera test progress"
        aria-valuemin={0}
        aria-valuemax={setup.probe()?.target_secs ?? 60}
        aria-valuenow={setup.probe()?.elapsed_secs ?? 0}
      />
    </Show>
    <p class="sr-only" role="status" aria-live="polite">{spoken()}</p>
  </>;
}

function SelectChevron() {
  return (
    <svg class="rf-cap-select-chevron" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.8"
      stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
      <path d="M6 8l4 4 4-4" />
    </svg>
  );
}

type Setup = ReturnType<typeof createCameraSetup>;

/** The camera on the start screen: what Start will use, and the way to change it. */
export function CameraLine(props: { setup: Setup; open: () => void; windowOpen: boolean }) {
  const setup = props.setup;
  const help = () => setup.backup() && setup.catalog()
    ? "Press Start Live Delay, then press Start Streaming in OBS. Sound from OBS is included."
    : setup.message() ? "" : setup.emptyMessage();
  return (
    <div class="rf-cap-camera" data-rf-camera="true">
      <div class="rf-cap-camera-row">
        <span class="rf-cap-camera-name">
          <CameraGlyph />
          <span data-rf-camera-line="true">{setup.line()}</span>
        </span>
        <Show when={setup.searchHelps()}>
          <button type="button" class="rf-cap-btn rf-cap-camera-btn" data-rf-camera-search="true"
            aria-disabled={setup.searching()} onClick={setup.refresh}>Look for cameras again</button>
        </Show>
        <Show when={!setup.legacy()}>
          <button type="button" class="rf-cap-btn rf-cap-camera-btn" data-rf-change-camera="true"
            disabled={!setup.searched()} onClick={() => props.open()}>Change camera</button>
        </Show>
      </div>
      <Show when={help()}><p class="rf-cap-camera-help" data-rf-camera-help="true">{help()}</p></Show>
      <Show when={!props.windowOpen}><CameraTrouble setup={setup} /></Show>
    </div>
  );
}

function CameraTrouble(props: { setup: Setup }) {
  return <>
    <Show when={props.setup.message()}>
      <p class="rf-cap-alert text-sm" role="alert">
        <span class="rf-cap-alert-dot" aria-hidden="true" />
        <span>{props.setup.message()}</span>
      </p>
    </Show>
    <Show when={props.setup.stopFailed()}>
      <button type="button" class="rf-cap-btn rf-cap-camera-btn" data-rf-stop-again="true" onClick={() => void props.setup.stopAgain()}>Retry stop</button>
    </Show>
  </>;
}

/**
 * Everything about the camera that nobody needs before starting. The picture before the start goes on behind this
 * window until something here needs the camera. The lists stay switched on meanwhile, so a remote keeps its place.
 */
export function CameraChoices(props: { setup: Setup }) {
  const setup = props.setup;
  const [probePending, setProbePending] = createSignal<"starting" | "stopping">();
  const devices = () => setup.catalog()?.devices ?? [];
  const names = createMemo(() => cameraNames(devices()));
  const suggested = createMemo(() => {
    const camera = setup.device();
    return camera && recommended(camera);
  });
  const locked = () => setup.probing() || !!probePending();
  function pickSource(index: number) {
    // Without a camera, the first entry says so. Otherwise a list with only OBS in it could not be chosen from.
    if (index >= Math.max(1, devices().length)) return void setup.setBackup(true);
    void setup.selectDevice(devices()[index]);
  }
  const result = () => {
    const probe = setup.showProbe() ? setup.probe() : undefined;
    if (probe?.state === "failed") {
      const issue = probeFailureIssue(probe);
      return issue ? failure[issue][1] : "Choose another picture quality or another camera.";
    }
    if (probe?.state !== "passed" && probe?.state !== "fallback") return "";
    if (probe.hdmi_mirror_ready === false || probe.issues.includes("hdmi_not_mirrored")) return advice.hdmi_not_mirrored;
    return probe.state === "fallback" ? "This computer has to work harder for this camera, so close programs that you do not need." : "";
  };
  return <>
    <section>
      <h3 id="rf-camera-source">Where the picture comes from</h3>
      <Show when={devices().length || setup.catalog()?.obs_backup_available} fallback={
        <p class="rf-window-note">{setup.catalog() ? "No camera was found." : setup.busy() ? "Looking for cameras" : "No camera is ready."}</p>
      }>
        <div class="rf-cap-select-wrap">
          <select class="rf-cap-select" disabled={locked()} aria-labelledby="rf-camera-source" data-rf-camera-source="true"
            onChange={event => pickSource(event.currentTarget.selectedIndex)}>
            <For each={devices()}>{(item, i) =>
              <option selected={!setup.backup() && item === setup.device()}>{names()[i()]}</option>}
            </For>
            <Show when={!devices().length}><option selected={!setup.backup()}>No camera was found</option></Show>
            <Show when={setup.catalog()?.obs_backup_available}>
              <option selected={setup.backup()} data-rf-obs-stream="true">Video from OBS</option>
            </Show>
          </select>
          <SelectChevron />
        </div>
        <Show when={setup.backup()}>
          <p class="rf-window-note">Press Start Live Delay, then press Start Streaming in OBS. Sound from OBS is included.</p>
        </Show>
      </Show>
      <Show when={!devices().length && setup.catalog()}>
        <p class="rf-window-note">Plug in a camera and choose “Look for cameras again”.</p>
      </Show>
    </section>
    <Show when={!setup.backup() && setup.device()}>{camera =>
      <section>
        <h3 id="rf-camera-quality">Picture quality</h3>
        <Show when={suggested()} fallback={<p class="rf-window-note">Live Delay cannot use this camera. Choose another one.</p>}>{auto =>
          <div class="rf-cap-select-wrap">
            <select class="rf-cap-select" disabled={locked()} aria-labelledby="rf-camera-quality" data-rf-camera-quality="true"
              onChange={event => void setup.setMode(camera().modes[event.currentTarget.selectedIndex - 1])}>
              <option selected={setup.automatic()}>Automatic, now {modeName(auto(), camera().modes)}</option>
              <For each={camera().modes}>{item =>
                <option disabled={!item.supported} selected={!setup.automatic() && item === setup.mode()}>{modeName(item, camera().modes)}</option>}
              </For>
            </select>
            <SelectChevron />
          </div>}
        </Show>
      </section>}
    </Show>
    <section>
      <Show when={setup.showProbe()}>
        <h3>Test this camera</h3>
        <p class="rf-window-note">The test takes one minute and shows whether the picture stays smooth. You can start without it. Closing this window stops the test.</p>
        <CheckCamera setup={setup} pending={probePending} setPending={setProbePending} />
        <Show when={result()}><p class="rf-window-note" data-rf-camera-result="true">{result()}</p></Show>
        <Show when={setup.probe()?.state === "failed" && setup.probe()?.report_json}>{report => <CopyDetails report={report()} />}</Show>
      </Show>
      <button type="button" class="rf-cap-btn rf-window-wide" data-rf-camera-search="true"
        disabled={locked()} aria-disabled={setup.searching()} onClick={setup.refresh}>
        {setup.searching() ? "Looking for cameras" : "Look for cameras again"}
      </button>
      <CameraTrouble setup={setup} />
    </section>
  </>;
}
