import type { DelayRemoteAction } from "../lib/delayRemoteKeys";
import type { GlobalBindResult } from "../lib/globalKeymap";

type PhysicalRemoteAction = Exclude<DelayRemoteAction, { kind: "scrub" }> | { kind: "scrub"; delta_ms: number };
export interface PhysicalRemoteEvent {
  seq: number;
  source: "global_shortcut";
  action: PhysicalRemoteAction;
  repeat: boolean;
  monotonic_ms: number;
}
export interface PhysicalRemoteGlobalPreference {
  enabled: boolean;
}
export interface PhysicalRemoteGlobalRequest extends PhysicalRemoteGlobalPreference {
  persist?: boolean;
  bindings?: { action: PhysicalRemoteAction; accelerator: string; label?: string }[];
}
export interface PhysicalRemoteGlobalReply {
  enabled: boolean;
  backend: "native" | "portal" | "none";
  configurable: boolean;
  results: GlobalBindResult[];
  /** False if the choice could not be stored for the next start. */
  saved: boolean;
}

export function hasPhysicalRemoteHost(): boolean {
  return typeof window !== "undefined" && ("__TAURI_INTERNALS__" in window || ("isTauri" in window && window.isTauri === true));
}

function exact(value: unknown, ...keys: string[]): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value) &&
    Object.keys(value).length === keys.length && keys.every(key => Object.prototype.hasOwnProperty.call(value, key));
}

function isAction(value: unknown): value is PhysicalRemoteAction {
  if (exact(value, "kind")) {
    return ["toggle_pause", "play", "pause", "rewind_10s", "jump_oldest", "return_live", "cycle_speed", "save"]
      .some(kind => kind === value.kind);
  }
  if (exact(value, "kind", "open")) return value.kind === "set_frames" && typeof value.open === "boolean";
  return exact(value, "kind", "delta_ms") && value.kind === "scrub" && typeof value.delta_ms === "number" &&
    Number.isInteger(value.delta_ms) && value.delta_ms >= -2147483648 && value.delta_ms <= 2147483647;
}

function unsigned(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

export function parsePhysicalRemoteEvent(value: unknown): PhysicalRemoteEvent {
  if (!exact(value, "seq", "source", "action", "repeat", "monotonic_ms") || !unsigned(value.seq) ||
      value.source !== "global_shortcut" || !isAction(value.action) || typeof value.repeat !== "boolean" ||
      !unsigned(value.monotonic_ms)) throw new Error("Invalid physical remote event");
  return { seq: value.seq, source: value.source, action: value.action, repeat: value.repeat, monotonic_ms: value.monotonic_ms };
}

function isDedicatedKey(value: unknown): value is string {
  return typeof value === "string" && /^(Media(PlayPause|Play|Pause|Rewind|FastForward|Record)|F(1[3-9]|2[0-4]))$/.test(value);
}

function isResult(value: unknown): value is GlobalBindResult {
  return exact(value, "id", "accelerator", "ok", "error", "backend", "triggerDescription", "configurable") &&
    isDedicatedKey(value.accelerator) && value.id === `replay.${value.accelerator}` && typeof value.ok === "boolean" &&
    (typeof value.error === "string" || value.error === null) && (value.backend === "native" || value.backend === "portal") &&
    (typeof value.triggerDescription === "string" || value.triggerDescription === null) && typeof value.configurable === "boolean";
}

function isResults(value: unknown): value is GlobalBindResult[] {
  return Array.isArray(value) && value.every(isResult);
}

export function parsePhysicalRemoteGlobalPreference(value: unknown): PhysicalRemoteGlobalPreference {
  if (!exact(value, "enabled") || typeof value.enabled !== "boolean") throw new Error("Invalid physical remote preference");
  return { enabled: value.enabled };
}

export function parsePhysicalRemoteGlobalReply(value: unknown): PhysicalRemoteGlobalReply {
  if (!exact(value, "enabled", "backend", "configurable", "results", "saved") || typeof value.enabled !== "boolean" ||
      (value.backend !== "native" && value.backend !== "portal" && value.backend !== "none") ||
      typeof value.configurable !== "boolean" || !isResults(value.results) || typeof value.saved !== "boolean") throw new Error("Invalid physical remote bindings");
  return { enabled: value.enabled, backend: value.backend, configurable: value.configurable, results: value.results, saved: value.saved };
}

// Preserve intent order across a pending desktop prompt, disable and stage remount.
let pending: Promise<void> = Promise.resolve();
export async function getPhysicalRemoteGlobalPreference(): Promise<PhysicalRemoteGlobalPreference> {
  if (!hasPhysicalRemoteHost()) return { enabled: false };
  await pending;
  const { invoke } = await import("@tauri-apps/api/core");
  return parsePhysicalRemoteGlobalPreference(await invoke("physical_remote_get_global_preference"));
}

export function setPhysicalRemoteGlobalBindings(request: PhysicalRemoteGlobalRequest): Promise<PhysicalRemoteGlobalReply> {
  const reply = pending.then(() => applyBindings(request));
  pending = reply.then(() => {}, () => {});
  return reply;
}

async function applyBindings(request: PhysicalRemoteGlobalRequest): Promise<PhysicalRemoteGlobalReply> {
  if (!hasPhysicalRemoteHost()) return { enabled: false, backend: "none", configurable: false, results: [], saved: true };
  if (typeof request.enabled !== "boolean" || (request.persist !== undefined && typeof request.persist !== "boolean") ||
      request.bindings?.some(b => !isAction(b.action) || !isDedicatedKey(b.accelerator))) {
    throw new Error("Invalid physical remote binding request");
  }
  const { invoke } = await import("@tauri-apps/api/core");
  return parsePhysicalRemoteGlobalReply(await invoke("physical_remote_set_global_bindings", { request }));
}

export async function configurePhysicalRemoteGlobalShortcuts(): Promise<void> {
  if (!hasPhysicalRemoteHost()) return;
  const { invoke } = await import("@tauri-apps/api/core");
  await invoke("physical_remote_configure_global_shortcuts");
}

export async function listenPhysicalRemote(
  handler: (event: PhysicalRemoteEvent) => void,
  bindingsChanged: (results: GlobalBindResult[]) => void,
): Promise<() => void> {
  if (!hasPhysicalRemoteHost()) return () => {};
  const { listen } = await import("@tauri-apps/api/event");
  const stop = await listen<PhysicalRemoteEvent>("delay:physical_remote", event => {
    let parsed: PhysicalRemoteEvent;
    try { parsed = parsePhysicalRemoteEvent(event.payload); } catch { return; }
    handler(parsed);
  });
  try {
    const stopChanges = await listen<GlobalBindResult[]>("delay:physical_remote_bindings", event => {
      if (isResults(event.payload)) bindingsChanged(event.payload);
    });
    return () => { stop(); stopChanges(); };
  } catch (error) {
    stop();
    throw error;
  }
}
