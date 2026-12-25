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
  stale_run: "The video source changed. Restart the app to check it.",
  device_unavailable: "The camera is unavailable. Check the connection and refresh.",
  unsupported_mode: "Choose another video setting.",
  unsupported_platform: "Camera capture is not available on this computer.",
  busy: "The camera is in use. Close the other app and try again.",
  unavailable: "Could not connect to the video source. Try again.",
};

const timing = "Camera keyframe timing did not match Live Delay. Try another setting or camera.";
const advice: Record<ProbeIssue, string> = {
  frame_rate_drop: "Frame rate dropped during the check. Try brighter lighting or another camera.",
  gop_too_short: timing,
  gop_too_long: timing,
  stream_interrupted: "Camera disconnected during the check. Check the USB cable.",
  incompatible_stream: "Camera video format was incompatible. Try another setting or OBS backup.",
  encoder_unavailable: "No working video encoder was found on this computer.",
  hdmi_not_mirrored: "Using a TV? Mirror the room TV and go fullscreen to verify it.",
};

// Never surface raw driver diagnostics, attempt reasons or the report as user-facing copy.
export function probeText(result: ProbeReply) {
  if (result.state === "running") return `Checking camera (${result.elapsed_secs} of ${result.target_secs} seconds)`;
  if (result.state === "failed") {
    const issue = result.issues.find(code => code !== "hdmi_not_mirrored") ?? result.issues[0];
    return issue ? advice[issue] : "Camera check failed. Try another setting or camera.";
  }
  if (result.state !== "passed" && result.state !== "fallback") return "";
  const verdict = result.state === "passed" ? "Camera ready" : "Camera works with backup software video";
  const fps = result.measured_fps_x100 === null ? "" : ` (${(result.measured_fps_x100 / 100).toFixed(1)} fps)`;
  const mirror = result.hdmi_mirror_ready === false || result.issues.includes("hdmi_not_mirrored");
  return verdict + fps + (mirror ? `. ${advice.hdmi_not_mirrored}` : "");
}

// Device descriptions and diagnostics may contain driver names or local paths.
export function cameraName(device: CaptureDeviceDto, index: number) {
  const name = device.name.trim();
  return !name || /\/dev\/|v4l2|ffmpeg|flv|[\xB7\u{2022}\u{2219}\u{2014}]|\bstation\b/iu.test(name) ? `Camera ${index + 1}` : name;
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
  const trial = mode.pixel_format === "auto" ? " (try with Check camera)" : "";
  return `${size} ${fps} fps${format}${trial}${mode.supported ? "" : " not supported yet"}`;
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

  const locked = () => closed || busy() || probing() || owned !== undefined || legacy();
  function chooseDevice(next?: CaptureDeviceDto) {
    setDevice(next);
    chooseMode(next && recommended(next));
  }
  function clearFeedback() {
    setProbe(undefined);
    setMessage("");
  }
  async function selectDevice(next?: CaptureDeviceDto) {
    if (previewing() && !await releasePreview()) return;
    if (locked()) return;
    clearFeedback();
    chooseDevice(next);
  }
  async function setMode(next?: CaptureModeDto) {
    if (previewing() && !await releasePreview()) return;
    if (locked()) return;
    clearFeedback();
    chooseMode(next);
  }
  async function setBackup(next: boolean) {
    if (previewing() && !await releasePreview()) return;
    if (locked()) return;
    clearFeedback();
    chooseBackup(next);
  }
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
  async function refresh() {
    if (previewing() && !await releasePreview()) return;
    if (locked()) return;
    setBusy(true);
    setMessage("");
    try { await load(); }
    catch { setMessage("Could not check for cameras. Refresh to try again."); }
    finally { setBusy(false); }
  }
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
      ? "No USB camera found. Plug in a webcam or capture card, refresh, or use OBS backup."
      : "No USB camera found. Plug in a webcam or capture card and refresh.";
  }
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
    setMessage(request.op === "probe_cancel" ? "Could not confirm the check stopped. Try cancelling again."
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
        else setMessage("Camera check ended without a result. Try again.");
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
      setMessage("Could not confirm the camera check. Try again.");
      await cancelProbe();
    }, 1000);
    probePoll = timer;
  }
  async function startProbe() {
    if (previewing() && !await releasePreview()) return false;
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
  async function startPreview() {
    if (previewing() || choice()?.source_kind !== "direct" || message()) return false;
    return start(true);
  }
  // A preview is an owned capture, not a second device lease. Only an explicit
  // handoff may keep that run alive when setup leaves the screen.
  function takePreview() {
    if (!previewing() || !canStart()) return false;
    setPreviewing(false);
    return true;
  }
  async function releasePreview(lost = false) {
    if (!previewing() && !(stopFailed() && owned !== undefined)) return releasing ?? true;
    batch(() => { setBusy(true); setPreviewing(false); });
    const released = await release();
    batch(() => {
      if (released) {
        setStatus(undefined);
        if (lost) setMessage("Camera stopped");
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
        setMessage("Video disconnected. Check the connection and restart the app.");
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
  return { catalog, legacy, device, selectDevice, mode, setMode, backup, setBackup, busy, message,
    canStart, emptyMessage, audioLabel, refresh, start, check, stop, reconnecting, stopFailed, running,
    showProbe, probe, probing, startProbe, cancelProbe, choice, identity, restore, startPreview, takePreview, releasePreview, previewing };
}

const failure: Record<ProbeIssue, readonly [label: string, fix: string]> = {
  frame_rate_drop: ["Frame rate dropped", "Try brighter lighting or another camera."],
  gop_too_short: ["Timing mismatch", "Try another setting or camera."],
  gop_too_long: ["Timing mismatch", "Try another setting or camera."],
  stream_interrupted: ["Camera disconnected", "Check the USB cable."],
  incompatible_stream: ["Format not supported", "Try another setting or OBS backup."],
  encoder_unavailable: ["No video encoder", "This computer cannot encode video."],
  hdmi_not_mirrored: ["Check failed, retry", "Try another setting or camera."],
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

function StreamGlyph() {
  return (
    <svg class="rf-cap-obs-icon" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.6"
      stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
      <circle cx="10" cy="10" r="1.6" fill="currentColor" stroke="none" />
      <path d="M6.8 6.8a4.5 4.5 0 0 0 0 6.4M13.2 6.8a4.5 4.5 0 0 1 0 6.4" />
      <path d="M4.2 4.2a8.2 8.2 0 0 0 0 11.6M15.8 4.2a8.2 8.2 0 0 1 0 11.6" />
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
      case "starting": return "Starting check";
      case "running": return `Checking ${result!.elapsed_secs} / ${result!.target_secs}s`;
      case "stopping": return "Stopping";
      case "ready": return result!.measured_fps_x100 === null
        ? "Camera ready"
        : `Camera ready (${(result!.measured_fps_x100 / 100).toFixed(1)} fps)`;
      case "failed": {
        const issue = probeFailureIssue(result);
        return issue ? failure[issue][0] : "Check failed, retry";
      }
      default: return "Check camera (60s)";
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
        ? `Cancel camera check, ${label()}`
        : view() === "ready" || view() === "failed"
          ? `${spoken()} Check again`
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
        aria-label="Camera check progress"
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

export function CameraSetup(props: { setup: ReturnType<typeof createCameraSetup> }) {
  const setup = props.setup;
  const [probePending, setProbePending] = createSignal<"starting" | "stopping">();
  const suggested = createMemo(() => {
    const camera = setup.device();
    return camera && recommended(camera);
  });
  return (
    <Show when={!setup.legacy()}>
      <fieldset disabled={setup.busy()} class="grid w-full max-w-xl min-w-0 gap-4 border-0 p-0 text-left text-base">
        <div class="flex items-center justify-between gap-2">
          <Show
            when={setup.catalog()?.obs_backup_available}
            fallback={<h2 class="text-base font-semibold text-media-text">Pick a camera</h2>}
          >
            <div class="rf-cap-seg" role="group" aria-label="Video source">
              <button
                type="button"
                disabled={setup.probing()}
                aria-pressed={!setup.backup()}
                onClick={() => setup.setBackup(false)}
              >
                Camera
              </button>
              <button
                type="button"
                disabled={setup.probing()}
                aria-pressed={setup.backup()}
                data-rf-obs-stream="true"
                onClick={() => setup.setBackup(true)}
              >
                OBS stream
              </button>
            </div>
          </Show>
          <Show when={!setup.backup()}>
            <button type="button" class="rf-cap-btn rf-cap-btn--quiet rf-cap-refresh" disabled={setup.probing()} onClick={setup.refresh}>
              {setup.busy() && !setup.probing() && !probePending() ? (setup.catalog() ? "Connecting…" : "Checking…") : "Refresh"}
            </button>
          </Show>
        </div>
        <Show when={setup.catalog()}>{list => (
          <div class="rf-cap-source-slot">
            <Show when={!setup.backup()} fallback={
              <div class="rf-cap-obs-panel" data-rf-obs-panel="true">
                <StreamGlyph />
                <div class="grid gap-1 text-left">
                  <p class="text-base font-medium text-media-text">OBS Studio stream</p>
                  <p class="text-sm text-media-text-secondary">
                    Start the delay below, then start streaming in OBS. Camera audio from OBS is included.
                  </p>
                </div>
              </div>
            }>
              <Show when={setup.device()} fallback={
                <div class="rf-cap-obs-panel">
                  <p class="text-sm text-media-text-secondary">{setup.emptyMessage()}</p>
                </div>
              }>{camera => (
                <div class="grid min-w-0 gap-3">
                  <div class="grid min-w-0 gap-3 sm:grid-cols-2">
                    <div class="rf-cap-select-wrap">
                      <select class="rf-cap-select" disabled={setup.probing()} aria-label="Camera"
                        onChange={event => setup.selectDevice(list().devices[event.currentTarget.selectedIndex])}>
                        <For each={list().devices}>{(item, i) => <option selected={item === camera()}>{cameraName(item, i())}</option>}</For>
                      </select>
                      <SelectChevron />
                    </div>
                    <Show when={suggested()}>
                      <div class="rf-cap-select-wrap">
                        <select class="rf-cap-select" disabled={setup.probing()} aria-label="Video setting"
                          onChange={event => setup.setMode(camera().modes[event.currentTarget.selectedIndex])}>
                          <For each={camera().modes}>{item =>
                            <option disabled={!item.supported} selected={item === setup.mode()}>
                              {modeName(item, camera().modes)}{item === suggested() && item.pixel_format !== "auto" ? " (recommended)" : ""}
                            </option>}
                          </For>
                        </select>
                        <SelectChevron />
                      </div>
                    </Show>
                  </div>
                  <div class="grid min-w-0 items-center gap-3 sm:grid-cols-2">
                    <div class="rf-cap-status">
                      {(() => {
                        const result = setup.showProbe() ? setup.probe() : undefined;
                        if (result?.state === "failed") {
                          const issue = probeFailureIssue(result);
                          const fix = issue ? failure[issue][1] : "Try another setting or camera.";
                          return <>
                            <span>{fix}</span>
                            <Show when={result.report_json !== null}>
                              <CopyDetails report={result.report_json!} />
                            </Show>
                          </>;
                        }
                        if (result && (result.state === "passed" || result.state === "fallback")) {
                          const mirrorWarn = result.hdmi_mirror_ready === false || result.issues.includes("hdmi_not_mirrored");
                          if (mirrorWarn) return <span>Using a TV? Mirror it and go fullscreen.</span>;
                          if (result.state === "fallback") return <span>Software video in use</span>;
                        }
                        if (!suggested()) {
                          return <span>{camera().modes.length ? modeName(camera().modes[0]) : "No video settings found"}. Choose another camera or refresh.</span>;
                        }
                        const audio = setup.audioLabel();
                        return audio ? (
                          <span class="rf-cap-audio-chip">
                            <AudioMutedGlyph />
                            <span>{audio}</span>
                          </span>
                        ) : null;
                      })()}
                    </div>
                    <Show when={setup.showProbe()}>
                      <CheckCamera setup={setup} pending={probePending} setPending={setProbePending} />
                    </Show>
                  </div>
                </div>
              )}</Show>
            </Show>
          </div>
        )}</Show>
        <Show when={setup.stopFailed() && !setup.probing()}>
          <button type="button" class="rf-cap-btn" onClick={() => setup.releasePreview()}>Retry stop</button>
        </Show>
        <Show when={setup.message()}>
          <p class="rf-cap-alert justify-start text-left text-sm" role="alert">
            <span class="rf-cap-alert-dot" aria-hidden="true" />
            <span>{setup.message()}</span>
          </p>
        </Show>
      </fieldset>
    </Show>
  );
}
