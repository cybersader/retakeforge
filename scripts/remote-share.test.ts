import { describe, expect, test } from "bun:test";
import {
  createFixtureRemoteShare,
  encodeFixtureDirectHandoffCode,
  FIXTURE_DIRECT_DOWNLOAD_OK_HANDOFF,
  FIXTURE_DIRECT_UNKNOWN_HANDOFF,
  FIXTURE_DIRECT_VIEW_ONLY_HANDOFF,
  FIXTURE_DOWNLOAD_OK_OBJECT,
  FIXTURE_SENDER_NODE_ID,
  FIXTURE_VIEW_ONLY_OBJECT,
} from "../src/lib/fixtureRemoteShare";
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
  parseTrimRevision,
  receivedPermissionLabel,
  releaseStateLabel,
  transportModeAvailable,
  transportModeDescription,
  transportModeLabel,
  type ConfirmRemoteReleaseInputDto,
  type ConsentBasis,
  type DeleteResultDto,
  type DirectHandoffDto,
  type DirectHandoffInputDto,
  type OpenLocalBundleInputDto,
  type PrepareRemoteReleaseInputDto,
  type PublishReleaseResultDto,
  type PullDirectReleaseInputDto,
  type PullMailboxReleaseInputDto,
  type ReceivedReleaseDto,
  type RecipientIdentityDto,
  type RemoteReleasePreviewDto,
  type RemoteReleaseState,
  type RemoteShareStatusDto,
  type RemoteShareTransportMode,
  type RemoteShareTransportStatusDto,
  type UpdateTransportInputDto,
} from "../src/ipc/remoteShare";

describe("remote share IPC helpers", () => {
  test("releaseStateLabel maps every durable state honestly", () => {
    expect(releaseStateLabel("pending_intent")).toBe("Queued");
    expect(releaseStateLabel("staged_encrypted")).toBe("Staged (E2EE)");
    expect(releaseStateLabel("awaiting_release")).toBe("Awaiting final Release");
    expect(releaseStateLabel("receipt_committed")).toBe("Available");
    expect(releaseStateLabel("revoked")).toBe("Revoked");
    expect(releaseStateLabel("suspended_by_restore")).toBe("Suspended by restore");
  });

  test("hasTauriRemoteShareHost is false outside desktop runtime", () => {
    expect(hasTauriRemoteShareHost()).toBe(false);
  });

  test("transportModeLabel and descriptions cover all three transport modes cleanly", () => {
    const modes: RemoteShareTransportMode[] = ["local_only", "iroh", "http_mailbox"];
    expect(transportModeLabel("local_only")).toBe("Local only");
    expect(transportModeLabel("iroh")).toBe("Direct peer transfer");
    expect(transportModeLabel("http_mailbox")).toBe("Encrypted remote mailbox");
    for (const mode of modes) {
      const desc = transportModeDescription(mode);
      expect(desc.length).toBeGreaterThan(20);
      expect(/[\u00b7\u2022\u2219\u2014]/.test(desc)).toBe(false);
    }
  });

  test("transportModeAvailable reflects compile-time feature availability honestly", () => {
    const offlineBuild: RemoteShareTransportStatusDto = {
      mode: "local_only",
      irohRelayUrl: null,
      mailboxUrl: null,
      irohCompiled: false,
      mailboxCompiled: false,
      mailboxTokenConfigured: false,
      configWarning: null,
    };
    expect(transportModeAvailable("local_only", offlineBuild)).toBe(true);
    expect(transportModeAvailable("iroh", offlineBuild)).toBe(false);
    expect(transportModeAvailable("http_mailbox", offlineBuild)).toBe(false);

    const fullBuild: RemoteShareTransportStatusDto = {
      ...offlineBuild,
      irohCompiled: true,
      mailboxCompiled: true,
    };
    expect(transportModeAvailable("local_only", fullBuild)).toBe(true);
    expect(transportModeAvailable("iroh", fullBuild)).toBe(true);
    expect(transportModeAvailable("http_mailbox", fullBuild)).toBe(true);
  });

  test("transport DTO shapes omit raw bearer tokens from status payloads", () => {
    const status: RemoteShareStatusDto = {
      nodeId: "0123456789abcdef0123456789abcdef",
      nodeVerifyingKeyB64: "AAAA",
      revocationEpoch: 1,
      devices: [],
      releases: [],
      auditEntries: 0,
      suspendedOnRestore: 0,
      transport: {
        mode: "http_mailbox",
        irohRelayUrl: null,
        mailboxUrl: "https://mailbox.example.com",
        irohCompiled: false,
        mailboxCompiled: true,
        mailboxTokenConfigured: true,
        configWarning: null,
      },
    };
    const update: UpdateTransportInputDto = {
      mode: "http_mailbox",
      irohRelayUrl: null,
      mailboxUrl: "https://mailbox.example.com",
      mailboxBearerToken: null,
      clearMailboxToken: false,
    };
    expect(status.transport.mailboxTokenConfigured).toBe(true);
    expect("mailboxBearerToken" in status.transport).toBe(false);
    expect(update.clearMailboxToken).toBe(false);
  });

  test("canRetryRelease allows retries for interrupted http_mailbox and staged iroh_direct releases", () => {
    const allStates: RemoteReleaseState[] = [
      "pending_intent",
      "staged_encrypted",
      "uploading",
      "awaiting_release",
      "publishing",
      "published",
      "receipt_committed",
      "outcome_unknown",
      "revoked",
      "expired",
      "suspended_by_restore",
    ];
    const retryableMailbox = new Set<RemoteReleaseState>([
      "staged_encrypted",
      "uploading",
      "outcome_unknown",
    ]);

    for (const state of allStates) {
      expect(canRetryRelease({ adapterId: "http_mailbox", state })).toBe(retryableMailbox.has(state));
      expect(canRetryRelease({ adapterId: "local_rfshare_bundle", state })).toBe(false);
      expect(canRetryRelease({ adapterId: "iroh_direct", state })).toBe(
        state === "staged_encrypted",
      );
    }
  });

  test("canCleanupRelease allows staged copy cleanup only for revoked and expired releases", () => {
    const allStates: RemoteReleaseState[] = [
      "pending_intent",
      "staged_encrypted",
      "uploading",
      "awaiting_release",
      "publishing",
      "published",
      "receipt_committed",
      "outcome_unknown",
      "revoked",
      "expired",
      "suspended_by_restore",
    ];
    const cleanable = new Set<RemoteReleaseState>(["revoked", "expired"]);

    for (const state of allStates) {
      expect(canCleanupRelease({ state })).toBe(cleanable.has(state));
    }
  });

  test("consentBasisLabel returns plain spoken labels and all helpers omit middle dots and em dashes", () => {
    const bases: ConsentBasis[] = ["self_subject", "guardian", "adult_subject"];
    expect(consentBasisLabel("self_subject")).toBe("I am the person in it");
    expect(consentBasisLabel("guardian")).toBe("A parent or guardian agreed");
    expect(consentBasisLabel("adult_subject")).toBe("The adult in it agreed");

    const states: RemoteReleaseState[] = [
      "pending_intent",
      "staged_encrypted",
      "uploading",
      "awaiting_release",
      "publishing",
      "published",
      "receipt_committed",
      "outcome_unknown",
      "revoked",
      "expired",
      "suspended_by_restore",
    ];
    const modes: RemoteShareTransportMode[] = ["local_only", "iroh", "http_mailbox"];

    const helperStrings = [
      ...bases.map(consentBasisLabel),
      ...states.map(releaseStateLabel),
      ...modes.map(transportModeLabel),
      ...modes.map(transportModeDescription),
    ];

    for (const text of helperStrings) {
      expect(/[\u00b7\u2022\u2219\u2014]/.test(text)).toBe(false);
    }
  });

  test("two-step release, publish, and cleanup DTO shapes match the Track 8A IPC contract", () => {
    const prepareInput: PrepareRemoteReleaseInputDto = {
      takeId: "take_01",
      expectedTrimRevision: 2,
      consentBasis: "guardian",
      subjectIds: ["athlete_maya"],
      recipients: [
        {
          deviceId: "dev_01",
          allowDownload: false,
          notAfterUtc: "2027-01-01T00:00:00Z",
        },
      ],
    };

    const preview: RemoteReleasePreviewDto = {
      intentId: "intent_abc",
      releaseId: "rel_abc",
      consentSnapshotSha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
      adapterId: "http_mailbox",
      transportMode: "http_mailbox",
      revocationEpoch: 3,
      recipients: [
        {
          recipientId: "maya_parent",
          deviceId: "dev_01",
          deviceKeyFp: "abcdef1234567890",
          view: true,
          download: false,
          notAfterUtc: "2027-01-01T00:00:00Z",
        },
      ],
      expiresAtUtc: "2026-12-21T22:15:00Z",
    };

    const confirmInput: ConfirmRemoteReleaseInputDto = {
      intentId: preview.intentId,
      confirmedConsentSnapshotSha256: preview.consentSnapshotSha256,
      takeId: prepareInput.takeId,
      expectedTrimRevision: prepareInput.expectedTrimRevision,
    };

    const publishResult: PublishReleaseResultDto = {
      record: {
        schemaVersion: 1,
        releaseId: preview.releaseId,
        nodeId: "node_01",
        takeId: prepareInput.takeId,
        objectSha256: "aaaa",
        trimRevision: 2,
        trimStartMs: 0,
        trimEndMs: 5000,
        exportedSha256: "bbbb",
        exportedBytes: 1024,
        exportedDurationMs: 5000,
        recipients: preview.recipients,
        adapterId: preview.adapterId,
        revocationEpoch: preview.revocationEpoch,
        state: "published",
        revokedAtUtc: null,
        revocationNote: null,
      },
      summary: "Uploaded encrypted release to the configured mailbox.",
    };

    const cleanupResult: DeleteResultDto = {
      deletedGuaranteed: false,
      summary: "Removed local staged copy; remote mailbox deletion is best effort.",
    };

    expect(confirmInput.confirmedConsentSnapshotSha256).toBe(preview.consentSnapshotSha256);
    expect(publishResult.record.releaseId).toBe(preview.releaseId);
    expect(cleanupResult.deletedGuaranteed).toBe(false);
  });

  test("transport status DTO accepts optional Track 9B direct peer listener status fields", () => {
    const inactive: RemoteShareTransportStatusDto = {
      mode: "iroh",
      irohRelayUrl: null,
      mailboxUrl: null,
      irohCompiled: true,
      mailboxCompiled: true,
      mailboxTokenConfigured: false,
      configWarning: null,
    };
    const active: RemoteShareTransportStatusDto = {
      ...inactive,
      irohListenerActive: true,
      irohEndpointId: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    };
    const activeWithoutId: RemoteShareTransportStatusDto = {
      ...inactive,
      irohListenerActive: true,
      irohEndpointId: null,
    };

    expect(inactive.irohListenerActive).toBeUndefined();
    expect(inactive.irohEndpointId).toBeUndefined();
    expect(active.irohListenerActive).toBe(true);
    expect(active.irohEndpointId?.slice(0, 16)).toBe("0123456789abcdef");
    expect(activeWithoutId.irohEndpointId).toBeNull();
  });

  test("parseTrimRevision converts canonical U64 strings and safe integers and fails closed otherwise", () => {
    expect(parseTrimRevision("0")).toBe(0);
    expect(parseTrimRevision("2")).toBe(2);
    expect(parseTrimRevision("42")).toBe(42);
    expect(parseTrimRevision(0)).toBe(0);
    expect(parseTrimRevision(7)).toBe(7);

    expect(parseTrimRevision(null)).toBeNull();
    expect(parseTrimRevision(undefined)).toBeNull();
    expect(parseTrimRevision("")).toBeNull();
    expect(parseTrimRevision("-1")).toBeNull();
    expect(parseTrimRevision("01")).toBeNull();
    expect(parseTrimRevision("2.5")).toBeNull();
    expect(parseTrimRevision("abc")).toBeNull();
    expect(parseTrimRevision(-1)).toBeNull();
    expect(parseTrimRevision(1.5)).toBeNull();
    expect(parseTrimRevision(Number.NaN)).toBeNull();
    expect(parseTrimRevision("18446744073709551615")).toBeNull();
  });

  test("nextTrimRevisionAfterTakeIdEdit clears trim revision whenever the Take ID changes", () => {
    expect(nextTrimRevisionAfterTakeIdEdit("take_01", "take_01", 3)).toBe(3);
    expect(nextTrimRevisionAfterTakeIdEdit("take_01", "take_01", 0)).toBe(0);
    expect(nextTrimRevisionAfterTakeIdEdit("take_01", "take_02", 3)).toBeNull();
    expect(nextTrimRevisionAfterTakeIdEdit("take_01", "take_01 ", 3)).toBeNull();
    expect(nextTrimRevisionAfterTakeIdEdit("take_01", "", 3)).toBeNull();
    expect(nextTrimRevisionAfterTakeIdEdit("take_01", "take_01", null)).toBeNull();
  });

  test("Library remote share handoff preserves Desk privacy fence and trim revision binding", async () => {
    const [shellSrc, inspectorSrc, sheetSrc, settingsSrc, stageSrc] = await Promise.all([
      Bun.file(new URL("../src/components/library/LibraryShell.tsx", import.meta.url)).text(),
      Bun.file(new URL("../src/components/library/LibraryInspector.tsx", import.meta.url)).text(),
      Bun.file(new URL("../src/components/shared/RemoteShareSheet.tsx", import.meta.url)).text(),
      Bun.file(new URL("../src/components/settings/RemoteShareSettings.tsx", import.meta.url)).text(),
      Bun.file(new URL("../src/components/delay/DelayStage.tsx", import.meta.url)).text(),
    ]);

    expect(shellSrc).toContain("source.capabilities?.exportRelease !== false");
    expect(shellSrc).toContain("hasTauriRemoteShareHost()");
    expect(shellSrc).toMatch(/if\s*\(remoteShareTarget\(\)\)\s*\{\s*flightRecorder\.recordAction\("sheet_revoked"\);\s*setRemoteShareTarget\(null\);/);
    expect(shellSrc).toContain('c.availability() === "ready" && remoteShareTarget()');

    expect(inspectorSrc).toContain("data-rf-library-share-remote");
    expect(inspectorSrc).toContain("c.hasUnsavedTrim()");
    expect(inspectorSrc).toContain("parseTrimRevision(take().trim_revision)");

    expect(sheetSrc).toContain("initialTakeId={props.initialTakeId}");
    expect(sheetSrc).toContain("initialTrimRevision={props.initialTrimRevision}");

    expect(settingsSrc).toContain("expectedTrimRevision,");
    expect(settingsSrc).toContain("expectedTrimRevision: current.trimRevision");
    expect(settingsSrc).toContain("st().transport.irohListenerActive");
    expect(settingsSrc).toContain("data-rf-remote-share-iroh-listener-inactive");
    expect(settingsSrc).toContain("endpointId().slice(0, 16)");

    expect(stageSrc).toContain("remoteSharePort={props.host?.remoteShare}");
  });

  test("Wave 11B receive DTO shapes, formatting helpers, and opt-in UI hooks match the contract", async () => {
    const identity: RecipientIdentityDto = {
      x25519PublicKeyB64: "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=",
      deviceKeyFp: "f0e1d2c3b4a5968778695a4b3c2d1e0f",
    };
    const localInput: OpenLocalBundleInputDto = {
      bundleDir: "/tmp/rf-bundles",
      objectName: FIXTURE_VIEW_ONLY_OBJECT,
      expectedNodeId: FIXTURE_SENDER_NODE_ID,
      saveToExports: false,
    };
    const mailboxInput: PullMailboxReleaseInputDto = {
      mailboxUrl: "https://mailbox.example.test",
      mailboxBearerToken: null,
      objectName: FIXTURE_DOWNLOAD_OK_OBJECT,
      expectedNodeId: FIXTURE_SENDER_NODE_ID,
      saveToExports: true,
    };
    const received: ReceivedReleaseDto = {
      releaseId: "rel_download_ok",
      nodeId: FIXTURE_SENDER_NODE_ID,
      takeId: "77777777777777777777777777777777",
      stem: "session_01_take_05_download_ok",
      exportedDurationMs: 9600,
      exportedBytes: 7340032,
      allowDownload: true,
      notAfterUtc: "2027-01-20T12:00:00.000Z",
      savedPath: "/received-clips/session_01_take_05_download_ok.mp4",
      summary: "Verified and saved session_01_take_05_download_ok from the encrypted mailbox.",
    };

    expect(identity.deviceKeyFp).toHaveLength(32);
    expect(localInput.saveToExports).toBe(false);
    expect(mailboxInput.mailboxBearerToken).toBeNull();
    expect(received.savedPath).toContain(".mp4");

    expect(receivedPermissionLabel(true)).toBe("Download allowed");
    expect(receivedPermissionLabel(false)).toBe("View only");
    expect(formatReceivedDuration(7200)).toBe("7.2s");
    expect(formatReceivedDuration(65000)).toBe("1m 05s");
    expect(formatReceivedBytes(512)).toBe("512 B");
    expect(formatReceivedBytes(2048)).toBe("2.0 KB");
    expect(formatReceivedBytes(5242880)).toBe("5.0 MB");

    const helperOutputs = [
      receivedPermissionLabel(true),
      receivedPermissionLabel(false),
      formatReceivedDuration(7200),
      formatReceivedDuration(65000),
      formatReceivedBytes(5242880),
    ];
    for (const text of helperOutputs) {
      expect(/[\u00b7\u2022\u2219\u2014]/.test(text)).toBe(false);
    }

    const [ipcSrc, settingsSrc] = await Promise.all([
      Bun.file(new URL("../src/ipc/remoteShare.ts", import.meta.url)).text(),
      Bun.file(new URL("../src/components/settings/RemoteShareSettings.tsx", import.meta.url)).text(),
    ]);

    expect(ipcSrc).toContain('"remote_share_recipient_identity"');
    expect(ipcSrc).toContain('"remote_share_pull_mailbox_release"');
    expect(ipcSrc).toContain('"remote_share_open_local_bundle"');

    expect(settingsSrc).toContain('data-rf-remote-share-receive="true"');
    expect(settingsSrc).toContain('data-rf-remote-share-show-device-key="true"');
    expect(settingsSrc).toContain('data-rf-remote-share-receive-submit="true"');
    expect(settingsSrc).toContain('data-rf-remote-share-received-receipt="true"');
    expect(settingsSrc).toContain('id="rf-receive-bundle-dir"');
    expect(settingsSrc).toContain('id="rf-receive-mailbox-url"');
    expect(settingsSrc).toContain('id="rf-receive-mailbox-token"');
    expect(settingsSrc).toContain('id="rf-receive-object-name"');
    expect(settingsSrc).toContain('id="rf-receive-node-id"');
    expect(settingsSrc).toContain('id="rf-receive-save-copy"');
    expect(settingsSrc).toContain("port.recipientIdentity()");
    // Ensure refresh() never auto-fetches recipientIdentity on mount.
    const refreshMatch = settingsSrc.match(/async function refresh\([^)]*\)\s*\{[\s\S]*?\n  \}/);
    expect(refreshMatch).toBeTruthy();
    expect(refreshMatch![0]).not.toContain("recipientIdentity");
  });

  test("direct peer handoff helpers and IPC/UI contract stay opaque and aligned", async () => {
    const handoffInput: DirectHandoffInputDto = { releaseId: "rel_0001" };
    const handoffResult: DirectHandoffDto = {
      releaseId: "rel_0001",
      handoffCode: FIXTURE_DIRECT_VIEW_ONLY_HANDOFF,
      directAddressCount: 1,
      relayConfigured: false,
    };
    const pullDirectInput: PullDirectReleaseInputDto = {
      handoffCode: handoffResult.handoffCode,
      expectedNodeId: FIXTURE_SENDER_NODE_ID,
      saveToExports: false,
    };
    expect(handoffInput.releaseId).toBe("rel_0001");
    expect(handoffResult.handoffCode).toMatch(/^RFDP1:[A-Za-z0-9_-]+$/);
    expect(pullDirectInput.saveToExports).toBe(false);

    expect(isDirectPeerRelease({ adapterId: "iroh_direct" })).toBe(true);
    expect(isDirectPeerRelease({ adapterId: "iroh" })).toBe(true);
    expect(isDirectPeerRelease({ adapterId: "local_rfshare_bundle" })).toBe(false);
    expect(isDirectPeerRelease({ adapterId: "http_mailbox" })).toBe(false);

    const activeTransport = { irohCompiled: true, irohListenerActive: true };
    const inactiveTransport = { irohCompiled: true, irohListenerActive: false };
    const uncompiledTransport = { irohCompiled: false, irohListenerActive: true };

    expect(
      canCopyDirectHandoff(
        { adapterId: "iroh_direct", state: "published", revokedAtUtc: null },
        activeTransport,
      ),
    ).toBe(true);
    expect(
      canCopyDirectHandoff(
        { adapterId: "iroh_direct", state: "receipt_committed", revokedAtUtc: null },
        activeTransport,
      ),
    ).toBe(true);
    expect(
      canCopyDirectHandoff(
        { adapterId: "iroh_direct", state: "staged_encrypted", revokedAtUtc: null },
        activeTransport,
      ),
    ).toBe(false);
    expect(
      canCopyDirectHandoff(
        { adapterId: "iroh_direct", state: "revoked", revokedAtUtc: "2026-12-22T12:00:00Z" },
        activeTransport,
      ),
    ).toBe(false);
    expect(
      canCopyDirectHandoff(
        { adapterId: "iroh_direct", state: "published", revokedAtUtc: null },
        inactiveTransport,
      ),
    ).toBe(false);
    expect(
      canCopyDirectHandoff(
        { adapterId: "iroh_direct", state: "published", revokedAtUtc: null },
        uncompiledTransport,
      ),
    ).toBe(false);
    expect(
      canCopyDirectHandoff(
        { adapterId: "http_mailbox", state: "receipt_committed", revokedAtUtc: null },
        activeTransport,
      ),
    ).toBe(false);

    const [ipcSrc, settingsSrc] = await Promise.all([
      Bun.file(new URL("../src/ipc/remoteShare.ts", import.meta.url)).text(),
      Bun.file(new URL("../src/components/settings/RemoteShareSettings.tsx", import.meta.url)).text(),
    ]);

    expect(ipcSrc).toContain('"remote_share_direct_handoff"');
    expect(ipcSrc).toContain('"remote_share_pull_direct_release"');

    expect(settingsSrc).toContain('id="rf-receive-handoff-code"');
    expect(settingsSrc).toContain('data-rf-remote-share-direct-help="true"');
    expect(settingsSrc).toContain("data-rf-remote-share-copy-direct-handoff=");
    // UI treats direct handoff codes as opaque text and never decodes them.
    expect(settingsSrc).not.toContain("atob(");
    expect(settingsSrc).not.toContain("JSON.parse(");
    // Keep all UI copy free of em dashes and middle-dot separators.
    expect(/[\u00b7\u2022\u2219\u2014]/.test(settingsSrc)).toBe(false);
  });
});

describe("fixtureRemoteShare browser sandbox mock", () => {
  test("seeds an active recipient device and enforces two-step consent and trim revision binding", async () => {
    const fixture = createFixtureRemoteShare();
    const initial = await fixture.port.status();
    expect(initial.transport.mode).toBe("local_only");
    expect(initial.transport.irohCompiled).toBe(true);
    expect(initial.transport.mailboxCompiled).toBe(true);
    expect(initial.devices.some((dev) => dev.deviceId === "dev_coach_phone" && !dev.revokedAtUtc)).toBe(true);

    const preview = await fixture.port.prepareRelease({
      takeId: "55555555555555555555555555555555",
      expectedTrimRevision: 1,
      consentBasis: "self_subject",
      subjectIds: [],
      recipients: [
        {
          deviceId: "dev_coach_phone",
          allowDownload: false,
          notAfterUtc: "2027-01-01T00:00:00Z",
        },
      ],
    });
    expect(preview.adapterId).toBe("local_rfshare_bundle");
    expect(preview.recipients).toHaveLength(1);

    await expect(
      fixture.port.confirmAndPublish({
        intentId: preview.intentId,
        confirmedConsentSnapshotSha256: "wrong_hash",
        takeId: "55555555555555555555555555555555",
        expectedTrimRevision: 1,
      }),
    ).rejects.toThrow("Release confirmation did not match");

    const preview2 = await fixture.port.prepareRelease({
      takeId: "55555555555555555555555555555555",
      expectedTrimRevision: 1,
      consentBasis: "self_subject",
      subjectIds: [],
      recipients: [
        {
          deviceId: "dev_coach_phone",
          allowDownload: false,
          notAfterUtc: "2027-01-01T00:00:00Z",
        },
      ],
    });

    const published = await fixture.port.confirmAndPublish({
      intentId: preview2.intentId,
      confirmedConsentSnapshotSha256: preview2.consentSnapshotSha256,
      takeId: "55555555555555555555555555555555",
      expectedTrimRevision: 1,
    });
    expect(published.record.state).toBe("receipt_committed");
    expect(published.record.trimRevision).toBe(1);
    expect(/[\u00b7\u2022\u2219\u2014]/.test(published.summary)).toBe(false);
  });

  test("handles inactive iroh direct peer listener, retry, http_mailbox retry, revoke, cleanup, and chained audit log", async () => {
    const fixture = createFixtureRemoteShare();
    const tr = await fixture.port.updateTransport({
      mode: "iroh",
      irohRelayUrl: null,
      mailboxUrl: null,
      mailboxBearerToken: null,
      clearMailboxToken: false,
    });
    expect(tr.mode).toBe("iroh");
    expect(tr.irohListenerActive).toBe(false);

    const irohPreview = await fixture.port.prepareRelease({
      takeId: "44444444444444444444444444444444",
      expectedTrimRevision: 0,
      consentBasis: "guardian",
      subjectIds: [],
      recipients: [
        {
          deviceId: "dev_coach_phone",
          allowDownload: true,
          notAfterUtc: "2027-01-01T00:00:00Z",
        },
      ],
    });
    await expect(
      fixture.port.confirmAndPublish({
        intentId: irohPreview.intentId,
        confirmedConsentSnapshotSha256: irohPreview.consentSnapshotSha256,
        takeId: "44444444444444444444444444444444",
        expectedTrimRevision: 0,
      }),
    ).rejects.toThrow("The direct peer listener is inactive. The release remains staged.");
    const afterIrohFailure = await fixture.port.status();
    const stagedRecord = afterIrohFailure.releases[0];
    expect(stagedRecord?.adapterId).toBe("iroh_direct");
    expect(stagedRecord?.state).toBe("staged_encrypted");
    expect(canRetryRelease(stagedRecord!)).toBe(true);

    await expect(fixture.port.retryRelease(stagedRecord!.releaseId)).rejects.toThrow(
      "Direct peer listener is not running.",
    );

    fixture.setIrohListenerActive(true);
    const retriedIroh = await fixture.port.retryRelease(stagedRecord!.releaseId);
    expect(retriedIroh.record.state).toBe("published");
    expect(canRetryRelease(retriedIroh.record)).toBe(false);

    const mailboxTr = await fixture.port.updateTransport({
      mode: "http_mailbox",
      irohRelayUrl: null,
      mailboxUrl: "https://mailbox.example.test",
      mailboxBearerToken: "secret-session-token",
      clearMailboxToken: false,
    });
    expect(mailboxTr.mailboxTokenConfigured).toBe(true);
    expect("mailboxBearerToken" in mailboxTr).toBe(false);

    fixture.setFailNextMailboxPublish(true);
    const mbPreview = await fixture.port.prepareRelease({
      takeId: "44444444444444444444444444444444",
      expectedTrimRevision: 0,
      consentBasis: "adult_subject",
      subjectIds: [],
      recipients: [
        {
          deviceId: "dev_coach_phone",
          allowDownload: false,
          notAfterUtc: "2027-01-01T00:00:00Z",
        },
      ],
    });
    await expect(
      fixture.port.confirmAndPublish({
        intentId: mbPreview.intentId,
        confirmedConsentSnapshotSha256: mbPreview.consentSnapshotSha256,
        takeId: "44444444444444444444444444444444",
        expectedTrimRevision: 0,
      }),
    ).rejects.toThrow("Encrypted release upload did not confirm.");
    const afterMailboxFailure = await fixture.port.status();
    const unknownRecord = afterMailboxFailure.releases[0];
    expect(unknownRecord?.state).toBe("outcome_unknown");
    expect(canRetryRelease(unknownRecord!)).toBe(true);

    const retriedMailbox = await fixture.port.retryRelease(unknownRecord!.releaseId);
    expect(retriedMailbox.record.state).toBe("receipt_committed");

    const revoked = await fixture.port.revokeRelease(unknownRecord!.releaseId);
    expect(revoked.state).toBe("revoked");
    expect(canCleanupRelease(revoked)).toBe(true);

    const cleaned = await fixture.port.cleanupRelease(unknownRecord!.releaseId);
    expect(cleaned.deletedGuaranteed).toBe(false);
    expect(/[\u00b7\u2022\u2219\u2014]/.test(cleaned.summary)).toBe(false);

    const log = await fixture.port.auditLog();
    expect(log.length).toBeGreaterThanOrEqual(8);
    for (let i = 1; i < log.length; i++) {
      expect(log[i].prevSha256).toBe(log[i - 1].entrySha256);
    }
  });

  test("enforces opt-in recipientIdentity, view-only refusal, download-allowed save, and sender Node ID pinning", async () => {
    const fixture = createFixtureRemoteShare();
    await fixture.port.status();
    expect(fixture.getState().recipientIdentityCallCount).toBe(0);

    const id1 = await fixture.port.recipientIdentity();
    const id2 = await fixture.port.recipientIdentity();
    expect(fixture.getState().recipientIdentityCallCount).toBe(2);
    expect(id1.x25519PublicKeyB64).toBe(id2.x25519PublicKeyB64);
    expect(id1.deviceKeyFp).toBe(id2.deviceKeyFp);
    expect(id1.x25519PublicKeyB64.length).toBeGreaterThanOrEqual(40);
    expect(id1.deviceKeyFp.length).toBeGreaterThanOrEqual(16);

    // Wrong expectedNodeId is rejected for both local bundle and mailbox pulls.
    await expect(
      fixture.port.openLocalBundle({
        bundleDir: "/tmp/rf-bundles",
        objectName: FIXTURE_VIEW_ONLY_OBJECT,
        expectedNodeId: "0f0de000000000000000000000000000",
        saveToExports: false,
      }),
    ).rejects.toThrow("does not match the expected sender Node ID");

    await expect(
      fixture.port.pullMailboxRelease({
        mailboxUrl: "https://mailbox.example.test",
        mailboxBearerToken: null,
        objectName: FIXTURE_DOWNLOAD_OK_OBJECT,
        expectedNodeId: "0f0de000000000000000000000000000",
        saveToExports: false,
      }),
    ).rejects.toThrow("does not match the expected sender Node ID");

    // View-only release refuses saveToExports: true (P09).
    await expect(
      fixture.port.openLocalBundle({
        bundleDir: "/tmp/rf-bundles",
        objectName: FIXTURE_VIEW_ONLY_OBJECT,
        expectedNodeId: FIXTURE_SENDER_NODE_ID,
        saveToExports: true,
      }),
    ).rejects.toThrow("This release is view-only and does not permit saving a copy.");

    await expect(
      fixture.port.pullMailboxRelease({
        mailboxUrl: "https://mailbox.example.test",
        mailboxBearerToken: "temp-token",
        objectName: FIXTURE_VIEW_ONLY_OBJECT,
        expectedNodeId: FIXTURE_SENDER_NODE_ID,
        saveToExports: true,
      }),
    ).rejects.toThrow("This release is view-only and does not permit saving a copy.");

    // View-only metadata open with saveToExports: false succeeds with savedPath: null.
    const viewOnlyReceipt = await fixture.port.openLocalBundle({
      bundleDir: "/tmp/rf-bundles",
      objectName: FIXTURE_VIEW_ONLY_OBJECT,
      expectedNodeId: FIXTURE_SENDER_NODE_ID,
      saveToExports: false,
    });
    expect(viewOnlyReceipt.allowDownload).toBe(false);
    expect(viewOnlyReceipt.savedPath).toBeNull();
    expect(viewOnlyReceipt.nodeId).toBe(FIXTURE_SENDER_NODE_ID);
    expect(/[\u00b7\u2022\u2219\u2014]/.test(viewOnlyReceipt.summary)).toBe(false);

    // Download-allowed release with saveToExports: false still returns savedPath: null.
    const downloadNoSave = await fixture.port.pullMailboxRelease({
      mailboxUrl: "https://mailbox.example.test",
      mailboxBearerToken: null,
      objectName: FIXTURE_DOWNLOAD_OK_OBJECT,
      expectedNodeId: FIXTURE_SENDER_NODE_ID,
      saveToExports: false,
    });
    expect(downloadNoSave.allowDownload).toBe(true);
    expect(downloadNoSave.savedPath).toBeNull();

    // Download-allowed release with saveToExports: true returns a deterministic native-style savedPath.
    const downloadSaved = await fixture.port.pullMailboxRelease({
      mailboxUrl: "https://mailbox.example.test",
      mailboxBearerToken: "session-token-123",
      objectName: FIXTURE_DOWNLOAD_OK_OBJECT,
      expectedNodeId: FIXTURE_SENDER_NODE_ID,
      saveToExports: true,
    });
    expect(downloadSaved.allowDownload).toBe(true);
    expect(downloadSaved.savedPath).toBe("received_clips/session_01_take_05_download_ok-reldownloado.mp4");
    expect(fixture.getState().lastPullMailboxReleaseHadToken).toBe(true);
    expect(/[\u00b7\u2022\u2219\u2014]/.test(downloadSaved.summary)).toBe(false);

    // Duplicate save to the same destination refuses without overwriting (P06).
    await expect(
      fixture.port.pullMailboxRelease({
        mailboxUrl: "https://mailbox.example.test",
        mailboxBearerToken: null,
        objectName: FIXTURE_DOWNLOAD_OK_OBJECT,
        expectedNodeId: FIXTURE_SENDER_NODE_ID,
        saveToExports: true,
      }),
    ).rejects.toThrow("A received clip with this name is already saved. It was not changed.");

    // Recipient can compute a 6-digit pairing safety code against sender Node ID and invite nonce.
    const safetyCode = await fixture.port.computeSafetyCode(FIXTURE_SENDER_NODE_ID, "nonce_01");
    expect(safetyCode).toMatch(/^\d{6}$/);
  });

  test("direct handoff codes match the vector the native decoder accepts", async () => {
    const vector = await Bun.file(
      new URL("../src-tauri/src/remote_share/testdata/direct_handoff_v1.txt", import.meta.url),
    ).text();
    expect(
      encodeFixtureDirectHandoffCode("ab".repeat(16), {
        nodeId: "0123456789abcdef0123456789abcdef",
        epoch: 3,
        addrs: ["192.168.50.20:50123", "169.254.10.2:50123", "[fd00::5]:50123"],
      }),
    ).toBe(vector.trim());
  });

  test("direct pulls judge the receiving device's own grant, not another recipient's", async () => {
    const takeId = "55555555555555555555555555555555";
    const publish = async (receivingDeviceId: string, coachExpiry = "2027-01-01T00:00:00Z") => {
      const fixture = createFixtureRemoteShare({
        initialTransportMode: "iroh",
        initialIrohListenerActive: true,
        receivingDeviceId,
      });
      const { port } = fixture;
      const invite = await port.beginPairing("CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC=");
      const parent = await port.enrollDevice({
        inviteId: invite.inviteId,
        confirmedSafetyCode: invite.safetyCode,
        recipientId: "parent_sam",
        displayLabel: "Parent Sam Laptop",
        defaultAllowDownload: true,
      });
      const preview = await port.prepareRelease({
        takeId,
        expectedTrimRevision: 1,
        consentBasis: "self_subject",
        subjectIds: [],
        recipients: [
          { deviceId: "dev_coach_phone", allowDownload: false, notAfterUtc: coachExpiry },
          { deviceId: parent.deviceId, allowDownload: true, notAfterUtc: "2027-01-01T00:00:00Z" },
        ],
      });
      const { record } = await port.confirmAndPublish({
        intentId: preview.intentId,
        confirmedConsentSnapshotSha256: preview.consentSnapshotSha256,
        takeId,
        expectedTrimRevision: 1,
      });
      const { handoffCode } = await port.directHandoff({ releaseId: record.releaseId });
      const pull = (saveToExports: boolean) =>
        port.pullDirectRelease({ handoffCode, expectedNodeId: record.nodeId, saveToExports });
      return { port, parent, record, pull };
    };

    const coach = await publish("dev_coach_phone");
    expect((await coach.pull(false)).allowDownload).toBe(false);
    await expect(coach.pull(true)).rejects.toThrow(/^Access denied$/);
    await coach.port.revokeDevice("dev_coach_phone");
    await expect(coach.pull(false)).rejects.toThrow(/^Access denied$/);
    // The parent is still enrolled, so the sender can still hand out a code until they go too.
    await coach.port.directHandoff({ releaseId: coach.record.releaseId });
    await coach.port.revokeDevice(coach.parent.deviceId);
    await expect(
      coach.port.directHandoff({ releaseId: coach.record.releaseId }),
    ).rejects.toThrow("has been revoked");

    const expired = await publish("dev_coach_phone", "2026-12-22T12:00:00Z");
    await expect(expired.pull(false)).rejects.toThrow(/^Access denied$/);
    const stranger = await publish("dev_never_enrolled");
    await expect(stranger.pull(false)).rejects.toThrow(/^Access denied$/);
  });

  test("supports direct peer handoff generation and native-matching direct pull rejections", async () => {
    const fixture = createFixtureRemoteShare({
      initialTransportMode: "iroh",
      initialIrohListenerActive: true,
    });
    const status = await fixture.port.status();

    // Publish a view-only direct release and a download-allowed direct release.
    const viewPreview = await fixture.port.prepareRelease({
      takeId: "55555555555555555555555555555555",
      expectedTrimRevision: 1,
      consentBasis: "self_subject",
      subjectIds: [],
      recipients: [
        {
          deviceId: "dev_coach_phone",
          allowDownload: false,
          notAfterUtc: "2027-01-01T00:00:00Z",
        },
      ],
    });
    const viewPublished = await fixture.port.confirmAndPublish({
      intentId: viewPreview.intentId,
      confirmedConsentSnapshotSha256: viewPreview.consentSnapshotSha256,
      takeId: "55555555555555555555555555555555",
      expectedTrimRevision: 1,
    });

    const handoff = await fixture.port.directHandoff({
      releaseId: viewPublished.record.releaseId,
    });
    expect(handoff.releaseId).toBe(viewPublished.record.releaseId);
    expect(handoff.handoffCode).toMatch(/^RFDP1:[A-Za-z0-9_-]+$/);
    expect(handoff.handoffCode).not.toContain("=");
    expect(handoff.directAddressCount).toBeGreaterThanOrEqual(1);
    expect(handoff.relayConfigured).toBe(false);

    // Malformed codes are rejected before touching releases.
    for (const badCode of [
      "not-rfdp1",
      "RFDP1:",
      "RFDP1:not!valid!base64",
      `${handoff.handoffCode}=`,
      "RFDP1:e30",
    ]) {
      await expect(
        fixture.port.pullDirectRelease({
          handoffCode: badCode,
          expectedNodeId: status.nodeId,
          saveToExports: false,
        }),
      ).rejects.toThrow("incomplete or damaged");
    }

    // Mismatched expectedNodeId is rejected.
    await expect(
      fixture.port.pullDirectRelease({
        handoffCode: handoff.handoffCode,
        expectedNodeId: "0f0de000000000000000000000000000",
        saveToExports: false,
      }),
    ).rejects.toThrow("different sender than the Node ID you entered");

    // View-only direct release refuses saving a copy (P09).
    await expect(
      fixture.port.pullDirectRelease({
        handoffCode: handoff.handoffCode,
        expectedNodeId: status.nodeId,
        saveToExports: true,
      }),
    ).rejects.toThrow(/^Access denied$/);

    // View-only direct release opens cleanly when saveToExports is false.
    const viewReceipt = await fixture.port.pullDirectRelease({
      handoffCode: handoff.handoffCode,
      expectedNodeId: status.nodeId,
      saveToExports: false,
    });
    expect(viewReceipt.releaseId).toBe(viewPublished.record.releaseId);
    expect(viewReceipt.nodeId).toBe(status.nodeId);
    expect(viewReceipt.allowDownload).toBe(false);
    expect(viewReceipt.savedPath).toBeNull();

    // Unknown release returns flat "Access denied" with no metadata.
    let unknownErr: Error | null = null;
    try {
      await fixture.port.pullDirectRelease({
        handoffCode: FIXTURE_DIRECT_UNKNOWN_HANDOFF,
        expectedNodeId: status.nodeId,
        saveToExports: false,
      });
    } catch (err) {
      unknownErr = err as Error;
    }
    expect(unknownErr?.message).toBe("Access denied");

    // Revoking the release causes flat "Access denied" with no metadata and blocks directHandoff.
    await fixture.port.revokeRelease(viewPublished.record.releaseId);
    let revokedErr: Error | null = null;
    try {
      await fixture.port.pullDirectRelease({
        handoffCode: handoff.handoffCode,
        expectedNodeId: status.nodeId,
        saveToExports: false,
      });
    } catch (err) {
      revokedErr = err as Error;
    }
    expect(revokedErr?.message).toBe("Access denied");
    await expect(
      fixture.port.directHandoff({ releaseId: viewPublished.record.releaseId }),
    ).rejects.toThrow("not currently published for direct peer transfer");

    // Recipient does not need their own listener active to pull a direct release.
    const recipientOnly = createFixtureRemoteShare({
      initialTransportMode: "local_only",
      initialIrohListenerActive: false,
    });
    const recipientStatus = await recipientOnly.port.status();
    expect(recipientStatus.transport.irohListenerActive).toBe(false);
    const savedDirect = await recipientOnly.port.pullDirectRelease({
      handoffCode: FIXTURE_DIRECT_DOWNLOAD_OK_HANDOFF,
      expectedNodeId: FIXTURE_SENDER_NODE_ID,
      saveToExports: true,
    });
    expect(savedDirect.allowDownload).toBe(true);
    expect(savedDirect.savedPath).toBe("received_clips/session_01_take_05_download_ok-reldownloado.mp4");

    // Not compiled rejects both direct commands with the exact native message.
    const uncompiled = createFixtureRemoteShare({ irohCompiled: false });
    const uncompiledStatus = await uncompiled.port.status();
    expect(uncompiledStatus.transport.irohCompiled).toBe(false);
    await expect(uncompiled.port.directHandoff({ releaseId: "rel_0001" })).rejects.toThrow(
      "Direct peer transfer is not compiled into this build.",
    );
    await expect(
      uncompiled.port.pullDirectRelease({
        handoffCode: encodeFixtureDirectHandoffCode("rel_view_only"),
        expectedNodeId: FIXTURE_SENDER_NODE_ID,
        saveToExports: false,
      }),
    ).rejects.toThrow("Direct peer transfer is not compiled into this build.");
  });
});
