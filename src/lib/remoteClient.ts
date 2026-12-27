import {
  initialPublicRemoteState,
  parsePublicRemoteState,
  parseRemoteAck,
  parseRemoteSaveStatus,
  parseSessionPayload,
  type PairRequest,
  type PublicRemoteState,
  type RemoteAck,
  type RemoteAction,
  type RemoteSaveAction,
  type RemoteSaveStatus,
  type SessionPayload,
} from "../types/remote";
import type { ReplayRate } from "../types/delayLoop";
import { createPressGuard } from "./onePress";
import { canonicalSaveOperationId } from "./sha256";

export type RemoteConnectionStatus =
  | "unpaired"
  | "connecting"
  | "connected"
  | "reconnecting"
  | "lost"
  | "revoked";

export type PhoneSaveReceipt =
  | { kind: "idle" }
  | { kind: "queued"; operationId: string }
  | { kind: "saving"; operationId: string }
  | { kind: "saved"; operationId: string }
  | { kind: "unconfirmed"; operationId: string }
  | { kind: "expired"; operationId: string }
  | { kind: "failed"; operationId: string; message: string };

export interface RemoteClientSnapshot {
  connection: RemoteConnectionStatus;
  state: PublicRemoteState;
  receipt: PhoneSaveReceipt;
  pendingSave: RemoteSaveAction | null;
  pairError: string | null;
  capabilities: string[];
}

export interface RemoteEventHandlers {
  onState(state: PublicRemoteState): void;
  onSaveStatus(status: RemoteSaveStatus): void;
  onRevoked(epoch: string): void;
  onDisconnect(): void;
  onReconnect(): void;
}

export interface RemoteClientTransport {
  pair(request: PairRequest): Promise<{ ok: true; payload: SessionPayload } | { ok: false; status: number; error: string }>;
  session(): Promise<{ ok: true; payload: SessionPayload } | { ok: false; status: number }>;
  action(csrfToken: string, action: RemoteAction): Promise<{ ok: true; ack: RemoteAck } | { ok: false; status: number }>;
  subscribe(handlers: RemoteEventHandlers): () => void;
}

export interface RemoteClientOptions {
  transport: RemoteClientTransport;
  onUpdate: (snapshot: RemoteClientSnapshot) => void;
  storageKey?: string;
  nonce?: () => string;
  receiptDismissMs?: number;
  /** How often to ask the station about an open Save, and when to stop. The station itself stops sooner. */
  askEveryMs?: number;
  askLimitMs?: number;
}

function defaultNonce(): string {
  const bytes = new Uint8Array(16);
  if (typeof crypto !== "undefined" && crypto.getRandomValues) {
    crypto.getRandomValues(bytes);
  } else {
    for (let i = 0; i < 16; i++) bytes[i] = Math.floor(Math.random() * 256);
  }
  return Array.from(bytes, b => b.toString(16).padStart(2, "0")).join("");
}

export function createRemoteClient(options: RemoteClientOptions) {
  const { transport, onUpdate } = options;
  const nonceGen = options.nonce ?? defaultNonce;
  const dismissMs = options.receiptDismissMs ?? 3500;
  const askEveryMs = options.askEveryMs ?? 4000, askLimitMs = options.askLimitMs ?? 90_000;
  const storageKey = options.storageKey;

  let connection: RemoteConnectionStatus = "unpaired";
  let state: PublicRemoteState = initialPublicRemoteState();
  let csrfToken = "";
  let capabilities: string[] = [];
  let pairError: string | null = null;
  // One open Save: until when to ask about it, and whether the station may have it already.
  let pendingSave: RemoteSaveAction | null = null;
  let askUntil = 0, sent = false;
  /** Until when to wait for the answer to the last question. 0 before it is asked, 1 once it was answered. */
  let lastEnd = 0;
  loadStoredSave();
  let receipt: PhoneSaveReceipt = pendingSave ? waiting(pendingSave) : { kind: "idle" };
  let unsub: (() => void) | undefined;
  let dismissTimer: ReturnType<typeof setTimeout> | undefined;
  let askTimer: ReturnType<typeof setTimeout> | undefined;
  let closed = false;
  const guard = createPressGuard();
  if (pendingSave) askTimer = setTimeout(askAgain, askEveryMs);

  function loadStoredSave() {
    if (!storageKey || typeof sessionStorage === "undefined") return;
    try {
      const { save, until, sent: had } = JSON.parse(sessionStorage.getItem(storageKey) ?? "{}");
      if (save?.op === "save_6s" && typeof save.operation_id === "string" && Number.isFinite(until)) {
        pendingSave = save; askUntil = until; sent = had === true;
      }
    } catch {
      // Ignore storage access errors in restricted contexts.
    }
  }

  function persistSave(next: RemoteSaveAction | null) {
    pendingSave = next;
    if (!storageKey || typeof sessionStorage === "undefined") return;
    try {
      if (next) sessionStorage.setItem(storageKey, JSON.stringify({ save: next, until: askUntil, sent }));
      else sessionStorage.removeItem(storageKey);
    } catch {
      // Ignore storage errors.
    }
  }

  function snapshot(): RemoteClientSnapshot {
    return {
      connection,
      state,
      receipt,
      pendingSave,
      pairError,
      capabilities,
    };
  }

  function emit() {
    if (!closed) onUpdate(snapshot());
  }

  /** What to say while the station cannot be reached. */
  function waiting(intent: RemoteSaveAction): PhoneSaveReceipt {
    return { kind: sent ? "unconfirmed" : "queued", operationId: intent.operation_id };
  }

  function setReceipt(next: PhoneSaveReceipt, autoClear = false) {
    clearTimeout(dismissTimer);
    clearTimeout(askTimer);
    receipt = next;
    emit();
    if (next.kind === "saving" || next.kind === "unconfirmed" || next.kind === "queued") askTimer = setTimeout(askAgain, askEveryMs);
    if (autoClear) {
      dismissTimer = setTimeout(() => {
        if (!closed && receipt === next) {
          receipt = { kind: "idle" };
          emit();
        }
      }, next.kind === "saved" ? dismissMs : Math.max(dismissMs, 10_000));
    }
  }

  /** Nobody has to press Retry. The same Save is asked about until the station settles it. After the limit
   * there is one more question, because the phone may have been locked. */
  function askAgain() {
    if (closed || !pendingSave || connection === "revoked") return;
    const now = Date.now();
    if (now < lastEnd) { clearTimeout(askTimer); askTimer = setTimeout(askAgain, askEveryMs); return; }
    if (now < askUntil || (sent && connection === "connected" && !lastEnd)) { void sendFrozenSave(pendingSave); return; }
    const { operation_id } = pendingSave;
    persistSave(null);
    setReceipt({ kind: "failed", operationId: operation_id,
      message: sent ? "The station did not confirm this clip. Look for it in the saved clips."
        : "Nothing was saved. That video is gone." }, true);
  }

  function closeStream() {
    unsub?.();
    unsub = undefined;
  }

  function enterRevoked() {
    closeStream();
    csrfToken = "";
    connection = "revoked";
    pairError = null;
    emit();
  }

  function applySaveOutcome(status: RemoteSaveStatus) {
    const valid = parseRemoteSaveStatus(status);
    if (!pendingSave || valid.operation_id !== pendingSave.operation_id) return;
    if (valid.kind === "saved") {
      persistSave(null);
      setReceipt({ kind: "saved", operationId: valid.operation_id }, true);
    } else if (valid.kind === "expired") {
      persistSave(null);
      setReceipt({ kind: "expired", operationId: valid.operation_id }, true);
    } else if (valid.kind === "saving") {
      // The station says this for every question, also while it is still checking.
      if (receipt.kind !== "unconfirmed") setReceipt({ kind: "saving", operationId: valid.operation_id });
    } else if (valid.kind === "unconfirmed") {
      setReceipt({ kind: "unconfirmed", operationId: valid.operation_id });
    } else if (valid.kind === "rejected") {
      if (valid.reason === "busy" || valid.reason === "not_ready") {
        setReceipt({ kind: "unconfirmed", operationId: valid.operation_id });
      } else {
        persistSave(null);
        setReceipt(
          { kind: "failed", operationId: valid.operation_id, message: valid.reason === "stale_session"
            ? "Nothing was saved. The TV picture changed before the clip was ready." : "Nothing was saved. Press Save again." },
          true,
        );
      }
    }
  }

  function openStream() {
    closeStream();
    if (closed || !csrfToken || connection === "revoked") return;
    unsub = transport.subscribe({
      onState(next) {
        if (closed || connection === "revoked") return;
        state = parsePublicRemoteState(next);
        connection = "connected";
        emit();
        if (!sent) askAgain();
      },
      onSaveStatus(status) {
        if (closed || connection === "revoked") return;
        applySaveOutcome(status);
      },
      onRevoked() {
        if (closed) return;
        enterRevoked();
      },
      onDisconnect() {
        if (closed || connection === "revoked") return;
        connection = "lost";
        if (pendingSave && receipt.kind === "saving") {
          setReceipt({ kind: "unconfirmed", operationId: pendingSave.operation_id });
          return;
        }
        emit();
      },
      onReconnect() {
        if (closed || connection === "revoked") return;
        connection = "reconnecting";
        emit();
        void refreshSession();
      },
    });
  }

  function acceptSession(payload: SessionPayload) {
    const valid = parseSessionPayload(payload);
    csrfToken = valid.csrf_token;
    capabilities = valid.capabilities.slice();
    state = valid.state;
    connection = "connected";
    pairError = null;
    for (const s of valid.saves) applySaveOutcome(s);
    emit();
    askAgain();
    openStream();
  }

  async function pairWithToken(token: string): Promise<boolean> {
    if (closed) return false;
    pairError = null;
    connection = "connecting";
    emit();
    const res = await transport.pair({ method: "token", token });
    if (closed) return false;
    if (!res.ok) {
      connection = "unpaired";
      pairError = res.status === 429 ? "Too many attempts. Wait a minute." : res.error || "Invalid or expired link.";
      emit();
      return false;
    }
    acceptSession(res.payload);
    return true;
  }

  async function pairWithCode(code: string): Promise<boolean> {
    if (closed) return false;
    const trimmed = code.trim();
    if (trimmed.length < 6) {
      pairError = "Enter the 6-character code.";
      emit();
      return false;
    }
    pairError = null;
    connection = "connecting";
    emit();
    const res = await transport.pair({ method: "code", code: trimmed });
    if (closed) return false;
    if (!res.ok) {
      connection = "unpaired";
      pairError = res.status === 429 ? "Too many attempts. Wait a minute." : res.error || "Invalid or expired code.";
      emit();
      return false;
    }
    acceptSession(res.payload);
    return true;
  }

  async function refreshSession(): Promise<boolean> {
    if (closed || connection === "revoked") return false;
    const res = await transport.session();
    if (closed) return false;
    if (!res.ok) {
      if (res.status === 401) {
        if (csrfToken) enterRevoked();
        else {
          connection = "unpaired";
          emit();
        }
      } else {
        connection = "lost";
        emit();
      }
      return false;
    }
    acceptSession(res.payload);
    return true;
  }

  async function sendTransportAction(action: Exclude<RemoteAction, RemoteSaveAction>): Promise<RemoteAck | null> {
    guard.clear();
    if (closed || !csrfToken || connection !== "connected") return null;
    const res = await transport.action(csrfToken, action);
    if (closed) return null;
    if (!res.ok) {
      if (res.status === 401) enterRevoked();
      else if (res.status === 0 || res.status >= 500) {
        connection = "lost";
        emit();
      }
      return null;
    }
    return parseRemoteAck(res.ack);
  }

  async function sendFrozenSave(intent: RemoteSaveAction): Promise<void> {
    if (closed || connection === "revoked") return;
    if (connection !== "connected" || !csrfToken) {
      setReceipt(waiting(intent));
      return;
    }
    const now = Date.now(), end = lastEnd = now < askUntil ? 0 : now + 15_000;
    if (!sent) { sent = true; persistSave(intent); }
    setReceipt(receipt.kind === "unconfirmed" ? receipt : { kind: "saving", operationId: intent.operation_id });
    const res = await transport.action(csrfToken, intent);
    if (end && end === lastEnd) lastEnd = 1;
    if (closed) return;
    if (!res.ok) {
      if (res.status === 401) {
        enterRevoked();
        return;
      }
      if (pendingSave?.operation_id !== intent.operation_id) return;
      setReceipt({ kind: "unconfirmed", operationId: intent.operation_id });
      return;
    }
    const ack = parseRemoteAck(res.ack);
    if (ack.save_status) {
      applySaveOutcome(ack.save_status);
      return;
    }
    if (!ack.accepted && pendingSave?.operation_id === intent.operation_id) {
      setReceipt({ kind: "unconfirmed", operationId: intent.operation_id });
    }
  }

  async function save6s(): Promise<RemoteSaveAction | null> {
    if (closed || connection === "revoked" || !csrfToken) return null;
    if (receipt.kind === "queued" || receipt.kind === "saving" || receipt.kind === "unconfirmed") {
      return null;
    }
    const sw = state.save_window;
    if (!sw || !state.can_save) return null;
    if (receipt.kind === "failed" || receipt.kind === "expired") guard.clear();
    if (guard.press()) return null;
    const nonce = nonceGen();
    const operation_id = canonicalSaveOperationId({
      nonce,
      station_id: sw.station_id,
      session_id: sw.session_id,
      source_id: sw.source_id,
      run: sw.run,
      start_ms: sw.start_ms,
      end_ms: sw.end_ms,
    });
    const frozen: RemoteSaveAction = Object.freeze({
      op: "save_6s",
      operation_id,
      nonce,
      station_id: sw.station_id,
      session_id: sw.session_id,
      source_id: sw.source_id,
      run: sw.run,
      start_ms: sw.start_ms,
      end_ms: sw.end_ms,
      source_mode: sw.source_mode,
    });
    askUntil = Date.now() + askLimitMs; sent = false; lastEnd = 0;
    persistSave(frozen);
    await sendFrozenSave(frozen);
    return frozen;
  }

  function resetToPair() {
    if (closed) return;
    closeStream();
    csrfToken = "";
    connection = "unpaired";
    pairError = null;
    emit();
  }

  function close() {
    closed = true;
    clearTimeout(dismissTimer);
    clearTimeout(askTimer);
    closeStream();
  }

  return {
    getSnapshot: snapshot,
    pairWithToken,
    pairWithCode,
    refreshSession,
    togglePause: () => sendTransportAction({ op: "set_paused", paused: !state.paused }),
    rewind10s: () => sendTransportAction({ op: "rewind_10s" }),
    setSpeed: (speed: ReplayRate) => sendTransportAction({ op: "set_speed", speed }),
    returnLive: () => sendTransportAction({ op: "return_live" }),
    save6s,
    resetToPair,
    close,
  };
}

export type RemoteClient = ReturnType<typeof createRemoteClient>;
