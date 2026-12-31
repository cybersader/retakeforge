import { cameraMessage, pageEvent } from "../../logger";
import { batch, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import { isU64 } from "../../types/delayLoop";
import type { CapturePort } from "../../ipc/capture";
import { isStoredCameraId, parseDeinterlaceCameras, toggleDeinterlaceCamera, type StartSettings } from "../../ipc/startSettings";
import type { CameraIdentity } from "../../lib/wakeRestart";
import type { CaptureDeviceDto, CaptureModeDto, CaptureReply, CaptureRequest, CaptureSystem, FfmpegState, ObsVideo, ProbeIssue, ProbeReply, U64 } from "../../types/capture";

type Catalog = Extract<CaptureReply, { kind: "devices" }>;
type Status = Extract<CaptureReply, { kind: "status" }>;
type Rejection = Extract<CaptureReply, { kind: "rejected" }>;
const rejection: Record<Rejection["reason"], string> = {
  denied: "Camera access was denied. Check your permissions.",
  stale_catalog: "The camera list changed. Check your choice and start again.",
  stale_run: "The camera or its connection changed. Close Replay and open it again.",
  device_unavailable: "The camera does not answer. Check its cable, then choose “Look for cameras again”.",
  unsupported_mode: "Live Delay cannot use this picture quality. Press the camera button at the bottom to choose another one.",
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

/** Linux often says a name twice, and cuts the second one short: "Desk Cam 2: Desk Cam". */
function once(name: string) {
  const at = name.indexOf(": "), first = name.slice(0, at).trim(), second = name.slice(at + 2).trim();
  if (at < 0 || !first || !second) return name;
  return first.startsWith(second) ? first : second.startsWith(first) ? second : name;
}
// Device descriptions and diagnostics may contain driver names or local paths.
export function cameraName(device: CaptureDeviceDto, index: number) {
  const name = once(device.name.trim());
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
function onlyPalRates(device: CaptureDeviceDto) {
  return device.modes.length > 0 && device.modes.every(m => !m.supported &&
    ((m.fps_num === 25 && m.fps_den === 1) || (m.fps_num === 50 && m.fps_den === 1)));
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

/** OBS puts its own output into the list of cameras. Without OBS it shows nothing, so only a person picks it. */
const madeByObs = (device: CaptureDeviceDto) => /\bOBS\b/i.test(device.name);

const getFfmpeg: Record<CaptureSystem, string> = {
  debian: " with “sudo apt install ffmpeg”",
  fedora: " with “sudo dnf install ffmpeg-free”",
  arch: " with “sudo pacman -S ffmpeg”",
  linux: " with the software manager of this computer",
  macos: " with “brew install ffmpeg” from brew.sh",
  windows: " with “winget install Gyan.FFmpeg”",
};
function ffmpegHelp(state: Exclude<FfmpegState, "ready">, system: CaptureSystem) {
  return state === "missing" ? `To use a camera, install the FFmpeg program${getFfmpeg[system]}, then choose “Look for cameras again”.`
    : `To use a camera, update the FFmpeg program on this computer to version 5.1 or later, then choose “Look for cameras again”.`;
}
/**
 * Linux identifies a camera by its physical USB port, vendor, product, serial, and name (the same
 * `device_id` that "Same as before" uses on the start screen). That is enough when a person presses
 * "Start again", including for budget capture sticks that carry no unique serial and are the most
 * likely to drop out. Automatic reconnection without a person still stays gated by `can_reconnect`
 * in Rust (which requires a unique serial). Windows DirectShow and macOS AVFoundation cannot prove
 * the same device by port or index, so Start again leads to the start screen there.
 */
export function knowsCameraByPort(system?: CaptureSystem) {
  return system === "debian" || system === "fedora" || system === "arch" || system === "linux";
}
export type RestoreResult =
  | { kind: "started" }
  | { kind: "unprovable" }
  | { kind: "missing" }
  | { kind: "list_slow" }
  | { kind: "list_failed"; reason?: Rejection["reason"] }
  | { kind: "start_failed"; reason?: Rejection["reason"] };
/** Windows and macOS can refuse a camera. FFmpeg does not say that this was the reason, so neither does this. */
export function permissionHelp(system?: CaptureSystem) {
  return system === "macos" ? "Check that RetakeForge may use the camera under System Settings, Privacy & Security, Camera."
    : system === "windows" ? "Check that desktop apps may use the camera under Settings, Privacy & security, Camera." : "";
}

/** How long Start waits for the list of cameras. */
const LIST_MS = 2000;

/** Long enough to read it on a TV. OBS itself only asks for a moment. */
const OBS_WAITED_MS = 20_000;

/** What the start screen remembers until Replay closes. Nothing of it is stored. */
export interface CameraMemory {
  /** The choice of a person. Nothing else changes it. */
  wanted?: "obs" | { device_id: string; name: string; mode_id?: string };
  /** Video from OBS has arrived, now or when Replay was used last, so this person works with OBS. */
  obsSeen?: boolean;
}

/** Lives with DelayStage, not the Identify slate that unmounts when playback begins. */
export function createCameraSetup(port: CapturePort, memory: CameraMemory = {}, settings?: StartSettings) {
  const [catalog, setCatalog] = createSignal<Catalog>();
  const [legacy, setLegacy] = createSignal(false);
  const [device, setDevice] = createSignal<CaptureDeviceDto>();
  const [mode, chooseMode] = createSignal<CaptureModeDto>();
  const [deinterlaceOverrides, setDeinterlaceOverrides] = createSignal<Record<string, boolean>>({});
  /** True until a person picks a picture quality. Then the recommended one is used. */
  const [automatic, setAutomatic] = createSignal(true);
  /** Known without a list of cameras, so Start does not wait for one. */
  const usesObs = () => memory.wanted ? memory.wanted === "obs" : !!memory.obsSeen;
  const [backup, chooseBackup] = createSignal(usesObs());
  const [obs, setObs] = createSignal<ObsVideo>("none");
  /** The same as in the memory, for what is on the screen. */
  const [wanted, showWanted] = createSignal(memory.wanted);
  const want = (next: CameraMemory["wanted"]) => { memory.wanted = next; showWanted(next); };
  /** OBS just asked to send while a camera ran that nobody had chosen. */
  const [obsWaited, setObsWaited] = createSignal(false);
  let forgetObs: ReturnType<typeof setTimeout> | undefined;
  /** The list of cameras takes too long, so Start no longer waits for it. */
  const [late, setLate] = createSignal(false);
  /** Counts how often the picture for Start changed by itself while somebody could press Start. */
  const [moves, setMoves] = createSignal(0);
  /** The chosen camera that is not connected now. */
  const [missing, setMissing] = createSignal("");
  let listing: Promise<void> | undefined, looking = false;
  /** A list is read, and it has not taken too long yet. */
  const [underWay, setUnderWay] = createSignal(false);
  /** Cameras that were there when Replay looked last, and how many more times to list them after a change. */
  let plugged: string | null | undefined, listAgain = 0;
  /** Live Delay uses the video from OBS. */
  let begun = false;
  let opened = false;
  const [probe, setProbe] = createSignal<ProbeReply>();
  const probing = () => probe()?.state === "running";
  let probePoll: ReturnType<typeof setInterval> | undefined;
  let startingProbe: Promise<boolean> | undefined;
  const [busy, setBusy] = createSignal(false);
  const [message, writeMessage] = createSignal("");
  const setMessage = cameraMessage(writeMessage, rejection);
  const [status, setStatus] = createSignal<Status>();
  const [previewing, setPreviewing] = createSignal(false);
  const [running, setRunning] = createSignal(false);
  const reconnecting = () => status()?.state === "lost";
  const [stopFailed, setStopFailed] = createSignal(false);
  let owned: U64 | undefined;
  let releasing: Promise<boolean> | undefined;
  let closed = false, checking = false;
  let lastListReject: Rejection["reason"] | undefined;
  let lastStartReject: Rejection["reason"] | undefined;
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
  /** OBS needs no start and no stop here. Its video arrives by itself. */
  const fromObs = () => legacy() || backup();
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
    if (!next || !catalog()?.devices.includes(next)) return;
    clearFeedback();
    batch(() => { want({ device_id: next.device_id, name: next.name }); chooseBackup(false); setMissing(""); chooseDevice(next); });
  });
  /** Without a mode, the app picks the recommended one again. */
  const setMode = (next?: CaptureModeDto) => press(() => {
    const camera = device();
    // Another camera was chosen meanwhile, and this quality belongs to the one before it.
    if (next && !camera?.modes.includes(next)) return;
    clearFeedback();
    if (camera && (next || typeof memory.wanted === "object")) {
      want({ device_id: camera.device_id, name: camera.name, mode_id: next?.mode_id });
    }
    batch(() => {
      setAutomatic(!next);
      chooseMode(next ?? (camera && recommended(camera)));
    });
  });
  const setBackup = (next: boolean) => press(() => {
    clearFeedback();
    batch(() => { want(next ? "obs" : undefined); chooseBackup(next); setMissing(""); });
  });
  const deinterlaceAvailable = () => {
    const list = catalog();
    return !!list && list.system !== "macos" && list.ffmpeg === "ready" && list.deinterlace_available;
  };
  const showDeinterlace = () => {
    const list = catalog(), camera = device();
    return !!list && list.system !== "macos" && list.ffmpeg === "ready" && !backup() && !missing() && !!camera && !!recommended(camera);
  };
  function deinterlaceFor(deviceId: string): boolean {
    const local = deinterlaceOverrides()[deviceId];
    if (local !== undefined) return local;
    return !!settings && parseDeinterlaceCameras(settings.get("deinterlaceCameras")).includes(deviceId);
  }
  const deinterlace = () => {
    const camera = device();
    return !!camera && deinterlaceAvailable() && deinterlaceFor(camera.device_id);
  };
  const deinterlaceNotStored = () => !!settings?.notStored("deinterlaceCameras");
  const setDeinterlace = (next: boolean) => press(() => {
    const camera = device();
    if (!camera || !deinterlaceAvailable()) return;
    clearFeedback();
    if (next || typeof memory.wanted === "object") {
      want({ device_id: camera.device_id, name: camera.name, mode_id: automatic() ? undefined : mode()?.mode_id });
    }
    setDeinterlaceOverrides(old => ({ ...old, [camera.device_id]: next }));
    if (settings && isStoredCameraId(camera.device_id)) {
      settings.set("deinterlaceCameras", toggleDeinterlaceCamera(settings.get("deinterlaceCameras"), camera.device_id, next));
    }
  });
  async function see() {
    const reply = await port.step({ op: "look" }).catch(() => undefined);
    if (reply?.kind === "disabled") setLegacy(true);
    if (reply?.kind !== "seen" || closed) return;
    setObs(reply.obs);
    if (reply.obs === "arriving") memory.obsSeen = true;
    return reply;
  }
  /** Live Delay, a test or the picture before the start uses what was chosen. */
  const inUse = () => begun || owned !== undefined || probing();
  /** A new list has new objects for the same cameras. Nothing else changes while one is in use. */
  function rebind(list = catalog()) {
    const same = list?.devices.find(d => d.device_id === device()?.device_id);
    if (!same) return;
    const setting = same.modes.find(m => m.mode_id === mode()?.mode_id);
    batch(() => { setDevice(same); chooseMode(setting); });
  }
  /** Decides what Start uses. A person comes first, then OBS that sends, then a camera, and OBS is always possible. */
  function settle(list = catalog()) {
    if (inUse()) return rebind(list);
    // A new list has new objects for the same cameras, so compare what they stand for.
    const what = () => `${backup()} ${missing()} ${device()?.device_id}`;
    const { wanted } = memory, before = what();
    batch(() => {
      if (typeof wanted === "object") {
        const same = list?.devices.find(d => d.device_id === wanted.device_id);
        const setting = same?.modes.find(m => m.mode_id === wanted.mode_id);
        chooseBackup(false);
        if (!list) return;
        setMissing(same ? "" : wanted.name);
        chooseDevice(same);
        if (setting) { chooseMode(setting); setAutomatic(false); }
        return;
      }
      const usable = list?.ffmpeg === "ready" ? list.devices.filter(d => recommended(d) && !madeByObs(d)) : [];
      const next = usable.find(d => d.device_id === device()?.device_id) ?? usable[0];
      const camera = usesObs() ? undefined : next;
      setMissing("");
      chooseBackup(!camera);
      if (!camera || camera.device_id !== device()?.device_id || !camera.modes.includes(mode()!)) chooseDevice(camera);
    });
    if (searched() && !busy() && what() !== before) setMoves(n => n + 1);
  }
  /** One list at a time. A driver that hangs keeps this one waiting, and a late answer still counts. */
  function load() {
    listing ??= (async () => {
      setUnderWay(true);
      const slow = setTimeout(() => batch(() => { setUnderWay(false); if (!catalog()) { pageEvent("camera_list_timeout", true); setLate(true); } }), LIST_MS);
      let problem = "";
      const reply = await port.step({ op: "list" }).catch(() => undefined);
      clearTimeout(slow);
      setUnderWay(false);
      if (closed) return;
      if (reply?.kind === "disabled") return void setLegacy(true);
      if (reply?.kind === "devices") {
        lastListReject = undefined;
        batch(() => { setLate(false); setCatalog(reply); settle(reply); });
        return;
      }
      lastListReject = reply?.kind === "rejected" ? reply.reason : undefined;
      if (reply?.kind === "rejected" && reply.reason !== "unavailable") problem = reply.reason === "busy" ? "The cameras do not answer. Unplug the camera, plug it in again and open Replay again." : rejection[reply.reason];
      batch(() => {
        setLate(false);
        if (inUse()) return; // Nobody waits for the list any more.
        setMessage(problem || "The cameras could not be listed. Choose “Look for cameras again”.");
        settle();
      });
    })().finally(() => { listing = undefined; });
    return listing;
  }
  /** False if the list takes too long. */
  async function listed(list = listing) {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const late = new Promise<false>(done => { timer = setTimeout(() => done(false), LIST_MS); });
    try { return await Promise.race([Promise.resolve(list).then(() => true), late]); } finally { clearTimeout(timer); }
  }
  /** The list keeps the cameras busy on the desktop side, so a press waits for it. What was pressed has to be there still. */
  async function afterList(pressed: string) {
    await listed();
    const now = choice();
    return !closed && now?.device_id === pressed ? now : undefined;
  }
  /** `everything` also lists the cameras when OBS makes that unnecessary and it would open their drivers. */
  const refresh = (everything = false) => press(async () => {
    // In one step, so the button that was pressed is not taken away and drawn again.
    batch(() => {
      setBusy(true);
      setMessage("");
      setProbe(undefined);
      setLate(false);
      setCatalog(undefined);
      chooseBackup(usesObs());
    });
    try {
      const seen = await see();
      plugged = seen?.cameras ?? plugged;
      if (closed || legacy()) return;
      if (usesObs() && !everything) {
        if (seen?.cameras) void load();
        return settle();
      }
      if (!await listed(load()) && !closed) batch(() => { setLate(true); settle(); });
    } finally { batch(() => { setSearched(true); setBusy(false); }); }
  });
  const searchAll = () => refresh(true);
  /** For the window with the cameras, if they were not listed yet. */
  const listForWindow = () => { if (!catalog() && !listing) void searchAll(); };
  /** The regular look at OBS and the sockets while the start screen is open. It opens no camera. */
  async function look() {
    if (closed || legacy() || begun || looking || !searched() || line) return;
    looking = true;
    try {
      const reply = await see();
      if (!reply || closed || begun) return;
      if (usesObs() && !backup()) {
        // A picture before the start gives the camera back first. OBS waits for that moment.
        void press(() => { if (!memory.wanted) { clearFeedback(); settle(); } });
      }
      if (reply.cameras !== null && plugged !== undefined && reply.cameras !== plugged) listAgain = 3;
      if (reply.cameras !== null) plugged = reply.cameras;
      // The system can need a moment before it lets Replay read a new camera.
      if (listAgain > 0 && !listing && !locked()) {
        listAgain--;
        await load();
        if (catalog() && !stopFailed()) setMessage("");
      }
    } finally { looking = false; }
  }
  function choice(): CaptureRequest & { op: "start" } | undefined {
    const list = catalog(), camera = device(), setting = mode();
    if (!list || list.ffmpeg !== "ready" || fromObs() || missing()) return;
    if (!camera || !list.devices.includes(camera) || !setting?.supported || !camera.modes.includes(setting)) return;
    return { op: "start", catalog_epoch: list.catalog_epoch, device_id: camera.device_id, mode_id: setting.mode_id,
      audio_mode: "silent_synthetic", source_kind: "direct", ...(deinterlace() ? { deinterlace: true } : {}) };
  }
  /** What is chosen now, in a form that can be found again after the computer slept. */
  function identity(): CameraIdentity | undefined {
    if (fromObs()) return { source: "obs" };
    const chosen = choice();
    return chosen && { source: "direct", device_id: chosen.device_id, mode_id: chosen.mode_id, name: device()!.name,
      ...(chosen.deinterlace ? { deinterlace: true } : {}) };
  }
  /** Start exactly this camera with exactly this setting. Never fall back to another one. */
  async function restore(wanted: Extract<CameraIdentity, { source: "direct" }>) {
    // Wait for the list as long as it takes. OBS and what a person chose before do not matter here.
    setBusy(true);
    try { await load(); } finally { batch(() => { setSearched(true); setBusy(false); }); }
    if (closed || legacy()) return false;
    const same = catalog()?.devices.filter(d => d.device_id === wanted.device_id && d.name === wanted.name) ?? [];
    const setting = same[0]?.modes.find(m => m.mode_id === wanted.mode_id && m.supported);
    if (locked() || same.length !== 1 || !setting) return false;
    batch(() => {
      chooseBackup(false);
      setMissing("");
      setDevice(same[0]);
      chooseMode(setting);
      if (wanted.deinterlace !== undefined) {
        setDeinterlaceOverrides(old => ({ ...old, [same[0].device_id]: !!wanted.deinterlace }));
      }
    });
    return start();
  }
  /** Like `restore`, with a bounded list wait and an exact outcome so the UI only states what actually happened. */
  async function restoreForRestart(
    wanted: Extract<CameraIdentity, { source: "direct" }>,
    timer: (ms: number, fire: () => void) => () => void,
    timeoutMs: number,
  ): Promise<RestoreResult> {
    setBusy(true);
    lastListReject = undefined;
    lastStartReject = undefined;
    let timedOut = false;
    try {
      const listedOk = await new Promise<boolean>(resolve => {
        let settled = false;
        const cancel = timer(timeoutMs, () => {
          if (settled) return;
          settled = true;
          timedOut = true;
          resolve(false);
        });
        void load().finally(() => {
          if (settled) return;
          settled = true;
          cancel();
          resolve(true);
        });
      });
      if (!listedOk || timedOut) return { kind: "list_slow" };
    } finally {
      batch(() => { setSearched(true); setBusy(false); });
    }
    if (closed || legacy()) return { kind: "list_failed" };
    const list = catalog();
    if (!list) return { kind: "list_failed", reason: lastListReject };
    if (!knowsCameraByPort(list.system)) return { kind: "unprovable" };
    if (list.ffmpeg !== "ready") return { kind: "start_failed", reason: "unavailable" };
    const same = list.devices.filter(d => d.device_id === wanted.device_id && d.name === wanted.name);
    const setting = same[0]?.modes.find(m => m.mode_id === wanted.mode_id && m.supported);
    if (locked() || same.length !== 1 || !setting) return { kind: "missing" };
    batch(() => {
      chooseBackup(false);
      setMissing("");
      setDevice(same[0]);
      chooseMode(setting);
      if (wanted.deinterlace !== undefined) {
        setDeinterlaceOverrides(old => ({ ...old, [same[0].device_id]: !!wanted.deinterlace }));
      }
    });
    return (await start()) ? { kind: "started" } : { kind: "start_failed", reason: lastStartReject };
  }
  const canStart = () => !closed && !busy() && !probing() && !stopFailed() && (previewing() || (owned === undefined && !status())) && (fromObs() || !!choice());
  const showProbe = () => !!choice();
  /** Why no camera is used, if a person has not decided that. */
  function cameraHelp(inWindow = false) {
    const list = catalog();
    if (!inWindow && (wanted() === "obs" || obs() === "arriving")) return "";
    if (inWindow && !list && underWay()) return "Looking for cameras";
    if (late()) return "The cameras have not answered yet.";
    if (!list) return "";
    if (list.ffmpeg !== "ready") return ffmpegHelp(list.ffmpeg, list.system);
    const others = list.devices.filter(d => !madeByObs(d));
    if (!others.length) {
      const permission = permissionHelp(list.system);
      return permission
        ? `No camera was found. To use one, plug it in and choose “Look for cameras again”. ${permission}`
        : "No camera was found. To use one, plug it in and choose “Look for cameras again”.";
    }
    if (others.some(recommended)) return "";
    if (others.every(onlyPalRates)) {
      return `Live Delay cannot use ${cameraName(others[0], 0)}, because it only sends 25 or 50 pictures per second. Replay needs 29.97 or 30.`;
    }
    return `Live Delay cannot use ${cameraName(others[0], 0)}. To use another camera, plug it in and choose “Look for cameras again”.`;
  }
  /** What to do next, one text for each way. In the window, the cameras are also a subject while OBS sends. */
  function help(inWindow = false): string[] {
    if (legacy()) return [];
    const list = catalog();
    if (!backup()) {
      if (missing()) return ["Plug it in again, or press the camera button at the bottom to choose another picture."];
      if (late()) return ["The cameras have not answered yet. To use the video from OBS, press the camera button at the bottom."];
      if (list && list.ffmpeg !== "ready") return [ffmpegHelp(list.ffmpeg, list.system)];
      return [];
    }
    const video = obs() === "arriving" ? inWindow ? "Video is arriving from OBS. Sound from OBS is included." : ""
      : obs() === "port_busy" ? "Video from OBS cannot arrive, because another program uses its connection (port 1935). Close that program."
      : "No video is coming from OBS yet. Press Start Streaming there.";
    const camera = cameraHelp(inWindow);
    return [video, camera].filter(text => text !== "");
  }
  /** The one line about the camera on the start screen. It only names a camera that can be started. */
  function cameraLine(): string {
    if (fromObs()) return "Video from OBS";
    if (!catalog()) return busy() || !message() ? "Looking for cameras" : "No camera is ready";
    if (missing()) return `${missing()} is not connected`;
    const camera = device();
    if (!camera) return "No camera is ready";
    const devices = catalog()!.devices, name = cameraNames(devices)[devices.indexOf(camera)] ?? cameraName(camera, 0);
    if (probing()) return `${name}, the camera test is still running`;
    return choice() ? name : `Live Delay cannot use ${name}`;
  }
  /** What the list of sources shows when none of its entries is chosen. Without it, a list with one entry cannot be changed. */
  const unset = () => missing() ? `${missing()} is not connected`
    : fromObs() || catalog()?.devices.some(d => d === device()) ? "" : "No camera is ready";
  /** Someone has to act before a camera can start. */
  const searchHelps = () => !legacy() && !probing() && !stopFailed() &&
    (searching() || (!busy() && (!!message() || (backup() ? !!cameraHelp() : !!catalog() && !choice()))));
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
      if (!closed) settle(); // The list may have changed during the test.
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
        settle();
        return;
      }
      if (reply?.kind === "probe" && reply.probe_id === id) {
        missed = false;
        if (reply.state !== "running") stopPolling();
        setProbe(reply.state === "cancelled" ? undefined : reply);
        if (reply.state !== "running") settle();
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
    if (startingProbe) return false;
    const test = ++wantedTest;
    let started = false;
    await press(async () => { if (test === wantedTest) started = await runProbe(test); });
    return started;
  }
  async function runProbe(test: number) {
    const request = choice(), camera = device();
    if (!canStart() || !request || !camera) return false;
    // Someone who tests a camera wants that camera.
    if (!memory.wanted) want({ device_id: camera.device_id, name: camera.name });
    setBusy(true);
    clearFeedback();
    startingProbe = listing ? afterList(request.device_id).then(now => now && test === wantedTest ? beginProbe(now) : false)
      : beginProbe(request);
    try { return await startingProbe; }
    finally {
      startingProbe = undefined;
      setBusy(false);
    }
  }
  async function beginProbe({ catalog_epoch, device_id, mode_id, deinterlace: fixLines }: Extract<CaptureRequest, { op: "start" }>) {
    try {
      const reply = await port.step({ op: "probe_start", catalog_epoch, device_id, mode_id, duration_secs: 60,
        ...(fixLines ? { deinterlace: true } : {}) });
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
    !previewing() && !!choice() && !message() && start(true));
  // A preview is an owned capture, not a second device lease. Only an explicit
  // handoff may keep that run alive when setup leaves the screen.
  function takePreview() {
    if (!previewing() || !canStart()) return false;
    setPreviewing(false);
    return true;
  }
  /** Live Delay ended, and the camera goes on for the start screen. */
  function keepOpen() {
    begun = false;
    if (owned !== undefined) setPreviewing(true);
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
        if (!closed) settle();
        if (lost) {
          const permission = permissionHelp(catalog()?.system);
          setMessage(opened || !permission
            ? "The camera stopped. Check its cable at both ends, then choose “Look for cameras again”."
            : `The camera did not open. ${permission} Then choose “Look for cameras again”.`);
        }
      }
      setBusy(false);
    });
    return released;
  }
  async function start(preview = false) {
    if (!canStart() || previewing()) return false;
    if (fromObs()) return begun = true;
    let request = choice()!;
    setBusy(true);
    lastStartReject = undefined;
    if (!preview) clearFeedback();
    try {
      if (listing) {
        const now = await afterList(request.device_id);
        if (!now) return false;
        request = now;
      }
      const reply = await port.step(request);
      if (reply.kind === "rejected") {
        lastStartReject = reply.reason;
        setMessage(rejection[reply.reason]);
        // Refresh the choices, never replay the user's click against a new catalog.
        if (!closed && reply.reason === "stale_catalog") await load();
        return false;
      }
      if (reply.kind !== "status" || !isU64(reply.run_id) || reply.source_kind !== request.source_kind) {
        lastStartReject = "unavailable";
        setMessage(rejection.unavailable);
        return false;
      }
      if (!active(reply)) {
        lastStartReject = "device_unavailable";
        setMessage(rejection.device_unavailable);
        return false;
      }
      owned = reply.run_id;
      opened = reply.state !== "opening";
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
    // Before the start, `look` sees OBS and the start screen goes to it.
    if (!memory.wanted && !previewing()) void see().then(seen => {
      if (seen?.obs !== "arriving" || closed || fromObs() || owned !== checkingRun) return;
      setObsWaited(true);
      clearTimeout(forgetObs);
      forgetObs = setTimeout(() => setObsWaited(false), OBS_WAITED_MS);
    });
    try {
      const reply = await port.step({ op: "status" });
      if (closed || owned !== checkingRun || releasing) return true;
      if (reply.kind === "status" && reply.run_id === owned && reply.state === "stopped") {
        owned = undefined;
        setStatus(reply);
        setRunning(false);
        const permission = permissionHelp(catalog()?.system);
        setMessage(opened || !permission ? "Video stopped. Check the connection and choose a camera again."
          : `The camera did not open. ${permission} Then start again.`);
        return false;
      }
      if (reply.kind !== "status" || reply.run_id !== owned || reply.source_kind !== status()?.source_kind || !active(reply)) {
        setRunning(false);
        setMessage("Video disconnected. Check the connection, then start again.");
        return false;
      }
      setStatus(reply);
      opened ||= reply.state !== "opening";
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
    clearTimeout(forgetObs);
    setObsWaited(false);
    setPreviewing(false);
    setRunning(false);
    return release();
  }
  return { catalog, legacy, device, selectDevice, mode, setMode, automatic, deinterlace, setDeinterlace, showDeinterlace, deinterlaceAvailable, deinterlaceNotStored,
    line: cameraLine, searchHelps, searched, searching, unset, stopAgain, backup, setBackup, fromObs, missing, look, moves, busy, message,
    canStart, help, audioLabel, refresh, searchAll, listForWindow, obsWaited, start, check, stop, reconnecting, stopFailed, running,
    everOpened: () => opened, showProbe, probe, probing, startProbe, cancelProbe, stopTest, choice, identity, restore, restoreForRestart, startPreview, takePreview, keepOpen, releasePreview, previewing };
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

/** The name of the camera, small. It is the way to every choice about it, also to the video from OBS. */
export function CameraButton(props: { setup: Setup; open: () => void }) {
  return <Show when={!props.setup.legacy()} fallback={<span class="rf-start-note" data-rf-camera-line="true">{props.setup.line()}</span>}>
    <button type="button" class="rf-cap-btn rf-cap-btn--quiet rf-start-camera" data-rf-change-camera="true" title="Change camera"
      aria-label={`${props.setup.line()}. Change camera`} disabled={!props.setup.searched()} onClick={() => props.open()}>
      <span data-rf-camera-line="true">{props.setup.line()}</span>
    </button>
  </Show>;
}

/** Only what somebody has to do before there is a picture. */
export function CameraNeeds(props: { setup: Setup; windowOpen: boolean }) {
  const setup = props.setup;
  return <>
    <Show when={!setup.legacy() && setup.help().length}>
      <div class="rf-cap-camera-help" data-rf-camera-help="true"><For each={setup.help()}>{text => <p>{text}</p>}</For></div>
    </Show>
    <Show when={!props.windowOpen}><CameraTrouble setup={setup} /></Show>
    <Show when={setup.searchHelps()}>
      <button type="button" class="rf-cap-btn rf-cap-camera-btn" data-rf-camera-search="true"
        aria-disabled={setup.searching()} onClick={setup.searchAll}>Look for cameras again</button>
    </Show>
  </>;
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
    // The first entry can be one that only says what is wrong.
    const at = index - (setup.unset() ? 1 : 0);
    if (at >= devices().length) return void setup.setBackup(true);
    if (at >= 0) void setup.selectDevice(devices()[at]);
  }
  const result = () => {
    const probe = setup.showProbe() ? setup.probe() : undefined;
    if (probe?.state === "failed") {
      const issue = probeFailureIssue(probe);
      const permission = issue === "encoder_unavailable" || issue === "stream_interrupted" ? permissionHelp(setup.catalog()?.system) : "";
      return `${issue ? failure[issue][1] : "Choose another picture quality or another camera."}${permission && ` ${permission}`}`;
    }
    if (probe?.state !== "passed" && probe?.state !== "fallback") return "";
    if (probe.hdmi_mirror_ready === false || probe.issues.includes("hdmi_not_mirrored")) return advice.hdmi_not_mirrored;
    return probe.state === "fallback" ? "This computer has to work harder for this camera, so close programs that you do not need." : "";
  };
  return <>
    <section>
      <h3 id="rf-camera-source">Where the picture comes from</h3>
      <Show when={setup.catalog() || !setup.busy()} fallback={<p class="rf-window-note">Looking for cameras</p>}>
        <div class="rf-cap-select-wrap">
          <select class="rf-cap-select" disabled={locked()} aria-labelledby="rf-camera-source" data-rf-camera-source="true"
            onChange={event => pickSource(event.currentTarget.selectedIndex)}>
            <Show when={setup.unset()}><option selected>{setup.unset()}</option></Show>
            <For each={devices()}>{(item, i) =>
              <option selected={!setup.backup() && !setup.unset() && item === setup.device()}>{names()[i()]}</option>}
            </For>
            <option selected={setup.backup()} data-rf-obs-stream="true">Video from OBS</option>
          </select>
          <SelectChevron />
        </div>
        <For each={setup.help(true)}>{text => <p class="rf-window-note">{text}</p>}</For>
        <Show when={setup.choice()}><p class="rf-window-note">The picture comes without sound.</p></Show>
      </Show>
    </section>
    <Show when={!setup.backup() && !setup.missing() && setup.device()}>{camera =>
      <section>
        <h3 id="rf-camera-quality">Picture quality</h3>
        <Show when={suggested()} fallback={
          <p class="rf-window-note">
            {onlyPalRates(camera())
              ? "Replay only uses 29.97 or 30 pictures per second. Cameras that send 25 or 50 fps are not supported."
              : "Live Delay cannot use this camera. Choose another one."}
          </p>
        }>{auto =>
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
        <Show when={setup.showDeinterlace()}>
          <button
            type="button"
            role="switch"
            class="rf-cap-deinterlace"
            data-rf-deinterlace="true"
            aria-checked={setup.deinterlace()}
            disabled={locked() || !setup.deinterlaceAvailable()}
            onClick={() => void setup.setDeinterlace(!setup.deinterlace())}
          >
            <span>
              Fix jagged lines from older cameras (Experimental)
              <small>
                {setup.deinterlaceAvailable()
                  ? "Turn on if moving people show jagged lines. Remembered for this camera."
                  : "This FFmpeg build does not have the filter. The camera still works without it."}
              </small>
            </span>
            <i class="rf-window-switch" aria-hidden="true" />
          </button>
          <Show when={setup.deinterlaceNotStored()}>
            <p role="alert" data-rf-not-stored="true" class="rf-window-note">
              This choice works now, but it could not be saved on this computer. Replay will forget it when you close it.
            </p>
          </Show>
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
        disabled={locked()} aria-disabled={setup.searching()} onClick={setup.searchAll}>
        {setup.searching() ? "Looking for cameras" : "Look for cameras again"}
      </button>
      <CameraTrouble setup={setup} />
    </section>
  </>;
}
