import { isDigest, isU64, type Digest, type Hex, type Ms, type ReplayRate, type U64 } from "./delayLoop";
import { isStreamRun, type SaveRange } from "./save";

export type RemotePlaybackMode = "idle" | "warming" | "live_delay" | "look_back" | "stopped";

export type SaveWindow = {
  station_id: "local-program";
  session_id: Hex;
  source_id: Hex;
  /** Which run of the stream these times belong to, see `streamRun`. After a restart they mean other footage. */
  run: string;
  source_mode: SaveRange["source_mode"];
  start_ms: Ms;
  end_ms: Ms;
  available_ms: Ms;
  /** Which reader the TV follows. It changes with Look-Back, with Live and with the delay. */
  revision: U64;
};

export type PublicRemoteState = {
  station_label: string;
  mode: RemotePlaybackMode;
  configured_delay_ms: Ms;
  lookback_offset_ms: Ms | null;
  paused: boolean;
  speed: ReplayRate;
  can_control: boolean;
  can_save: boolean;
  save_window: SaveWindow | null;
  active_save_op: Digest | null;
  signal_lost: boolean;
  revocation_epoch: U64;
  state_seq: U64;
};

export type RemoteSaveRejectReason =
  | "busy"
  | "not_ready"
  | "invalid_range"
  | "stale_session"
  | "unsupported"
  | "failed";

export type RemoteSaveStatus =
  | { kind: "saving"; operation_id: Digest }
  | { kind: "saved"; operation_id: Digest; duration_ms: Ms; reused: boolean }
  | { kind: "expired"; operation_id: Digest }
  | { kind: "unconfirmed"; operation_id: Digest }
  | { kind: "rejected"; operation_id: Digest; reason: RemoteSaveRejectReason };

export type RemoteSaveAction = {
  op: "save_6s";
  operation_id: Digest;
  nonce: Hex;
  station_id: "local-program";
  session_id: Hex;
  source_id: Hex;
  /** Missing from a page that is older than this version. Nothing new is recorded for such a page. */
  run?: string;
  start_ms: Ms;
  end_ms: Ms;
  source_mode: SaveRange["source_mode"];
  /** Set when the phone could not ask what the TV shows and took this for granted. Refused if the TV has changed since. */
  revision?: U64;
};

export type RemoteAction =
  | { op: "toggle_pause" }
  | { op: "rewind_10s" }
  | { op: "set_speed"; speed: ReplayRate }
  | { op: "return_live" }
  | { op: "set_paused"; paused: boolean }
  | RemoteSaveAction;

export type RemoteAckReject = "unavailable" | "stale_state" | "busy" | "invalid" | "revoked";

export type RemoteAck = {
  command_id: U64;
  accepted: boolean;
  reason: RemoteAckReject | null;
  save_status: RemoteSaveStatus | null;
};

export type RemoteCommandEnvelope = {
  command_id: U64;
  session_epoch: U64;
  action: RemoteAction;
};

export type RemoteControlRequest =
  | { op: "status" }
  | { op: "start" }
  | { op: "stop" }
  | { op: "rotate_pairing" }
  | { op: "revoke_all" };

export type RemotePairingInfo = {
  url: string;
  base_url: string;
  manual_code: string;
  token_expires_in_secs: number;
  code_expires_in_secs: number;
  capabilities: string[];
};

export type RemoteControlReply =
  | { kind: "disabled"; reason: string }
  | { kind: "blocked"; code: string }
  | {
      kind: "status";
      enabled: boolean;
      connected_count: number;
      revocation_epoch: U64;
      pairing: RemotePairingInfo | null;
      bind_error: string | null;
    };

export type PairRequest =
  | { method: "token"; token: string }
  | { method: "code"; code: string };

export type SessionPayload = {
  csrf_token: string;
  revocation_epoch: U64;
  capabilities: string[];
  state: PublicRemoteState;
  saves: RemoteSaveStatus[];
};

type Check = (v: unknown) => boolean;

function exact<T>(fields: Record<keyof T, Check>) {
  const keys = Object.keys(fields) as (keyof T)[];
  return (v: unknown): v is T =>
    typeof v === "object" &&
    v !== null &&
    !Array.isArray(v) &&
    Object.keys(v).length === keys.length &&
    keys.every(k => Object.prototype.hasOwnProperty.call(v, k) && fields[k]((v as T)[k]));
}

const oneOf = (...values: readonly unknown[]): Check => v => values.includes(v);
const isHex32: Check = v => typeof v === "string" && /^[0-9a-f]{32}$/.test(v);
const isNonzeroHex32: Check = v => isHex32(v) && v !== "0".repeat(32);
const isMs: Check = v => typeof v === "number" && Number.isSafeInteger(v) && v >= 0;
const isNullableMs: Check = v => v === null || isMs(v);
const isBool: Check = v => typeof v === "boolean";
const isStr: Check = v => typeof v === "string";
const isSpeed: Check = v => v === 1 || v === 0.5 || v === 0.25;
const isStationLabel: Check = v =>
  typeof v === "string" && v.length >= 1 && v.length <= 32 && /^[\x20-\x7e]+$/.test(v);
const isStringArray: Check = v => Array.isArray(v) && v.every(isStr);

const saveWindowCheck = exact<SaveWindow>({
  station_id: oneOf("local-program"),
  session_id: isNonzeroHex32,
  source_id: isNonzeroHex32,
  run: isStreamRun,
  source_mode: oneOf("live_delay", "look_back"),
  start_ms: isMs,
  end_ms: isMs,
  available_ms: isMs,
  revision: isU64,
});

export function isSaveWindow(v: unknown): v is SaveWindow {
  if (!saveWindowCheck(v)) return false;
  const span = v.end_ms - v.start_ms;
  return v.end_ms > v.start_ms && span >= 1000 && span <= 12000 && v.available_ms === span;
}

const publicRemoteStateCheck = exact<PublicRemoteState>({
  station_label: isStationLabel,
  mode: oneOf("idle", "warming", "live_delay", "look_back", "stopped"),
  configured_delay_ms: isMs,
  lookback_offset_ms: isNullableMs,
  paused: isBool,
  speed: isSpeed,
  can_control: isBool,
  can_save: isBool,
  save_window: v => v === null || isSaveWindow(v),
  active_save_op: v => v === null || isDigest(v),
  signal_lost: isBool,
  revocation_epoch: isU64,
  state_seq: isU64,
});

export function parsePublicRemoteState(v: unknown): PublicRemoteState {
  if (publicRemoteStateCheck(v)) return v;
  throw new Error("Invalid PublicRemoteState");
}

const saveStatusChecks: readonly Check[] = [
  exact<Extract<RemoteSaveStatus, { kind: "saving" }>>({
    kind: oneOf("saving"),
    operation_id: isDigest,
  }),
  exact<Extract<RemoteSaveStatus, { kind: "saved" }>>({
    kind: oneOf("saved"),
    operation_id: isDigest,
    duration_ms: isMs,
    reused: isBool,
  }),
  exact<Extract<RemoteSaveStatus, { kind: "expired" }>>({
    kind: oneOf("expired"),
    operation_id: isDigest,
  }),
  exact<Extract<RemoteSaveStatus, { kind: "unconfirmed" }>>({
    kind: oneOf("unconfirmed"),
    operation_id: isDigest,
  }),
  exact<Extract<RemoteSaveStatus, { kind: "rejected" }>>({
    kind: oneOf("rejected"),
    operation_id: isDigest,
    reason: oneOf("busy", "not_ready", "invalid_range", "stale_session", "unsupported", "failed"),
  }),
];

export function isRemoteSaveStatus(v: unknown): v is RemoteSaveStatus {
  return saveStatusChecks.some(c => c(v));
}

export function parseRemoteSaveStatus(v: unknown): RemoteSaveStatus {
  if (isRemoteSaveStatus(v)) return v;
  throw new Error("Invalid RemoteSaveStatus");
}

const actionChecks: readonly Check[] = [
  exact<Extract<RemoteAction, { op: "toggle_pause" }>>({ op: oneOf("toggle_pause") }),
  exact<Extract<RemoteAction, { op: "rewind_10s" }>>({ op: oneOf("rewind_10s") }),
  exact<Extract<RemoteAction, { op: "set_speed" }>>({ op: oneOf("set_speed"), speed: isSpeed }),
  exact<Extract<RemoteAction, { op: "return_live" }>>({ op: oneOf("return_live") }),
  exact<Extract<RemoteAction, { op: "set_paused" }>>({ op: oneOf("set_paused"), paused: isBool }),
];

const saveActionFields: Record<Exclude<keyof RemoteSaveAction, "run" | "revision">, Check> = {
  op: oneOf("save_6s"),
  operation_id: isDigest,
  nonce: isHex32,
  station_id: oneOf("local-program"),
  session_id: isNonzeroHex32,
  source_id: isNonzeroHex32,
  start_ms: isMs,
  end_ms: isMs,
  source_mode: oneOf("live_delay", "look_back"),
};
const oldSaveAction = exact<RemoteSaveAction>(saveActionFields as Record<keyof RemoteSaveAction, Check>);
const newSaveAction = exact<RemoteSaveAction>({ ...saveActionFields, run: isStreamRun } as Record<keyof RemoteSaveAction, Check>);
const assumingSaveAction = exact<RemoteSaveAction>({ ...saveActionFields, run: isStreamRun, revision: isU64 });
const saveActionCheck = (v: unknown): v is RemoteSaveAction => oldSaveAction(v) || newSaveAction(v) || assumingSaveAction(v);

export function isRemoteAction(v: unknown): v is RemoteAction {
  if (actionChecks.some(c => c(v))) return true;
  if (saveActionCheck(v)) {
    const span = v.end_ms - v.start_ms;
    return v.end_ms > v.start_ms && span >= 1000 && span <= 12000;
  }
  return false;
}

export function parseRemoteAction(v: unknown): RemoteAction {
  if (isRemoteAction(v)) return v;
  throw new Error("Invalid RemoteAction");
}

const ackCheck = exact<RemoteAck>({
  command_id: isU64,
  accepted: isBool,
  reason: v => v === null || oneOf("unavailable", "stale_state", "busy", "invalid", "revoked")(v),
  save_status: v => v === null || isRemoteSaveStatus(v),
});

export function parseRemoteAck(v: unknown): RemoteAck {
  if (ackCheck(v)) return v;
  throw new Error("Invalid RemoteAck");
}

const commandEnvelopeCheck = exact<RemoteCommandEnvelope>({
  command_id: isU64,
  session_epoch: isU64,
  action: isRemoteAction,
});

export function parseRemoteCommandEnvelope(v: unknown): RemoteCommandEnvelope {
  if (commandEnvelopeCheck(v)) return v;
  throw new Error("Invalid RemoteCommandEnvelope");
}

const controlReqChecks: readonly Check[] = [
  exact<{ op: "status" }>({ op: oneOf("status") }),
  exact<{ op: "start" }>({ op: oneOf("start") }),
  exact<{ op: "stop" }>({ op: oneOf("stop") }),
  exact<{ op: "rotate_pairing" }>({ op: oneOf("rotate_pairing") }),
  exact<{ op: "revoke_all" }>({ op: oneOf("revoke_all") }),
];

export function parseRemoteControlRequest(v: unknown): RemoteControlRequest {
  if (controlReqChecks.some(c => c(v))) return v as RemoteControlRequest;
  throw new Error("Invalid RemoteControlRequest");
}

const pairingInfoCheck = exact<RemotePairingInfo>({
  url: isStr,
  base_url: isStr,
  manual_code: isStr,
  token_expires_in_secs: isMs,
  code_expires_in_secs: isMs,
  capabilities: isStringArray,
});

const controlReplyChecks: readonly Check[] = [
  exact<Extract<RemoteControlReply, { kind: "disabled" }>>({
    kind: oneOf("disabled"),
    reason: isStr,
  }),
  exact<Extract<RemoteControlReply, { kind: "blocked" }>>({
    kind: oneOf("blocked"),
    code: isStr,
  }),
  exact<Extract<RemoteControlReply, { kind: "status" }>>({
    kind: oneOf("status"),
    enabled: isBool,
    connected_count: isMs,
    revocation_epoch: isU64,
    pairing: v => v === null || pairingInfoCheck(v),
    bind_error: v => v === null || isStr(v),
  }),
];

export function parseRemoteControlReply(v: unknown): RemoteControlReply {
  if (controlReplyChecks.some(c => c(v))) return v as RemoteControlReply;
  throw new Error("Invalid RemoteControlReply");
}

const sessionPayloadCheck = exact<SessionPayload>({
  csrf_token: isStr,
  revocation_epoch: isU64,
  capabilities: isStringArray,
  state: publicRemoteStateCheck,
  saves: v => Array.isArray(v) && v.every(isRemoteSaveStatus),
});

export function parseSessionPayload(v: unknown): SessionPayload {
  if (sessionPayloadCheck(v)) return v;
  throw new Error("Invalid SessionPayload");
}

export function initialPublicRemoteState(stationLabel = "Display 1", revocationEpoch: U64 = "1"): PublicRemoteState {
  return {
    station_label: stationLabel,
    mode: "idle",
    configured_delay_ms: 12_000,
    lookback_offset_ms: null,
    paused: false,
    speed: 1,
    can_control: false,
    can_save: false,
    save_window: null,
    active_save_op: null,
    signal_lost: false,
    revocation_epoch: revocationEpoch,
    state_seq: "0",
  };
}
