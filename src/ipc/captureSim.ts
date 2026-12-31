import {
  type CaptureSystem,
  type FfmpegState,
  type ObsVideo,
  parseCaptureReply,
  parseCaptureRequest,
  type CaptureDeviceDto,
  type CaptureModeDto,
  type CaptureReply,
  type CaptureRequest,
  type ProbeReply,
  type U64,
} from "../types/capture";
import type { CapturePort } from "./capture";

export type CaptureSurface = "desk" | "room_tv";

export interface CaptureSimRun {
  runId: U64;
  sourceKind: "direct";
  deviceName: string;
  modeLabel: string | null;
  audioProvenance: "silent_synthetic" | "real_paired";
  encoder: string;
  deinterlace: boolean;
}

export interface CaptureSimOptions {
  surface?: CaptureSurface;
  noDevices?: boolean;
  legacyDisabled?: boolean;
  signalLost?: boolean;
  obs?: ObsVideo;
  ffmpeg?: FfmpegState;
  system?: CaptureSystem;
  deinterlaceAvailable?: boolean;
  /** Other names for the first cameras. As many cameras as names. */
  names?: string[];
  /** The camera stops before it shows anything, as when the computer refuses it. */
  refused?: boolean;
  probeStepSecs?: number;
  onStart?: (run: CaptureSimRun) => void;
  onStop?: (runId: U64) => void;
  onLog?: (op: string, detail: string) => void;
}

function standardModes(prefix: string): CaptureModeDto[] {
  return [
    {
      mode_id: `${prefix}-h264-1080p30`,
      label: "1920 x 1080, 30 fps, h264",
      width: 1920,
      height: 1080,
      fps_num: 30,
      fps_den: 1,
      pixel_format: "h264",
      copy_eligible: true,
      supported: true,
      unsupported_reason: null,
    },
    {
      mode_id: `${prefix}-mjpeg-720p60`,
      label: "1280 x 720, 60 fps, mjpeg",
      width: 1280,
      height: 720,
      fps_num: 60,
      fps_den: 1,
      pixel_format: "mjpeg",
      copy_eligible: false,
      supported: true,
      unsupported_reason: null,
    },
    {
      mode_id: `${prefix}-mjpeg-2160p30`,
      label: "3840 x 2160, 30 fps, mjpeg",
      width: 3840,
      height: 2160,
      fps_num: 30,
      fps_den: 1,
      pixel_format: "mjpeg",
      copy_eligible: false,
      supported: false,
      unsupported_reason: "4K capture is not supported yet.",
    },
  ];
}

function defaultSyntheticDevices(): CaptureDeviceDto[] {
  return [
    {
      device_id: "cam-studio-a",
      name: "Studio Camera A",
      subtitle: "USB Capture Card",
      modes: standardModes("a"),
    },
    {
      device_id: "cam-desk-b",
      name: "Desk Angle B",
      subtitle: "HD Webcam",
      modes: standardModes("b"),
    },
  ];
}

function idleProbeReply(): ProbeReply {
  return {
    kind: "probe",
    probe_id: null,
    state: "idle",
    device_name: null,
    mode_label: null,
    target_secs: 0,
    elapsed_secs: 0,
    verdict: null,
    selected_encoder: null,
    fallback_used: false,
    measured_fps_x100: null,
    min_gop_ms: null,
    max_gop_ms: null,
    sealed_gops: 0,
    dropped_or_gap_events: 0,
    hdmi_mirror_ready: null,
    attempts: [],
    issues: [],
    summary: null,
    report_json: null,
  };
}

function idleStatusReply(): Extract<CaptureReply, { kind: "status" }> {
  return {
    kind: "status",
    run_id: null,
    state: "idle",
    source_kind: null,
    device_name: null,
    mode_label: null,
    audio_provenance: "none",
    encoder: null,
    detail: null,
  };
}

export interface CaptureSim {
  port: CapturePort;
  setSurface(surface: CaptureSurface): void;
  setNoDevices(noDevices: boolean): void;
  setLegacyDisabled(disabled: boolean): void;
  setSignalLost(lost: boolean): void;
  dropCamera(): void;
  replaceCamera(replacement: { device_id: string; name?: string } | null): void;
  setSystem(system: CaptureSystem): void;
  setObs(obs: ObsVideo): void;
  setFfmpeg(ffmpeg: FfmpegState): void;
  getActiveRun(): CaptureSimRun | undefined;
  getState(): {
    surface: CaptureSurface;
    noDevices: boolean;
    legacyDisabled: boolean;
    signalLost: boolean;
    obs: ObsVideo;
    catalogEpoch: U64;
    activeRun: CaptureSimRun | undefined;
  };
  resetRun(): void;
}

export function createCaptureSim(options: CaptureSimOptions = {}): CaptureSim {
  let surface: CaptureSurface = options.surface ?? "desk";
  let noDevices = options.noDevices ?? false;
  let legacyDisabled = options.legacyDisabled ?? false;
  let signalLost = options.signalLost ?? false;
  let obs = options.obs ?? "none";
  let ffmpeg = options.ffmpeg ?? "ready";
  let system: CaptureSystem = options.system ?? "debian";
  const deinterlaceAvailable = () => system === "macos" ? false : (options.deinterlaceAvailable ?? true);
  const probeStepSecs = Math.max(5, Math.min(60, Math.round(options.probeStepSecs ?? 20)));

  let catalogEpoch = 1n;
  let runSeq = 100n;
  let probeSeq = 500n;
  let activeRun: CaptureSimRun | undefined;
  let droppedRun: CaptureSimRun | undefined;
  let replacement: { device_id: string; name?: string } | null = null;
  let probe: ProbeReply | undefined;

  const currentDevices = () => {
    if (noDevices) return [];
    const base = !options.names ? defaultSyntheticDevices()
      : options.names.map((name, i) => ({ ...defaultSyntheticDevices()[i], name }));
    if (!replacement || !base.length) return base;
    return [{ ...base[0], device_id: replacement.device_id, name: replacement.name ?? base[0].name }, ...base.slice(1)];
  };

  function buildStatus(run: CaptureSimRun, stateOverride?: "streaming" | "lost" | "stopped"): Extract<CaptureReply, { kind: "status" }> {
    const state = stateOverride ?? (signalLost ? "lost" : "streaming");
    const detail =
      state === "lost"
        ? "Camera disconnected. Retrying the same camera."
        : state === "stopped"
          ? null
          : run.audioProvenance === "silent_synthetic"
            ? "No camera audio"
            : null;
    return {
      kind: "status",
      run_id: run.runId,
      state,
      source_kind: run.sourceKind,
      device_name: run.deviceName,
      mode_label: run.modeLabel,
      audio_provenance: run.audioProvenance,
      encoder: state === "streaming" ? run.encoder : null,
      detail,
    };
  }

  function advanceProbe(): ProbeReply {
    if (!probe) return idleProbeReply();
    if (probe.state !== "running") return probe;
    const nextElapsed = Math.min(probe.target_secs, probe.elapsed_secs + probeStepSecs);
    const completed = nextElapsed >= probe.target_secs;
    const mirrorReady = surface === "room_tv" ? true : null;
    if (!completed) {
      probe = {
        ...probe,
        elapsed_secs: nextElapsed,
        measured_fps_x100: 3000,
        min_gop_ms: 999,
        max_gop_ms: 1000,
        sealed_gops: Math.max(0, nextElapsed - 1),
      };
      return probe;
    }
    const report = JSON.stringify({
      verdict: "pass",
      device: probe.device_name,
      mode: probe.mode_label,
      measured_fps_x100: 3000,
      min_gop_ms: 999,
      max_gop_ms: 1000,
      sealed_gops: Math.max(1, probe.target_secs - 1),
      hdmi_mirror_ready: mirrorReady,
    });
    probe = {
      ...probe,
      state: "passed",
      elapsed_secs: probe.target_secs,
      verdict: "pass",
      selected_encoder: "copy",
      fallback_used: false,
      measured_fps_x100: 3000,
      min_gop_ms: 999,
      max_gop_ms: 1000,
      sealed_gops: Math.max(1, probe.target_secs - 1),
      dropped_or_gap_events: 0,
      hdmi_mirror_ready: mirrorReady,
      attempts: [{ encoder: "copy", outcome: "passed", reason: null }],
      issues: [],
      summary: "Camera ready",
      report_json: report,
    };
    return probe;
  }

  function apply(request: CaptureRequest): CaptureReply {
    if (legacyDisabled) {
      return { kind: "disabled" };
    }
    switch (request.op) {
      case "list": {
        const devices = currentDevices();
        options.onLog?.("capture.list", `${devices.length} devices, obs=${obs}`);
        return {
          kind: "devices",
          catalog_epoch: String(catalogEpoch),
          devices,
          ffmpeg,
          system,
          deinterlace_available: ffmpeg === "ready" && deinterlaceAvailable(),
        };
      }
      case "look":
        return { kind: "seen", obs, cameras: system === "windows" || system === "macos" ? null : String(catalogEpoch) };
      case "start": {
        if (request.catalog_epoch !== String(catalogEpoch)) {
          return { kind: "rejected", reason: "stale_catalog", detail: null };
        }
        const device = currentDevices().find(d => d.device_id === request.device_id);
        if (!device) {
          return { kind: "rejected", reason: "device_unavailable", detail: null };
        }
        const mode = device.modes.find(m => m.mode_id === request.mode_id);
        if (!mode || !mode.supported) {
          return { kind: "rejected", reason: "unsupported_mode", detail: mode?.unsupported_reason ?? null };
        }
        const deinterlace = !!request.deinterlace && deinterlaceAvailable();
        const run: CaptureSimRun = {
          runId: String(++runSeq),
          sourceKind: "direct",
          deviceName: device.name,
          modeLabel: mode.label,
          audioProvenance: request.audio_mode,
          encoder: mode.copy_eligible && !deinterlace ? "copy" : "hardware",
          deinterlace,
        };
        activeRun = run;
        droppedRun = undefined;
        probe = undefined;
        options.onStart?.(run);
        options.onLog?.("capture.start", `${device.name} (${mode.mode_id}) run=${run.runId}`);
        return options.refused ? { ...buildStatus(run), state: "opening" } : buildStatus(run);
      }
      case "status": {
        if (!activeRun) return droppedRun ? buildStatus(droppedRun, "stopped") : idleStatusReply();
        return buildStatus(activeRun, options.refused ? "stopped" : undefined);
      }
      case "stop": {
        if (!activeRun) {
          if (droppedRun && request.run_id === droppedRun.runId) {
            const stopped = droppedRun;
            droppedRun = undefined;
            return buildStatus(stopped, "stopped");
          }
          return idleStatusReply();
        }
        if (request.run_id !== activeRun.runId) {
          return { kind: "rejected", reason: "stale_run", detail: null };
        }
        const stopped = activeRun;
        activeRun = undefined;
        options.onStop?.(stopped.runId);
        options.onLog?.("capture.stop", `run=${stopped.runId}`);
        return buildStatus(stopped, "stopped");
      }
      case "probe_start": {
        if (request.catalog_epoch !== String(catalogEpoch)) {
          return { kind: "rejected", reason: "stale_catalog", detail: null };
        }
        if (activeRun) {
          return { kind: "rejected", reason: "busy", detail: "Capture is already active." };
        }
        const device = currentDevices().find(d => d.device_id === request.device_id);
        if (!device) {
          return { kind: "rejected", reason: "device_unavailable", detail: null };
        }
        const mode = device.modes.find(m => m.mode_id === request.mode_id);
        if (!mode || !mode.supported) {
          return { kind: "rejected", reason: "unsupported_mode", detail: mode?.unsupported_reason ?? null };
        }
        const id = String(++probeSeq);
        probe = {
          kind: "probe",
          probe_id: id,
          state: "running",
          device_name: device.name,
          mode_label: mode.label,
          target_secs: request.duration_secs,
          elapsed_secs: 0,
          verdict: null,
          selected_encoder: "copy",
          fallback_used: false,
          measured_fps_x100: 3000,
          min_gop_ms: 999,
          max_gop_ms: 1000,
          sealed_gops: 0,
          dropped_or_gap_events: 0,
          hdmi_mirror_ready: null,
          attempts: [],
          issues: [],
          summary: null,
          report_json: null,
        };
        options.onLog?.("capture.probe_start", `${device.name} probe=${id}`);
        return probe;
      }
      case "probe_status": {
        return advanceProbe();
      }
      case "probe_cancel": {
        if (!probe || probe.probe_id !== request.probe_id) {
          return { kind: "rejected", reason: "stale_run", detail: null };
        }
        probe = {
          ...probe,
          state: "cancelled",
          verdict: null,
          selected_encoder: null,
          measured_fps_x100: null,
          min_gop_ms: null,
          max_gop_ms: null,
          hdmi_mirror_ready: null,
          attempts: [],
          issues: [],
          summary: null,
          report_json: null,
        };
        options.onLog?.("capture.probe_cancel", `probe=${request.probe_id}`);
        return probe;
      }
    }
  }

  const port: CapturePort = {
    async step(rawRequest: CaptureRequest): Promise<CaptureReply> {
      const request = parseCaptureRequest(rawRequest);
      return parseCaptureReply(structuredClone(apply(request)));
    },
  };

  return {
    port,
    setSurface(next) {
      surface = next;
    },
    setNoDevices(next) {
      if (noDevices !== next) {
        noDevices = next;
        catalogEpoch++;
      }
    },
    setLegacyDisabled(next) {
      legacyDisabled = next;
    },
    setSignalLost(next) {
      signalLost = next;
    },
    dropCamera() {
      if (!activeRun) return;
      droppedRun = activeRun;
      activeRun = undefined;
      options.onLog?.("capture.drop", `run=${droppedRun.runId}`);
    },
    replaceCamera(next) {
      replacement = next;
      catalogEpoch++;
    },
    setSystem(next) {
      system = next;
      catalogEpoch++;
    },
    setObs(next) {
      obs = next;
    },
    setFfmpeg(next) {
      ffmpeg = next;
    },
    getActiveRun: () => activeRun,
    getState: () => ({
      surface,
      noDevices,
      legacyDisabled,
      signalLost,
      obs,
      catalogEpoch: String(catalogEpoch),
      activeRun,
    }),
    resetRun() {
      activeRun = undefined;
      droppedRun = undefined;
      probe = undefined;
    },
  };
}
