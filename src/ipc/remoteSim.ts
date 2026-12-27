import type { RemoteHostPort } from "../lib/remoteBridge";
import type { RemoteClientTransport, RemoteEventHandlers } from "../lib/remoteClient";
import { canonicalSaveOperationId } from "../lib/sha256";
import {
  initialPublicRemoteState,
  parsePublicRemoteState,
  parseRemoteAck,
  parseRemoteAction,
  parseRemoteControlRequest,
  parseRemoteSaveStatus,
  type PairRequest,
  type PublicRemoteState,
  type RemoteAck,
  type RemoteAction,
  type RemoteCommandEnvelope,
  type RemoteControlReply,
  type RemoteControlRequest,
  type RemotePairingInfo,
  type RemoteSaveAction,
  type RemoteSaveStatus,
  type SessionPayload,
} from "../types/remote";

const CODE_ALPHABET = "23456789ABCDEFGHJKMNPQRSTUVWXYZ";
const CODE_MAX_FAILURES_PER_IP = 5;
const CODE_GLOBAL_ROTATE_FAILURES = 15;
const SAVE_LEDGER_CAP = 64;
/** Like RemoteSaveStatus::is_terminal in Rust. */
const isFinal = (s: RemoteSaveStatus) => s.kind === "saved" || s.kind === "expired" ||
  (s.kind === "rejected" && s.reason !== "busy" && s.reason !== "not_ready");
const CAPABILITIES = ["Control this TV", "Save clips"];

export interface RemoteSimOptions {
  baseUrl?: string;
  isDeskPrivate?: () => boolean;
  startEnabled?: boolean;
  now?: () => number;
}

interface SimSession {
  id: string;
  csrf: string;
  epoch: bigint;
}

export function createRemoteSim(options: RemoteSimOptions = {}) {
  const baseUrl = options.baseUrl ?? "http://192.168.1.42:38471";
  const isDeskPrivate = options.isDeskPrivate ?? (() => true);
  const now = options.now ?? (() => Date.now());

  let enabled = options.startEnabled ?? false;
  let revocationEpoch = 1n;
  let nextCmdId = 1n;
  let serial = 0;
  let qrToken = "";
  let manualCode = "";
  let networkDropped = false;
  let jitterMs = 0;
  let codeAutoRotations = 0;
  let globalCodeFailures = 0;
  const ipFailures = new Map<string, number[]>();

  let currentState: PublicRemoteState = initialPublicRemoteState("Display 1", "1");
  let activeSession: SimSession | null = null;
  const sessions = new Map<string, SimSession>();
  const ledgerOrder: string[] = [];
  const ledger = new Map<string, RemoteSaveStatus>();
  const commandHandlers = new Set<(env: RemoteCommandEnvelope) => void>();
  const eventSubscribers = new Set<RemoteEventHandlers>();
  const pendingAcks = new Map<string, (ack: RemoteAck) => void>();

  function randomHex(bytes: number): string {
    serial++;
    const buf = new Uint8Array(bytes);
    if (typeof crypto !== "undefined" && crypto.getRandomValues) {
      crypto.getRandomValues(buf);
    } else {
      for (let i = 0; i < bytes; i++) buf[i] = (serial * 37 + i * 17) & 0xff;
    }
    return Array.from(buf, b => b.toString(16).padStart(2, "0")).join("");
  }

  function mintCode(): string {
    const buf = new Uint8Array(6);
    if (typeof crypto !== "undefined" && crypto.getRandomValues) {
      crypto.getRandomValues(buf);
    } else {
      for (let i = 0; i < 6; i++) buf[i] = (serial++ * 13 + i * 7) & 0xff;
    }
    let out = "";
    for (let i = 0; i < 6; i++) {
      out += CODE_ALPHABET[buf[i] % CODE_ALPHABET.length];
    }
    return out;
  }

  function rotateCredentials() {
    qrToken = randomHex(24);
    manualCode = mintCode();
    globalCodeFailures = 0;
  }

  rotateCredentials();

  function upsertLedger(status: RemoteSaveStatus) {
    const existing = ledger.get(status.operation_id);
    if (existing && isFinal(existing)) {
      if (status.kind !== "saved") return;
    } else if (!existing) {
      if (ledgerOrder.length >= SAVE_LEDGER_CAP) {
        const oldest = ledgerOrder.shift();
        if (oldest) ledger.delete(oldest);
      }
      ledgerOrder.push(status.operation_id);
    }
    ledger.set(status.operation_id, status);
  }

  function ledgerSnapshot(): RemoteSaveStatus[] {
    return ledgerOrder
      .map(id => ledger.get(id))
      .filter((s): s is RemoteSaveStatus => s !== undefined);
  }

  function pairingInfo(): RemotePairingInfo {
    return {
      url: `${baseUrl}/#t=${qrToken}`,
      base_url: baseUrl,
      manual_code: manualCode,
      token_expires_in_secs: 900,
      code_expires_in_secs: 600,
      capabilities: CAPABILITIES.slice(),
    };
  }

  function statusReply(includePairing: boolean): RemoteControlReply {
    return {
      kind: "status",
      enabled,
      connected_count: sessions.size,
      revocation_epoch: String(revocationEpoch),
      pairing: enabled && includePairing ? pairingInfo() : null,
      bind_error: null,
    };
  }

  function waitJitter(): Promise<void> {
    if (jitterMs <= 0) return Promise.resolve();
    return new Promise(resolve => setTimeout(resolve, jitterMs));
  }

  function revokeAllInternal(keepPairing: boolean) {
    revocationEpoch += 1n;
    sessions.clear();
    activeSession = null;
    ipFailures.clear();
    globalCodeFailures = 0;
    currentState = { ...currentState, revocation_epoch: String(revocationEpoch) };
    if (keepPairing) rotateCredentials();
    for (const [cmdId, resolve] of pendingAcks.entries()) {
      resolve({
        command_id: cmdId,
        accepted: false,
        reason: "revoked",
        save_status: null,
      });
    }
    pendingAcks.clear();
    for (const sub of eventSubscribers) {
      sub.onRevoked(String(revocationEpoch));
    }
  }

  const hostPort: RemoteHostPort = {
    async control(request: RemoteControlRequest): Promise<RemoteControlReply> {
      parseRemoteControlRequest(request);
      if (request.op === "stop") {
        enabled = false;
        revokeAllInternal(false);
        return statusReply(false);
      }
      if (request.op === "revoke_all") {
        revokeAllInternal(enabled);
        return statusReply(isDeskPrivate());
      }
      if (!isDeskPrivate()) {
        return { kind: "blocked", code: "mirrored_display" };
      }
      if (request.op === "start") {
        if (!enabled) {
          enabled = true;
          rotateCredentials();
        }
        return statusReply(true);
      }
      if (request.op === "rotate_pairing") {
        rotateCredentials();
        return statusReply(true);
      }
      return statusReply(true);
    },

    async publishState(state: PublicRemoteState): Promise<void> {
      const valid = parsePublicRemoteState(state);
      currentState = { ...valid, revocation_epoch: String(revocationEpoch) };
      if (!enabled || networkDropped) return;
      for (const sub of eventSubscribers) {
        sub.onState(currentState);
      }
    },

    async ackCommand(ack: RemoteAck): Promise<void> {
      const valid = parseRemoteAck(ack);
      if (valid.save_status) {
        upsertLedger(valid.save_status);
        if (!networkDropped) {
          for (const sub of eventSubscribers) sub.onSaveStatus(valid.save_status);
        }
      }
      const resolver = pendingAcks.get(valid.command_id);
      if (resolver) {
        pendingAcks.delete(valid.command_id);
        resolver(valid);
      }
    },

    async reportSaveOutcome(status: RemoteSaveStatus): Promise<void> {
      const valid = parseRemoteSaveStatus(status);
      upsertLedger(valid);
      if (!enabled || networkDropped) return;
      for (const sub of eventSubscribers) {
        sub.onSaveStatus(valid);
      }
    },

    onCommand(handler: (env: RemoteCommandEnvelope) => void) {
      commandHandlers.add(handler);
      return () => {
        commandHandlers.delete(handler);
      };
    },
  };

  function makeSessionPayload(sess: SimSession): SessionPayload {
    return {
      csrf_token: sess.csrf,
      revocation_epoch: String(sess.epoch),
      capabilities: CAPABILITIES.slice(),
      state: currentState,
      saves: ledgerSnapshot(),
    };
  }

  function pairInternal(request: PairRequest, peerIp = "192.168.1.99"): { ok: true; payload: SessionPayload } | { ok: false; status: number; error: string } {
    if (!enabled || networkDropped) {
      return { ok: false, status: 0, error: "Could not reach the station." };
    }
    if (request.method === "token") {
      if (request.token !== qrToken) {
        return { ok: false, status: 401, error: "Invalid or expired link." };
      }
    } else {
      const t = now();
      const recent = (ipFailures.get(peerIp) ?? []).filter(ts => t - ts < 60_000);
      ipFailures.set(peerIp, recent);
      if (recent.length >= CODE_MAX_FAILURES_PER_IP) {
        return { ok: false, status: 429, error: "Too many attempts. Wait a minute." };
      }
      const normalized = request.code.replace(/[\s-]/g, "").toUpperCase();
      if (normalized !== manualCode) {
        recent.push(t);
        ipFailures.set(peerIp, recent);
        globalCodeFailures++;
        if (globalCodeFailures >= CODE_GLOBAL_ROTATE_FAILURES) {
          manualCode = mintCode();
          globalCodeFailures = 0;
          codeAutoRotations++;
        }
        return { ok: false, status: 401, error: "Invalid or expired code." };
      }
      ipFailures.delete(peerIp);
      globalCodeFailures = 0;
    }

    const sess: SimSession = {
      id: randomHex(32),
      csrf: randomHex(16),
      epoch: revocationEpoch,
    };
    sessions.set(sess.id, sess);
    activeSession = sess;
    return { ok: true, payload: makeSessionPayload(sess) };
  }

  const clientTransport: RemoteClientTransport = {
    async pair(request: PairRequest) {
      await waitJitter();
      return pairInternal(request);
    },

    async session() {
      await waitJitter();
      if (!enabled || networkDropped) return { ok: false, status: 0 };
      if (!activeSession || activeSession.epoch !== revocationEpoch || !sessions.has(activeSession.id)) {
        return { ok: false, status: 401 };
      }
      return { ok: true, payload: makeSessionPayload(activeSession) };
    },

    async action(csrfToken: string, rawAction: RemoteAction) {
      await waitJitter();
      if (!enabled || networkDropped) return { ok: false, status: 0 };
      return actionFrom(activeSession, csrfToken, rawAction);
    },

    subscribe(handlers: RemoteEventHandlers) {
      eventSubscribers.add(handlers);
      if (enabled && !networkDropped && activeSession && activeSession.epoch === revocationEpoch) {
        queueMicrotask(() => {
          if (eventSubscribers.has(handlers) && !networkDropped) {
            handlers.onState(currentState);
          }
        });
      }
      return () => {
        eventSubscribers.delete(handlers);
      };
    },
  };

  async function actionFrom(session: SimSession | null, csrfToken: string, rawAction: unknown):
    Promise<{ ok: true; ack: RemoteAck } | { ok: false; status: number }> {
      if (!session || session.epoch !== revocationEpoch || !sessions.has(session.id)) {
        return { ok: false, status: 401 };
      }
      if (csrfToken !== session.csrf) {
        return { ok: false, status: 403 };
      }
      let action: RemoteAction;
      try {
        action = parseRemoteAction(rawAction);
      } catch {
        return { ok: false, status: 400 };
      }
      if (action.op === "save_6s") {
        const expected = canonicalSaveOperationId({
          nonce: action.nonce,
          station_id: action.station_id,
          session_id: action.session_id,
          source_id: action.source_id,
          run: action.run,
          start_ms: action.start_ms,
          end_ms: action.end_ms,
        });
        if (expected !== action.operation_id) {
          return { ok: false, status: 400 };
        }
        const existing = ledger.get(action.operation_id);
        if (existing && isFinal(existing)) {
          return {
            ok: true,
            ack: {
              command_id: "0",
              accepted: true,
              reason: null,
              save_status: existing,
            },
          };
        }
        upsertLedger({ kind: "saving", operation_id: action.operation_id });
      }

      const cmdId = String(nextCmdId++);
      const env: RemoteCommandEnvelope = {
        command_id: cmdId,
        session_epoch: String(session.epoch),
        action,
      };
      if (commandHandlers.size === 0) {
        return {
          ok: true,
          ack: { command_id: cmdId, accepted: false, reason: "unavailable", save_status: null },
        };
      }
      const ackPromise = new Promise<RemoteAck>(resolve => {
        const timer = setTimeout(() => {
          if (pendingAcks.delete(cmdId)) {
            resolve({ command_id: cmdId, accepted: false, reason: "unavailable", save_status: null });
          }
        }, 2500);
        pendingAcks.set(cmdId, ack => {
          clearTimeout(timer);
          resolve(ack);
        });
      });
      for (const h of commandHandlers) h(env);
      const ack = await ackPromise;
      return { ok: true, ack };
  }

  /** What the page in src-tauri/src/delay/remote_ui.html reaches over HTTP. scripts/lib/phone-station.mjs is the
   * network in between. Every phone has its own cookie here. */
  /** Like `authorize_action` in remote_auth.rs: one new Save every 2 seconds, and questions about a known one twice a second. */
  const buckets = new Map<string, { fresh: number; known: number; at: number }>();
  function mayAsk(session: SimSession, op: string) {
    const t = now(), b = buckets.get(session.id) ?? { fresh: 1, known: 2, at: t };
    b.fresh = Math.min(1, b.fresh + (t - b.at) / 2000); b.known = Math.min(2, b.known + (t - b.at) / 500); b.at = t;
    buckets.set(session.id, b);
    const kind = ledger.has(op) ? "known" : "fresh";
    if (b[kind] < 1) return false;
    b[kind]--;
    return true;
  }
  const station = {
    async request(path: string, cookie: string, csrf: string, body: unknown): Promise<{ status: number; data: unknown; cookie?: string }> {
      const refuse = (status: number) => ({ status, data: { error: "refused" } });
      if (!enabled) return refuse(503);
      if (path === "pair") {
        const res = pairInternal(body as PairRequest);
        return res.ok ? { status: 200, data: res.payload, cookie: activeSession!.id } : refuse(res.status);
      }
      const session = sessions.get(cookie);
      if (!session) return refuse(401);
      if (path === "session") return { status: 200, data: makeSessionPayload(session) };
      const op = (body as Partial<RemoteSaveAction>).operation_id;
      if (op && !mayAsk(session, op)) return refuse(429);
      const res = await actionFrom(session, csrf, body);
      return res.ok ? { status: 200, data: res.ack } : refuse(res.status);
    },
    state: () => currentState,
    saves: ledgerSnapshot,
    listen(tell: (name: "state" | "save_status" | "revoked", data: unknown) => void) {
      const handlers: RemoteEventHandlers = { onState: s => tell("state", s), onSaveStatus: s => tell("save_status", s),
        onRevoked: () => tell("revoked", {}), onDisconnect() {}, onReconnect() {} };
      eventSubscribers.add(handlers);
      return () => { eventSubscribers.delete(handlers); };
    },
  };

  function setNetworkDropped(dropped: boolean) {
    if (networkDropped === dropped) return;
    networkDropped = dropped;
    if (dropped) {
      for (const sub of eventSubscribers) sub.onDisconnect();
    } else if (enabled && activeSession && activeSession.epoch === revocationEpoch) {
      for (const sub of eventSubscribers) {
        sub.onReconnect();
        sub.onState(currentState);
        for (const s of ledgerSnapshot()) sub.onSaveStatus(s);
      }
    }
  }

  return {
    hostPort,
    clientTransport,
    station,
    pairWithIp: (req: PairRequest, ip: string) => pairInternal(req, ip),
    setNetworkDropped,
    isNetworkDropped: () => networkDropped,
    setJitterMs(ms: number) {
      jitterMs = Math.max(0, ms);
    },
    getCredentials: () => ({ qrToken, manualCode, codeAutoRotations }),
    getState: () => ({
      enabled,
      connectedCount: sessions.size,
      revocationEpoch: String(revocationEpoch),
      networkDropped,
      jitterMs,
      manualCode,
      qrToken,
      codeAutoRotations,
      ledgerCount: ledger.size,
      publicState: currentState,
    }),
    revokeAll() {
      revokeAllInternal(enabled);
    },
    reset() {
      enabled = options.startEnabled ?? false;
      networkDropped = false;
      jitterMs = 0;
      revocationEpoch = 1n;
      sessions.clear();
      activeSession = null;
      ipFailures.clear();
      globalCodeFailures = 0;
      ledger.clear();
      ledgerOrder.length = 0;
      rotateCredentials();
      currentState = initialPublicRemoteState("Display 1", "1");
    },
  };
}

export type RemoteSim = ReturnType<typeof createRemoteSim>;
