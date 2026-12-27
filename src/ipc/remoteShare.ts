import { invoke } from "@tauri-apps/api/core";

export type ConsentBasis = "self_subject" | "guardian" | "adult_subject";

export type RemoteShareTransportMode = "local_only" | "iroh" | "http_mailbox";

export interface RemoteShareTransportStatusDto {
  mode: RemoteShareTransportMode;
  irohRelayUrl: string | null;
  mailboxUrl: string | null;
  irohCompiled: boolean;
  mailboxCompiled: boolean;
  mailboxTokenConfigured: boolean;
  configWarning: string | null;
  irohListenerActive?: boolean;
  irohEndpointId?: string | null;
}

export interface UpdateTransportInputDto {
  mode: RemoteShareTransportMode;
  irohRelayUrl: string | null;
  mailboxUrl: string | null;
  mailboxBearerToken: string | null;
  clearMailboxToken: boolean;
}

export type RemoteReleaseState =
  | "pending_intent"
  | "staged_encrypted"
  | "uploading"
  | "awaiting_release"
  | "publishing"
  | "published"
  | "receipt_committed"
  | "outcome_unknown"
  | "revoked"
  | "expired"
  | "suspended_by_restore";

export interface EnrolledRecipientDeviceDto {
  recipientId: string;
  deviceId: string;
  displayLabel: string;
  x25519PublicKeyB64: string;
  deviceKeyFp: string;
  defaultAllowDownload: boolean;
  enrolledAtUtc: string;
  revokedAtUtc: string | null;
}

export interface PairingChallengeDto {
  inviteId: string;
  inviteNonce: string;
  safetyCode: string;
  deviceKeyFp: string;
  expiresAtUtc: string;
}

export interface EnrollDeviceInputDto {
  inviteId: string;
  confirmedSafetyCode: string;
  recipientId: string;
  displayLabel: string;
  defaultAllowDownload: boolean;
}

export interface ReleaseRecipientEntryDto {
  recipientId: string;
  deviceId: string;
  deviceKeyFp: string;
  view: boolean;
  download: boolean;
  notAfterUtc: string;
}

export interface RemoteReleaseRecordDto {
  schemaVersion: number;
  releaseId: string;
  nodeId: string;
  takeId: string;
  objectSha256: string;
  trimRevision: number;
  trimStartMs: number;
  trimEndMs: number;
  exportedSha256: string;
  exportedBytes: number;
  exportedDurationMs: number;
  recipients: ReleaseRecipientEntryDto[];
  adapterId: string;
  revocationEpoch: number;
  state: RemoteReleaseState;
  seal?: {
    objectName: string;
  } | null;
  revokedAtUtc: string | null;
  revocationNote: string | null;
}

export interface AuditLogEntryDto {
  seq: number;
  atUtc: string;
  nodeId: string;
  action: string;
  targetId: string;
  outcome: string;
  prevSha256: string;
  entrySha256: string;
}

export interface RemoteShareStatusDto {
  nodeId: string;
  nodeVerifyingKeyB64: string;
  revocationEpoch: number;
  devices: EnrolledRecipientDeviceDto[];
  releases: RemoteReleaseRecordDto[];
  auditEntries: number;
  suspendedOnRestore: number;
  transport: RemoteShareTransportStatusDto;
}

export interface RecipientGrantRequestDto {
  deviceId: string;
  allowDownload: boolean | null;
  notAfterUtc: string;
}

export interface PrepareRemoteReleaseInputDto {
  takeId: string;
  expectedTrimRevision: number | null;
  consentBasis: ConsentBasis;
  subjectIds: string[];
  recipients: RecipientGrantRequestDto[];
}

export interface RemoteReleasePreviewDto {
  intentId: string;
  releaseId: string;
  consentSnapshotSha256: string;
  adapterId: string;
  transportMode: RemoteShareTransportMode;
  revocationEpoch: number;
  recipients: ReleaseRecipientEntryDto[];
  expiresAtUtc: string;
}

export interface ConfirmRemoteReleaseInputDto {
  intentId: string;
  confirmedConsentSnapshotSha256: string;
  takeId: string;
  expectedTrimRevision: number | null;
}

export interface PublishReleaseResultDto {
  record: RemoteReleaseRecordDto;
  summary: string;
}

export interface DeleteResultDto {
  deletedGuaranteed: boolean;
  summary: string;
}

export interface RecipientIdentityDto {
  x25519PublicKeyB64: string;
  deviceKeyFp: string;
}

export interface PullMailboxReleaseInputDto {
  mailboxUrl: string;
  mailboxBearerToken: string | null;
  objectName: string;
  expectedNodeId: string;
  saveToExports: boolean;
}

export interface OpenLocalBundleInputDto {
  bundleDir: string;
  objectName: string;
  expectedNodeId: string;
  saveToExports: boolean;
}

export interface DirectHandoffInputDto {
  releaseId: string;
}

export interface DirectHandoffDto {
  releaseId: string;
  handoffCode: string;
  directAddressCount: number;
  relayConfigured: boolean;
}

export interface PullDirectReleaseInputDto {
  handoffCode: string;
  expectedNodeId: string;
  saveToExports: boolean;
}

export interface ReceivedReleaseDto {
  releaseId: string;
  nodeId: string;
  takeId: string;
  stem: string;
  exportedDurationMs: number;
  exportedBytes: number;
  allowDownload: boolean;
  notAfterUtc: string;
  savedPath: string | null;
  summary: string;
}

export interface RemoteSharePort {
  status(): Promise<RemoteShareStatusDto>;
  beginPairing(x25519PublicKeyB64: string): Promise<PairingChallengeDto>;
  enrollDevice(input: EnrollDeviceInputDto): Promise<EnrolledRecipientDeviceDto>;
  revokeDevice(deviceId: string): Promise<EnrolledRecipientDeviceDto>;
  revokeRelease(releaseId: string): Promise<RemoteReleaseRecordDto>;
  auditLog(): Promise<AuditLogEntryDto[]>;
  updateTransport(input: UpdateTransportInputDto): Promise<RemoteShareTransportStatusDto>;
  prepareRelease(input: PrepareRemoteReleaseInputDto): Promise<RemoteReleasePreviewDto>;
  confirmAndPublish(input: ConfirmRemoteReleaseInputDto): Promise<PublishReleaseResultDto>;
  retryRelease(releaseId: string): Promise<PublishReleaseResultDto>;
  cleanupRelease(releaseId: string): Promise<DeleteResultDto>;
  recipientIdentity(): Promise<RecipientIdentityDto>;
  computeSafetyCode(senderNodeId: string, inviteNonce: string): Promise<string>;
  pullMailboxRelease(input: PullMailboxReleaseInputDto): Promise<ReceivedReleaseDto>;
  openLocalBundle(input: OpenLocalBundleInputDto): Promise<ReceivedReleaseDto>;
  directHandoff(input: DirectHandoffInputDto): Promise<DirectHandoffDto>;
  pullDirectRelease(input: PullDirectReleaseInputDto): Promise<ReceivedReleaseDto>;
}

export function hasTauriRemoteShareHost(): boolean {
  return (
    typeof window !== "undefined" &&
    Boolean((window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__)
  );
}

export const remoteSharePortLive: RemoteSharePort = {
  status: () => invoke<RemoteShareStatusDto>("remote_share_status"),
  beginPairing: (x25519PublicKeyB64) =>
    invoke<PairingChallengeDto>("remote_share_begin_pairing", { x25519PublicKeyB64 }),
  enrollDevice: (input) =>
    invoke<EnrolledRecipientDeviceDto>("remote_share_enroll_device", { input }),
  revokeDevice: (deviceId) =>
    invoke<EnrolledRecipientDeviceDto>("remote_share_revoke_device", { deviceId }),
  revokeRelease: (releaseId) =>
    invoke<RemoteReleaseRecordDto>("remote_share_revoke_release", { releaseId }),
  auditLog: () => invoke<AuditLogEntryDto[]>("remote_share_audit_log"),
  updateTransport: (input) =>
    invoke<RemoteShareTransportStatusDto>("remote_share_update_transport", { input }),
  prepareRelease: (input) =>
    invoke<RemoteReleasePreviewDto>("remote_share_prepare_release", { input }),
  confirmAndPublish: (input) =>
    invoke<PublishReleaseResultDto>("remote_share_confirm_and_publish", { input }),
  retryRelease: (releaseId) =>
    invoke<PublishReleaseResultDto>("remote_share_retry_release", { releaseId }),
  cleanupRelease: (releaseId) =>
    invoke<DeleteResultDto>("remote_share_cleanup_release", { releaseId }),
  recipientIdentity: () => invoke<RecipientIdentityDto>("remote_share_recipient_identity"),
  computeSafetyCode: (senderNodeId, inviteNonce) =>
    invoke<string>("remote_share_compute_safety_code", { senderNodeId, inviteNonce }),
  pullMailboxRelease: (input) =>
    invoke<ReceivedReleaseDto>("remote_share_pull_mailbox_release", { input }),
  openLocalBundle: (input) =>
    invoke<ReceivedReleaseDto>("remote_share_open_local_bundle", { input }),
  directHandoff: (input) =>
    invoke<DirectHandoffDto>("remote_share_direct_handoff", { input }),
  pullDirectRelease: (input) =>
    invoke<ReceivedReleaseDto>("remote_share_pull_direct_release", { input }),
};

export function transportModeLabel(mode: RemoteShareTransportMode): string {
  switch (mode) {
    case "local_only":
      return "Local only";
    case "iroh":
      return "Direct peer transfer";
    case "http_mailbox":
      return "Encrypted remote mailbox";
  }
}

export function transportModeAvailable(
  mode: RemoteShareTransportMode,
  transport: Pick<RemoteShareTransportStatusDto, "irohCompiled" | "mailboxCompiled">,
): boolean {
  switch (mode) {
    case "local_only":
      return true;
    case "iroh":
      return transport.irohCompiled;
    case "http_mailbox":
      return transport.mailboxCompiled;
  }
}

export function transportModeDescription(mode: RemoteShareTransportMode): string {
  switch (mode) {
    case "local_only":
      return "Keep encrypted bundles on this machine only. RetakeForge connects to another computer only when you choose to receive a clip from it, and never through a saved relay.";
    case "iroh":
      return "Send encrypted clips directly to enrolled devices over peer-to-peer connections, with an optional HTTPS relay when devices are on different networks.";
    case "http_mailbox":
      return "Store encrypted releases on a mailbox server you control so enrolled devices can pull clips even when this computer is offline.";
  }
}

export function releaseStateLabel(state: RemoteReleaseState): string {
  switch (state) {
    case "pending_intent":
      return "Queued";
    case "staged_encrypted":
      return "Staged (E2EE)";
    case "uploading":
      return "Uploading";
    case "awaiting_release":
      return "Awaiting final Release";
    case "publishing":
      return "Publishing";
    case "published":
    case "receipt_committed":
      return "Available";
    case "outcome_unknown":
      return "Status unknown (check)";
    case "revoked":
      return "Revoked";
    case "expired":
      return "Expired";
    case "suspended_by_restore":
      return "Suspended by restore";
  }
}

export function canRetryRelease(rel: Pick<RemoteReleaseRecordDto, "state" | "adapterId">): boolean {
  return (
    (rel.adapterId === "http_mailbox" &&
      (rel.state === "staged_encrypted" ||
        rel.state === "outcome_unknown" ||
        rel.state === "uploading")) ||
    (rel.adapterId === "iroh_direct" && rel.state === "staged_encrypted")
  );
}

export function canCleanupRelease(rel: Pick<RemoteReleaseRecordDto, "state">): boolean {
  return rel.state === "revoked" || rel.state === "expired";
}

export function isDirectPeerRelease(rel: Pick<RemoteReleaseRecordDto, "adapterId">): boolean {
  return rel.adapterId === "iroh_direct" || rel.adapterId === "iroh";
}

export function canCopyDirectHandoff(
  rel: Pick<RemoteReleaseRecordDto, "adapterId" | "state" | "revokedAtUtc">,
  transport: Pick<RemoteShareTransportStatusDto, "irohCompiled" | "irohListenerActive">,
): boolean {
  return (
    isDirectPeerRelease(rel) &&
    (rel.state === "published" || rel.state === "receipt_committed") &&
    !rel.revokedAtUtc &&
    transport.irohCompiled &&
    Boolean(transport.irohListenerActive)
  );
}

export function consentBasisLabel(basis: ConsentBasis): string {
  switch (basis) {
    case "self_subject":
      return "I am the person in it";
    case "guardian":
      return "A parent or guardian agreed";
    case "adult_subject":
      return "The adult in it agreed";
  }
}

export function parseTrimRevision(raw: string | number | null | undefined): number | null {
  if (typeof raw === "number") {
    return Number.isSafeInteger(raw) && raw >= 0 ? raw : null;
  }
  if (typeof raw === "string" && /^(0|[1-9][0-9]*)$/.test(raw)) {
    const parsed = Number(raw);
    return Number.isSafeInteger(parsed) && parsed >= 0 ? parsed : null;
  }
  return null;
}

export function nextTrimRevisionAfterTakeIdEdit(
  currentTakeId: string,
  nextTakeId: string,
  currentTrimRevision: number | null,
): number | null {
  return nextTakeId === currentTakeId ? currentTrimRevision : null;
}

export function receivedPermissionLabel(allowDownload: boolean): string {
  return allowDownload ? "Download allowed" : "View only";
}

export function formatReceivedDuration(ms: number): string {
  const safeMs = Number.isFinite(ms) && ms > 0 ? ms : 0;
  const totalSeconds = safeMs / 1000;
  if (totalSeconds < 60) {
    return `${totalSeconds.toFixed(1)}s`;
  }
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = Math.floor(totalSeconds % 60);
  return `${minutes}m ${String(seconds).padStart(2, "0")}s`;
}

export function formatReceivedBytes(bytes: number): string {
  const safeBytes = Number.isFinite(bytes) && bytes > 0 ? bytes : 0;
  if (safeBytes < 1024) return `${Math.round(safeBytes)} B`;
  if (safeBytes < 1024 * 1024) return `${(safeBytes / 1024).toFixed(1)} KB`;
  return `${(safeBytes / (1024 * 1024)).toFixed(1)} MB`;
}
