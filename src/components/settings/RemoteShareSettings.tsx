import { For, Show, createEffect, createMemo, createSignal, on } from "solid-js";
import {
  canCleanupRelease,
  canCopyDirectHandoff,
  canRetryRelease,
  consentBasisLabel,
  formatReceivedBytes,
  formatReceivedDuration,
  hasTauriRemoteShareHost,
  isDirectPeerRelease,
  nextTrimRevisionAfterTakeIdEdit,
  receivedPermissionLabel,
  releaseStateLabel,
  remoteSharePortLive,
  transportModeAvailable,
  transportModeDescription,
  transportModeLabel,
  type AuditLogEntryDto,
  type ConsentBasis,
  type EnrolledRecipientDeviceDto,
  type PairingChallengeDto,
  type ReceivedReleaseDto,
  type RecipientIdentityDto,
  type RemoteReleasePreviewDto,
  type RemoteSharePort,
  type RemoteShareStatusDto,
  type RemoteShareTransportMode,
} from "../../ipc/remoteShare";

const TRANSPORT_MODES: readonly RemoteShareTransportMode[] = [
  "local_only",
  "iroh",
  "http_mailbox",
];

const CONSENT_BASES: readonly ConsentBasis[] = [
  "self_subject",
  "guardian",
  "adult_subject",
];

type ShareExpiryWindow = "24h" | "7d" | "30d";
type ReceiveSourceMode = "local_bundle" | "direct_peer" | "http_mailbox";

function formatErrorMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

const SHARE_EXPIRY_WINDOWS: readonly { value: ShareExpiryWindow; label: string; hours: number }[] = [
  { value: "24h", label: "24 hours", hours: 24 },
  { value: "7d", label: "7 days", hours: 24 * 7 },
  { value: "30d", label: "30 days", hours: 24 * 30 },
];

function computeExpiryUtc(window: ShareExpiryWindow): string {
  const hours = SHARE_EXPIRY_WINDOWS.find((item) => item.value === window)?.hours ?? 24 * 7;
  return new Date(Date.now() + hours * 3600_000).toISOString();
}

function formatUtcTimestamp(iso: string): string {
  const parsed = Date.parse(iso);
  if (Number.isNaN(parsed)) return iso;
  return `${new Date(parsed).toISOString().replace("T", " ").slice(0, 16)} UTC`;
}

export interface RemoteShareSettingsProps {
  port?: RemoteSharePort;
  defaultAllowDownload?: boolean;
  initialTakeId?: string;
  initialTrimRevision?: number | null;
}

export function RemoteShareSettings(props: RemoteShareSettingsProps) {
  const port = props.port ?? remoteSharePortLive;
  const isDesktop = () => Boolean(props.port) || hasTauriRemoteShareHost();

  const [status, setStatus] = createSignal<RemoteShareStatusDto | null>(null);
  const [audit, setAudit] = createSignal<AuditLogEntryDto[]>([]);
  const [showAudit, setShowAudit] = createSignal(false);
  const [loading, setLoading] = createSignal(false);
  const [busy, setBusy] = createSignal<string | null>(null);
  const [feedback, setFeedback] = createSignal<{ tone: "ok" | "warn" | "error"; text: string } | null>(null);

  const [transportMode, setTransportMode] = createSignal<RemoteShareTransportMode>("local_only");
  const [irohRelayUrlInput, setIrohRelayUrlInput] = createSignal("");
  const [mailboxUrlInput, setMailboxUrlInput] = createSignal("");
  const [mailboxTokenInput, setMailboxTokenInput] = createSignal("");
  let transportDraftSeeded = false;

  const [pubkeyInput, setPubkeyInput] = createSignal("");
  const [challenge, setChallenge] = createSignal<PairingChallengeDto | null>(null);
  const [safetyCodeInput, setSafetyCodeInput] = createSignal("");
  const [recipientIdInput, setRecipientIdInput] = createSignal("");
  const [displayLabelInput, setDisplayLabelInput] = createSignal("");
  const [allowDownload, setAllowDownload] = createSignal(Boolean(props.defaultAllowDownload));

  const [shareTakeId, setShareTakeId] = createSignal(props.initialTakeId ?? "");
  const [shareTrimRevision, setShareTrimRevision] = createSignal<number | null>(
    props.initialTrimRevision ?? null,
  );
  const [shareConsentBasis, setShareConsentBasis] = createSignal<ConsentBasis>();
  let consentSelect: HTMLSelectElement | undefined;
  const [shareExpiryWindow, setShareExpiryWindow] = createSignal<ShareExpiryWindow>("7d");
  const [selectedDeviceIds, setSelectedDeviceIds] = createSignal<Record<string, boolean>>({});
  const [downloadOverrides, setDownloadOverrides] = createSignal<Record<string, boolean>>({});
  const [sharePreview, setSharePreview] = createSignal<{
    preview: RemoteReleasePreviewDto;
    takeId: string;
    trimRevision: number | null;
  } | null>(null);
  const [shareConfirmed, setShareConfirmed] = createSignal(false);

  const [recipientIdentity, setRecipientIdentity] = createSignal<RecipientIdentityDto | null>(null);
  const [deviceKeyVisible, setDeviceKeyVisible] = createSignal(false);
  const [verifySenderNodeId, setVerifySenderNodeId] = createSignal("");
  const [verifyInviteNonce, setVerifyInviteNonce] = createSignal("");
  const [computedSafetyCode, setComputedSafetyCode] = createSignal<string | null>(null);
  const [receiveSource, setReceiveSource] = createSignal<ReceiveSourceMode>("local_bundle");
  const [receiveBundleDir, setReceiveBundleDir] = createSignal("");
  const [receiveMailboxUrl, setReceiveMailboxUrl] = createSignal("");
  const [receiveMailboxToken, setReceiveMailboxToken] = createSignal("");
  const [receiveHandoffCode, setReceiveHandoffCode] = createSignal("");
  const [receiveObjectName, setReceiveObjectName] = createSignal("");
  const [receiveExpectedNodeId, setReceiveExpectedNodeId] = createSignal("");
  const [receiveSaveCopy, setReceiveSaveCopy] = createSignal(false);
  const [receivedRelease, setReceivedRelease] = createSignal<ReceivedReleaseDto | null>(null);

  const activeDevices = createMemo<EnrolledRecipientDeviceDto[]>(() =>
    (status()?.devices ?? []).filter((dev) => !dev.revokedAtUtc),
  );

  createEffect(
    on(
      () => [props.initialTakeId, props.initialTrimRevision] as const,
      ([incomingTakeId, incomingTrimRevision]) => {
        if (incomingTakeId !== undefined) {
          if (incomingTakeId !== shareTakeId()) forgetChoices();
          setShareTakeId(incomingTakeId);
          setShareTrimRevision(incomingTrimRevision ?? null);
          setSharePreview(null);
          setShareConfirmed(false);
        } else if (incomingTrimRevision !== undefined) {
          setShareTrimRevision(incomingTrimRevision ?? null);
          setSharePreview(null);
          setShareConfirmed(false);
        }
      },
      { defer: true },
    ),
  );

  async function refresh(syncTransportDraft = false) {
    if (!isDesktop()) return;
    setLoading(true);
    try {
      const next = await port.status();
      setStatus(next);
      if (!transportDraftSeeded || syncTransportDraft) {
        setTransportMode(next.transport.mode);
        setIrohRelayUrlInput(next.transport.irohRelayUrl ?? "");
        setMailboxUrlInput(next.transport.mailboxUrl ?? "");
        transportDraftSeeded = true;
      }
      if (showAudit()) {
        setAudit(await port.auditLog());
      }
    } catch (err) {
      setFeedback({ tone: "error", text: String(err) });
    } finally {
      setLoading(false);
    }
  }

  createEffect(() => {
    void refresh();
  });

  async function saveTransport() {
    const st = status();
    if (!st) return;
    const mode = transportMode();
    const irohDraft = irohRelayUrlInput().trim();
    const mailboxDraft = mailboxUrlInput().trim();
    const irohRelayUrl =
      mode === "iroh" ? (irohDraft.length > 0 ? irohDraft : null) : st.transport.irohRelayUrl;
    const mailboxUrl =
      mode === "http_mailbox" ? (mailboxDraft.length > 0 ? mailboxDraft : null) : st.transport.mailboxUrl;
    const rawToken = mode === "http_mailbox" ? mailboxTokenInput() : "";
    setBusy("Saving delivery transport settings...");
    setFeedback(null);
    try {
      const updated = await port.updateTransport({
        mode,
        irohRelayUrl,
        mailboxUrl,
        mailboxBearerToken: rawToken.length > 0 ? rawToken : null,
        clearMailboxToken: false,
      });
      setMailboxTokenInput("");
      setSharePreview(null);
      setShareConfirmed(false);
      setFeedback({
        tone: "ok",
        text: `Saved ${transportModeLabel(updated.mode)} as the active delivery transport.`,
      });
      await refresh(true);
    } catch (err) {
      setFeedback({ tone: "error", text: String(err) });
    } finally {
      setBusy(null);
    }
  }

  async function clearMailboxToken() {
    const st = status();
    if (!st) return;
    setBusy("Clearing session mailbox token...");
    setFeedback(null);
    try {
      await port.updateTransport({
        mode: st.transport.mode,
        irohRelayUrl: st.transport.irohRelayUrl,
        mailboxUrl: st.transport.mailboxUrl,
        mailboxBearerToken: null,
        clearMailboxToken: true,
      });
      setMailboxTokenInput("");
      setFeedback({
        tone: "ok",
        text: "Cleared the stored mailbox bearer token from memory.",
      });
      await refresh(true);
    } catch (err) {
      setFeedback({ tone: "error", text: String(err) });
    } finally {
      setBusy(null);
    }
  }

  async function startPairing() {
    const rawKey = pubkeyInput().trim();
    if (!rawKey) {
      setFeedback({ tone: "warn", text: "Paste the recipient device X25519 public key first." });
      return;
    }
    setBusy("Generating pairing challenge...");
    setFeedback(null);
    try {
      const ch = await port.beginPairing(rawKey);
      setChallenge(ch);
      setSafetyCodeInput("");
      setFeedback({
        tone: "ok",
        text: "Compare the 6-digit safety code on both devices before approving.",
      });
    } catch (err) {
      setFeedback({ tone: "error", text: String(err) });
    } finally {
      setBusy(null);
    }
  }

  async function approvePairing() {
    const ch = challenge();
    if (!ch) return;
    const code = safetyCodeInput().trim();
    const recipientId = recipientIdInput().trim();
    const displayLabel = displayLabelInput().trim();
    if (!recipientId || !displayLabel || !code) {
      setFeedback({
        tone: "warn",
        text: "Enter the recipient ID, device label, and 6-digit safety code before approving.",
      });
      return;
    }
    setBusy("Enrolling verified device...");
    setFeedback(null);
    try {
      const dev = await port.enrollDevice({
        inviteId: ch.inviteId,
        confirmedSafetyCode: code,
        recipientId,
        displayLabel,
        defaultAllowDownload: allowDownload(),
      });
      setChallenge(null);
      setPubkeyInput("");
      setSafetyCodeInput("");
      setRecipientIdInput("");
      setDisplayLabelInput("");
      setFeedback({
        tone: "ok",
        text: `Enrolled ${dev.displayLabel} (key ${dev.deviceKeyFp.slice(0, 10)}).`,
      });
      await refresh();
    } catch (err) {
      setChallenge(null);
      setFeedback({ tone: "error", text: String(err) });
    } finally {
      setBusy(null);
    }
  }

  async function handleRevokeDevice(deviceId: string, label: string) {
    setBusy(`Revoking ${label}...`);
    setFeedback(null);
    try {
      await port.revokeDevice(deviceId);
      setSharePreview(null);
      setShareConfirmed(false);
      setSelectedDeviceIds((prev) => {
        if (!prev[deviceId]) return prev;
        const next = { ...prev };
        delete next[deviceId];
        return next;
      });
      setFeedback({
        tone: "warn",
        text: `Revoked ${label}. New access is blocked immediately; copies already downloaded cannot be recalled.`,
      });
      await refresh(false);
    } catch (err) {
      setFeedback({ tone: "error", text: String(err) });
    } finally {
      setBusy(null);
    }
  }

  async function handleRevokeRelease(releaseId: string) {
    setBusy("Stopping release access...");
    setFeedback(null);
    try {
      await port.revokeRelease(releaseId);
      setSharePreview(null);
      setShareConfirmed(false);
      setFeedback({
        tone: "warn",
        text: "Release revoked. New access is stopped; copies already downloaded cannot be recalled.",
      });
      await refresh(false);
    } catch (err) {
      setFeedback({ tone: "error", text: String(err) });
    } finally {
      setBusy(null);
    }
  }

  async function handleRetryRelease(releaseId: string) {
    setBusy("Retrying release publication...");
    setFeedback(null);
    try {
      const res = await port.retryRelease(releaseId);
      setFeedback({ tone: "ok", text: res.summary });
      await refresh(false);
    } catch (err) {
      setFeedback({ tone: "error", text: String(err) });
    } finally {
      setBusy(null);
    }
  }

  async function handleCleanupRelease(releaseId: string) {
    setBusy("Cleaning up staged copy...");
    setFeedback(null);
    try {
      const res = await port.cleanupRelease(releaseId);
      setFeedback({
        tone: res.deletedGuaranteed ? "ok" : "warn",
        text: res.summary,
      });
      await refresh(false);
    } catch (err) {
      setFeedback({ tone: "error", text: String(err) });
    } finally {
      setBusy(null);
    }
  }

  /** A reason and a permission belong to one share of one clip. Each person is back to what is stored for them. */
  function forgetChoices() {
    setShareConsentBasis(undefined);
    setDownloadOverrides({});
  }

  function isDeviceSelected(deviceId: string): boolean {
    return Boolean(selectedDeviceIds()[deviceId]);
  }

  function toggleDeviceSelected(deviceId: string, checked: boolean) {
    setSelectedDeviceIds((prev) => ({ ...prev, [deviceId]: checked }));
  }

  function deviceDownloadAllowed(dev: EnrolledRecipientDeviceDto): boolean {
    const overrides = downloadOverrides();
    return Object.prototype.hasOwnProperty.call(overrides, dev.deviceId)
      ? overrides[dev.deviceId]
      : dev.defaultAllowDownload;
  }

  function setDeviceDownloadAllowed(deviceId: string, allowed: boolean) {
    setDownloadOverrides((prev) => ({ ...prev, [deviceId]: allowed }));
  }

  function recipientDisplayName(deviceId: string, fallbackRecipientId: string): string {
    const match = status()?.devices.find((dev) => dev.deviceId === deviceId);
    return match ? `${match.displayLabel} (${match.recipientId})` : fallbackRecipientId;
  }

  async function handlePrepareRelease() {
    const takeId = shareTakeId().trim();
    if (!takeId) {
      setFeedback({
        tone: "warn",
        text: "Enter the saved Take ID you want to share before reviewing release details.",
      });
      return;
    }
    const recipients = activeDevices().filter((dev) => isDeviceSelected(dev.deviceId));
    if (recipients.length === 0) {
      setFeedback({
        tone: "warn",
        text: "Select at least one enrolled recipient device before reviewing release details.",
      });
      return;
    }
    // Nothing is filled in, because a wrong reason would be shared by not looking.
    const consentBasis = shareConsentBasis();
    if (!consentBasis) {
      setFeedback({ tone: "warn", text: "Choose who agreed that you share this clip." });
      consentSelect?.focus();
      return;
    }
    const notAfterUtc = computeExpiryUtc(shareExpiryWindow());
    const expectedTrimRevision = shareTrimRevision();
    setBusy("Preparing encrypted release preview...");
    setFeedback(null);
    try {
      const preview = await port.prepareRelease({
        takeId,
        expectedTrimRevision,
        consentBasis,
        subjectIds: [],
        recipients: recipients.map((dev) => ({
          deviceId: dev.deviceId,
          allowDownload: deviceDownloadAllowed(dev),
          notAfterUtc,
        })),
      });
      setSharePreview({ preview, takeId, trimRevision: expectedTrimRevision });
      setShareConfirmed(false);
      setFeedback({
        tone: "ok",
        text: "Review the recipients, permissions, and expiry below, then confirm to share this clip.",
      });
    } catch (err) {
      setFeedback({ tone: "error", text: String(err) });
    } finally {
      setBusy(null);
    }
  }

  async function handleConfirmAndPublish() {
    const current = sharePreview();
    if (!current || !shareConfirmed()) return;
    setBusy("Sealing and sharing clip...");
    setFeedback(null);
    try {
      const res = await port.confirmAndPublish({
        intentId: current.preview.intentId,
        confirmedConsentSnapshotSha256: current.preview.consentSnapshotSha256,
        takeId: current.takeId,
        expectedTrimRevision: current.trimRevision,
      });
      setSharePreview(null);
      setShareConfirmed(false);
      setSelectedDeviceIds({});
      forgetChoices();
      setFeedback({ tone: "ok", text: res.summary });
      await refresh(false);
    } catch (err) {
      // The share can be stored even though its delivery failed, so the next one starts empty here too.
      setSharePreview(null);
      setShareConfirmed(false);
      setSelectedDeviceIds({});
      forgetChoices();
      setFeedback({ tone: "error", text: String(err) });
      await refresh(false);
    } finally {
      setBusy(null);
    }
  }

  function cancelSharePreview() {
    setSharePreview(null);
    setShareConfirmed(false);
  }

  async function toggleAudit() {
    const next = !showAudit();
    setShowAudit(next);
    if (next && isDesktop()) {
      try {
        setAudit(await port.auditLog());
      } catch (err) {
        setFeedback({ tone: "error", text: String(err) });
      }
    }
  }

  async function handleShowDeviceKey() {
    if (recipientIdentity()) {
      setDeviceKeyVisible(true);
      return;
    }
    setBusy("Loading this device's pairing key...");
    setFeedback(null);
    try {
      const identity = await port.recipientIdentity();
      setRecipientIdentity(identity);
      setDeviceKeyVisible(true);
    } catch (err) {
      setFeedback({ tone: "error", text: formatErrorMessage(err) });
    } finally {
      setBusy(null);
    }
  }

  async function handleCopyText(text: string, okMessage: string, warnMessage: string) {
    try {
      if (typeof navigator === "undefined" || !navigator.clipboard?.writeText) {
        throw new Error("Clipboard unavailable");
      }
      await navigator.clipboard.writeText(text);
      setFeedback({ tone: "ok", text: okMessage });
    } catch {
      setFeedback({ tone: "warn", text: warnMessage });
    }
  }

  async function handleCopyDevicePublicKey() {
    const identity = recipientIdentity();
    if (!identity) return;
    await handleCopyText(
      identity.x25519PublicKeyB64,
      "Copied this device's X25519 public key to the clipboard.",
      "Clipboard access is unavailable here. Select and copy the public key from the field above.",
    );
  }

  async function handleCopyDirectHandoff(releaseId: string) {
    setBusy("Creating direct handoff code...");
    setFeedback(null);
    try {
      const handoff = await port.directHandoff({ releaseId });
      await handleCopyText(
        handoff.handoffCode,
        "Copied direct handoff code to the clipboard. Share your sender Node ID separately so the recipient can verify it.",
        `Clipboard access is unavailable here. Copy this direct handoff code: ${handoff.handoffCode}`,
      );
    } catch (err) {
      setFeedback({ tone: "error", text: formatErrorMessage(err) });
    } finally {
      setBusy(null);
    }
  }

  async function handleComputeSafetyCode() {
    const senderNodeId = verifySenderNodeId().trim();
    const inviteNonce = verifyInviteNonce().trim();
    if (!senderNodeId || !inviteNonce) {
      setFeedback({
        tone: "warn",
        text: "Enter the sender Node ID and invite nonce to compute the six-digit safety code.",
      });
      return;
    }
    setBusy("Computing pairing safety code...");
    setFeedback(null);
    try {
      const code = await port.computeSafetyCode(senderNodeId, inviteNonce);
      setComputedSafetyCode(code);
      setFeedback({
        tone: "ok",
        text: "Read this six-digit code aloud to the sender to confirm pairing.",
      });
    } catch (err) {
      setComputedSafetyCode(null);
      setFeedback({ tone: "error", text: formatErrorMessage(err) });
    } finally {
      setBusy(null);
    }
  }

  function invalidateReceiveContext(clearToken = false) {
    if (clearToken) {
      setReceiveMailboxToken("");
    }
    setReceiveSaveCopy(false);
    setReceivedRelease(null);
    // A message about the previous clip must not appear to describe the next one.
    setFeedback(null);
  }

  function selectReceiveSource(next: ReceiveSourceMode) {
    invalidateReceiveContext(true);
    setReceiveSource(next);
  }

  function handleResetReceiveForm() {
    setReceiveMailboxToken("");
    setReceiveBundleDir("");
    setReceiveMailboxUrl("");
    setReceiveHandoffCode("");
    setReceiveObjectName("");
    setReceiveExpectedNodeId("");
    setReceiveSaveCopy(false);
    setReceivedRelease(null);
    setFeedback(null);
  }

  async function handleReceiveSubmit() {
    const source = receiveSource();
    const rawToken = source === "http_mailbox" ? receiveMailboxToken() : "";
    setReceiveMailboxToken("");

    const objectName = receiveObjectName().trim();
    const expectedNodeId = receiveExpectedNodeId().trim();

    if (source === "local_bundle") {
      const bundleDir = receiveBundleDir().trim();
      if (!bundleDir) {
        setFeedback({
          tone: "warn",
          text: "Enter the local bundle folder path before opening an encrypted clip.",
        });
        return;
      }
      if (!objectName) {
        setFeedback({
          tone: "warn",
          text: "Enter the encrypted object name before decrypting this clip.",
        });
        return;
      }
      if (!expectedNodeId) {
        setFeedback({
          tone: "warn",
          text: "Enter the expected sender Node ID so this device can verify the sender signature.",
        });
        return;
      }

      setBusy("Verifying and decrypting local bundle...");
      setFeedback(null);
      try {
        const result = await port.openLocalBundle({
          bundleDir,
          objectName,
          expectedNodeId,
          saveToExports: receiveSaveCopy(),
        });
        setReceivedRelease(result);
        setFeedback({ tone: "ok", text: result.summary });
        await refresh(false);
      } catch (err) {
        setReceivedRelease(null);
        setFeedback({ tone: "error", text: formatErrorMessage(err) });
      } finally {
        setReceiveMailboxToken("");
        setBusy(null);
      }
      return;
    }

    if (source === "direct_peer") {
      if (!status()?.transport.irohCompiled) {
        setFeedback({
          tone: "warn",
          text: "Direct peer transfer is not compiled into this build.",
        });
        return;
      }
      const handoffCode = receiveHandoffCode().trim();
      if (!handoffCode) {
        setFeedback({
          tone: "warn",
          text: "Paste the direct handoff code before pulling an encrypted clip.",
        });
        return;
      }
      if (!expectedNodeId) {
        setFeedback({
          tone: "warn",
          text: "Enter the expected sender Node ID so this device can verify the sender signature.",
        });
        return;
      }

      setBusy("Connecting to sender and decrypting clip...");
      setFeedback(null);
      try {
        const result = await port.pullDirectRelease({
          handoffCode,
          expectedNodeId,
          saveToExports: receiveSaveCopy(),
        });
        setReceivedRelease(result);
        setFeedback({ tone: "ok", text: result.summary });
        await refresh(false);
      } catch (err) {
        setReceivedRelease(null);
        setFeedback({ tone: "error", text: formatErrorMessage(err) });
      } finally {
        setReceiveMailboxToken("");
        setBusy(null);
      }
      return;
    }

    if (!status()?.transport.mailboxCompiled) {
      setFeedback({
        tone: "warn",
        text: "Encrypted remote mailbox support is not compiled into this build.",
      });
      return;
    }

    const mailboxUrl = receiveMailboxUrl().trim();
    if (!mailboxUrl) {
      setFeedback({
        tone: "warn",
        text: "Enter the mailbox URL before pulling an encrypted clip.",
      });
      return;
    }
    if (!objectName) {
      setFeedback({
        tone: "warn",
        text: "Enter the encrypted object name before decrypting this clip.",
      });
      return;
    }
    if (!expectedNodeId) {
      setFeedback({
        tone: "warn",
        text: "Enter the expected sender Node ID so this device can verify the sender signature.",
      });
      return;
    }

    setBusy("Pulling and decrypting remote clip...");
    setFeedback(null);
    try {
      const result = await port.pullMailboxRelease({
        mailboxUrl,
        mailboxBearerToken: rawToken.length > 0 ? rawToken : null,
        objectName,
        expectedNodeId,
        saveToExports: receiveSaveCopy(),
      });
      setReceivedRelease(result);
      setFeedback({ tone: "ok", text: result.summary });
      await refresh(false);
    } catch (err) {
      setReceivedRelease(null);
      setFeedback({ tone: "error", text: formatErrorMessage(err) });
    } finally {
      setReceiveMailboxToken("");
      setBusy(null);
    }
  }

  return (
    <Show
      when={isDesktop()}
      fallback={
        <p class="text-sm text-text-secondary">
          Enrolled devices, E2EE releases, and audit logs live in the desktop app.
        </p>
      }
    >
      <div class="flex flex-col gap-4" data-rf-remote-share-panel="true">
        <Show
          when={!loading() || status()}
          fallback={<p role="status" class="text-sm text-text-secondary">Loading sharing status...</p>}
        >
          <Show when={status()}>
            {(st) => (
              <>
                <div class="flex flex-wrap items-center justify-between gap-2 border-b border-border pb-2.5 text-xs text-text-secondary">
                  <span class="inline-flex flex-wrap items-center gap-1.5">
                    <span>
                      Node ID: <code class="font-mono text-text-primary">{st().nodeId.slice(0, 16)}</code>
                    </span>
                    <button
                      type="button"
                      data-rf-remote-share-copy-node-id="true"
                      onClick={() =>
                        void handleCopyText(
                          st().nodeId,
                          "Copied full sender Node ID to the clipboard.",
                          `Full sender Node ID: ${st().nodeId}`,
                        )
                      }
                      class="rounded border border-border bg-surface-inset px-1.5 py-0.5 text-[11px] text-text-secondary hover:bg-surface-hover hover:text-text-primary"
                    >
                      Copy full ID
                    </button>
                  </span>
                  <span>
                    Revocation epoch <strong class="font-mono text-text-primary">{st().revocationEpoch}</strong>, audit chain verified ({st().auditEntries})
                  </span>
                </div>

                <Show when={st().suspendedOnRestore > 0}>
                  <p role="status" class="rounded border border-border bg-surface-inset px-3 py-2 text-xs text-warning">
                    Suspended {st().suspendedOnRestore} restored release(s) from a prior node identity. Pair devices again before sharing new clips.
                  </p>
                </Show>

                <section class="flex flex-col gap-2.5 border-b border-border pb-4" data-rf-remote-share-transport="true">
                  <div class="flex flex-wrap items-center justify-between gap-2">
                    <h4 class="text-xs font-semibold uppercase tracking-wide text-text-secondary">
                      Delivery Transport
                    </h4>
                    <span class="text-xs text-text-secondary">
                      Active: <strong class="font-medium text-text-primary">{transportModeLabel(st().transport.mode)}</strong>
                    </span>
                  </div>
                  <p class="text-xs text-text-secondary">
                    Choose how encrypted releases reach enrolled devices. Local only keeps all sharing offline on this machine.
                  </p>
                  <Show when={st().transport.irohListenerActive}>
                    <p
                      role="status"
                      class="text-xs text-text-secondary"
                      data-rf-remote-share-iroh-listener="true"
                    >
                      Direct peer listener is active
                      <Show when={st().transport.irohEndpointId}>
                        {(endpointId) => (
                          <>
                            {" "}
                            (endpoint{" "}
                            <code class="font-mono text-text-primary">{endpointId().slice(0, 16)}</code>)
                          </>
                        )}
                      </Show>
                      .
                    </p>
                  </Show>
                  <Show
                    when={
                      st().transport.mode === "iroh" &&
                      st().transport.irohCompiled &&
                      !st().transport.irohListenerActive
                    }
                  >
                    <p
                      role="status"
                      class="text-xs text-warning"
                      data-rf-remote-share-iroh-listener-inactive="true"
                    >
                      Direct peer listener is not running.
                    </p>
                  </Show>
                  <Show when={st().transport.configWarning}>
                    {(warning) => (
                      <p role="status" class="rounded border border-border bg-surface-inset px-3 py-2 text-xs text-warning">
                        {warning()}
                      </p>
                    )}
                  </Show>

                  <fieldset
                    aria-label="Delivery transport mode"
                    class="divide-y divide-border"
                    disabled={Boolean(busy())}
                  >
                    <For each={TRANSPORT_MODES}>
                      {(mode) => {
                        const available = () => transportModeAvailable(mode, st().transport);
                        const disabled = () => Boolean(busy()) || (!available() && st().transport.mode !== mode);
                        return (
                          <label
                            class={`flex gap-3 py-2 ${disabled() ? "cursor-not-allowed opacity-70" : "cursor-pointer"}`}
                          >
                            <input
                              type="radio"
                              name="remote-share-transport"
                              class="mt-0.5 self-start accent-accent"
                              checked={transportMode() === mode}
                              disabled={disabled()}
                              onChange={() => setTransportMode(mode)}
                            />
                            <span class="min-w-0 flex-1">
                              <span class="flex flex-wrap items-center gap-2 text-xs font-medium text-text-primary">
                                <span>{transportModeLabel(mode)}</span>
                                <Show when={!available()}>
                                  <span class="font-normal text-warning">
                                    Not compiled into this build.
                                  </span>
                                </Show>
                              </span>
                              <span class="block text-xs text-text-secondary">
                                {transportModeDescription(mode)}
                              </span>
                            </span>
                          </label>
                        );
                      }}
                    </For>
                  </fieldset>

                  <Show when={transportMode() === "iroh"}>
                    <div class="flex flex-col gap-1.5 pt-1">
                      <label class="text-xs font-medium text-text-primary" for="rf-remote-share-iroh-relay">
                        HTTPS relay URL (optional)
                      </label>
                      <input
                        id="rf-remote-share-iroh-relay"
                        type="url"
                        value={irohRelayUrlInput()}
                        onInput={(e) => setIrohRelayUrlInput(e.currentTarget.value)}
                        placeholder="https://relay.example.com"
                        disabled={Boolean(busy())}
                        class="w-full rounded border border-border bg-surface-inset px-2.5 py-1.5 font-mono text-xs text-text-primary placeholder:text-text-secondary"
                      />
                      <p class="text-xs text-text-secondary">
                        Leave this blank to send and receive on your local network only. Enter an HTTPS relay origin when enrolled devices connect across different networks.
                      </p>
                    </div>
                  </Show>

                  <Show when={transportMode() === "http_mailbox"}>
                    <div class="flex flex-col gap-2.5 pt-1">
                      <div class="flex flex-col gap-1.5">
                        <label class="text-xs font-medium text-text-primary" for="rf-remote-share-mailbox-url">
                          Mailbox URL
                        </label>
                        <input
                          id="rf-remote-share-mailbox-url"
                          type="url"
                          value={mailboxUrlInput()}
                          onInput={(e) => setMailboxUrlInput(e.currentTarget.value)}
                          placeholder="https://mailbox.example.com"
                          disabled={Boolean(busy())}
                          class="w-full rounded border border-border bg-surface-inset px-2.5 py-1.5 font-mono text-xs text-text-primary placeholder:text-text-secondary"
                        />
                        <p class="text-xs text-text-secondary">
                          Enter an HTTPS mailbox base URL. Plain HTTP without a bearer token works on private LAN, Tailscale, or loopback addresses, and a bearer token over plain HTTP is allowed on Tailscale or loopback only.
                        </p>
                      </div>

                      <div class="flex flex-col gap-1.5">
                        <label class="text-xs font-medium text-text-primary" for="rf-remote-share-mailbox-token">
                          Session bearer token (optional)
                        </label>
                        <input
                          id="rf-remote-share-mailbox-token"
                          type="password"
                          autocomplete="off"
                          value={mailboxTokenInput()}
                          onInput={(e) => setMailboxTokenInput(e.currentTarget.value)}
                          placeholder={
                            st().transport.mailboxTokenConfigured
                              ? "Token loaded in memory (enter a new token to replace)"
                              : "Optional bearer token for mailbox storage"
                          }
                          disabled={Boolean(busy())}
                          class="w-full rounded border border-border bg-surface-inset px-2.5 py-1.5 font-mono text-xs text-text-primary placeholder:text-text-secondary"
                        />
                        <p class="text-xs text-text-secondary">
                          This bearer token stays in memory for this session only and is never written to disk or recorded in audit logs.
                        </p>
                        <div class="flex flex-wrap items-center justify-between gap-2 text-xs text-text-secondary">
                          <span>
                            {st().transport.mailboxTokenConfigured
                              ? "A session bearer token is currently loaded in memory."
                              : "No session bearer token is currently loaded in memory."}
                          </span>
                          <button
                            type="button"
                            disabled={Boolean(busy()) || !st().transport.mailboxTokenConfigured}
                            onClick={() => void clearMailboxToken()}
                            class="rounded border border-border bg-surface-inset px-2.5 py-1 text-xs text-text-secondary hover:bg-surface-hover hover:text-text-primary disabled:opacity-50"
                          >
                            Clear stored session token
                          </button>
                        </div>
                      </div>
                    </div>
                  </Show>

                  <Show when={transportMode() !== "http_mailbox" && st().transport.mailboxTokenConfigured}>
                    <div class="flex flex-wrap items-center justify-between gap-2 text-xs text-text-secondary">
                      <span>A session mailbox bearer token is still loaded in memory from earlier in this session.</span>
                      <button
                        type="button"
                        disabled={Boolean(busy())}
                        onClick={() => void clearMailboxToken()}
                        class="rounded border border-border bg-surface-inset px-2.5 py-1 text-xs text-text-secondary hover:bg-surface-hover hover:text-text-primary disabled:opacity-50"
                      >
                        Clear stored session token
                      </button>
                    </div>
                  </Show>

                  <div class="flex flex-wrap items-center gap-2 pt-0.5">
                    <button
                      type="button"
                      disabled={Boolean(busy()) || !transportModeAvailable(transportMode(), st().transport)}
                      onClick={() => void saveTransport()}
                      class="rounded bg-accent px-3 py-1.5 text-xs font-medium text-accent-contrast disabled:opacity-50"
                    >
                      Save transport settings
                    </button>
                  </div>
                </section>

                <section class="flex flex-col gap-2">
                  <h4 class="text-xs font-semibold uppercase tracking-wide text-text-secondary">
                    Enroll Recipient Device (No Bearer Links)
                  </h4>
                  <p class="text-xs text-text-secondary">
                    Commit the recipient device X25519 key first, compare the 6-digit safety code on both screens, then approve.
                  </p>
                  <div class="flex gap-2">
                    <input
                      type="text"
                      value={pubkeyInput()}
                      onInput={(e) => setPubkeyInput(e.currentTarget.value)}
                      placeholder="Recipient device X25519 public key (base64)"
                      disabled={Boolean(busy()) || Boolean(challenge())}
                      class="min-w-0 flex-1 rounded border border-border bg-surface-inset px-2.5 py-1.5 font-mono text-xs text-text-primary placeholder:text-text-secondary"
                    />
                    <button
                      type="button"
                      disabled={Boolean(busy()) || Boolean(challenge())}
                      onClick={() => void startPairing()}
                      class="rounded border border-border bg-surface-inset px-3 py-1.5 text-xs font-medium text-text-primary hover:bg-surface-hover disabled:opacity-50"
                    >
                      Start pairing
                    </button>
                  </div>

                  <Show when={challenge()}>
                    {(ch) => (
                      <div class="flex flex-col gap-2.5 rounded border border-border bg-surface-inset p-3 text-xs">
                        <p class="text-text-secondary">
                          Send this challenge nonce to the recipient device so it computes the 6-digit safety code from both keys, then enter the code displayed on that device below.
                        </p>
                        <div class="flex flex-wrap items-center justify-between gap-2">
                          <span class="text-text-secondary">Challenge nonce:</span>
                          <code class="break-all font-mono text-[11px] text-text-primary">{ch().inviteNonce}</code>
                        </div>
                        <div class="flex flex-wrap items-center justify-between gap-2">
                          <span class="text-text-secondary">Committed device key fingerprint:</span>
                          <code class="font-mono text-[11px] text-text-secondary">{ch().deviceKeyFp}</code>
                        </div>
                        <div class="grid gap-2 sm:grid-cols-2">
                          <input
                            type="text"
                            value={recipientIdInput()}
                            onInput={(e) => setRecipientIdInput(e.currentTarget.value)}
                            placeholder="Recipient ID (e.g. maya_parent)"
                            class="rounded border border-border bg-surface px-2.5 py-1.5 text-xs text-text-primary placeholder:text-text-secondary"
                          />
                          <input
                            type="text"
                            value={displayLabelInput()}
                            onInput={(e) => setDisplayLabelInput(e.currentTarget.value)}
                            placeholder="Device label (e.g. Maya Parent Laptop)"
                            class="rounded border border-border bg-surface px-2.5 py-1.5 text-xs text-text-primary placeholder:text-text-secondary"
                          />
                        </div>
                        <div class="flex flex-wrap items-center gap-3">
                          <input
                            type="text"
                            value={safetyCodeInput()}
                            onInput={(e) => setSafetyCodeInput(e.currentTarget.value)}
                            placeholder="6-digit code from recipient device"
                            class="w-56 rounded border border-border bg-surface px-2.5 py-1.5 font-mono text-xs text-text-primary placeholder:text-text-secondary"
                          />
                          <label class="inline-flex items-center gap-1.5 text-text-secondary">
                            <input
                              type="checkbox"
                              class="accent-accent"
                              checked={allowDownload()}
                              onChange={(e) => setAllowDownload(e.currentTarget.checked)}
                            />
                            <span>Allow download by default</span>
                          </label>
                        </div>
                        <div class="flex gap-2 pt-0.5">
                          <button
                            type="button"
                            disabled={Boolean(busy())}
                            onClick={() => void approvePairing()}
                            class="rounded bg-accent px-3 py-1.5 font-medium text-accent-contrast disabled:opacity-50"
                          >
                            Approve device
                          </button>
                          <button
                            type="button"
                            disabled={Boolean(busy())}
                            onClick={() => setChallenge(null)}
                            class="rounded border border-border px-3 py-1.5 text-text-secondary hover:text-text-primary"
                          >
                            Cancel
                          </button>
                        </div>
                      </div>
                    )}
                  </Show>
                </section>

                <section class="flex flex-col gap-2">
                  <h4 class="text-xs font-semibold uppercase tracking-wide text-text-secondary">
                    Enrolled Devices ({st().devices.length})
                  </h4>
                  <Show
                    when={st().devices.length > 0}
                    fallback={<p class="text-xs text-text-secondary">No remote recipient devices enrolled yet.</p>}
                  >
                    <div class="divide-y divide-border rounded border border-border bg-surface-inset text-xs">
                      <For each={st().devices}>
                        {(dev) => (
                          <div class="flex flex-wrap items-center justify-between gap-2 px-3 py-2">
                            <div class="min-w-0">
                              <div class="font-medium text-text-primary">
                                {dev.displayLabel}{" "}
                                <span class="font-mono font-normal text-text-secondary">({dev.recipientId})</span>
                              </div>
                              <div class="text-text-secondary">
                                Key <code class="font-mono">{dev.deviceKeyFp.slice(0, 12)}</code>, default{" "}
                                {dev.defaultAllowDownload ? "Watch + Download" : "Watch only"}
                              </div>
                            </div>
                            <Show
                              when={!dev.revokedAtUtc}
                              fallback={<span class="text-danger">Revoked</span>}
                            >
                              <button
                                type="button"
                                disabled={Boolean(busy())}
                                onClick={() => void handleRevokeDevice(dev.deviceId, dev.displayLabel)}
                                class="rounded border border-border px-2.5 py-1 text-text-secondary hover:text-danger"
                              >
                                Revoke
                              </button>
                            </Show>
                          </div>
                        )}
                      </For>
                    </div>
                  </Show>
                </section>

                <section class="flex flex-col gap-2.5 border-t border-border pt-4" data-rf-remote-share-compose="true">
                  <h4 class="text-xs font-semibold uppercase tracking-wide text-text-secondary">
                    Share a Saved Clip
                  </h4>
                  <Show
                    when={activeDevices().length > 0}
                    fallback={
                      <p class="text-xs text-text-secondary">
                        Enroll at least one recipient device above before sharing a saved clip.
                      </p>
                    }
                  >
                    <p class="text-xs text-text-secondary">
                      Choose a saved clip, who agreed that you share it, an expiry window, and recipient permissions, then review the sealed release summary before sharing.
                    </p>
                    <div class="grid gap-2.5 sm:grid-cols-3">
                      <div class="flex flex-col gap-1 sm:col-span-1">
                        <label class="text-xs font-medium text-text-primary" for="rf-remote-share-take-id">
                          Saved Take ID
                        </label>
                        <input
                          id="rf-remote-share-take-id"
                          type="text"
                          value={shareTakeId()}
                          onInput={(e) => {
                            const next = e.currentTarget.value;
                            if (next.trim() !== shareTakeId().trim()) forgetChoices();
                            setShareTrimRevision(
                              nextTrimRevisionAfterTakeIdEdit(shareTakeId(), next, shareTrimRevision()),
                            );
                            setShareTakeId(next);
                          }}
                          placeholder="Enter saved Take ID"
                          disabled={Boolean(busy()) || Boolean(sharePreview())}
                          class="w-full rounded border border-border bg-surface-inset px-2.5 py-1.5 font-mono text-xs text-text-primary placeholder:text-text-secondary disabled:opacity-60"
                        />
                      </div>
                      <div class="flex flex-col gap-1">
                        <label class="text-xs font-medium text-text-primary" for="rf-remote-share-consent-basis">
                          Who agreed that you share it?
                        </label>
                        <select
                          id="rf-remote-share-consent-basis"
                          ref={consentSelect}
                          required
                          value={shareConsentBasis() ?? ""}
                          onChange={(e) => setShareConsentBasis(CONSENT_BASES.find((basis) => basis === e.currentTarget.value))}
                          disabled={Boolean(busy()) || Boolean(sharePreview())}
                          class="w-full rounded border border-border bg-surface-inset px-2.5 py-1.5 text-xs text-text-primary disabled:opacity-60"
                        >
                          <option value="">Please choose</option>
                          <For each={CONSENT_BASES}>
                            {(basis) => <option value={basis}>{consentBasisLabel(basis)}</option>}
                          </For>
                        </select>
                      </div>
                      <div class="flex flex-col gap-1">
                        <label class="text-xs font-medium text-text-primary" for="rf-remote-share-expiry">
                          Access expires after
                        </label>
                        <select
                          id="rf-remote-share-expiry"
                          value={shareExpiryWindow()}
                          onChange={(e) => setShareExpiryWindow(e.currentTarget.value as ShareExpiryWindow)}
                          disabled={Boolean(busy()) || Boolean(sharePreview())}
                          class="w-full rounded border border-border bg-surface-inset px-2.5 py-1.5 text-xs text-text-primary disabled:opacity-60"
                        >
                          <For each={SHARE_EXPIRY_WINDOWS}>
                            {(opt) => <option value={opt.value}>{opt.label}</option>}
                          </For>
                        </select>
                      </div>
                    </div>

                    <div class="flex flex-col gap-1.5">
                      <span class="text-xs font-medium text-text-primary">Recipient devices</span>
                      <div class="divide-y divide-border border-y border-border text-xs">
                        <For each={activeDevices()}>
                          {(dev) => {
                            const selected = () => isDeviceSelected(dev.deviceId);
                            const downloadOn = () => deviceDownloadAllowed(dev);
                            return (
                              <div class="flex flex-wrap items-center justify-between gap-2 py-2">
                                <label class="inline-flex min-w-0 flex-1 cursor-pointer items-center gap-2 text-text-primary">
                                  <input
                                    type="checkbox"
                                    class="accent-accent"
                                    checked={selected()}
                                    disabled={Boolean(busy()) || Boolean(sharePreview())}
                                    onChange={(e) => toggleDeviceSelected(dev.deviceId, e.currentTarget.checked)}
                                  />
                                  <span class="min-w-0 truncate font-medium">
                                    {dev.displayLabel}{" "}
                                    <span class="font-mono font-normal text-text-secondary">
                                      ({dev.recipientId})
                                    </span>
                                  </span>
                                </label>
                                <label class="inline-flex items-center gap-1.5 text-text-secondary">
                                  <input
                                    type="checkbox"
                                    class="accent-accent"
                                    checked={downloadOn()}
                                    disabled={!selected() || Boolean(busy()) || Boolean(sharePreview())}
                                    onChange={(e) => setDeviceDownloadAllowed(dev.deviceId, e.currentTarget.checked)}
                                  />
                                  <span>Allow download</span>
                                </label>
                              </div>
                            );
                          }}
                        </For>
                      </div>
                      <p class="text-xs text-text-secondary" data-rf-remote-share-copy-help="true">
                        The other person can only see the clip if they may save a copy, so turn on “Allow download” for that. This version of RetakeForge cannot play a received clip.
                      </p>
                    </div>

                    <Show when={!sharePreview()}>
                      <div class="flex flex-wrap items-center gap-2 pt-0.5">
                        <button
                          type="button"
                          disabled={Boolean(busy())}
                          onClick={() => void handlePrepareRelease()}
                          class="rounded bg-accent px-3 py-1.5 text-xs font-medium text-accent-contrast disabled:opacity-50"
                        >
                          Review release details
                        </button>
                      </div>
                    </Show>

                    <Show when={sharePreview()}>
                      {(current) => (
                        <div
                          class="flex flex-col gap-2.5 rounded border border-border bg-surface-inset p-3 text-xs"
                          data-rf-remote-share-preview="true"
                        >
                          <div class="flex flex-wrap items-center justify-between gap-2">
                            <span class="font-medium text-text-primary">
                              Confirm release for Take <code class="font-mono">{current().takeId}</code>
                            </span>
                            <span class="text-text-secondary">
                              Transport: <strong class="font-medium text-text-primary">{transportModeLabel(current().preview.transportMode)}</strong>
                            </span>
                          </div>
                          <div class="flex flex-wrap items-center justify-between gap-2 text-text-secondary">
                            <span>
                              Confirmation code:{" "}
                              <code class="font-mono text-text-primary">
                                {current().preview.consentSnapshotSha256.slice(0, 12)}
                              </code>
                            </span>
                            <span>
                              Preview expires {formatUtcTimestamp(current().preview.expiresAtUtc)}
                            </span>
                          </div>
                          <div class="divide-y divide-border border-y border-border">
                            <For each={current().preview.recipients}>
                              {(entry) => (
                                <div class="flex flex-wrap items-center justify-between gap-2 py-1.5">
                                  <span class="font-medium text-text-primary">
                                    {recipientDisplayName(entry.deviceId, entry.recipientId)}
                                  </span>
                                  <span class="text-text-secondary">
                                    {entry.download ? "Watch and download" : "Watch only"}, expires{" "}
                                    {formatUtcTimestamp(entry.notAfterUtc)}
                                  </span>
                                </div>
                              )}
                            </For>
                          </div>
                          <label class="inline-flex cursor-pointer items-start gap-2 text-text-primary">
                            <input
                              type="checkbox"
                              class="mt-0.5 accent-accent"
                              checked={shareConfirmed()}
                              disabled={Boolean(busy())}
                              onChange={(e) => setShareConfirmed(e.currentTarget.checked)}
                            />
                            <span>
                              I confirm these recipients, download permissions, and expiry for this clip.
                            </span>
                          </label>
                          <div class="flex flex-wrap items-center gap-2 pt-0.5">
                            <button
                              type="button"
                              disabled={!shareConfirmed() || Boolean(busy())}
                              onClick={() => void handleConfirmAndPublish()}
                              class="rounded bg-accent px-3 py-1.5 font-medium text-accent-contrast disabled:opacity-50"
                            >
                              Confirm and share clip
                            </button>
                            <button
                              type="button"
                              disabled={Boolean(busy())}
                              onClick={cancelSharePreview}
                              class="rounded border border-border px-3 py-1.5 text-text-secondary hover:text-text-primary disabled:opacity-50"
                            >
                              Cancel
                            </button>
                          </div>
                        </div>
                      )}
                    </Show>
                  </Show>
                </section>

                <section class="flex flex-col gap-2 border-t border-border pt-4">
                  <div class="flex items-center justify-between gap-2">
                    <h4 class="text-xs font-semibold uppercase tracking-wide text-text-secondary">
                      Remote Releases ({st().releases.length})
                    </h4>
                    <button
                      type="button"
                      onClick={() => void toggleAudit()}
                      class="text-xs text-text-secondary underline hover:text-text-primary"
                    >
                      {showAudit() ? "Hide audit log" : `Inspect audit log (${st().auditEntries})`}
                    </button>
                  </div>
                  <Show
                    when={st().releases.length > 0}
                    fallback={
                      <p class="text-xs text-text-secondary">
                        No remote releases recorded yet. Save is local only; every remote release requires explicit two-step consent.
                      </p>
                    }
                  >
                    <div class="divide-y divide-border rounded border border-border bg-surface-inset text-xs">
                      <For each={st().releases}>
                        {(rel) => (
                          <div class="flex flex-wrap items-center justify-between gap-2 px-3 py-2">
                            <div class="min-w-0">
                              <div class="font-medium text-text-primary">
                                Take <code class="font-mono">{rel.takeId}</code> ({releaseStateLabel(rel.state)})
                              </div>
                              <div class="text-text-secondary">
                                {rel.recipients.length} recipient(s), adapter {rel.adapterId}
                              </div>
                              <Show when={rel.seal?.objectName}>
                                {(objectName) => (
                                  <div class="text-[11px] text-text-secondary">
                                    Object <code class="font-mono text-text-primary">{objectName()}</code>
                                  </div>
                                )}
                              </Show>
                            </div>
                            <div class="flex flex-wrap items-center gap-1.5">
                              <Show
                                when={isDirectPeerRelease(rel)}
                                fallback={
                                  <Show when={rel.seal?.objectName}>
                                    {(objectName) => (
                                      <button
                                        type="button"
                                        disabled={Boolean(busy())}
                                        onClick={() =>
                                          void handleCopyText(
                                            `Sender Node ID: ${st().nodeId}\nObject: ${objectName()}`,
                                            "Copied sender Node ID and encrypted object name.",
                                            `Sender Node ID: ${st().nodeId}, Object: ${objectName()}`,
                                          )
                                        }
                                        class="rounded border border-border bg-surface px-2.5 py-1 text-text-secondary hover:bg-surface-hover hover:text-text-primary disabled:opacity-50"
                                      >
                                        Copy handoff
                                      </button>
                                    )}
                                  </Show>
                                }
                              >
                                <Show when={canCopyDirectHandoff(rel, st().transport)}>
                                  <button
                                    type="button"
                                    data-rf-remote-share-copy-direct-handoff={rel.releaseId}
                                    disabled={Boolean(busy())}
                                    onClick={() => void handleCopyDirectHandoff(rel.releaseId)}
                                    class="rounded border border-border bg-surface px-2.5 py-1 text-text-secondary hover:bg-surface-hover hover:text-text-primary disabled:opacity-50"
                                  >
                                    Copy direct handoff
                                  </button>
                                </Show>
                              </Show>
                              <Show when={canRetryRelease(rel)}>
                                <button
                                  type="button"
                                  disabled={Boolean(busy())}
                                  onClick={() => void handleRetryRelease(rel.releaseId)}
                                  class="rounded border border-border bg-surface px-2.5 py-1 text-text-primary hover:bg-surface-hover disabled:opacity-50"
                                >
                                  {rel.adapterId === "iroh_direct" ? "Retry publish" : "Retry upload"}
                                </button>
                              </Show>
                              <Show when={canCleanupRelease(rel)}>
                                <button
                                  type="button"
                                  disabled={Boolean(busy())}
                                  onClick={() => void handleCleanupRelease(rel.releaseId)}
                                  class="rounded border border-border bg-surface px-2.5 py-1 text-text-secondary hover:bg-surface-hover hover:text-text-primary disabled:opacity-50"
                                >
                                  Clean up staged copy
                                </button>
                              </Show>
                              <Show
                                when={rel.state !== "revoked" && rel.state !== "expired" && rel.state !== "suspended_by_restore"}
                              >
                                <button
                                  type="button"
                                  disabled={Boolean(busy())}
                                  onClick={() => void handleRevokeRelease(rel.releaseId)}
                                  class="rounded border border-border px-2.5 py-1 text-text-secondary hover:text-danger disabled:opacity-50"
                                >
                                  Revoke release
                                </button>
                              </Show>
                            </div>
                          </div>
                        )}
                      </For>
                    </div>
                  </Show>

                  <Show when={showAudit()}>
                    <div class="max-h-40 overflow-y-auto rounded border border-border bg-surface-inset p-2 font-mono text-[11px] text-text-secondary">
                      <Show when={audit().length > 0} fallback={<span>No audit entries yet.</span>}>
                        <For each={audit()}>
                          {(entry) => (
                            <div class="py-0.5">
                              #{entry.seq} {entry.action} {entry.targetId.slice(0, 12)} [{entry.outcome}]
                            </div>
                          )}
                        </For>
                      </Show>
                    </div>
                  </Show>
                </section>

                <section
                  class="flex flex-col gap-3 border-t border-border pt-4"
                  data-rf-remote-share-receive="true"
                >
                  <h4 class="text-xs font-semibold uppercase tracking-wide text-text-secondary">
                    Receive a Shared Clip
                  </h4>
                  <p class="text-xs text-text-secondary">
                    Reveal this device's pairing key only when enrolling with a sender, then verify and decrypt a local bundle, direct peer transfer, or mailbox release against the expected sender Node ID.
                  </p>

                  <div class="flex flex-col gap-2">
                    <Show
                      when={deviceKeyVisible() && recipientIdentity()}
                      fallback={
                        <div class="flex flex-wrap items-center gap-2">
                          <button
                            type="button"
                            data-rf-remote-share-show-device-key="true"
                            disabled={Boolean(busy())}
                            onClick={() => void handleShowDeviceKey()}
                            class="rounded border border-border bg-surface-inset px-3 py-1.5 text-xs font-medium text-text-primary hover:bg-surface-hover disabled:opacity-50"
                          >
                            Show this device's pairing key
                          </button>
                        </div>
                      }
                    >
                      {(identity) => (
                        <div
                          class="flex flex-col gap-2 border-y border-border py-2.5 text-xs"
                          data-rf-remote-share-device-key="true"
                        >
                          <div class="flex flex-col gap-0.5">
                            <span class="text-text-secondary">Device key fingerprint</span>
                            <code class="break-all font-mono text-[11px] text-text-primary">
                              {identity().deviceKeyFp}
                            </code>
                          </div>
                          <div class="flex flex-col gap-0.5">
                            <span class="text-text-secondary">X25519 public key (base64)</span>
                            <code class="break-all font-mono text-[11px] text-text-primary">
                              {identity().x25519PublicKeyB64}
                            </code>
                          </div>
                          <div class="flex flex-wrap items-center gap-2 pt-0.5">
                            <button
                              type="button"
                              data-rf-remote-share-copy-device-key="true"
                              disabled={Boolean(busy())}
                              onClick={() => void handleCopyDevicePublicKey()}
                              class="rounded border border-border bg-surface-inset px-2.5 py-1 text-xs font-medium text-text-primary hover:bg-surface-hover disabled:opacity-50"
                            >
                              Copy public key
                            </button>
                            <button
                              type="button"
                              disabled={Boolean(busy())}
                              onClick={() => setDeviceKeyVisible(false)}
                              class="rounded border border-border px-2.5 py-1 text-xs text-text-secondary hover:text-text-primary disabled:opacity-50"
                            >
                              Hide pairing key
                            </button>
                          </div>
                          <div class="mt-1 flex flex-col gap-2 border-t border-border pt-2">
                            <span class="text-text-secondary">
                              Confirm pairing with a sender by entering their Node ID and invite nonce:
                            </span>
                            <div class="grid gap-2 sm:grid-cols-2">
                              <input
                                id="rf-verify-sender-node-id"
                                type="text"
                                value={verifySenderNodeId()}
                                onInput={(e) => {
                                  setVerifySenderNodeId(e.currentTarget.value);
                                  setComputedSafetyCode(null);
                                }}
                                placeholder="Sender Node ID"
                                disabled={Boolean(busy())}
                                class="w-full rounded border border-border bg-surface-inset px-2 py-1 font-mono text-[11px] text-text-primary placeholder:text-text-secondary disabled:opacity-60"
                              />
                              <input
                                id="rf-verify-invite-nonce"
                                type="text"
                                value={verifyInviteNonce()}
                                onInput={(e) => {
                                  setVerifyInviteNonce(e.currentTarget.value);
                                  setComputedSafetyCode(null);
                                }}
                                placeholder="Invite nonce from sender"
                                disabled={Boolean(busy())}
                                class="w-full rounded border border-border bg-surface-inset px-2 py-1 font-mono text-[11px] text-text-primary placeholder:text-text-secondary disabled:opacity-60"
                              />
                            </div>
                            <div class="flex flex-wrap items-center gap-2">
                              <button
                                type="button"
                                data-rf-remote-share-compute-safety-code="true"
                                disabled={Boolean(busy())}
                                onClick={() => void handleComputeSafetyCode()}
                                class="rounded border border-border bg-surface-inset px-2.5 py-1 text-xs font-medium text-text-primary hover:bg-surface-hover disabled:opacity-50"
                              >
                                Compute safety code
                              </button>
                              <Show when={computedSafetyCode()}>
                                {(code) => (
                                  <span
                                    role="status"
                                    data-rf-remote-share-computed-safety-code="true"
                                    class="font-mono text-xs font-semibold text-text-primary"
                                  >
                                    Safety code: {code()}
                                  </span>
                                )}
                              </Show>
                            </div>
                          </div>
                        </div>
                      )}
                    </Show>
                  </div>

                  <fieldset
                    aria-label="Shared clip source"
                    class="divide-y divide-border"
                    disabled={Boolean(busy())}
                  >
                    <label class="flex cursor-pointer gap-3 py-2">
                      <input
                        type="radio"
                        name="remote-share-receive-source"
                        class="mt-0.5 self-start accent-accent"
                        checked={receiveSource() === "local_bundle"}
                        disabled={Boolean(busy())}
                        onChange={() => selectReceiveSource("local_bundle")}
                      />
                      <span class="min-w-0 flex-1">
                        <span class="block text-xs font-medium text-text-primary">
                          Local encrypted bundle
                        </span>
                        <span class="block text-xs text-text-secondary">
                          Open a sealed bundle from a folder on this machine without any network connection.
                        </span>
                      </span>
                    </label>
                    <label
                      class={`flex gap-3 py-2 ${
                        Boolean(busy()) || !st().transport.irohCompiled
                          ? "cursor-not-allowed opacity-70"
                          : "cursor-pointer"
                      }`}
                    >
                      <input
                        type="radio"
                        name="remote-share-receive-source"
                        class="mt-0.5 self-start accent-accent"
                        checked={receiveSource() === "direct_peer"}
                        disabled={Boolean(busy()) || !st().transport.irohCompiled}
                        onChange={() => selectReceiveSource("direct_peer")}
                      />
                      <span class="min-w-0 flex-1">
                        <span class="flex flex-wrap items-center gap-2 text-xs font-medium text-text-primary">
                          <span>Direct peer transfer</span>
                          <Show when={!st().transport.irohCompiled}>
                            <span class="font-normal text-warning">
                              Not compiled into this build.
                            </span>
                          </Show>
                        </span>
                        <span class="block text-xs text-text-secondary">
                          Pull an encrypted clip straight from the sender's computer using a direct handoff code. Both computers must be on and able to reach each other.
                        </span>
                      </span>
                    </label>
                    <label
                      class={`flex gap-3 py-2 ${
                        Boolean(busy()) || !st().transport.mailboxCompiled
                          ? "cursor-not-allowed opacity-70"
                          : "cursor-pointer"
                      }`}
                    >
                      <input
                        type="radio"
                        name="remote-share-receive-source"
                        class="mt-0.5 self-start accent-accent"
                        checked={receiveSource() === "http_mailbox"}
                        disabled={Boolean(busy()) || !st().transport.mailboxCompiled}
                        onChange={() => selectReceiveSource("http_mailbox")}
                      />
                      <span class="min-w-0 flex-1">
                        <span class="flex flex-wrap items-center gap-2 text-xs font-medium text-text-primary">
                          <span>Encrypted remote mailbox</span>
                          <Show when={!st().transport.mailboxCompiled}>
                            <span class="font-normal text-warning">
                              Not compiled into this build.
                            </span>
                          </Show>
                        </span>
                        <span class="block text-xs text-text-secondary">
                          Pull an encrypted clip from a mailbox server and verify the sender signature and expiry. For instant revocation before expiry, use Direct peer transfer or remove the staged copy on the mailbox.
                        </span>
                      </span>
                    </label>
                  </fieldset>

                  <Show when={receiveSource() === "local_bundle"}>
                    <div class="flex flex-col gap-1">
                      <label class="text-xs font-medium text-text-primary" for="rf-receive-bundle-dir">
                        Bundle folder path
                      </label>
                      <input
                        id="rf-receive-bundle-dir"
                        type="text"
                        value={receiveBundleDir()}
                        onInput={(e) => {
                          setReceiveBundleDir(e.currentTarget.value);
                          invalidateReceiveContext(false);
                        }}
                        placeholder="/path/to/encrypted-bundles"
                        disabled={Boolean(busy())}
                        class="w-full rounded border border-border bg-surface-inset px-2.5 py-1.5 font-mono text-xs text-text-primary placeholder:text-text-secondary disabled:opacity-60"
                      />
                    </div>
                  </Show>

                  <Show when={receiveSource() === "direct_peer"}>
                    <div class="flex flex-col gap-1">
                      <label class="text-xs font-medium text-text-primary" for="rf-receive-handoff-code">
                        Direct handoff code
                      </label>
                      <input
                        id="rf-receive-handoff-code"
                        type="text"
                        autocomplete="off"
                        spellcheck={false}
                        value={receiveHandoffCode()}
                        onInput={(e) => {
                          setReceiveHandoffCode(e.currentTarget.value);
                          invalidateReceiveContext(false);
                        }}
                        placeholder="RFDP1:..."
                        disabled={Boolean(busy())}
                        class="w-full rounded border border-border bg-surface-inset px-2.5 py-1.5 font-mono text-xs text-text-primary placeholder:text-text-secondary disabled:opacity-60"
                      />
                      <p class="text-xs text-text-secondary" data-rf-remote-share-direct-help="true">
                        Both computers must be on and able to reach each other. The handoff code only says where to connect, and only an enrolled device can open the clip. Ask for a new code if this one stops connecting, for example after the sender joins a different network.
                      </p>
                    </div>
                  </Show>

                  <Show when={receiveSource() === "http_mailbox"}>
                    <div class="flex flex-col gap-2.5">
                      <div class="flex flex-col gap-1">
                        <label class="text-xs font-medium text-text-primary" for="rf-receive-mailbox-url">
                          Mailbox URL
                        </label>
                        <input
                          id="rf-receive-mailbox-url"
                          type="url"
                          value={receiveMailboxUrl()}
                          onInput={(e) => {
                            setReceiveMailboxUrl(e.currentTarget.value);
                            invalidateReceiveContext(true);
                          }}
                          placeholder="https://mailbox.example.com"
                          disabled={Boolean(busy())}
                          class="w-full rounded border border-border bg-surface-inset px-2.5 py-1.5 font-mono text-xs text-text-primary placeholder:text-text-secondary disabled:opacity-60"
                        />
                      </div>
                      <div class="flex flex-col gap-1">
                        <label class="text-xs font-medium text-text-primary" for="rf-receive-mailbox-token">
                          Bearer token (session only, never saved)
                        </label>
                        <input
                          id="rf-receive-mailbox-token"
                          type="password"
                          autocomplete="off"
                          value={receiveMailboxToken()}
                          onInput={(e) => setReceiveMailboxToken(e.currentTarget.value)}
                          placeholder="Optional bearer token for mailbox download"
                          disabled={Boolean(busy())}
                          class="w-full rounded border border-border bg-surface-inset px-2.5 py-1.5 font-mono text-xs text-text-primary placeholder:text-text-secondary disabled:opacity-60"
                        />
                      </div>
                    </div>
                  </Show>

                  <div
                    class={
                      receiveSource() === "direct_peer"
                        ? "flex flex-col gap-1"
                        : "grid gap-2.5 sm:grid-cols-2"
                    }
                  >
                    <Show when={receiveSource() !== "direct_peer"}>
                      <div class="flex flex-col gap-1">
                        <label class="text-xs font-medium text-text-primary" for="rf-receive-object-name">
                          Encrypted object name
                        </label>
                        <input
                          id="rf-receive-object-name"
                          type="text"
                          value={receiveObjectName()}
                          onInput={(e) => {
                            setReceiveObjectName(e.currentTarget.value);
                            invalidateReceiveContext(false);
                          }}
                          placeholder="rel_example.rfblob"
                          disabled={Boolean(busy())}
                          class="w-full rounded border border-border bg-surface-inset px-2.5 py-1.5 font-mono text-xs text-text-primary placeholder:text-text-secondary disabled:opacity-60"
                        />
                      </div>
                    </Show>
                    <div class="flex flex-col gap-1">
                      <label class="text-xs font-medium text-text-primary" for="rf-receive-node-id">
                        Expected sender Node ID
                      </label>
                      <input
                        id="rf-receive-node-id"
                        type="text"
                        value={receiveExpectedNodeId()}
                        onInput={(e) => {
                          setReceiveExpectedNodeId(e.currentTarget.value);
                          invalidateReceiveContext(false);
                        }}
                        placeholder="Sender Node ID to pin"
                        disabled={Boolean(busy())}
                        class="w-full rounded border border-border bg-surface-inset px-2.5 py-1.5 font-mono text-xs text-text-primary placeholder:text-text-secondary disabled:opacity-60"
                      />
                    </div>
                  </div>

                  <label
                    class="inline-flex cursor-pointer items-start gap-2 text-xs text-text-primary"
                    for="rf-receive-save-copy"
                  >
                    <input
                      id="rf-receive-save-copy"
                      type="checkbox"
                      class="mt-0.5 accent-accent"
                      checked={receiveSaveCopy()}
                      disabled={Boolean(busy())}
                      onChange={(e) => setReceiveSaveCopy(e.currentTarget.checked)}
                    />
                    <span>Save decrypted copy to received clips (only if permitted by sender)</span>
                  </label>

                  <div class="flex flex-wrap items-center gap-2 pt-0.5">
                    <button
                      type="button"
                      data-rf-remote-share-receive-submit="true"
                      disabled={
                        Boolean(busy()) ||
                        (receiveSource() === "http_mailbox" && !st().transport.mailboxCompiled) ||
                        (receiveSource() === "direct_peer" && !st().transport.irohCompiled)
                      }
                      onClick={() => void handleReceiveSubmit()}
                      class="rounded bg-accent px-3 py-1.5 text-xs font-medium text-accent-contrast disabled:opacity-50"
                    >
                      {receiveSource() === "local_bundle"
                        ? "Open local bundle"
                        : "Pull and decrypt clip"}
                    </button>
                    <button
                      type="button"
                      disabled={Boolean(busy())}
                      onClick={handleResetReceiveForm}
                      class="rounded border border-border px-3 py-1.5 text-xs text-text-secondary hover:text-text-primary disabled:opacity-50"
                    >
                      Cancel
                    </button>
                  </div>

                  <Show when={receivedRelease()}>
                    {(receipt) => (
                      <div
                        class="flex flex-col gap-2 border-y border-border py-2.5 text-xs"
                        data-rf-remote-share-received-receipt="true"
                      >
                        <div class="flex flex-wrap items-center justify-between gap-2">
                          <span class="min-w-0 break-all font-medium text-text-primary">
                            {receipt().stem}
                          </span>
                          <span
                            class={
                              receipt().allowDownload
                                ? "font-medium text-success"
                                : "font-medium text-text-secondary"
                            }
                          >
                            {receivedPermissionLabel(receipt().allowDownload)}
                          </span>
                        </div>
                        <dl class="grid grid-cols-1 gap-y-1.5 sm:grid-cols-2 sm:gap-x-4">
                          <div class="flex min-w-0 flex-col gap-0.5">
                            <dt class="text-text-secondary">Take ID</dt>
                            <dd class="break-all font-mono text-[11px] text-text-primary">
                              {receipt().takeId}
                            </dd>
                          </div>
                          <div class="flex min-w-0 flex-col gap-0.5">
                            <dt class="text-text-secondary">Verified sender Node ID</dt>
                            <dd class="break-all font-mono text-[11px] text-text-primary">
                              {receipt().nodeId.slice(0, 16)}
                            </dd>
                          </div>
                          <div class="flex min-w-0 flex-col gap-0.5">
                            <dt class="text-text-secondary">Duration and size</dt>
                            <dd class="rf-num text-text-primary">
                              {formatReceivedDuration(receipt().exportedDurationMs)},{" "}
                              {formatReceivedBytes(receipt().exportedBytes)}
                            </dd>
                          </div>
                          <div class="flex min-w-0 flex-col gap-0.5">
                            <dt class="text-text-secondary">Expires</dt>
                            <dd class="rf-num text-text-primary">
                              {formatUtcTimestamp(receipt().notAfterUtc)}
                            </dd>
                          </div>
                          <Show when={receipt().savedPath}>
                            {(savedPath) => (
                              <div class="flex min-w-0 flex-col gap-0.5 sm:col-span-2">
                                <dt class="text-text-secondary">Saved copy</dt>
                                <dd class="break-all font-mono text-[11px] text-text-primary">
                                  {savedPath()}
                                </dd>
                              </div>
                            )}
                          </Show>
                        </dl>
                        <p class="text-xs text-text-secondary">{receipt().summary}</p>
                      </div>
                    )}
                  </Show>
                </section>

                <Show when={busy()}>
                  <p role="status" class="text-xs text-text-secondary">{busy()}</p>
                </Show>
                <Show when={feedback()}>
                  {(fb) => (
                    <p
                      role="status"
                      data-rf-remote-share-feedback="true"
                      class={
                        fb().tone === "error"
                          ? "text-xs text-danger [overflow-wrap:anywhere]"
                          : fb().tone === "warn"
                            ? "text-xs text-warning [overflow-wrap:anywhere]"
                            : "text-xs text-success [overflow-wrap:anywhere]"
                      }
                    >
                      {fb().text}
                    </p>
                  )}
                </Show>
              </>
            )}
          </Show>
        </Show>
      </div>
    </Show>
  );
}
