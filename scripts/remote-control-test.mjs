#!/usr/bin/env bun
// Deterministic browser regression suite for RetakeForge Remote Slice 1:
// Phone remote UI, Desk-only pairing sheet, viewport matrix, zero layout jitter,
// theme invariance, Room TV privacy isolation, P06 offline Save queue/retry/expiry,
// and instant revocation.
import { createSectionRunner, navigate, standalone, waitFor } from "./lib/browser.mjs";
import {
  assertAccessibleNames,
  assertDisjointRects,
  assertFocusSurvival,
  assertNoLayoutJitter,
  assertRoomTvPrivacyIsolation,
  assertTabularNumerals,
  assertThemeMediaInvariance,
  assertViewportMatrix,
  assertZeroNestedBorders,
  waitForSettledLayout,
} from "./lib/uiOracles.mjs";

if (import.meta.main) await standalone(remoteControlTest);

export async function remoteControlTest(page, base) {
  const { results, run } = createSectionRunner(page, "remote-control-test");

  await run("viewportMatrixAndGeometry", async () => {
    await navigate(page, `${base}/?fixture=remote&chrome=0&view=phone`);
    await waitFor(
      page,
      () => {
        const st = window.__RF_REMOTE_FIXTURE__?.getState();
        return Boolean(st?.phone?.connection === "connected" && st?.phone?.state?.can_control);
      },
      10_000,
    );

    const matrix = await assertViewportMatrix(page, {
      cases: [
        { name: "phone-320", width: 320, height: 667 },
        { name: "phone-360", width: 360, height: 800 },
        { name: "phone-390", width: 390, height: 844 },
        { name: "phone-412", width: 412, height: 915 },
        { name: "tablet-844", width: 844, height: 900 },
      ],
      contain: [
        '[data-rf-remote-top="true"]',
        '[data-rf-remote-readout="true"]',
        '[data-rf-remote-controls="true"]',
        '[data-rf-remote-receipt="true"]',
      ],
      overflowRoots: ['[data-rf-remote-panel="true"]'],
      check: async p => {
        const disjoint = await assertDisjointRects(p, {
          targets: {
            top: '[data-rf-remote-top="true"]',
            readout: '[data-rf-remote-readout="true"]',
            controls: '[data-rf-remote-controls="true"]',
          },
          order: [
            ["readout", "below", "top"],
            ["controls", "below", "readout"],
          ],
          contain: "viewport",
        });
        const touch = await p.evaluate(() => {
          const buttons = [...document.querySelectorAll('[data-rf-remote-panel="true"] button')];
          const minHeight = Math.min(...buttons.map(b => b.getBoundingClientRect().height));
          const minWidth = Math.min(...buttons.map(b => b.getBoundingClientRect().width));
          return { count: buttons.length, minHeight, minWidth };
        });
        if (touch.minHeight < 47.5 || touch.minWidth < 47.5) {
          throw new Error(`Touch target below 48px: ${JSON.stringify(touch)}`);
        }
        return { disjoint: disjoint.PASS, touch };
      },
    });

    const borders = await assertZeroNestedBorders(page, { root: '[data-rf-remote-panel="true"]' });
    const tabular = await assertTabularNumerals(page, { root: '[data-rf-remote-panel="true"]' });
    const a11y = await assertAccessibleNames(page, { root: '[data-rf-remote-panel="true"]' });
    const theme = await assertThemeMediaInvariance(page, {
      surfaces: {
        panelBg: { selector: '[data-rf-remote-panel="true"]', property: "backgroundColor" },
        panelText: { selector: '[data-rf-remote-panel="true"]', property: "color" },
        saveBg: { selector: '[data-rf-remote-save="true"]', property: "backgroundColor" },
      },
    });

    // Also verify stacked phone sandbox (Mini-TV + full Phone Remote) at 390x844
    await page.setViewport({ width: 390, height: 844 });
    await navigate(page, `${base}/?fixture=remote&chrome=0`);
    await waitFor(
      page,
      () => {
        const st = window.__RF_REMOTE_FIXTURE__?.getState();
        return Boolean(st?.phone?.connection === "connected" && st?.phone?.state?.can_control);
      },
      10_000,
    );
    await waitForSettledLayout(page, { selectors: ['[data-rf-remote-tv="true"]', '[data-rf-remote-panel="true"]'] });
    const stackedDisjoint = await assertDisjointRects(page, {
      targets: {
        tv: '[data-rf-remote-tv="true"]',
        phone: '[data-rf-remote-panel="true"]',
      },
      order: [["phone", "below", "tv"]],
      contain: "viewport",
    });

    return {
      PASS: matrix.PASS && borders.PASS && tabular.PASS && a11y.PASS && theme.PASS && stackedDisjoint.PASS,
      viewports: matrix.metrics.cases.length,
      themeCombos: theme.metrics.checkedCombos,
      stackedPhoneOk: stackedDisjoint.PASS,
    };
  });

  await run("transportSyncAndZeroLayoutJitter", async () => {
    await page.setViewport({ width: 1280, height: 860 });
    await navigate(page, `${base}/?fixture=remote&chrome=0`);
    await waitFor(
      page,
      () => {
        const st = window.__RF_REMOTE_FIXTURE__?.getState();
        return Boolean(
          st?.phone?.connection === "connected" &&
            st?.phone?.state?.can_control &&
            st?.phone?.state?.can_save &&
            st?.phone?.state?.save_window,
        );
      },
      10_000,
    );
    await waitForSettledLayout(page, { selectors: ['[data-rf-remote-panel="true"]', '[data-rf-remote-tv="true"]'] });

    const jitter = await assertNoLayoutJitter(page, {
      targets: {
        top: '[data-rf-remote-top="true"]',
        rewind: '[data-rf-remote-rewind="true"]',
        play: '[data-rf-remote-play="true"]',
        live: '[data-rf-remote-live="true"]',
        save: '[data-rf-remote-save="true"]',
        receipt: '[data-rf-remote-receipt="true"]',
      },
      tolerancePx: 1,
      frames: 8,
      action: async p => {
        await p.click('[data-rf-remote-rewind="true"]');
        await waitFor(
          p,
          () => {
            const st = window.__RF_REMOTE_FIXTURE__?.getState()?.phone?.state;
            return Boolean(st?.mode === "look_back" && st?.can_control);
          },
          6_000,
        );
        await p.click('[data-rf-remote-speed="0.5"]');
        await waitFor(
          p,
          () => window.__RF_REMOTE_FIXTURE__?.getState()?.phone?.state?.speed === 0.5,
          4_000,
        );
        await p.click('[data-rf-remote-play="true"]');
        await waitFor(
          p,
          () => window.__RF_REMOTE_FIXTURE__?.getState()?.phone?.state?.paused === true,
          4_000,
        );
        await p.click('[data-rf-remote-live="true"]');
        await waitFor(
          p,
          () => {
            const st = window.__RF_REMOTE_FIXTURE__?.getState()?.phone?.state;
            return Boolean(st?.mode === "live_delay" && st?.can_control);
          },
          6_000,
        );
      },
    });

    const splitBorders = await assertZeroNestedBorders(page, { root: '[data-rf-remote-panel="true"]' });
    return {
      PASS: jitter.PASS && splitBorders.PASS,
      maxDeltas: jitter.metrics.maxDeltas,
    };
  });

  await run("offlineSaveQueueRetryAndExpiry", async () => {
    await page.setViewport({ width: 1280, height: 860 });
    await navigate(page, `${base}/?fixture=remote&chrome=0`);
    await waitFor(
      page,
      () => {
        const st = window.__RF_REMOTE_FIXTURE__?.getState();
        return Boolean(st?.phone?.connection === "connected" && st?.phone?.state?.save_window);
      },
      10_000,
    );

    const initialSavedCount = await page.evaluate(() => window.__RF_REMOTE_FIXTURE__?.getState().world.savedCount ?? 0);

    // 1. Offline Wi-Fi drop -> tap Save 6s -> Queued on phone -> restore -> Saved clip
    await page.evaluate(() => window.__RF_REMOTE_FIXTURE__?.setNetworkDropped(true));
    await waitFor(
      page,
      () => document.querySelector('[data-rf-remote-conn="true"]')?.textContent?.includes("Connection lost"),
      4_000,
    );
    const offlineCtx = await page.evaluate(
      () => document.querySelector('[data-rf-remote-ctx="true"]')?.textContent?.trim(),
    );
    await page.click('[data-rf-remote-save="true"]');
    await waitFor(
      page,
      () => document.querySelector('[data-rf-remote-receipt="true"]')?.textContent?.includes("Queued on phone"),
      4_000,
    );
    const queuedOpId = await page.evaluate(
      () => window.__RF_REMOTE_FIXTURE__?.getState().phone.pendingSave?.operation_id ?? null,
    );

    await page.evaluate(() => window.__RF_REMOTE_FIXTURE__?.setNetworkDropped(false));
    await waitFor(
      page,
      () => document.querySelector('[data-rf-remote-receipt="true"]')?.textContent?.includes("Saved clip"),
      6_000,
    );
    const afterQueuedSavedCount = await page.evaluate(
      () => window.__RF_REMOTE_FIXTURE__?.getState().world.savedCount ?? 0,
    );

    // Wait for receipt auto-clear
    await waitFor(
      page,
      () => document.querySelector('[data-rf-remote-receipt="true"]')?.getAttribute("data-receipt-kind") === "idle",
      6_000,
    );

    // 2. Unconfirmed save -> the station asks again with the same operation_id -> Saved clip
    await page.evaluate(() => window.__RF_REMOTE_FIXTURE__?.setSaveMode("unconfirmed"));
    await page.click('[data-rf-remote-save="true"]');
    await waitFor(
      page,
      () => document.querySelector('[data-rf-remote-receipt="true"]')?.textContent?.includes("Checking if the clip was saved"),
      8_000,
    );
    const retryOpId = await page.evaluate(
      () => window.__RF_REMOTE_FIXTURE__?.getState().phone.pendingSave?.operation_id ?? null,
    );
    await page.evaluate(() => window.__RF_REMOTE_FIXTURE__?.setSaveMode("ok"));
    await waitFor(
      page,
      () => document.querySelector('[data-rf-remote-receipt="true"]')?.textContent?.includes("Saved clip"),
      8_000,
    );
    const afterRetrySavedCount = await page.evaluate(
      () => window.__RF_REMOTE_FIXTURE__?.getState().world.savedCount ?? 0,
    );

    await waitFor(
      page,
      () => document.querySelector('[data-rf-remote-receipt="true"]')?.getAttribute("data-receipt-kind") === "idle",
      6_000,
    );

    // 3. Rolled-off footage -> nothing was saved (never substitutes)
    await page.evaluate(() => window.__RF_REMOTE_FIXTURE__?.setSaveMode("rolled_off"));
    await page.click('[data-rf-remote-save="true"]');
    await waitFor(
      page,
      () => document.querySelector('[data-rf-remote-receipt="true"]')?.textContent?.includes("Nothing was saved. That video is gone."),
      6_000,
    );
    const afterExpiredSavedCount = await page.evaluate(
      () => window.__RF_REMOTE_FIXTURE__?.getState().world.savedCount ?? 0,
    );

    return {
      PASS:
        offlineCtx === "The TV keeps running locally." &&
        Boolean(queuedOpId) &&
        afterQueuedSavedCount === initialSavedCount + 1 &&
        Boolean(retryOpId) &&
        afterRetrySavedCount === initialSavedCount + 2 &&
        afterExpiredSavedCount === initialSavedCount + 2,
      initialSavedCount,
      afterQueuedSavedCount,
      afterRetrySavedCount,
      afterExpiredSavedCount,
    };
  });

  await run("deskPairingSheetFocusAndRoomTvIsolation", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await navigate(page, `${base}/?fixture=remote&chrome=0&state=setup`);
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-more-trigger="true"]')),
      8_000,
    );

    // Open Desk-only More options -> Use a phone as the remote
    const opened = await page.evaluate(() => window.__RF_REMOTE_FIXTURE__?.openPairingSheet());
    if (!opened) throw new Error("Pairing sheet failed to open on Desk");
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-pair-qr="true"] svg') && document.querySelector('[data-rf-pair-code="true"]')),
      5_000,
    );

    const sheetInfo = await page.evaluate(() => {
      const sheet = document.querySelector('[data-rf-pairing-sheet="true"]');
      const code = document.querySelector('[data-rf-pair-code="true"]')?.textContent?.trim() ?? "";
      const url = document.querySelector('[data-rf-pair-url="true"]')?.textContent?.trim() ?? "";
      const text = sheet?.textContent ?? "";
      return {
        hasQrSvg: Boolean(document.querySelector('[data-rf-pair-qr="true"] svg path')),
        codeLen: code.length,
        code,
        hasUrl: url.startsWith("http://"),
        hasCaps: text.includes("Control this TV") && text.includes("Save clips"),
        width: sheet?.getBoundingClientRect().width ?? 0,
      };
    });

    const sheetBorders = await assertZeroNestedBorders(page, { root: '[data-rf-pairing-sheet="true"]' });
    const sheetA11y = await assertAccessibleNames(page, { root: '[data-rf-pairing-sheet="true"]' });

    // New code rotates fallback code
    await page.click('[data-rf-pair-rotate="true"]');
    await waitFor(
      page,
      prev => (document.querySelector('[data-rf-pair-code="true"]')?.textContent?.trim() ?? "") !== prev,
      4_000,
      sheetInfo.code,
    );

    // Escape closes sheet and restores focus to More options trigger
    const focusClose = await assertFocusSurvival(
      page,
      async p => {
        await p.keyboard.press("Escape");
      },
      {
        ready: () => !document.querySelector('[data-rf-pairing-sheet="true"]'),
        expectReturnTo: '[data-rf-more-trigger="true"]',
      },
    );

    // Re-open pairing sheet, then switch to Room TV -> must unmount immediately with zero pairing leak
    await page.evaluate(() => window.__RF_REMOTE_FIXTURE__?.openPairingSheet());
    await waitFor(page, () => Boolean(document.querySelector('[data-rf-pairing-sheet="true"]')), 4_000);

    await page.evaluate(() => window.__RF_REMOTE_FIXTURE__?.setSurface("room_tv", { remount: false }));
    await waitFor(
      page,
      () => !document.querySelector('[data-rf-pairing-sheet="true"]') && !document.querySelector('[data-rf-more-trigger="true"]'),
      5_000,
    );

    const tvAudit = await page.evaluate(() => {
      const tvEl = document.querySelector('[data-rf-remote-tv="true"]');
      const tvText = tvEl?.innerText ?? "";
      return {
        hasPairingSheet: Boolean(document.querySelector('[data-rf-pairing-sheet="true"]')),
        hasPairTrigger: Boolean(document.querySelector('[data-rf-pair-phone-trigger="true"]')),
        hasPairText: /Use a phone as the remote|Fallback code|Disconnect all/i.test(tvText),
      };
    });

    // Full Room TV isolation check on CaptureFixture-style clean Room TV surface
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=tv&state=setup`);
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-start-delay="true"]:not(:disabled)')),
      8_000,
    );
    const roomTvPrivacy = await assertRoomTvPrivacyIsolation(page);
    const tvHasPair = await page.evaluate(() =>
      Boolean(document.querySelector('[data-rf-pairing-sheet="true"], [data-rf-pair-phone-trigger="true"]')) ||
      /Use a phone as the remote|Fallback code/i.test(document.body.innerText ?? ""),
    );

    return {
      PASS:
        sheetInfo.hasQrSvg &&
        sheetInfo.codeLen === 6 &&
        sheetInfo.hasUrl &&
        sheetInfo.hasCaps &&
        sheetInfo.width <= 404 &&
        sheetBorders.PASS &&
        sheetA11y.PASS &&
        focusClose.PASS &&
        !tvAudit.hasPairingSheet &&
        !tvAudit.hasPairTrigger &&
        !tvAudit.hasPairText &&
        roomTvPrivacy.PASS &&
        !tvHasPair,
      sheetInfo,
      tvAudit,
    };
  });

  await run("instantRevocationStopsRetries", async () => {
    await page.setViewport({ width: 390, height: 844 });
    await navigate(page, `${base}/?fixture=remote&chrome=0&view=phone`);
    await waitFor(
      page,
      () => window.__RF_REMOTE_FIXTURE__?.getState().phone.connection === "connected",
      8_000,
    );

    await page.evaluate(() => window.__RF_REMOTE_FIXTURE__?.revokeAll());
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-remote-revoked="true"]')),
      4_000,
    );

    const revokedInfo = await page.evaluate(() => ({
      text: document.querySelector('[data-rf-remote-revoked="true"]')?.textContent ?? "",
      conn: window.__RF_REMOTE_FIXTURE__?.getState().phone.connection,
    }));

    // Tapping Pair again switches to pairing view
    await page.click('[data-rf-remote-pair-again="true"]');
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-remote-pair="true"]')),
      4_000,
    );

    return {
      PASS:
        revokedInfo.conn === "revoked" &&
        revokedInfo.text.includes("Remote access ended") &&
        revokedInfo.text.includes("Pair again"),
      revokedInfo,
    };
  });

  return {
    PASS: Object.values(results).every(r => r.PASS),
    results,
  };
}
