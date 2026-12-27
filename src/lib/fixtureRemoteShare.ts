import {
  canCleanupRelease,
  canRetryRelease,
  isDirectPeerRelease,
  type AuditLogEntryDto,
  type ConfirmRemoteReleaseInputDto,
  type DeleteResultDto,
  type DirectHandoffDto,
  type DirectHandoffInputDto,
  type EnrollDeviceInputDto,
  type EnrolledRecipientDeviceDto,
  type OpenLocalBundleInputDto,
  type PairingChallengeDto,
  type PrepareRemoteReleaseInputDto,
  type PublishReleaseResultDto,
  type PullDirectReleaseInputDto,
  type PullMailboxReleaseInputDto,
  type ReceivedReleaseDto,
  type RecipientIdentityDto,
  type ReleaseRecipientEntryDto,
  type RemoteReleasePreviewDto,
  type RemoteReleaseRecordDto,
  type RemoteReleaseState,
  type RemoteSharePort,
  type RemoteShareStatusDto,
  type RemoteShareTransportMode,
  type RemoteShareTransportStatusDto,
  type UpdateTransportInputDto,
} from "../ipc/remoteShare";

const FIXTURE_NODE_ID = "0f0de00123456789abcdef0123456789";
const FIXTURE_VERIFYING_KEY = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
const FIXTURE_IROH_ENDPOINT_ID =
  "ea4a6c63e29c520abef5507b132ec5f9954776aebebe7b92421eea691446d22c";
const FIXTURE_SAFETY_CODE = "482917";
const FIXTURE_RECIPIENT_PUBLIC_KEY_B64 = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=";
const FIXTURE_RECIPIENT_KEY_FP = "f0e1d2c3b4a5968778695a4b3c2d1e0f";

export const FIXTURE_SENDER_NODE_ID = "0f0de09876543210fedcba9876543210";
export const FIXTURE_VIEW_ONLY_OBJECT = "rel_view_only.rfblob";
export const FIXTURE_DOWNLOAD_OK_OBJECT = "rel_download_ok.rfblob";
const DIRECT_HANDOFF_PREFIX = "RFDP1:";
const DIRECT_MALFORMED_ERROR =
  "This handoff code is incomplete or damaged. Copy the whole code from the sender and try again.";
const DIRECT_NOT_COMPILED_ERROR = "Direct peer transfer is not compiled into this build.";

// Field names and order match the native decoder in remote_share/handoff.rs.
interface FixtureDirectHandoffPayload {
  node: string;
  release: string;
  epoch: number;
  endpoint: string;
  addrs: string[];
}

function encodeBase64Url(input: string): string {
  const bytes = new TextEncoder().encode(input);
  let binary = "";
  for (let i = 0; i < bytes.length; i++) {
    binary += String.fromCharCode(bytes[i]);
  }
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/g, "");
}

function decodeBase64Url(encoded: string): string {
  if (!encoded || !/^[A-Za-z0-9_-]+$/.test(encoded)) {
    throw new Error("Malformed direct handoff code.");
  }
  const padded = encoded + "=".repeat((4 - (encoded.length % 4)) % 4);
  const base64 = padded.replace(/-/g, "+").replace(/_/g, "/");
  let binary: string;
  try {
    binary = atob(base64);
  } catch {
    throw new Error("Malformed direct handoff code.");
  }
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    bytes[i] = binary.charCodeAt(i);
  }
  return new TextDecoder("utf-8", { fatal: true }).decode(bytes);
}

export function encodeFixtureDirectHandoffCode(
  releaseId: string,
  options?: { nodeId?: string; epoch?: number; endpointId?: string; addrs?: string[] },
): string {
  const payload: FixtureDirectHandoffPayload = {
    node: options?.nodeId ?? FIXTURE_NODE_ID,
    release: releaseId,
    epoch: options?.epoch ?? 1,
    endpoint: options?.endpointId ?? FIXTURE_IROH_ENDPOINT_ID,
    addrs: options?.addrs ?? ["192.168.50.20:50123"],
  };
  return `${DIRECT_HANDOFF_PREFIX}${encodeBase64Url(JSON.stringify(payload))}`;
}

function decodeFixtureDirectHandoffCode(code: string): FixtureDirectHandoffPayload {
  if (!code.startsWith(DIRECT_HANDOFF_PREFIX)) {
    throw new Error(DIRECT_MALFORMED_ERROR);
  }
  let payload: FixtureDirectHandoffPayload;
  try {
    payload = JSON.parse(decodeBase64Url(code.slice(DIRECT_HANDOFF_PREFIX.length)));
  } catch {
    throw new Error(DIRECT_MALFORMED_ERROR);
  }
  if (
    !payload ||
    Object.keys(payload).join() !== "node,release,epoch,endpoint,addrs" ||
    !/^[0-9a-f]{32}$/.test(payload.node) ||
    !/^[A-Za-z0-9_-]{1,64}$/.test(payload.release) ||
    !Number.isInteger(payload.epoch) ||
    payload.epoch < 1 ||
    !/^[0-9a-f]{64}$/.test(payload.endpoint) ||
    !Array.isArray(payload.addrs)
  ) {
    throw new Error(DIRECT_MALFORMED_ERROR);
  }
  return payload;
}

export const FIXTURE_DIRECT_VIEW_ONLY_HANDOFF = encodeFixtureDirectHandoffCode("rel_view_only", {
  nodeId: FIXTURE_SENDER_NODE_ID,
});
export const FIXTURE_DIRECT_DOWNLOAD_OK_HANDOFF = encodeFixtureDirectHandoffCode("rel_download_ok", {
  nodeId: FIXTURE_SENDER_NODE_ID,
});
export const FIXTURE_DIRECT_UNKNOWN_HANDOFF = encodeFixtureDirectHandoffCode("rel_unknown_999");

interface SeededReceivableRelease {
  objectName: string;
  releaseId: string;
  nodeId: string;
  takeId: string;
  stem: string;
  exportedDurationMs: number;
  exportedBytes: number;
  allowDownload: boolean;
  notAfterUtc: string;
}

const SEEDED_RECEIVABLE_RELEASES: readonly SeededReceivableRelease[] = [
  {
    objectName: FIXTURE_VIEW_ONLY_OBJECT,
    releaseId: "rel_view_only",
    nodeId: FIXTURE_SENDER_NODE_ID,
    takeId: "66666666666666666666666666666666",
    stem: "session_01_take_04_view_only",
    exportedDurationMs: 7200,
    exportedBytes: 5242880,
    allowDownload: false,
    notAfterUtc: "2027-01-15T12:00:00.000Z",
  },
  {
    objectName: FIXTURE_DOWNLOAD_OK_OBJECT,
    releaseId: "rel_download_ok",
    nodeId: FIXTURE_SENDER_NODE_ID,
    takeId: "77777777777777777777777777777777",
    stem: "session_01_take_05_download_ok",
    exportedDurationMs: 9600,
    exportedBytes: 7340032,
    allowDownload: true,
    notAfterUtc: "2027-01-20T12:00:00.000Z",
  },
];

interface PendingChallenge {
  challenge: PairingChallengeDto;
  x25519PublicKeyB64: string;
}

interface PendingIntent {
  preview: RemoteReleasePreviewDto;
  takeId: string;
  expectedTrimRevision: number | null;
}

export interface FixtureRemoteShareOptions {
  initialTransportMode?: RemoteShareTransportMode;
  initialIrohListenerActive?: boolean;
  initialMailboxUrl?: string | null;
  failNextMailboxPublish?: boolean;
  seedRetryableIrohRelease?: boolean;
  irohCompiled?: boolean;
  mailboxCompiled?: boolean;
  /** The enrolled device this browser acts as when it receives a direct clip. */
  receivingDeviceId?: string;
}

export interface FixtureRemoteShareState {
  status: RemoteShareStatusDto;
  irohListenerReady: boolean;
  failNextMailboxPublish: boolean;
  recipientIdentityCallCount: number;
  seededSenderNodeId: string;
  seededDirectViewOnlyHandoff: string;
  seededDirectDownloadOkHandoff: string;
  seededDirectUnknownHandoff: string;
  lastPrepareInput: PrepareRemoteReleaseInputDto | null;
  lastConfirmInput: ConfirmRemoteReleaseInputDto | null;
  lastOpenLocalBundleInput: OpenLocalBundleInputDto | null;
  lastPullMailboxReleaseHadToken: boolean;
  lastDirectHandoffReleaseId: string | null;
  lastDirectHandoffCode: string | null;
  lastPullDirectReleaseInput: PullDirectReleaseInputDto | null;
}

export interface FixtureRemoteShareHandle {
  port: RemoteSharePort;
  getState(): FixtureRemoteShareState;
  getLastPrepareInput(): PrepareRemoteReleaseInputDto | null;
  getLastConfirmInput(): ConfirmRemoteReleaseInputDto | null;
  setIrohListenerActive(active: boolean): void;
  setIrohCompiled(compiled: boolean): void;
  setFailNextMailboxPublish(fail: boolean): void;
}

function deterministicHex(seed: string, length = 64): string {
  let h1 = 0x811c9dc5;
  let h2 = 0x9e3779b9;
  for (let i = 0; i < seed.length; i++) {
    const c = seed.charCodeAt(i);
    h1 = Math.imul(h1 ^ c, 0x01000193) >>> 0;
    h2 = Math.imul(h2 ^ (c + i), 0x85ebca6b) >>> 0;
  }
  let out = "";
  let step = 0;
  while (out.length < length) {
    h1 = Math.imul(h1 ^ (h2 + step), 0x01000193) >>> 0;
    h2 = Math.imul(h2 ^ (h1 + step * 7), 0x85ebca6b) >>> 0;
    out += h1.toString(16).padStart(8, "0") + h2.toString(16).padStart(8, "0");
    step += 1;
  }
  return out.slice(0, length);
}

function adapterIdForMode(mode: RemoteShareTransportMode): string {
  switch (mode) {
    case "local_only":
      return "local_rfshare_bundle";
    case "iroh":
      return "iroh_direct";
    case "http_mailbox":
      return "http_mailbox";
  }
}

function cloneDevice(dev: EnrolledRecipientDeviceDto): EnrolledRecipientDeviceDto {
  return { ...dev };
}

function cloneRelease(rel: RemoteReleaseRecordDto): RemoteReleaseRecordDto {
  return {
    ...rel,
    recipients: rel.recipients.map((entry) => ({ ...entry })),
  };
}

function cloneTransport(tr: RemoteShareTransportStatusDto): RemoteShareTransportStatusDto {
  return { ...tr };
}

export function createFixtureRemoteShare(
  options: FixtureRemoteShareOptions = {},
): FixtureRemoteShareHandle {
  const initialMode: RemoteShareTransportMode = options.initialTransportMode ?? "local_only";
  const initialIrohCompiled = options.irohCompiled ?? true;
  const initialMailboxCompiled = options.mailboxCompiled ?? true;
  let irohListenerReady = Boolean(options.initialIrohListenerActive);
  let failNextMailboxPublish = Boolean(options.failNextMailboxPublish);
  let revocationEpoch = 1;
  let seqCounter = 0;
  let clockOffsetMs = 0;
  let recipientIdentityCallCount = 0;
  let lastPrepareInput: PrepareRemoteReleaseInputDto | null = null;
  let lastConfirmInput: ConfirmRemoteReleaseInputDto | null = null;
  let lastOpenLocalBundleInput: OpenLocalBundleInputDto | null = null;
  let lastPullMailboxReleaseHadToken = false;
  let lastDirectHandoffReleaseId: string | null = null;
  let lastDirectHandoffCode: string | null = null;
  let lastPullDirectReleaseInput: PullDirectReleaseInputDto | null = null;

  const baseEpochMs = Date.parse("2026-12-22T12:00:00.000Z");
  const nextUtc = (addMs = 0): string => {
    clockOffsetMs += 1000;
    return new Date(baseEpochMs + clockOffsetMs + addMs).toISOString();
  };

  const receivingDeviceId = options.receivingDeviceId ?? "dev_coach_phone";
  const fixtureNowMs = () => baseEpochMs + clockOffsetMs;
  const activeDevice = (deviceId: string) =>
    devices.some((dev) => dev.deviceId === deviceId && !dev.revokedAtUtc);

  const devices: EnrolledRecipientDeviceDto[] = [
    {
      recipientId: "coach_jordan",
      deviceId: "dev_coach_phone",
      displayLabel: "Coach Jordan Phone",
      x25519PublicKeyB64: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
      deviceKeyFp: "a1b2c3d4e5f67890abcdef1234567890",
      defaultAllowDownload: false,
      enrolledAtUtc: "2026-12-20T18:00:00.000Z",
      revokedAtUtc: null,
    },
  ];

  const releases: RemoteReleaseRecordDto[] = [];
  const audit: AuditLogEntryDto[] = [];
  const challenges = new Map<string, PendingChallenge>();
  const intents = new Map<string, PendingIntent>();

  const transport: RemoteShareTransportStatusDto = {
    mode: initialMode,
    irohRelayUrl: null,
    mailboxUrl: options.initialMailboxUrl ?? null,
    irohCompiled: initialIrohCompiled,
    mailboxCompiled: initialMailboxCompiled,
    mailboxTokenConfigured: false,
    configWarning: null,
    irohListenerActive: initialIrohCompiled && initialMode === "iroh" ? irohListenerReady : false,
    irohEndpointId:
      initialIrohCompiled && initialMode === "iroh" && irohListenerReady ? FIXTURE_IROH_ENDPOINT_ID : null,
  };

  function syncIrohListenerStatus() {
    if (transport.irohCompiled && transport.mode === "iroh" && irohListenerReady) {
      transport.irohListenerActive = true;
      transport.irohEndpointId = FIXTURE_IROH_ENDPOINT_ID;
    } else {
      transport.irohListenerActive = false;
      transport.irohEndpointId = null;
    }
  }

  function recordAudit(action: string, targetId: string, outcome: string) {
    const prevSha256 =
      audit.length > 0
        ? audit[audit.length - 1].entrySha256
        : "0000000000000000000000000000000000000000000000000000000000000000";
    const seq = audit.length + 1;
    const atUtc = nextUtc();
    const entrySha256 = deterministicHex(`${seq}|${atUtc}|${action}|${targetId}|${outcome}|${prevSha256}`);
    audit.push({
      seq,
      atUtc,
      nodeId: FIXTURE_NODE_ID,
      action,
      targetId,
      outcome,
      prevSha256,
      entrySha256,
    });
  }

  recordAudit("device.enroll", "dev_coach_phone", "ok");

  if (options.seedRetryableIrohRelease) {
    const seededId = "rel_seeded_iroh_001";
    releases.push({
      schemaVersion: 1,
      releaseId: seededId,
      nodeId: FIXTURE_NODE_ID,
      takeId: "44444444444444444444444444444444",
      objectSha256: deterministicHex(`${seededId}:object`),
      trimRevision: 0,
      trimStartMs: 0,
      trimEndMs: 8400,
      exportedSha256: deterministicHex(`${seededId}:export`),
      exportedBytes: 6120448,
      exportedDurationMs: 8400,
      recipients: [
        {
          recipientId: devices[0].recipientId,
          deviceId: devices[0].deviceId,
          deviceKeyFp: devices[0].deviceKeyFp,
          view: true,
          download: false,
          notAfterUtc: "2026-12-29T12:00:00.000Z",
        },
      ],
      adapterId: "iroh_direct",
      revocationEpoch,
      state: "staged_encrypted",
      revokedAtUtc: null,
      revocationNote: null,
    });
    recordAudit("release.publish", seededId, "iroh_direct:staged_encrypted");
  }

  function snapshotStatus(): RemoteShareStatusDto {
    syncIrohListenerStatus();
    return {
      nodeId: FIXTURE_NODE_ID,
      nodeVerifyingKeyB64: FIXTURE_VERIFYING_KEY,
      revocationEpoch,
      devices: devices.map(cloneDevice),
      releases: releases.map(cloneRelease),
      auditEntries: audit.length,
      suspendedOnRestore: 0,
      transport: cloneTransport(transport),
    };
  }

  const port: RemoteSharePort = {
    async status(): Promise<RemoteShareStatusDto> {
      return snapshotStatus();
    },

    async beginPairing(x25519PublicKeyB64: string): Promise<PairingChallengeDto> {
      const cleaned = x25519PublicKeyB64.trim();
      if (!cleaned) {
        throw new Error("Paste the recipient device X25519 public key first.");
      }
      seqCounter += 1;
      const inviteId = `inv_${String(seqCounter).padStart(4, "0")}`;
      const challenge: PairingChallengeDto = {
        inviteId,
        inviteNonce: deterministicHex(`${inviteId}:${cleaned}:nonce`, 32),
        safetyCode: FIXTURE_SAFETY_CODE,
        deviceKeyFp: deterministicHex(`${cleaned}:fp`, 32),
        expiresAtUtc: nextUtc(10 * 60_000),
      };
      challenges.set(inviteId, { challenge, x25519PublicKeyB64: cleaned });
      recordAudit("pair.challenge", inviteId, "ok");
      return { ...challenge };
    },

    async enrollDevice(input: EnrollDeviceInputDto): Promise<EnrolledRecipientDeviceDto> {
      const pending = challenges.get(input.inviteId);
      if (!pending) {
        throw new Error("Pairing challenge expired or was not found.");
      }
      challenges.delete(input.inviteId);
      if (input.confirmedSafetyCode.trim() !== pending.challenge.safetyCode) {
        recordAudit("device.enroll", input.inviteId, "safety_code_mismatch");
        throw new Error("The 6-digit safety code did not match. Start pairing again.");
      }
      seqCounter += 1;
      const deviceId = `dev_${String(seqCounter).padStart(4, "0")}`;
      const device: EnrolledRecipientDeviceDto = {
        recipientId: input.recipientId.trim(),
        deviceId,
        displayLabel: input.displayLabel.trim(),
        x25519PublicKeyB64: pending.x25519PublicKeyB64,
        deviceKeyFp: pending.challenge.deviceKeyFp,
        defaultAllowDownload: input.defaultAllowDownload,
        enrolledAtUtc: nextUtc(),
        revokedAtUtc: null,
      };
      devices.push(device);
      recordAudit("device.enroll", deviceId, "ok");
      return cloneDevice(device);
    },

    async revokeDevice(deviceId: string): Promise<EnrolledRecipientDeviceDto> {
      const match = devices.find((dev) => dev.deviceId === deviceId);
      if (!match) {
        throw new Error(`Enrolled device ${deviceId} was not found.`);
      }
      if (!match.revokedAtUtc) {
        match.revokedAtUtc = nextUtc();
        revocationEpoch += 1;
        recordAudit("device.revoke", deviceId, "ok");
      }
      return cloneDevice(match);
    },

    async updateTransport(input: UpdateTransportInputDto): Promise<RemoteShareTransportStatusDto> {
      if (input.mode === "iroh" && !transport.irohCompiled) {
        throw new Error(DIRECT_NOT_COMPILED_ERROR);
      }
      if (input.mode === "http_mailbox" && !transport.mailboxCompiled) {
        throw new Error("Encrypted remote mailbox support is not compiled into this build.");
      }
      if (input.mode === "http_mailbox") {
        const url = (input.mailboxUrl ?? "").trim();
        if (!url) {
          throw new Error("Enter a mailbox URL before saving encrypted remote mailbox transport.");
        }
        transport.mailboxUrl = url;
      } else if (input.mailboxUrl !== undefined) {
        transport.mailboxUrl = input.mailboxUrl;
      }

      transport.mode = input.mode;
      transport.irohRelayUrl = input.irohRelayUrl;
      if (input.clearMailboxToken) {
        transport.mailboxTokenConfigured = false;
      } else if (input.mailboxBearerToken && input.mailboxBearerToken.length > 0) {
        transport.mailboxTokenConfigured = true;
      }
      syncIrohListenerStatus();
      recordAudit("transport.update", input.mode, "ok");
      return cloneTransport(transport);
    },

    async prepareRelease(input: PrepareRemoteReleaseInputDto): Promise<RemoteReleasePreviewDto> {
      lastPrepareInput = {
        ...input,
        subjectIds: [...input.subjectIds],
        recipients: input.recipients.map((r) => ({ ...r })),
      };
      const takeId = input.takeId.trim();
      if (!takeId) {
        throw new Error("Enter a saved Take ID before preparing a remote release.");
      }
      if (input.recipients.length === 0) {
        throw new Error("Select at least one enrolled recipient device before preparing a remote release.");
      }
      if (!["self_subject", "guardian", "adult_subject"].includes(input.consentBasis)) {
        throw new Error("Unknown consent basis."); // The native side refuses it too.
      }
      const resolvedRecipients: ReleaseRecipientEntryDto[] = input.recipients.map((req) => {
        const dev = devices.find((item) => item.deviceId === req.deviceId && !item.revokedAtUtc);
        if (!dev) {
          throw new Error(`Recipient device ${req.deviceId} is not active.`);
        }
        return {
          recipientId: dev.recipientId,
          deviceId: dev.deviceId,
          deviceKeyFp: dev.deviceKeyFp,
          view: true,
          download: req.allowDownload ?? dev.defaultAllowDownload,
          notAfterUtc: req.notAfterUtc,
        };
      });

      seqCounter += 1;
      const intentId = `intent_${String(seqCounter).padStart(4, "0")}`;
      const releaseId = `rel_${String(seqCounter).padStart(4, "0")}`;
      const adapterId = adapterIdForMode(transport.mode);
      const consentSnapshotSha256 = deterministicHex(
        `${intentId}|${takeId}|${input.expectedTrimRevision ?? "none"}|${input.consentBasis}|${adapterId}|${resolvedRecipients
          .map((r) => `${r.deviceId}:${r.download}:${r.notAfterUtc}`)
          .join(",")}`,
      );
      const preview: RemoteReleasePreviewDto = {
        intentId,
        releaseId,
        consentSnapshotSha256,
        adapterId,
        transportMode: transport.mode,
        revocationEpoch,
        recipients: resolvedRecipients,
        expiresAtUtc: nextUtc(15 * 60_000),
      };
      intents.set(intentId, {
        preview,
        takeId,
        expectedTrimRevision: input.expectedTrimRevision,
      });
      recordAudit("release.prepare", releaseId, `${adapterId}:prepared`);
      return {
        ...preview,
        recipients: preview.recipients.map((entry) => ({ ...entry })),
      };
    },

    async confirmAndPublish(input: ConfirmRemoteReleaseInputDto): Promise<PublishReleaseResultDto> {
      lastConfirmInput = { ...input };
      const pending = intents.get(input.intentId);
      if (!pending) {
        throw new Error("Release preview expired or was already used. Review release details again.");
      }
      intents.delete(input.intentId);

      if (pending.preview.consentSnapshotSha256 !== input.confirmedConsentSnapshotSha256) {
        recordAudit("release.publish", pending.preview.releaseId, "consent_mismatch");
        throw new Error("Release confirmation did not match the reviewed preview.");
      }
      if (pending.takeId !== input.takeId || pending.expectedTrimRevision !== input.expectedTrimRevision) {
        recordAudit("release.publish", pending.preview.releaseId, "trim_revision_mismatch");
        throw new Error("The selected clip or trim revision changed after the preview was prepared.");
      }

      syncIrohListenerStatus();
      const adapterId = pending.preview.adapterId;
      let state: RemoteReleaseState;
      let summary: string;
      let publishError: string | null = null;

      if (adapterId === "local_rfshare_bundle") {
        state = "receipt_committed";
        summary = "Sealed encrypted local bundle on this machine.";
      } else if (adapterId === "iroh_direct") {
        if (transport.irohListenerActive) {
          state = "published";
          summary = "Published encrypted release to the direct peer listener.";
        } else {
          state = "staged_encrypted";
          summary = "";
          publishError = "The direct peer listener is inactive. The release remains staged.";
        }
      } else if (failNextMailboxPublish) {
        failNextMailboxPublish = false;
        state = "outcome_unknown";
        summary = "";
        publishError = "Encrypted release upload did not confirm. Retry upload to verify delivery.";
      } else {
        state = "receipt_committed";
        summary = "Uploaded encrypted release to the configured mailbox.";
      }

      const record: RemoteReleaseRecordDto = {
        schemaVersion: 1,
        releaseId: pending.preview.releaseId,
        nodeId: FIXTURE_NODE_ID,
        takeId: pending.takeId,
        objectSha256: deterministicHex(`${pending.preview.releaseId}:object`),
        trimRevision: pending.expectedTrimRevision ?? 0,
        trimStartMs: 0,
        trimEndMs: 6500,
        exportedSha256: deterministicHex(`${pending.preview.releaseId}:export`),
        exportedBytes: 4821904,
        exportedDurationMs: 6500,
        recipients: pending.preview.recipients.map((entry) => ({ ...entry })),
        adapterId,
        revocationEpoch: pending.preview.revocationEpoch,
        state,
        seal: { objectName: `${pending.preview.releaseId}.rfblob` },
        revokedAtUtc: null,
        revocationNote: null,
      };
      releases.unshift(record);
      recordAudit("release.publish", record.releaseId, `${adapterId}:${state}`);
      if (publishError) {
        throw new Error(publishError);
      }
      return {
        record: cloneRelease(record),
        summary,
      };
    },

    async retryRelease(releaseId: string): Promise<PublishReleaseResultDto> {
      const match = releases.find((rel) => rel.releaseId === releaseId);
      if (!match) {
        throw new Error(`Release ${releaseId} was not found.`);
      }
      if (!canRetryRelease(match)) {
        throw new Error("This release is already complete and does not need a retry.");
      }
      syncIrohListenerStatus();
      if (match.adapterId === "iroh_direct") {
        if (!transport.irohListenerActive) {
          recordAudit("release.retry", releaseId, "iroh_direct:listener_inactive");
          throw new Error("Direct peer listener is not running.");
        }
        match.state = "published";
        recordAudit("release.retry", releaseId, "iroh_direct:published");
        return {
          record: cloneRelease(match),
          summary: "Published encrypted release to the direct peer listener.",
        };
      }
      match.state = "receipt_committed";
      recordAudit("release.retry", releaseId, "http_mailbox:receipt_committed");
      return {
        record: cloneRelease(match),
        summary: "Uploaded encrypted release to the configured mailbox.",
      };
    },

    async revokeRelease(releaseId: string): Promise<RemoteReleaseRecordDto> {
      const match = releases.find((rel) => rel.releaseId === releaseId);
      if (!match) {
        throw new Error(`Release ${releaseId} was not found.`);
      }
      if (match.state !== "revoked") {
        match.state = "revoked";
        match.revokedAtUtc = nextUtc();
        match.revocationNote = "Revoked from desk";
        revocationEpoch += 1;
        recordAudit("release.revoke", releaseId, "ok");
      }
      return cloneRelease(match);
    },

    async cleanupRelease(releaseId: string): Promise<DeleteResultDto> {
      const match = releases.find((rel) => rel.releaseId === releaseId);
      if (!match) {
        throw new Error(`Release ${releaseId} was not found.`);
      }
      if (!canCleanupRelease(match)) {
        throw new Error("Only revoked or expired releases can clean up their staged copy.");
      }
      const deletedGuaranteed = match.adapterId !== "http_mailbox";
      const summary = deletedGuaranteed
        ? "Removed local staged encrypted copy from this machine."
        : "Removed local staged copy. Remote mailbox deletion is best effort.";
      recordAudit("release.cleanup", releaseId, `${match.adapterId}:cleaned`);
      return { deletedGuaranteed, summary };
    },

    async auditLog(): Promise<AuditLogEntryDto[]> {
      return audit.map((entry) => ({ ...entry }));
    },

    async recipientIdentity(): Promise<RecipientIdentityDto> {
      recipientIdentityCallCount += 1;
      return {
        x25519PublicKeyB64: FIXTURE_RECIPIENT_PUBLIC_KEY_B64,
        deviceKeyFp: FIXTURE_RECIPIENT_KEY_FP,
      };
    },

    async computeSafetyCode(senderNodeId: string, inviteNonce: string): Promise<string> {
      const sender = senderNodeId.trim();
      const nonce = inviteNonce.trim();
      if (!sender || !nonce) {
        throw new Error("Enter the sender Node ID and invite nonce to compute the safety code.");
      }
      const hex = deterministicHex(`safety:${sender}:${nonce}:${FIXTURE_RECIPIENT_PUBLIC_KEY_B64}`);
      const num = parseInt(hex.slice(0, 8), 16) % 1_000_000;
      return String(num).padStart(6, "0");
    },

    async openLocalBundle(input: OpenLocalBundleInputDto): Promise<ReceivedReleaseDto> {
      lastOpenLocalBundleInput = { ...input };
      const bundleDir = input.bundleDir.trim();
      if (!bundleDir) {
        throw new Error("Enter the local bundle folder path before opening an encrypted clip.");
      }
      return receiveSeededRelease(
        "local_bundle",
        input.objectName,
        input.expectedNodeId,
        input.saveToExports,
      );
    },

    async pullMailboxRelease(input: PullMailboxReleaseInputDto): Promise<ReceivedReleaseDto> {
      lastPullMailboxReleaseHadToken = Boolean(
        input.mailboxBearerToken && input.mailboxBearerToken.length > 0,
      );
      if (!transport.mailboxCompiled) {
        throw new Error("Encrypted remote mailbox support is not compiled into this build.");
      }
      const mailboxUrl = input.mailboxUrl.trim();
      if (!mailboxUrl) {
        throw new Error("Enter the mailbox URL before pulling an encrypted clip.");
      }
      return receiveSeededRelease(
        "http_mailbox",
        input.objectName,
        input.expectedNodeId,
        input.saveToExports,
      );
    },

    async directHandoff(input: DirectHandoffInputDto): Promise<DirectHandoffDto> {
      if (!transport.irohCompiled) {
        throw new Error(DIRECT_NOT_COMPILED_ERROR);
      }
      syncIrohListenerStatus();
      if (!transport.irohListenerActive || !transport.irohEndpointId) {
        throw new Error("Direct peer sharing is not running on this computer. Turn it on before creating a handoff code.");
      }
      const releaseId = input.releaseId.trim();
      const match = releases.find((rel) => rel.releaseId === releaseId);
      if (
        !match ||
        !isDirectPeerRelease(match) ||
        (match.state !== "published" && match.state !== "receipt_committed") ||
        Boolean(match.revokedAtUtc)
      ) {
        throw new Error("This release is not currently published for direct peer transfer.");
      }
      const now = fixtureNowMs();
      const unexpired = match.recipients.filter((entry) => Date.parse(entry.notAfterUtc) > now);
      if (unexpired.length === 0) {
        throw new Error("This release has expired. Share the clip again to create a new one.");
      }
      if (!unexpired.some((entry) => activeDevice(entry.deviceId))) {
        throw new Error(
          "Every device this release was shared with has been revoked. Share the clip again with an enrolled device.",
        );
      }
      const addrs = ["192.168.50.20:50123"];
      const handoffCode = encodeFixtureDirectHandoffCode(match.releaseId, {
        epoch: match.revocationEpoch,
        endpointId: transport.irohEndpointId,
        addrs,
      });
      lastDirectHandoffReleaseId = match.releaseId;
      lastDirectHandoffCode = handoffCode;
      recordAudit("release.direct_handoff", match.releaseId, "ok");
      return {
        releaseId: match.releaseId,
        handoffCode,
        directAddressCount: addrs.length,
        relayConfigured: Boolean(transport.irohRelayUrl),
      };
    },

    async pullDirectRelease(input: PullDirectReleaseInputDto): Promise<ReceivedReleaseDto> {
      lastPullDirectReleaseInput = { ...input };
      if (!transport.irohCompiled) {
        throw new Error(DIRECT_NOT_COMPILED_ERROR);
      }
      const handoffCode = input.handoffCode.trim();
      const expectedNodeId = input.expectedNodeId.trim();
      if (!handoffCode) {
        throw new Error("Paste the direct handoff code before pulling an encrypted clip.");
      }
      if (!expectedNodeId) {
        throw new Error(
          "Enter the expected sender Node ID so this device can verify the sender signature.",
        );
      }
      const payload = decodeFixtureDirectHandoffCode(handoffCode);
      if (payload.node !== expectedNodeId) {
        throw new Error(
          "This handoff code is from a different sender than the Node ID you entered.",
        );
      }

      // Like the native sender, judge only the receiving device's own grant and refuse flatly.
      const published = releases.find((rel) => rel.releaseId === payload.release);
      const grant = published?.recipients.find((entry) => entry.deviceId === receivingDeviceId);
      const seeded = SEEDED_RECEIVABLE_RELEASES.find((item) => item.releaseId === payload.release);
      let release: Omit<SeededReceivableRelease, "objectName"> | null = null;
      if (published) {
        if (
          grant &&
          activeDevice(grant.deviceId) &&
          isDirectPeerRelease(published) &&
          (published.state === "published" || published.state === "receipt_committed") &&
          !published.revokedAtUtc
        ) {
          release = {
            releaseId: published.releaseId,
            nodeId: published.nodeId,
            takeId: published.takeId,
            stem: `take_${published.takeId.slice(0, 8)}_${published.releaseId}`,
            exportedDurationMs: published.exportedDurationMs,
            exportedBytes: published.exportedBytes,
            allowDownload: grant.download,
            notAfterUtc: grant.notAfterUtc,
          };
        }
      } else if (seeded) {
        release = seeded;
      }
      if (
        !release ||
        Date.parse(release.notAfterUtc) <= fixtureNowMs() ||
        (input.saveToExports && !release.allowDownload)
      ) {
        throw new Error("Access denied");
      }
      return finalizeReceivedRelease(release, expectedNodeId, input.saveToExports);
    },
  };

  const savedReceivedPaths = new Set<string>();

  function nativeReceivedClipFilename(stem: string, releaseId: string): string {
    const cleanStem =
      stem
        .slice(0, 64)
        .replace(/[^A-Za-z0-9_]/g, "-")
        .replace(/^-+|-+$/g, "") || "clip";
    const cleanId = releaseId.replace(/[^A-Za-z0-9]/g, "").slice(0, 12);
    return `${cleanStem}-${cleanId}.mp4`;
  }

  function finalizeReceivedRelease(
    release: Omit<SeededReceivableRelease, "objectName">,
    expectedNodeId: string,
    saveToExports: boolean,
  ): ReceivedReleaseDto {
    if (release.nodeId !== expectedNodeId) {
      throw new Error(
        "Sender signature verification failed because the release Node ID does not match the expected sender Node ID.",
      );
    }

    if (saveToExports && !release.allowDownload) {
      throw new Error("This release is view-only and does not permit saving a copy.");
    }

    let savedPath: string | null = null;
    if (saveToExports) {
      const candidate = `received_clips/${nativeReceivedClipFilename(release.stem, release.releaseId)}`;
      if (savedReceivedPaths.has(candidate)) {
        throw new Error("A received clip with this name is already saved. It was not changed.");
      }
      savedReceivedPaths.add(candidate);
      savedPath = candidate;
    }

    const summary = saveToExports
      ? "The clip was verified and a copy was saved on this computer."
      : release.allowDownload
        ? "The clip was verified. No copy was saved, but this release permits one."
        : "The clip was verified. This release is view-only, so no copy was saved.";

    return {
      releaseId: release.releaseId,
      nodeId: release.nodeId,
      takeId: release.takeId,
      stem: release.stem,
      exportedDurationMs: release.exportedDurationMs,
      exportedBytes: release.exportedBytes,
      allowDownload: release.allowDownload,
      notAfterUtc: release.notAfterUtc,
      savedPath,
      summary,
    };
  }

  function receiveSeededRelease(
    source: "local_bundle" | "http_mailbox",
    objectNameRaw: string,
    expectedNodeIdRaw: string,
    saveToExports: boolean,
  ): ReceivedReleaseDto {
    const objectName = objectNameRaw.trim();
    const expectedNodeId = expectedNodeIdRaw.trim();
    if (!objectName) {
      throw new Error("Enter the encrypted object name before decrypting this clip.");
    }
    if (!expectedNodeId) {
      throw new Error("Enter the expected sender Node ID so this device can verify the sender signature.");
    }

    const seeded = SEEDED_RECEIVABLE_RELEASES.find((item) => item.objectName === objectName);
    if (!seeded) {
      throw new Error(`Encrypted release ${objectName} was not found.`);
    }

    void source;
    return finalizeReceivedRelease(seeded, expectedNodeId, saveToExports);
  }

  return {
    port,
    getState: () => ({
      status: snapshotStatus(),
      irohListenerReady,
      failNextMailboxPublish,
      recipientIdentityCallCount,
      seededSenderNodeId: FIXTURE_SENDER_NODE_ID,
      seededDirectViewOnlyHandoff: FIXTURE_DIRECT_VIEW_ONLY_HANDOFF,
      seededDirectDownloadOkHandoff: FIXTURE_DIRECT_DOWNLOAD_OK_HANDOFF,
      seededDirectUnknownHandoff: FIXTURE_DIRECT_UNKNOWN_HANDOFF,
      lastPrepareInput: lastPrepareInput
        ? {
            ...lastPrepareInput,
            subjectIds: [...lastPrepareInput.subjectIds],
            recipients: lastPrepareInput.recipients.map((r) => ({ ...r })),
          }
        : null,
      lastConfirmInput: lastConfirmInput ? { ...lastConfirmInput } : null,
      lastOpenLocalBundleInput: lastOpenLocalBundleInput ? { ...lastOpenLocalBundleInput } : null,
      lastPullMailboxReleaseHadToken,
      lastDirectHandoffReleaseId,
      lastDirectHandoffCode,
      lastPullDirectReleaseInput: lastPullDirectReleaseInput ? { ...lastPullDirectReleaseInput } : null,
    }),
    getLastPrepareInput: () =>
      lastPrepareInput
        ? {
            ...lastPrepareInput,
            subjectIds: [...lastPrepareInput.subjectIds],
            recipients: lastPrepareInput.recipients.map((r) => ({ ...r })),
          }
        : null,
    getLastConfirmInput: () => (lastConfirmInput ? { ...lastConfirmInput } : null),
    setIrohListenerActive(active: boolean) {
      irohListenerReady = active;
      syncIrohListenerStatus();
    },
    setIrohCompiled(compiled: boolean) {
      transport.irohCompiled = compiled;
      syncIrohListenerStatus();
    },
    setFailNextMailboxPublish(fail: boolean) {
      failNextMailboxPublish = fail;
    },
  };
}
