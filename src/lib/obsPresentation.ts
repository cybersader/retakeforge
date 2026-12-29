/**
 * Pure presentation logic for the OBS status chip and the "point OBS here" action.
 *
 * Kept free of SolidJS and IPC so the copy rules are directly testable. Two rules drive
 * everything here:
 *
 *  1. The chip never claims more than it knows. "Offline" asserts that OBS is not running,
 *     which RetakeForge cannot observe; it only sees whether the WebSocket connected.
 *     A refused password and an unreachable socket are distinct states and read differently.
 *  2. The local-target action is a real mutation, so it is gated by the same shared
 *     per-resource gate as every other OBS stream command, plus proof that a listener port
 *     actually exists.
 */
import { gettingReady } from "./obsAddress";
import { isObsDisconnectedError } from "./failureMessages";

/** The shared per-resource availability gate (`ObsControlApi.commandStatus`). */
export interface ObsGate {
  available: boolean;
  reason?: string;
}

export type ObsChipKind =
  | "checking"
  | "streaming"
  | "idle"
  | "password-needed"
  | "password-rejected"
  | "not-connected";

export interface ObsChipPresentation {
  kind: ObsChipKind;
  label: string;
}

/**
 * The backend classifies a failed connect into an auth message or a reachability message
 * before it ever reaches us (`obs_control.rs::connect`). This mirrors that split on the text
 * so the chip can say WHICH failure it was.
 */
export function obsErrorIsAuth(error?: string | null): boolean {
  return !!error && /password|auth/i.test(error);
}

export function obsChipPresentation(input: {
  connected: boolean;
  streaming: boolean;
  statusKnown: boolean;
  error?: string | null;
  /** Whether the user has actually entered a WebSocket password. */
  passwordSupplied: boolean;
}): ObsChipPresentation {
  // Before the first status read lands there is no evidence either way.
  if (!input.statusKnown) return { kind: "checking", label: "OBS · checking" };

  if (input.connected) {
    return input.streaming
      ? { kind: "streaming", label: "OBS · streaming" }
      : { kind: "idle", label: "OBS · idle" };
  }

  // A blank password is only a problem when OBS actually rejected the connect for auth.
  // With auth turned off in OBS, blank is correct and must never read as an error.
  if (obsErrorIsAuth(input.error)) {
    return input.passwordSupplied
      ? { kind: "password-rejected", label: "OBS · check password" }
      : { kind: "password-needed", label: "OBS · password needed" };
  }

  // Unreachable, timed out, WebSocket server disabled, wrong port, OBS closed: all we know
  // is that we did not connect. Do not infer that the OBS process is absent.
  return { kind: "not-connected", label: "OBS · not connected" };
}

/** Chip dot colour, derived from the same single source of truth as the label. */
export function obsChipTone(kind: ObsChipKind): "ok" | "warn" | "bad" | "idle" {
  switch (kind) {
    case "streaming":
      return "ok";
    case "idle":
      return "warn";
    case "password-needed":
    case "password-rejected":
      return "bad";
    default:
      return "idle";
  }
}

export interface ObsLocalTargetPresentation {
  visible: boolean;
  disabled: boolean;
  /** Explanation shown when the control is disabled so inert buttons self-explain. */
  reason: string | null;
  /** The confirmed listener port, or null when the backend has not reported one. */
  port: number | null;
}

function validPort(port?: number | null): number | null {
  if (typeof port !== "number" || !Number.isInteger(port)) return null;
  return port >= 1 && port <= 65535 ? port : null;
}

/**
 * Availability of the "point OBS here" action. It is offered on the normal 1935 port as well
 * as on a fallback port — a missing stream target in OBS is the common case, not a rare
 * consequence of a port collision, so gating it on the collision hid it exactly when it was
 * needed.
 */
export function obsLocalTargetPresentation(input: {
  connected: boolean;
  statusKnown: boolean;
  gate: ObsGate;
  rtmpPort?: number | null;
}): ObsLocalTargetPresentation {
  const port = validPort(input.rtmpPort);
  const visible = input.statusKnown && input.connected;
  if (!input.gate.available) {
    return { visible, disabled: true, reason: input.gate.reason ?? "OBS is busy", port };
  }
  if (port === null) {
    return {
      visible,
      disabled: true,
      reason: gettingReady,
      port,
    };
  }
  return { visible, disabled: false, reason: null, port };
}

/**
 * Button copy. It names every effect up front — this action stops an in-progress stream,
 * rewrites the OBS stream target, and starts streaming — because none of that is reversible
 * by looking at it. Nothing here runs on render; it is click-only.
 */
/** The OBS resource an action was aimed at, for failure copy. */
export type ObsActionSurface = "stream" | "record" | "vcam";

export interface ObsActionFailure {
  /** One plain sentence naming the action that did not go through. */
  summary: string;
  /** What to check. True whatever the cause, because the cause is not observable here. */
  explanation: string;
  /** A conditional, explicitly unconfirmed prerequisite note. Null when none applies. */
  hint: string | null;
  /** The raw message OBS or the transport returned, preserved for diagnosis. */
  detail: string;
}

const ACTION_SUMMARY: Record<ObsActionSurface, string> = {
  stream: "The OBS streaming action did not go through.",
  record: "The OBS recording action did not go through.",
  vcam: "The virtual camera action did not go through.",
};

/**
 * OBS refuses to start ANY output while its own Settings window is open, and it keeps that
 * refusal quiet. If Settings was open when the action ran, that is the first thing to check,
 * stated as a possibility to rule out rather than a diagnosis.
 */
const SETTINGS_HINT =
  "OBS refuses to start streaming, recording, or the virtual camera while its Settings window is open. If Settings is open, close it and try again; this message does not say whether that is the cause.";

/** The virtual camera needs the v4l2loopback module, and OBS only registers the output at startup. */
const LINUX_VCAM_HINT =
  "On Linux the OBS virtual camera needs the v4l2loopback kernel module loaded for your running kernel, and OBS only picks the module up while it starts. If the module was loaded after OBS was launched, restart OBS at a safe point, since restarting interrupts any stream or recording it is running. Both are worth checking, but this message does not say whether either is the cause.";

/** navigator.platform / userAgent → is this a Linux desktop (Android excluded)? */
export function isLinuxPlatform(platform?: string | null): boolean {
  const p = (platform ?? "").toLowerCase();
  return p.includes("linux") && !p.includes("android");
}

/**
 * Failure copy for an OBS control action. RetakeForge only ever sees OBS's own message, which
 * is routinely generic (an `InvalidResourceState` says a resource would not change state and
 * names no cause), so this NEVER asserts a cause: it names the action that failed, says to
 * check OBS, adds a clearly conditional platform prerequisite where one is worth checking,
 * and keeps the raw text so a real diagnosis is still possible.
 */
export function obsActionFailure(input: {
  resource: ObsActionSurface | null;
  error: string;
  platform?: string | null;
}): ObsActionFailure {
  const detail = input.error.trim();
  const summary = input.resource ? ACTION_SUMMARY[input.resource] : "The OBS action did not go through.";
  if (isObsDisconnectedError(detail)) {
    return {
      summary,
      explanation: "OBS closed or disconnected before the command finished. Reopen OBS and try again.",
      hint: null,
      detail,
    };
  }
  const hints: string[] = [SETTINGS_HINT];
  // The module and restart prerequisites are only meaningful on a Linux desktop vcam action,
  // and they ride AFTER the Settings sentence so the cheap check comes first.
  if (input.resource === "vcam" && isLinuxPlatform(input.platform)) hints.push(LINUX_VCAM_HINT);
  const hint = hints.join(" ");
  return {
    summary,
    explanation: "Check OBS: make sure it is running, still connected, and that the same action works there.",
    hint,
    detail,
  };
}

export function obsLocalTargetCopy(port: number | null): { label: string; title: string } {
  const url = port === null ? "the local RTMP server" : `rtmp://localhost:${port}/live`;
  return {
    label: "Point OBS here & start streaming",
    title:
      `Stops any stream OBS is running, sets its Stream target to ${url} ` +
      `with key "retake", then starts streaming. Runs only when you click it.`,
  };
}
