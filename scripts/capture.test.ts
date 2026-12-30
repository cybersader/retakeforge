import { afterEach, beforeEach, describe, expect, jest, test } from "bun:test";
import wire from "./fixtures/capture-wire.json";
import { cameraName, cameraNames, createCameraSetup, modeName, probeText } from "../src/components/delay/CameraSetup";
import type { ProbeIssue, ProbeReply, ProbeState } from "../src/types/capture";
import { createDelaySession } from "../src/components/delay/DelayStage";
import type { Target } from "../src/types/delayLoop";
import { capturePortLive, type CapturePort } from "../src/ipc/capture";
import { openStartSettings, parseStartSettingsReply } from "../src/ipc/startSettings";
import { NativeStartSettings } from "./fixtures/start-settings-native";
import { parseCaptureReply, parseCaptureRequest, type CaptureModeDto, type CaptureReply, type CaptureRequest } from "../src/types/capture";

const max = "18446744073709551615";
const mode: CaptureModeDto = { mode_id: "m2", label: "1920x1080 YUYV", width: 1920, height: 1080, fps_num: 30,
  fps_den: 1, pixel_format: "YUYV", copy_eligible: false, supported: true, unsupported_reason: null };
const unsupported = { ...mode, mode_id: "m0", fps_num: 30000, fps_den: 1001, supported: false,
  unsupported_reason: "Unsupported V4L2 cadence" };
const device = { device_id: "d1", name: "Front camera", subtitle: "/dev/video9", modes: [unsupported,
  { ...mode, mode_id: "m1", width: 1280, height: 720 }, mode] };
const catalog = { kind: "devices", catalog_epoch: max, devices: [device], ffmpeg: "ready", system: "debian", deinterlace_available: true } as const satisfies CaptureReply;
const direct = { op: "start", catalog_epoch: max, device_id: "d1", mode_id: "m2",
  audio_mode: "silent_synthetic", source_kind: "direct" } as const;
const running = { kind: "status", run_id: "9007199254740993", state: "opening", source_kind: "direct", device_name: null,
  mode_label: null, audio_provenance: "silent_synthetic", encoder: null, detail: null } as const;
const idle = { ...running, run_id: null, source_kind: null, audio_provenance: "none", state: "idle" } as const;
const stale = { kind: "rejected", reason: "stale_catalog", detail: null } as const;
const disabled = { kind: "disabled" } as const;
const list = { op: "list" } as const;
const stop = { op: "stop", run_id: running.run_id } as const;
const probeStart = { op: "probe_start", catalog_epoch: max, device_id: "d1", mode_id: "m2", duration_secs: 60 } as const;
const probeStatus = { op: "probe_status" } as const;
const probeCancel = { op: "probe_cancel", probe_id: "9007199254740995" } as const;
function fixture(state: ProbeState): ProbeReply {
  const result = parseCaptureReply(wire.replies.find(reply => reply.kind === "probe" && reply.state === state));
  if (result.kind !== "probe") throw new Error(`Missing probe fixture: ${state}`);
  return result;
}

function setup(...responses: (CaptureReply | Promise<CaptureReply> | Error)[]) {
  const calls: CaptureRequest[] = [];
  const port: CapturePort = { async step(request) {
    // Every search looks at OBS first. scripts/camera-source.test.ts is about that.
    if (parseCaptureRequest(request).op === "look") return { kind: "seen", obs: "none", cameras: null };
    calls.push(request);
    const reply = responses.shift();
    if (reply instanceof Error) throw reply;
    return parseCaptureReply(await reply);
  } };
  return { camera: createCameraSetup(port), calls, port };
}

describe("capture_step v1", () => {
  test("parses every request and reply in the shared native wire fixture", () => {
    for (const request of wire.requests) expect(parseCaptureRequest(request)).toEqual(request);
    for (const reply of wire.replies) expect(parseCaptureReply(reply)).toEqual(reply);
  });
  test("probe requests only accept direct choices, bounded whole seconds and decimal IDs", () => {
    expect(wire.requests.filter(r => r.op.startsWith("probe_")).map(r => r.op)).toEqual(["probe_start", "probe_status", "probe_cancel"]);
    for (const duration_secs of [5, 60]) expect(parseCaptureRequest({ ...probeStart, duration_secs })).toMatchObject({ duration_secs });
    for (const duration_secs of [0, 4, 5.5, 61, NaN, Infinity, "60", null]) {
      expect(() => parseCaptureRequest({ ...probeStart, duration_secs })).toThrow(TypeError);
    }
    for (const bad of [{ ...probeStart, source_kind: "direct" }, { ...probeStart, catalog_epoch: "01" },
      { ...probeStart, device_id: null }, { ...probeStart, mode_id: 1 }, { ...probeStatus, probe_id: max },
      { ...probeCancel, probe_id: "9e2" }, { ...probeCancel, probe_id: 9 }, { ...probeCancel, extra: true }]) {
      expect(() => parseCaptureRequest(bad)).toThrow(TypeError);
    }
  });
  test("probe replies require all 19 payload fields plus kind, including explicit nulls and exact nested attempts", () => {
    for (const state of ["idle", "running", "passed", "fallback", "failed", "cancelled"] as const) {
      expect(Object.keys(fixture(state))).toHaveLength(20);
    }
    const result = fixture("idle");
    for (const key of Object.keys(result)) {
      const missing = { ...result };
      Reflect.deleteProperty(missing, key);
      expect(() => parseCaptureReply(missing)).toThrow(TypeError);
    }
    for (const field of ["measured_fps_x100", "min_gop_ms", "max_gop_ms", "sealed_gops", "dropped_or_gap_events"]) {
      expect(parseCaptureReply({ ...result, [field]: 0xffff_ffff })).toMatchObject({ [field]: 0xffff_ffff });
      expect(() => parseCaptureReply({ ...result, [field]: 4294967296 })).toThrow(TypeError);
    }
    const attempt = fixture("passed").attempts[0];
    for (const patch of [{ extra: true }, { state: "done" }, { verdict: "passed" }, { probe_id: "not-decimal" },
      { probe_id: "18446744073709551616" }, { probe_id: 2 }, { elapsed_secs: 61 }, { target_secs: -1 }, { target_secs: 61 },
      { target_secs: 5, elapsed_secs: 6 },
      { elapsed_secs: 0.1 }, { measured_fps_x100: -1 }, { min_gop_ms: 1.2 }, { max_gop_ms: Infinity },
      { sealed_gops: null }, { dropped_or_gap_events: -1 }, { fallback_used: null }, { hdmi_mirror_ready: 1 },
      { issues: ["unknown"] }, { attempts: Array(1) }, { attempts: [{ ...attempt, outcome: "pass" }] },
      { attempts: [{ ...attempt, extra: true }] }, { attempts: [{ encoder: "copy", outcome: "passed" }] },
      { attempts: [Object.values(attempt)] }, { report_json: {} }, { summary: undefined }]) {
      expect(() => parseCaptureReply({ ...result, ...patch })).toThrow(TypeError);
    }
  });
  test("all tags, explicit nulls, optional source and exact unsigned decimal identities", () => {
    const { source_kind, ...implicit } = direct;
    for (const request of [list, { op: "look" }, direct, implicit, { op: "status" }, stop, { ...stop, run_id: "0" }]) {
      expect(parseCaptureRequest(request)).toBe(request);
    }
    for (const reply of [disabled, catalog, idle, running, stale, { kind: "seen", obs: "arriving", cameras: max }, { ...running, device_name: "Front", mode_label: "1080p", encoder: "hardware", detail: "ready" }]) {
      expect(parseCaptureReply(reply)).toBe(reply);
    }
    for (const state of ["idle", "opening", "warming", "streaming", "lost", "stopped"]) {
      expect(parseCaptureReply({ ...running, state })).toMatchObject({ state });
    }
    for (const reason of ["denied", "stale_catalog", "stale_run", "device_unavailable", "unsupported_mode",
      "unsupported_platform", "busy", "unavailable"]) {
      expect(parseCaptureReply({ ...stale, reason })).toMatchObject({ reason });
    }
  });
  test("bad epochs and run IDs never round, coerce, overflow or parse as tuples", () => {
    for (const value of [-1, 0, 1, 1n, false, [], {}, "", "01", "+1", "-1", " 1", "1\n", "0.2", "1e3",
      "18446744073709551616", "1".repeat(30)]) {
      expect(() => parseCaptureRequest({ ...direct, catalog_epoch: value })).toThrow();
      expect(() => parseCaptureRequest({ ...stop, run_id: value })).toThrow();
      expect(() => parseCaptureReply({ ...catalog, catalog_epoch: value })).toThrow();
      expect(() => parseCaptureReply({ ...running, run_id: value })).toThrow();
    }
  });
  test("rejects unknown variants and missing, extra or malformed request fields", () => {
    for (const bad of [null, [], Object.values(direct), Object.assign([], list), { op: "devices" },
      { ...list, extra: true }, { op: "stop" }, { op: "status", run_id: null }, { ...direct, device_id: null },
      { ...direct, mode_id: 2 }, { ...direct, audio_mode: "none" }, { ...direct, source_kind: undefined },
      { ...direct, source_kind: null }, { ...direct, source_kind: { direct: null } },
      { ...direct, audio_mode: { silent_synthetic: null } }, { ...direct, source_kind: "obs_backup" }]) {
      expect(() => parseCaptureRequest(bad)).toThrow("Invalid capture_step request");
    }
  });
  test("rejects positional replies, nested tuples, sparse lists and invalid mode numbers", () => {
    const nested = (item: unknown) => ({ ...catalog, devices: [{ ...device, modes: [item] }] });
    for (const bad of [null, [], Object.values(running), Object.assign([], disabled), { kind: "started" },
      { ...disabled, detail: null }, { ...catalog, devices: {} }, { ...catalog, devices: Array(2) },
      { ...catalog, devices: [Object.values(device)] }, { ...catalog, devices: [{ ...device, subtitle: null }] },
      { ...catalog, ffmpeg: true }, { ...catalog, system: "beos" }, { kind: "seen", obs: "live", cameras: null }, { kind: "seen", obs: "none", cameras: 1 }, nested(Object.values(mode)), nested({ ...mode, extra: true }),
      nested({ ...mode, width: -1 }), nested({ ...mode, height: 0 }), nested({ ...mode, fps_num: 29.97 }),
      nested({ ...mode, fps_den: 0 }), nested({ ...mode, width: Infinity }), nested({ ...mode, fps_num: NaN }),
      nested({ ...mode, width: 2 ** 32 }), nested({ ...mode, supported: "yes" }), nested({ ...mode, copy_eligible: 0 }),
      nested({ ...mode, pixel_format: null }), nested({ ...mode, unsupported_reason: false })]) {
      expect(() => parseCaptureReply(bad)).toThrow("Invalid capture_step reply");
    }
  });
  test("rejects unknown status, provenance, source, reason and omitted nullable fields", () => {
    const { encoder, ...missing } = running;
    for (const bad of [missing, { ...running, state: "live" }, { ...running, source_kind: "usb" },
      { ...running, audio_provenance: "silent" }, { ...running, detail: [] }, { ...running, mode_label: 1 },
      { ...stale, reason: "unknown" }, { kind: "rejected", reason: "busy" }]) {
      expect(() => parseCaptureReply(bad)).toThrow();
    }
  });
});

describe("Identify camera selection and ownership", () => {
  test("recommends supported 1080p30, shows fractional rate and hides driver details", async () => {
    const { camera, calls } = setup(catalog, running, idle);
    await camera.refresh();
    expect(camera.mode()).toBe(mode);
    expect(modeName(mode)).toBe("1080p at 30 fps");
    expect(modeName({ ...mode, pixel_format: "auto" })).toBe("1080p at 30 fps (test it first)");
    expect(modeName(unsupported)).toBe("1080p at 29.97 fps, not supported yet");
    expect(cameraName(device, 0)).toBe("Front camera");
    for (const name of ["/dev/video3", "Camera (/dev/video0)", "Station 1", "V4L2", "FFmpeg camera", "FLV", ""]) {
      expect(cameraName({ ...device, name }, 1)).toBe("Camera 2");
    }
    expect(camera.audioLabel()).toBe("No camera audio");
    expect(await camera.start()).toBe(true);
    expect(camera.audioLabel()).toBe("No camera audio");
    await camera.stop();
    expect(calls).toEqual([list, direct, stop]);
  });
  test("the start line only names a camera that can start, and says what else is true", async () => {
    let finish!: (reply: CaptureReply) => void;
    const slow = setup(new Promise(resolve => { finish = resolve; }));
    const looking = slow.camera.refresh();
    expect(slow.camera.line()).toBe("Looking for cameras");
    expect(slow.camera.searchHelps()).toBe(false);
    finish(catalog); await looking;
    expect(slow.camera.line()).toBe("Front camera");
    expect(slow.camera.searchHelps()).toBe(false);
    const other = setup({ ...catalog, devices: [{ ...device, modes: [unsupported] }] }).camera;
    await other.refresh();
    expect(other.line()).toBe("Video from OBS");
    expect(other.help()[1]).toBe("Live Delay cannot use Front camera. To use another camera, plug it in and choose “Look for cameras again”.");
    await other.selectDevice(other.catalog()!.devices[0]);
    expect(other.line()).toBe("Live Delay cannot use Front camera");
    expect(other.searchHelps()).toBe(true);
    const broken = setup(new Error("no answer")).camera;
    await broken.refresh();
    expect(broken.message()).toBe("The cameras could not be listed. Choose “Look for cameras again”.");
    expect(broken.line()).toBe("Video from OBS");
    expect(broken.searchHelps()).toBe(true);
    const legacy = setup(disabled).camera;
    await legacy.refresh();
    expect(legacy.line()).toBe("Video from OBS");
  });
  test("a name that the system says twice is said once", () => {
    const named = (name: string) => cameraName({ device_id: "a", name, subtitle: "", modes: [] }, 0);
    expect(["Desk Cam 2: Desk Cam", "HD Webcam: HD Webcam", "Webcam: Webcam C920", "Desk: Front", "Studio: ", "Plain"].map(named))
      .toEqual(["Desk Cam 2", "HD Webcam", "Webcam C920", "Desk: Front", "Studio:", "Plain"]);
  });
  test("cameras with the same name get a number in the order of the list, and others do not", async () => {
    const twin = (id: string, name = "USB Camera") => ({ ...device, device_id: id, name });
    const devices = [twin("a"), twin("b", "Front"), twin("c"), twin("d", "/dev/video0")];
    expect(cameraNames(devices)).toEqual(["USB Camera (1)", "Front", "USB Camera (2)", "Camera 4"]);
    const { camera } = setup({ ...catalog, devices });
    await camera.refresh();
    await camera.selectDevice(devices[2]);
    expect(camera.line()).toBe("USB Camera (2)");
    await camera.selectDevice(devices[1]);
    expect(camera.line()).toBe("Front");
  });
  test("a press waits for the picture before the start to open and close, and is not lost", async () => {
    let opened!: (reply: CaptureReply) => void, closed!: (reply: CaptureReply) => void;
    const { camera, calls } = setup(catalog, new Promise(done => { opened = done; }), new Promise(done => { closed = done; }));
    await camera.refresh();
    void camera.startPreview();
    const first = camera.setMode(device.modes[1]), second = camera.setBackup(true);
    opened(running);
    await new Promise(done => setTimeout(done, 0));
    expect(calls).toEqual([list, direct, stop]);
    closed(idle);
    await Promise.all([first, second]);
    expect(camera.mode()).toEqual(device.modes[1]);
    expect(camera.backup()).toBe(true);
  });
  test("a camera test that could not be stopped can be stopped again", async () => {
    const { camera, calls } = setup(catalog, { ...fixture("running"), elapsed_secs: 0 }, new Error("x"), new Error("x"), fixture("idle"));
    await camera.refresh();
    await camera.startProbe();
    expect(await camera.stopTest()).toBe(false);
    expect([camera.probing(), camera.stopFailed(), camera.canStart()]).toEqual([true, true, false]);
    expect(camera.line()).toContain("the camera test is still running");
    expect(await camera.stopAgain()).toBe(true);
    expect([camera.probing(), camera.stopFailed(), camera.canStart(), camera.message()]).toEqual([false, false, true, ""]);
    expect(calls).toEqual([list, probeStart, probeCancel, probeCancel, probeCancel]);
    await camera.stop();
  });
  test("the picture quality is automatic until a person picks one, and for every other camera", async () => {
    const other = { ...device, device_id: "d2" };
    const { camera, calls } = setup({ ...catalog, devices: [device, other] }, running, idle);
    await camera.refresh();
    expect(camera.automatic()).toBe(true);
    await camera.setMode(device.modes[1]);
    expect([camera.automatic(), camera.mode()]).toEqual([false, device.modes[1]]);
    await camera.setMode();
    expect([camera.automatic(), camera.mode()]).toEqual([true, mode]);
    await camera.setMode(device.modes[1]);
    await camera.selectDevice(other);
    expect([camera.automatic(), camera.mode()]).toEqual([true, mode]);
    expect(await camera.start()).toBe(true);
    await camera.stop();
    expect(calls).toEqual([list, { ...direct, device_id: "d2" }, stop]);
  });
  test("only ambiguous camera modes need friendly format names", () => {
    const h264 = { ...mode, mode_id: "a", pixel_format: "h264" };
    const mjpeg = { ...mode, mode_id: "b", pixel_format: "mjpeg", fps_num: 60, fps_den: 2 };
    const unknown = { ...mode, mode_id: "c", pixel_format: "/dev/video0" };
    const modes = [h264, mjpeg, unknown, unsupported];
    expect(modeName(h264, modes)).toBe("1080p at 30 fps (H.264)");
    expect(modeName(mjpeg, modes)).toBe("1080p at 30 fps (MJPEG)");
    expect(modeName(unknown, modes)).toBe("1080p at 30 fps (Format 3)");
    expect(modeName(unsupported, modes)).toBe("1080p at 29.97 fps, not supported yet");
    expect(modeName(h264, [h264, { ...h264, width: 1440 }])).toBe("1920 x 1080 at 30 fps (H.264)");
  });
  test("selects only supported modes for the current device", async () => {
    const other = { ...device, device_id: "d2", modes: [unsupported] };
    const { camera, calls } = setup({ ...catalog, devices: [other, device] }, running, idle);
    await camera.refresh();
    expect(camera.device()).toBe(device);
    camera.selectDevice(other);
    expect(camera.canStart()).toBe(false);
    camera.setMode(mode);
    expect(await camera.start()).toBe(false);
    camera.selectDevice(device);
    camera.setMode(unsupported);
    expect(await camera.start()).toBe(false);
    camera.setMode(device.modes[1]);
    expect(await camera.start()).toBe(true);
    await camera.stop();
    expect(calls).toEqual([list, { ...direct, mode_id: "m1" }, stop]);
  });
  test("refreshes stale choices but never silently retries against a new camera or epoch", async () => {
    const updated = { ...catalog, catalog_epoch: "1", devices: [{ ...device, device_id: "new" }] };
    const { camera, calls } = setup(catalog, stale, updated, running, idle);
    await camera.refresh();
    expect(await camera.start()).toBe(false);
    expect(camera.message()).toContain("camera list changed");
    expect(calls).toEqual([list, direct, list]);
    expect(await camera.start()).toBe(true);
    await camera.stop();
    expect(calls).toEqual([list, direct, list, { ...direct, catalog_epoch: "1", device_id: "new" }, stop]);
  });
  test("only an explicit answer that there are no cameras here hides them, and an error names no path", async () => {
    const { camera, calls } = setup(new Error("/dev/video0"), disabled);
    await camera.refresh();
    expect(camera.message()).not.toContain("/dev/");
    expect(camera.legacy()).toBe(false);
    await camera.refresh();
    expect(camera.legacy()).toBe(true);
    expect(await camera.start()).toBe(true);
    await camera.stop();
    expect(calls).toEqual([list, list]);
  });
  test("status cannot grant ownership of a successor, even if stop says stale", async () => {
    const { camera, calls } = setup(catalog, running, { ...running, state: "streaming" },
      { ...running, run_id: max }, { ...stale, reason: "stale_run" });
    await camera.refresh();
    await camera.start();
    expect(await camera.check()).toBe(true);
    expect(await camera.check()).toBe(false);
    await camera.stop();
    await camera.stop();
    expect(calls).toEqual([list, direct, { op: "status" }, { op: "status" }, stop]);
  });
  test("cleanup during start releases only the late result and does not start playback", async () => {
    let finish!: (reply: CaptureReply) => void;
    const { camera, calls } = setup(catalog, new Promise(resolve => { finish = resolve; }), idle);
    await camera.refresh();
    const starting = camera.start();
    expect(await camera.start()).toBe(false);
    await camera.refresh();
    await camera.stop();
    finish(running);
    expect(await starting).toBe(false);
    expect(calls).toEqual([list, direct, stop]);
  });
  test("late status cannot change audio or own another run after cleanup", async () => {
    let finish!: (reply: CaptureReply) => void;
    const { camera, calls } = setup(catalog, running, new Promise(resolve => { finish = resolve; }), idle);
    await camera.refresh();
    await camera.start();
    const checking = camera.check();
    await camera.check();
    await camera.stop();
    finish({ ...running, run_id: max, audio_provenance: "real_paired" });
    await checking;
    expect(camera.audioLabel()).toBe("No camera audio");
    expect(calls).toEqual([list, direct, { op: "status" }, stop]);
  });
  test("a start without a concrete run ID cannot confer ownership", async () => {
    const { camera, calls } = setup(catalog, { ...running, run_id: null });
    await camera.refresh();
    expect(await camera.start()).toBe(false);
    await camera.stop();
    expect(calls).toEqual([list, direct]);
  });
  test("temporary loss shields playback without cancelling reconnect; stopped is terminal", async () => {
    const { camera, calls } = setup(catalog, running, { ...running, state: "lost" },
      { ...running, state: "streaming" }, { ...running, state: "stopped" });
    await camera.refresh();
    await camera.start();
    expect(await camera.check()).toBe(true);
    expect(camera.reconnecting()).toBe(true);
    expect(await camera.check()).toBe(true);
    expect(camera.reconnecting()).toBe(false);
    expect(await camera.check()).toBe(false);
    await camera.stop();
    expect(calls).toEqual([list, direct, { op: "status" }, { op: "status" }, { op: "status" }]);
  });
  test("an immediately stopped run is terminal without another stop request", async () => {
    const { camera, calls } = setup(catalog, { ...running, state: "stopped" });
    await camera.refresh();
    expect(await camera.start()).toBe(false);
    await camera.stop();
    expect(calls).toEqual([list, direct]);
  });
  test("manual stop while reconnecting releases the original run", async () => {
    const { camera, calls } = setup(catalog, { ...running, state: "lost" }, disabled);
    await camera.refresh();
    expect(await camera.start()).toBe(true);
    expect(camera.reconnecting()).toBe(true);
    expect(await camera.stop()).toBe(true);
    expect(calls).toEqual([list, direct, stop]);
  });
  const busy = { ...stale, reason: "busy" } as const;
  for (const failure of [busy, new Error("transport")]) {
    test(`concurrent stops retry only the owned ID after ${failure instanceof Error ? "failure" : "busy"}`, async () => {
      const { camera, calls } = setup(catalog, running, failure, { ...running, state: "stopped" });
      await camera.refresh();
      await camera.start();
      const pending = camera.stop();
      expect(camera.stop()).toBe(pending);
      expect(await pending).toBe(true);
      await camera.stop();
      expect(calls).toEqual([list, direct, stop, stop]);
    });
  }
  test("unconfirmed status ends playback; exhausted stop retries retain ownership for manual retry", async () => {
    const { camera, calls } = setup(catalog, running, new Error("status"), busy, new Error("stop failed"), idle);
    await camera.refresh();
    await camera.start();
    expect(await camera.check()).toBe(false);
    expect(await camera.stop()).toBe(false);
    expect(camera.message()).toContain("Could not confirm");
    expect(calls).toEqual([list, direct, { op: "status" }, stop, stop]);
    expect(await camera.stop()).toBe(true);
    expect(camera.stopFailed()).toBe(false);
    expect(camera.message()).toBe("");
    expect(calls).toEqual([list, direct, { op: "status" }, stop, stop, stop]);
  });
});

describe("Identify camera check", () => {
  test("only the supported direct choice can be checked, never OBS, disabled or unsupported", async () => {
    const { camera, calls } = setup(catalog, disabled);
    await camera.refresh();
    expect(camera.showProbe()).toBe(true);
    camera.setBackup(true);
    expect(camera.showProbe()).toBe(false);
    expect(await camera.startProbe()).toBe(false);
    camera.setBackup(false);
    camera.setMode(unsupported);
    expect(camera.showProbe()).toBe(false);
    expect(await camera.startProbe()).toBe(false);
    await camera.refresh();
    expect(camera.legacy()).toBe(true);
    expect(camera.showProbe()).toBe(false);
    expect(await camera.startProbe()).toBe(false);
    expect(camera.canStart()).toBe(true);
    expect(calls).toEqual([list, list]);
  });
  test("a stale camera check refreshes once without probing the replacement", async () => {
    const { camera, calls } = setup(catalog, stale, { ...catalog, catalog_epoch: "2" });
    await camera.refresh();
    expect(await camera.startProbe()).toBe(false);
    expect(camera.catalog()?.catalog_epoch).toBe("2");
    expect(camera.message()).toContain("camera list changed");
    expect(camera.probe()).toBeUndefined();
    expect(camera.canStart()).toBe(true);
    expect(calls).toEqual([list, probeStart, list]);
  });
  test("a check without an ID cannot confer ownership", async () => {
    const { camera, calls } = setup(catalog, { ...fixture("running"), probe_id: null });
    await camera.refresh();
    expect(await camera.startProbe()).toBe(false);
    await camera.stop();
    expect(calls).toEqual([list, probeStart]);
  });
  test("a late start after cleanup cancels only its returned ID", async () => {
    let finish!: (reply: CaptureReply) => void;
    const { camera, calls } = setup(catalog, new Promise(resolve => { finish = resolve; }), fixture("cancelled"));
    await camera.refresh();
    const starting = camera.startProbe();
    expect(camera.canStart()).toBe(false);
    expect(await camera.startProbe()).toBe(false);
    const stopped = camera.stop();
    finish(fixture("running"));
    expect(await starting).toBe(false);
    expect(await stopped).toBe(true);
    expect(calls).toEqual([list, probeStart, probeCancel]);
  });
  test("cancel is single-flight, retries busy once and keeps the original ID until confirmation", async () => {
    const { camera, calls } = setup(catalog, fixture("running"), { ...stale, reason: "busy" },
      { ...stale, reason: "unavailable" }, fixture("cancelled"));
    await camera.refresh();
    await camera.startProbe();
    const cancelling = camera.cancelProbe();
    expect(camera.cancelProbe()).toBe(cancelling);
    expect(await cancelling).toBe(false);
    expect(camera.stopFailed()).toBe(true);
    expect(camera.canStart()).toBe(false);
    expect(calls).toEqual([list, probeStart, probeCancel, probeCancel]);
    expect(await camera.cancelProbe()).toBe(true);
    expect(camera.stopFailed()).toBe(false);
    expect(camera.probe()).toBeUndefined();
    expect(camera.canStart()).toBe(true);
    await camera.stop();
    expect(calls).toEqual([list, probeStart, probeCancel, probeCancel, probeCancel]);
  });
  test("a verdict and report belong only to the checked camera and setting", async () => {
    const other = { ...device, device_id: "other" };
    const { camera } = setup({ ...catalog, devices: [device, other] }, fixture("passed"), fixture("passed"),
      fixture("passed"), fixture("passed"), catalog);
    await camera.refresh();
    for (const change of [() => camera.setMode(device.modes[1]), () => camera.selectDevice(other),
      () => camera.setBackup(true), () => camera.refresh()]) {
      await camera.startProbe();
      expect(camera.probe()?.report_json).toBe(fixture("passed").report_json);
      await change();
      expect(camera.probe()).toBeUndefined();
      camera.setBackup(false);
    }
  });
  test("a failed start clears a previous camera-ready verdict and report", async () => {
    const { camera } = setup(catalog, fixture("passed"), { ...stale, reason: "device_unavailable" });
    await camera.refresh();
    await camera.startProbe();
    expect(camera.probe()?.state).toBe("passed");
    expect(await camera.start()).toBe(false);
    expect(camera.message()).toContain("does not answer");
    expect(camera.probe()).toBeUndefined();
  });
  test("probe errors do not follow a new camera, setting, OBS backup or refresh", async () => {
    const other = { ...device, device_id: "other" };
    const failure = { ...stale, reason: "busy" } as const;
    const { camera } = setup({ ...catalog, devices: [device, other] }, failure, failure, failure, failure, catalog);
    await camera.refresh();
    for (const change of [() => camera.setMode(device.modes[1]), () => camera.selectDevice(other),
      () => camera.setBackup(true), () => camera.refresh()]) {
      expect(await camera.startProbe()).toBe(false);
      expect(camera.message()).toContain("in use");
      await change();
      expect(camera.message()).toBe("");
      camera.setBackup(false);
    }
  });
  test("progress, verdicts and every issue give plain advice without raw diagnostics", () => {
    const hints: Record<ProbeIssue, string> = {
      frame_rate_drop: "brighter lighting", gop_too_short: "cannot use this picture quality", gop_too_long: "cannot use this picture quality",
      stream_interrupted: "cable at both ends", incompatible_stream: "another picture quality, or use the video from OBS",
      encoder_unavailable: "cannot process the camera picture", hdmi_not_mirrored: "same picture as this computer",
    };
    const noisy = "V4L2 FLV FFmpeg Station \xB7\u2022\u2219";
    const text = (reply: ProbeReply) => {
      const line = probeText({ ...reply, summary: noisy, selected_encoder: noisy, report_json: noisy,
        attempts: [{ encoder: noisy, outcome: "failed", reason: noisy }] });
      expect(line).not.toMatch(/v4l2|flv|ffmpeg|station|[\xB7\u2022\u2219]/i);
      return line;
    };
    for (const [issue, hint] of Object.entries(hints)) {
      const result = { ...fixture("failed"), issues: [issue as ProbeIssue] };
      expect(parseCaptureReply(result)).toBe(result);
      expect(text(result)).toContain(hint);
    }
    expect(text(fixture("running"))).toBe("Testing the camera, 18 of 60 seconds.");
    expect(text(fixture("passed"))).toBe("The camera works at 30.0 fps.");
    expect(text({ ...fixture("passed"), hdmi_mirror_ready: false })).toContain("same picture as this computer");
    expect(text({ ...fixture("passed"), measured_fps_x100: null })).toBe("The camera works.");
    expect(text(fixture("fallback"))).toStartWith("The camera works at 30.0 fps. This computer has to work harder for it, so close programs that you do not need.");
    expect(text({ ...fixture("failed"), issues: [] })).toContain("Choose another picture quality");
  });
});

describe("camera check polling", () => {
  beforeEach(() => { jest.useFakeTimers(); });
  afterEach(() => { jest.clearAllTimers(); jest.useRealTimers(); });
  async function advance(ms: number) {
    jest.advanceTimersByTime(ms);
    await new Promise<void>(resolve => setImmediate(resolve));
  }
  for (const state of ["passed", "fallback", "failed"] as const) {
    test(`polls once a second until ${state}, locking selection and delay only during the check`, async () => {
      const { camera, calls } = setup(catalog, { ...fixture("running"), elapsed_secs: 0 }, fixture("running"), fixture(state));
      await camera.refresh();
      expect(await camera.startProbe()).toBe(true);
      expect(camera.canStart()).toBe(false);
      expect(await camera.start()).toBe(false);
      expect(await camera.startProbe()).toBe(false);
      await camera.refresh();
      camera.selectDevice();
      camera.setBackup(true);
      camera.setMode(unsupported);
      expect(camera.showProbe()).toBe(true);
      await advance(999);
      expect(calls).toEqual([list, probeStart]);
      await advance(1);
      expect(camera.probe()?.elapsed_secs).toBe(18);
      expect(camera.canStart()).toBe(false);
      await advance(1000);
      expect(camera.probe()).toEqual(fixture(state));
      expect(camera.canStart()).toBe(true);
      await advance(3000);
      await camera.stop();
      expect(calls).toEqual([list, probeStart, probeStatus, probeStatus]);
    });
  }
  test("one outstanding status cannot overwrite cancellation or trigger further polls", async () => {
    let finish!: (reply: CaptureReply) => void;
    const { camera, calls } = setup(catalog, fixture("running"), new Promise(resolve => { finish = resolve; }), fixture("cancelled"));
    await camera.refresh();
    await camera.startProbe();
    await advance(4000);
    expect(calls).toEqual([list, probeStart, probeStatus]);
    const cancelling = camera.cancelProbe();
    expect(camera.stop()).toBe(cancelling);
    await cancelling;
    finish(fixture("passed"));
    await advance(3000);
    expect(camera.probe()).toBeUndefined();
    expect(calls).toEqual([list, probeStart, probeStatus, probeCancel]);
  });
  test("a hung status times out, cancels the owned probe and fences its late verdict", async () => {
    let finish!: (reply: CaptureReply) => void;
    const { camera, calls } = setup(catalog, fixture("running"), new Promise(resolve => { finish = resolve; }), fixture("cancelled"));
    await camera.refresh();
    await camera.startProbe();
    await advance(1000);
    await advance(5000);
    expect(camera.canStart()).toBe(true);
    expect(camera.message()).toContain("Try again");
    finish(fixture("passed"));
    await advance(2000);
    expect(camera.probe()).toBeUndefined();
    expect(calls).toEqual([list, probeStart, probeStatus, probeCancel]);
  });
  test("one missed poll is recoverable; repeated failures cancel the owned check", async () => {
    const { camera, calls } = setup(catalog, fixture("running"), { ...stale, reason: "busy" }, fixture("running"),
      new Error("transport"), { ...stale, reason: "unavailable" }, fixture("cancelled"));
    await camera.refresh();
    await camera.startProbe();
    for (let tick = 0; tick < 3; tick++) {
      await advance(1000);
      expect(camera.probing()).toBe(true);
    }
    await advance(1000);
    expect(camera.message()).toContain("Try again");
    expect(camera.canStart()).toBe(true);
    await advance(2000);
    expect(calls).toEqual([list, probeStart, probeStatus, probeStatus, probeStatus, probeStatus, probeCancel]);
  });
  for (const end of [disabled, fixture("idle"), fixture("cancelled")]) {
    test(`polling stops on ${end.kind === "probe" ? end.state : end.kind} without cancelling again`, async () => {
      const { camera, calls } = setup(catalog, fixture("running"), end);
      await camera.refresh();
      await camera.startProbe();
      await advance(1000);
      expect(camera.canStart()).toBe(true);
      expect(camera.showProbe()).toBe(end.kind !== "disabled");
      expect(camera.probe()).toBeUndefined();
      await advance(2000);
      await camera.stop();
      expect(calls).toEqual([list, probeStart, probeStatus]);
    });
  }
  test("a successor status never grants ownership or displays another camera's verdict", async () => {
    const { camera, calls } = setup(catalog, fixture("running"), { ...fixture("passed"), probe_id: max },
      { ...stale, reason: "stale_run" });
    await camera.refresh();
    await camera.startProbe();
    await advance(1000);
    expect(camera.probe()).toBeUndefined();
    expect(camera.canStart()).toBe(true);
    expect(calls).toEqual([list, probeStart, probeStatus, probeCancel]);
  });
});

describe("in-place Live Delay camera recovery", () => {
  const initial: Target = { station_id: "local-program", session_id: "2".repeat(32), binding_epoch: "1", reader: null, revision: "0" };
  const fresh = { ...initial, revision: "8" };
  const replacement = { ...catalog, catalog_epoch: "2", devices: [{ ...device, device_id: "rear" }] };
  const restarted = { ...running, run_id: "7" };
  function bench(...responses: Parameters<typeof setup>) {
    const { port, calls } = setup(...responses);
    const starts: Target[] = [];
    const events: string[] = [];
    const display = { target: fresh as Target, hidden: false };
    const session = createDelaySession({ async step(request) {
      events.push(request.op);
      return { kind: "described", target: display.target };
    } }, initial, port, (target, _, show) => {
      starts.push(target);
      let stopped = false;
      return {
        async tick() {}, resume() {}, setSignalLost(lost) { if (lost) show("warming"); },
        async stop() {
          if (!stopped) { stopped = true; events.push("stop"); show("stopped"); }
          return true;
        },
      };
    }, () => display.hidden);
    return { ...session, calls, starts, events, display };
  }

  test("hide, return and switch waits for late probe ownership and confirmed cancellation", async () => {
    let started!: (reply: CaptureReply) => void, cancelled!: (reply: CaptureReply) => void;
    const s = bench(catalog, new Promise(resolve => { started = resolve; }),
      new Promise(resolve => { cancelled = resolve; }), replacement);
    await s.camera().refresh();
    const checking = s.camera().startProbe();
    s.display.hidden = true;
    s.stop();
    s.display.hidden = false;
    const switching = s.switchCamera();
    started(fixture("running"));
    await new Promise<void>(resolve => setImmediate(resolve));
    expect(s.calls).toEqual([list, probeStart, probeCancel]);
    expect(s.events).toEqual([]);
    expect(s.switching()).toBe(true);
    cancelled(fixture("cancelled"));
    expect(await checking).toBe(false);
    await switching;
    expect(s.status()).toBe("identify");
    // Someone who tested a camera wants that one, so another one does not take its place.
    expect(s.camera().line()).toBe("Front camera is not connected");
    expect(s.calls).toEqual([list, probeStart, probeCancel, list]);
    s.stop();
  });

  test("hiding Identify cancels the check before switching, with no playback or duplicate cleanup", async () => {
    const s = bench(catalog, fixture("running"), fixture("cancelled"), replacement);
    await s.camera().refresh();
    await s.camera().startProbe();
    await s.start(12000);
    await s.start(45000);
    expect(s.starts).toEqual([]);
    s.display.hidden = true;
    s.stop();
    s.stop();
    expect(s.calls).toEqual([list, probeStart, probeCancel]);
    s.display.hidden = false;
    await s.switchCamera();
    expect(s.status()).toBe("identify");
    expect(s.camera().probe()).toBeUndefined();
    expect(s.calls).toEqual([list, probeStart, probeCancel, list]);
    s.stop();
  });

  test("switch releases playback, describes the idle display and reopens Identify without navigation", async () => {
    const s = bench(catalog, { ...running, state: "lost" }, idle, replacement);
    try {
      const original = s.camera();
      await original.refresh();
      await s.start(12000);
      expect(s.canSwitch()).toBe(true);
      await Promise.all([s.switchCamera(), s.switchCamera()]);
      expect(s.events).toEqual(["stop", "describe"]);
      expect(s.calls).toEqual([list, direct, stop, list]);
      expect(s.status()).toBe("identify");
      expect(s.camera()).not.toBe(original);
      expect(s.camera().device()?.device_id).toBe("rear");
      const source = await Bun.file(new URL("../src/components/delay/DelayStage.tsx", import.meta.url)).text();
      expect(source).not.toContain("location.reload");
      expect(source).toContain("<Show when={canSwitch()}>");
      expect(source).toContain("onClick={switchCamera}>Change camera</button>");
    } finally { s.stop(); }
  });

  test("terminal loss offers switching and starts the new selection only with the freshly described revision", async () => {
    const s = bench(catalog, running, { ...running, state: "stopped" }, replacement, restarted, idle);
    try {
      await s.camera().refresh();
      await s.start(12000);
      expect(s.canSwitch()).toBe(false);
      await s.checkCamera();
      expect(s.status()).toBe("stopped");
      expect(s.canSwitch()).toBe(true);
      await s.switchCamera();
      expect(s.status()).toBe("identify");
      expect(s.camera().message()).toBe("");
      expect(s.starts).toEqual([initial]);
      await s.start(45000);
      expect(s.status()).toBe("warming");
      expect(s.starts).toEqual([initial, fresh]);
      expect(s.calls).toEqual([list, direct, { op: "status" }, list, { ...direct, catalog_epoch: "2", device_id: "rear" }]);
    } finally { s.stop(); }
    expect(s.calls.at(-1)).toEqual({ op: "stop", run_id: restarted.run_id });
  });

  test("a busy display or hidden page cannot reopen the picker", async () => {
    const s = bench(catalog, { ...running, state: "lost" }, idle, replacement);
    try {
      await s.camera().refresh();
      await s.start(12000);
      s.display.target = { ...fresh, reader: `${"3".repeat(32)}-1` };
      await s.switchCamera();
      expect(s.status()).toBe("stopped");
      s.display.target = fresh;
      const switching = s.switchCamera();
      s.display.hidden = true;
      await switching;
      expect(s.status()).toBe("stopped");
      expect(s.calls).toEqual([list, direct, stop]);
      s.display.hidden = false;
      await s.switchCamera();
      expect(s.status()).toBe("identify");
    } finally { s.stop(); }
  });

  test("a stopped OBS session goes back to the start screen and plays only after another press", async () => {
    const s = bench(disabled, disabled);
    await s.camera().refresh();
    await s.start(12000);
    expect(s.canSwitch()).toBe(false);
    s.stop();
    expect(s.canSwitch()).toBe(true);
    s.display.target = { ...fresh, reader: `${"3".repeat(32)}-1` };
    await s.switchCamera();
    expect(s.status()).toBe("stopped");
    expect(s.detail()).toBe("This screen is not ready yet. Check the TV or monitor, then try again.");
    s.display.target = fresh;
    await s.switchCamera();
    expect(s.status()).toBe("identify");
    expect(s.starts).toEqual([initial]);
    await s.start(12000);
    expect(s.starts).toEqual([initial, fresh]);
    s.stop();
  });
});

test("desktop sends exact capture_step envelopes, rejecting transport and parse errors without simulation", async () => {
  const previous = Object.getOwnPropertyDescriptor(globalThis, "window");
  const calls: unknown[] = [];
  const invoke = async (cmd: string, args: unknown) => {
    calls.push([cmd, args]);
    if (calls.length === 1) return catalog;
    if (calls.length === 2) return ["status", 1];
    throw new Error("transport failed");
  };
  try {
    Object.defineProperty(globalThis, "window", { configurable: true, value: { __TAURI_INTERNALS__: { invoke } } });
    expect(await capturePortLive.step(list)).toEqual(catalog);
    await expect(capturePortLive.step(direct)).rejects.toThrow("Invalid capture_step reply");
    await expect(capturePortLive.step(stop)).rejects.toThrow("transport failed");
    await expect(capturePortLive.step({ ...stop, run_id: "01" })).rejects.toThrow("Invalid capture_step request");
    expect(calls).toEqual([list, direct, stop].map(request => ["capture_step", { request }]));
    Reflect.deleteProperty(globalThis, "window");
    await expect(capturePortLive.step(list)).rejects.toThrow("desktop");
  } finally {
    if (previous) Object.defineProperty(globalThis, "window", previous);
    else Reflect.deleteProperty(globalThis, "window");
  }
});

describe("experimental deinterlace switch for older cameras", () => {
  const idA = "a".repeat(64);
  const idB = "b".repeat(64);
  const camA = { ...device, device_id: idA, name: "Tape Cam A", modes: [{ ...mode, mode_id: "uyvy-480", width: 720, height: 480, pixel_format: "uyvy422" }] };
  const camB = { ...device, device_id: idB, name: "Desk Cam B", modes: [mode] };
  const twoCams: CaptureReply = { kind: "devices", catalog_epoch: max, devices: [camA, camB], ffmpeg: "ready", system: "debian", deinterlace_available: true };

  test("remembers the switch per camera across restarts, sends deinterlace to start and probe, and leaves other cameras off", async () => {
    const native = new NativeStartSettings();
    const openSettings = async () => {
      native.boot();
      return openStartSettings({
        read: async () => parseStartSettingsReply(native.read()),
        set: async (name, value) => parseStartSettingsReply(native.set(name, value)),
      });
    };
    const settings1 = await openSettings();
    const calls1: CaptureRequest[] = [];
    const port1: CapturePort = { async step(request) {
      if (parseCaptureRequest(request).op === "look") return { kind: "seen", obs: "none", cameras: null };
      calls1.push(request);
      if (request.op === "list") return twoCams;
      if (request.op === "start") return running;
      if (request.op === "stop") return { ...running, state: "stopped" };
      if (request.op === "probe_start") return fixture("passed");
      return idle;
    } };
    const first = createCameraSetup(port1, {}, settings1);
    await first.refresh();
    expect(first.device()?.device_id).toBe(idA);
    expect(first.showDeinterlace()).toBe(true);
    expect(first.deinterlace()).toBe(false);
    expect(first.choice()).not.toHaveProperty("deinterlace");

    // Start preview, toggle switch on -> stops preview before updating, persists for camA only.
    expect(await first.startPreview()).toBe(true);
    await first.setDeinterlace(true);
    expect(first.previewing()).toBe(false);
    expect(first.deinterlace()).toBe(true);
    expect(first.choice()?.deinterlace).toBe(true);
    expect(await first.startProbe()).toBe(true);
    expect(calls1.find(r => r.op === "probe_start")).toMatchObject({ device_id: idA, deinterlace: true });

    // Switch to camB: off by default and untouched by camA.
    await first.selectDevice(first.catalog()!.devices[1]);
    expect(first.device()?.device_id).toBe(idB);
    expect(first.deinterlace()).toBe(false);
    expect(first.choice()).not.toHaveProperty("deinterlace");
    await first.stop();
    await new Promise(resolve => setTimeout(resolve, 10));

    // Reopen Replay: camA remembers ON, camB stays OFF.
    const settings2 = await openSettings();
    const second = createCameraSetup(port1, {}, settings2);
    await second.refresh();
    expect(second.device()?.device_id).toBe(idA);
    expect(second.deinterlace()).toBe(true);
    expect(second.choice()?.deinterlace).toBe(true);
    await second.selectDevice(second.catalog()!.devices[1]);
    expect(second.deinterlace()).toBe(false);
    await second.stop();
  });

  test("stays off when FFmpeg lacks bwdif while keeping the camera usable, and hides on macOS", async () => {
    const noFilter: CaptureReply = { ...twoCams, deinterlace_available: false };
    const { camera: linuxNoBwdif } = setup(noFilter, running);
    await linuxNoBwdif.refresh();
    expect(linuxNoBwdif.showDeinterlace()).toBe(true);
    expect(linuxNoBwdif.deinterlaceAvailable()).toBe(false);
    expect(linuxNoBwdif.deinterlace()).toBe(false);
    await linuxNoBwdif.setDeinterlace(true);
    expect(linuxNoBwdif.deinterlace()).toBe(false);
    expect(linuxNoBwdif.canStart()).toBe(true);
    expect(await linuxNoBwdif.start()).toBe(true);
    await linuxNoBwdif.stop();

    const macCatalog: CaptureReply = { ...twoCams, system: "macos", deinterlace_available: false };
    const { camera: mac } = setup(macCatalog);
    await mac.refresh();
    expect(mac.showDeinterlace()).toBe(false);
    expect(mac.deinterlaceAvailable()).toBe(false);
  });

  test("refuses 25 and 50 fps PAL-only cameras with plain-words explanation", async () => {
    const palMode: CaptureModeDto = {
      ...mode, mode_id: "yuyv-576-25", width: 720, height: 576, fps_num: 25, fps_den: 1,
      supported: false, unsupported_reason: "Replay only uses 29.97 or 30 pictures per second. Cameras that send 25 or 50 fps are not supported.",
    };
    const palCatalog: CaptureReply = { ...twoCams, devices: [{ ...camA, name: "PAL Handycam", modes: [palMode] }] };
    const { camera: pal } = setup(palCatalog);
    await pal.refresh();
    expect(pal.help(true).join(" ")).toContain("25 or 50 pictures per second");
    expect(pal.help(true).join(" ")).toContain("29.97 or 30");
  });
});
