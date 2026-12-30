/**
 * Media transport: fMP4 fragments and init segments travel either over the `rfcache` custom
 * protocol (raw bytes, avoiding base64-over-IPC overhead) or over Tauri invoke commands
 * (base64). Resolved once per player session so a session uses one transport throughout.
 *
 * The invoke path remains the permanent fallback for browser/sim mode and older desktop
 * binaries without the custom scheme handler. Three independent guards apply:
 *  1. Capability gate: without Tauri, always use invoke.
 *  2. Hardened probe: GET /health must return HTTP 204 with `x-rf-proto: 1` so an
 *     unrelated local listener on port 80 cannot false-positive on rfcache.localhost.
 *  3. User toggle: `media-transport` setting (invoke default, protocol, or auto).
 *
 * Constraint: never add custom request headers to these fetches, or WebView triggers an
 * OPTIONS CORS preflight that the custom protocol handler rejects with 405.
 */
import { invoke } from "@tauri-apps/api/core";
import { hasTauri } from "./globalKeymap";
import { variant } from "./appearance";
import { log } from "../logger";

export type MediaTransport = { mode: "protocol"; base: string } | { mode: "invoke" };

/** Windows serves custom schemes from http://{scheme}.localhost; other platforms use the scheme
 *  URL directly. Probe both shapes — the first that passes the hardened check wins. */
const BASE_CANDIDATES = ["http://rfcache.localhost", "rfcache://localhost"];

let probePromise: Promise<string | null> | undefined;

function probeBase(): Promise<string | null> {
  probePromise ??= (async () => {
    if (!hasTauri()) return null;
    for (const base of BASE_CANDIDATES) {
      const ctl = new AbortController();
      const timer = setTimeout(() => ctl.abort(), 1500);
      try {
        const r = await fetch(`${base}/health`, { signal: ctl.signal });
        if (r.status === 204 && r.headers.get("x-rf-proto") === "1") {
          return base;
        }
        log.info("transport", `probe ${base}: status ${r.status}, proto=${r.headers.get("x-rf-proto")} — not ours`);
      } catch {
        // scheme not intercepted / no listener — try the next shape
      } finally {
        clearTimeout(timer);
      }
    }
    return null;
  })();
  return probePromise;
}

/** Resolve the transport for a NEW player session. `invoke` preference skips the probe entirely;
 *  `protocol`/`auto` probe and fall back to invoke (logged) when the protocol isn't there. */
export async function resolveMediaTransport(): Promise<MediaTransport> {
  if (variant("media-transport") === "invoke") return { mode: "invoke" };
  const base = await probeBase();
  if (base) {
    log.info("transport", `media transport = protocol (${base})`);
    return { mode: "protocol", base };
  }
  log.info("transport", "media transport = invoke (protocol probe failed)");
  return { mode: "invoke" };
}

/** Decode the backend's base64 payloads (fragments, and the scoped init segments the playback
 *  evidence command returns). Exported so the transport-free plan library can be handed a
 *  decoder instead of importing Tauri. */
export function b64ToBuf(b64: string): ArrayBuffer {
  const binary = atob(b64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return bytes.buffer;
}

/**
 * Fetch one fMP4 media fragment. `null` = skip (unresolvable/empty — today's empty-string
 * contract); throws on real errors (matching the invoke rejection the players already catch).
 * `baseMs` ABSENT means live/canonical — the backend's disk-persist heuristic keys on presence,
 * so undefined must map to NO query param / a missing invoke arg, never 0.
 */
export async function fetchFragment(
  t: MediaTransport,
  kind: "v" | "a",
  seq: number,
  baseMs?: number,
  slotMs?: number,
): Promise<ArrayBuffer | null> {
  if (t.mode === "protocol") {
    const params: string[] = [];
    if (baseMs != null) params.push(`base=${baseMs}`);
    if (slotMs != null && slotMs > 0) params.push(`slot=${Math.round(slotMs)}`);
    const q = params.length ? `?${params.join("&")}` : "";
    const r = await fetch(`${t.base}/frag/${kind}/${seq}${q}`);
    if (r.status === 404 || r.status === 204) return null; // skip, like today's ""
    if (!r.ok) throw new Error(await r.text().catch(() => `HTTP ${r.status}`));
    return r.arrayBuffer();
  }
  const cmd = kind === "v" ? "get_fmp4_media_segment" : "get_fmp4_audio_segment";
  const args: Record<string, unknown> = { gopIndex: seq, baseMs };
  if (slotMs != null && slotMs > 0) args.slotMs = Math.round(slotMs);
  const b64 = await invoke<string>(cmd, args);
  return b64 ? b64ToBuf(b64) : null;
}

/** Fetch an init segment (+ codec string). With `seq`, a video header is that of this group: the stream can
 *  come back with another size. Throws when the codec header isn't latched yet —
 *  the audio players catch that as the video-only-degrade signal, exactly like the invoke path. */
export async function fetchInit(
  t: MediaTransport,
  kind: "v" | "a",
  seq?: number,
): Promise<{ buf: ArrayBuffer; codec: string }> {
  if (t.mode === "protocol") {
    const r = await fetch(`${t.base}/init/${kind}${seq === undefined ? "" : `/${seq}`}`);
    if (!r.ok) throw new Error(await r.text().catch(() => `HTTP ${r.status}`));
    return { buf: await r.arrayBuffer(), codec: r.headers.get("x-rf-codec") ?? "" };
  }
  const cmd = kind === "v" ? "get_fmp4_init_segment" : "get_fmp4_audio_init_segment";
  const res = await invoke<{ data: string; codec: string }>(cmd, { seq });
  return { buf: b64ToBuf(res.data), codec: res.codec };
}

/**
 * Fetch one GOP keyframe thumbnail. Protocol mode reads `/thumb/{seq}` (raw JPEG bytes)
 * and returns a `URL.createObjectURL` blob URL that the caller (thumbScheduler's cache)
 * must revoke with `URL.revokeObjectURL` on eviction or clear to avoid leaking object URLs.
 * Invoke mode calls `get_seq_thumbnail` and returns a data URI. Returns `null` on 404/empty.
 */
export async function fetchThumb(t: MediaTransport, seq: number): Promise<string | null> {
  if (t.mode === "protocol") {
    const r = await fetch(`${t.base}/thumb/${seq}`);
    if (r.status === 404) return null;
    if (!r.ok) throw new Error(await r.text().catch(() => `HTTP ${r.status}`));
    const blob = await r.blob();
    return URL.createObjectURL(blob);
  }
  return invoke<string | null>("get_seq_thumbnail", { seq });
}

/**
 * One camera-mirror frame (backend live-monitor INPUT; Linux path). `null` = mirror not
 * running / no frame yet (404 or empty invoke payload) — the poller keeps polling. The seq
 * travels WITH the frame on both transports: the stall watch keys on it advancing, so
 * dropping it on invoke would read as a permanent stall. Resolve the transport ONCE per
 * monitor session (same rule as the players) and pass it in.
 */
export async function fetchMirrorFrame(
  t: MediaTransport,
): Promise<{ seq: number; buf: ArrayBuffer } | null> {
  if (t.mode === "protocol") {
    const r = await fetch(`${t.base}/mirror/frame`);
    if (r.status === 404 || r.status === 204) return null;
    if (!r.ok) throw new Error(await r.text().catch(() => `HTTP ${r.status}`));
    const seq = Number(r.headers.get("x-rf-frame-seq") ?? "0");
    return { seq, buf: await r.arrayBuffer() };
  }
  const res = await invoke<{ seq: number; jpeg: string }>("get_mirror_frame");
  return res.jpeg ? { seq: res.seq, buf: b64ToBuf(res.jpeg) } : null;
}
