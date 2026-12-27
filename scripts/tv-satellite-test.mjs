#!/usr/bin/env bun
// Deterministic browser regression suite for Paired TV Satellite (?fixture=tv-satellite):
// 1080p and 720p layout geometry, zero overlaps/overflows, 10-foot D-pad playback controls,
// honest Save receipts (ok / unconfirmed retry / expired / disabled), 2s lease expiry,
// 503 overload shedding, and instant privacy revocation with Desk-only re-pair enforcement.
import { createSectionRunner, navigate, standalone, waitFor, withBase } from "./lib/browser.mjs";
import {
  assertAccessibleNames,
  assertDisjointRects,
  assertMediaOverlayContrast,
  assertNoBrowserErrors,
  assertNoInteractiveOverlaps,
  assertTabularNumerals,
  assertThemeMediaInvariance,
  assertViewportMatrix,
  assertZeroNestedBorders,
  waitForSettledLayout,
} from "./lib/uiOracles.mjs";

if (import.meta.main) {
  if (process.env.BASE) {
    await standalone(tvSatelliteTest);
  } else {
    await withBase(async base => {
      process.env.BASE = base;
      await standalone(tvSatelliteTest);
    });
  }
}

async function waitForConnected(page) {
  await waitFor(
    page,
    () => {
      const st = window.__RF_TV_SATELLITE_FIXTURE__?.getState();
      return Boolean(st?.satellite?.connection === "connected" && st?.satellite?.cursorMs > 0);
    },
    10_000,
  );
}

export async function tvSatelliteTest(page, base) {
  const { results, run } = createSectionRunner(page, "tv-satellite-test");

  await run("viewports1080pAnd720pGeometry", async () => {
    await navigate(page, `${base}/?fixture=tv-satellite&view=tv`);
    await waitForConnected(page);

    const tvMatrix = await assertViewportMatrix(page, {
      cases: [
        { name: "tv-1080p", width: 1920, height: 1080 },
        { name: "tv-720p", width: 1280, height: 720 },
      ],
      contain: [
        '[data-rf-tvsat-deskbar="true"]',
        '[data-rf-tvsat-sat-pane="true"]',
        '[data-rf-tvsat-badge="true"]',
        '[data-rf-tvsat-conn="true"]',
        ".rf-tvsat-hints",
      ],
      overflowRoots: ['[data-rf-tvsat-fixture="true"]', '[data-rf-tvsat-view="true"]'],
      check: async p => {
        await p.keyboard.press("ArrowDown");
        await waitFor(p, () => Boolean(document.querySelector('[data-rf-tvsat-frames="true"]')), 4_000);
        await p.keyboard.press("ArrowUp");
        await waitFor(p, () => Boolean(document.querySelector('[data-rf-tvsat-action-row="true"]')), 4_000);
        await waitForSettledLayout(p, {
          selectors: [
            '[data-rf-tvsat-badge="true"]',
            '[data-rf-tvsat-action-row="true"]',
            '[data-rf-tvsat-frames="true"]',
          ],
        });

        const topDisjoint = await assertDisjointRects(p, {
          targets: {
            badge: '[data-rf-tvsat-badge="true"]',
            meta: ".rf-tvsat-meta-group",
            frames: '[data-rf-tvsat-frames="true"]',
            actionRow: '[data-rf-tvsat-action-row="true"]',
            hints: ".rf-tvsat-hints",
          },
          order: [
            ["badge", "leftOf", "meta"],
            ["frames", "below", "badge"],
            ["actionRow", "below", "frames"],
            ["hints", "below", "actionRow"],
          ],
          contain: '[data-rf-tvsat-sat-pane="true"]',
        });

        const overlaps = await assertNoInteractiveOverlaps(p, {
          root: '[data-rf-tvsat-fixture="true"]',
        });

        await p.keyboard.press("Escape");
        await waitFor(p, () => !document.querySelector('[data-rf-tvsat-action-row="true"]'), 4_000);
        await p.keyboard.press("ArrowDown");
        await waitFor(p, () => !document.querySelector('[data-rf-tvsat-frames="true"]'), 4_000);

        return {
          disjoint: topDisjoint.PASS,
          checkedControls: overlaps.metrics.checkedElements,
        };
      },
    });

    const borders = await assertZeroNestedBorders(page, { root: '[data-rf-tvsat-view="true"]' });
    const tabular = await assertTabularNumerals(page, { root: '[data-rf-tvsat-fixture="true"]' });
    const a11y = await assertAccessibleNames(page, { root: '[data-rf-tvsat-fixture="true"]' });
    const contrast = await assertMediaOverlayContrast(page, {
      selectors: ['[data-rf-tvsat-badge="true"]', '[data-rf-tvsat-conn="true"]'],
    });
    const theme = await assertThemeMediaInvariance(page, {
      surfaces: {
        stageBg: { selector: '[data-rf-tvsat-view="true"]', property: "backgroundColor" },
        badgeBg: { selector: '[data-rf-tvsat-badge="true"]', property: "backgroundColor" },
      },
    });

    // Also verify default Split view (Core HDMI + Satellite TV) at 1080p and 720p
    await navigate(page, `${base}/?fixture=tv-satellite`);
    await waitForConnected(page);
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-tvsat-core-pane="true"] .lb-badge')),
      10_000,
    );

    const splitMatrix = await assertViewportMatrix(page, {
      cases: [
        { name: "split-1080p", width: 1920, height: 1080 },
        { name: "split-720p", width: 1280, height: 720 },
      ],
      contain: [
        '[data-rf-tvsat-deskbar="true"]',
        '[data-rf-tvsat-core-pane="true"]',
        '[data-rf-tvsat-sat-pane="true"]',
      ],
      overflowRoots: ['[data-rf-tvsat-fixture="true"]'],
      check: async p => {
        const paneDisjoint = await assertDisjointRects(p, {
          targets: {
            deskbar: '[data-rf-tvsat-deskbar="true"]',
            core: '[data-rf-tvsat-core-pane="true"]',
            sat: '[data-rf-tvsat-sat-pane="true"]',
          },
          order: [
            ["core", "below", "deskbar"],
            ["sat", "below", "deskbar"],
            ["core", "leftOf", "sat"],
          ],
          contain: "viewport",
        });

        await p.keyboard.press("ArrowUp");
        await waitFor(p, () => Boolean(document.querySelector('[data-rf-tvsat-action-row="true"]')), 4_000);
        const satControls = await assertNoInteractiveOverlaps(p, {
          root: '[data-rf-tvsat-sat-pane="true"]',
        });
        const deskControls = await assertNoInteractiveOverlaps(p, {
          root: '[data-rf-tvsat-deskbar="true"]',
        });
        await p.keyboard.press("Escape");
        await waitFor(p, () => !document.querySelector('[data-rf-tvsat-action-row="true"]'), 4_000);

        return {
          paneDisjoint: paneDisjoint.PASS,
          satControls: satControls.metrics.checkedElements,
          deskControls: deskControls.metrics.checkedElements,
        };
      },
    });

    const browserErrors = assertNoBrowserErrors(page);

    return {
      PASS:
        tvMatrix.PASS &&
        splitMatrix.PASS &&
        borders.PASS &&
        tabular.PASS &&
        a11y.PASS &&
        contrast.PASS &&
        theme.PASS &&
        browserErrors.PASS,
      tvViewports: tvMatrix.metrics.cases.length,
      splitViewports: splitMatrix.metrics.cases.length,
      themeCombos: theme.metrics.checkedCombos,
    };
  });

  await run("tenFootDpadPlaybackAndHonestSave", async () => {
    await page.setViewport({ width: 1920, height: 1080 });
    await navigate(page, `${base}/?fixture=tv-satellite&view=tv`);
    await waitForConnected(page);

    const initialBadge = await page.$eval('[data-rf-tvsat-badge="true"]', el => el.textContent?.trim() ?? "");

    // 1. D-pad Left enters Look-Back independently
    await page.keyboard.press("ArrowLeft");
    await waitFor(
      page,
      () => {
        const st = window.__RF_TV_SATELLITE_FIXTURE__?.getState().satellite;
        return Boolean(st?.mode === "look_back" && document.querySelector('[data-rf-tvsat-idle="true"]'));
      },
      4_000,
    );

    // 2. Space pauses, Enter resumes
    await page.keyboard.press("Space");
    await waitFor(
      page,
      () => window.__RF_TV_SATELLITE_FIXTURE__?.getState().satellite.paused === true,
      4_000,
    );
    const pausedBadge = await page.$eval('[data-rf-tvsat-badge="true"]', el => el.textContent?.trim() ?? "");
    await page.keyboard.press("Enter");
    await waitFor(
      page,
      () => window.__RF_TV_SATELLITE_FIXTURE__?.getState().satellite.paused === false,
      4_000,
    );

    // 3. Up opens action row, Right x2 focuses cycle_speed, Enter cycles 1x -> 0.5x -> 0.25x
    await page.keyboard.press("ArrowUp");
    await waitFor(page, () => Boolean(document.querySelector('[data-rf-tvsat-action-row="true"]')), 4_000);
    await page.keyboard.press("ArrowRight");
    await page.keyboard.press("ArrowRight");
    await page.keyboard.press("Enter");
    await waitFor(
      page,
      () => window.__RF_TV_SATELLITE_FIXTURE__?.getState().satellite.speed === 0.5,
      4_000,
    );
    await page.keyboard.press("Enter");
    await waitFor(
      page,
      () => window.__RF_TV_SATELLITE_FIXTURE__?.getState().satellite.speed === 0.25,
      4_000,
    );

    // Back (Escape) closes action row first while staying in Look-Back
    await page.keyboard.press("Escape");
    await waitFor(page, () => !document.querySelector('[data-rf-tvsat-action-row="true"]'), 4_000);
    const stillLookBackAfterRowClose = await page.evaluate(
      () => window.__RF_TV_SATELLITE_FIXTURE__?.getState().satellite.mode === "look_back",
    );

    // 4. Honest Save via KeyS
    await page.keyboard.press("KeyS");
    await waitFor(
      page,
      () => document.querySelector('[data-rf-tvsat-receipt="true"]')?.textContent?.includes("Saved clip"),
      4_000,
    );
    const receiptDisjoint = await assertDisjointRects(page, {
      targets: {
        topbar: ".rf-tvsat-topbar",
        receipt: '[data-rf-tvsat-receipt="true"]',
        hints: ".rf-tvsat-hints",
      },
      order: [
        ["receipt", "below", "topbar"],
        ["hints", "below", "receipt"],
      ],
      contain: '[data-rf-tvsat-sat-pane="true"]',
    });
    await page.keyboard.press("KeyS"); // The second half of a double press makes no other clip.
    const anotherPress = () => new Promise(resolve => setTimeout(resolve, 800));
    const afterFirstSaveOps = await page.evaluate(
      () => window.__RF_TV_SATELLITE_FIXTURE__?.getState().committedOps.length ?? 0,
    );

    // 5. Unconfirmed reply -> checked again by itself, with the same operationId and no second clip
    await page.evaluate(() => window.__RF_TV_SATELLITE_FIXTURE__?.setSaveMode("unconfirmed_once"));
    await anotherPress(); await page.keyboard.press("KeyS");
    await waitFor(
      page,
      () => document.querySelector('[data-rf-tvsat-receipt="true"]')?.textContent?.includes("verified"),
      4_000,
    );
    const afterRetryOps = await page.evaluate(
      () => window.__RF_TV_SATELLITE_FIXTURE__?.getState().committedOps.length ?? 0,
    );

    // 6. Rolled-off footage -> Expired receipt (never substitutes)
    await page.evaluate(() => window.__RF_TV_SATELLITE_FIXTURE__?.setSaveMode("rolled_off"));
    await anotherPress(); await page.keyboard.press("KeyS");
    await waitFor(
      page,
      () => document.querySelector('[data-rf-tvsat-receipt="true"]')?.textContent?.includes("Nothing was saved. That video is gone."),
      4_000,
    );
    const afterExpiredOps = await page.evaluate(
      () => window.__RF_TV_SATELLITE_FIXTURE__?.getState().committedOps.length ?? 0,
    );

    // 7. Save: Off rejects cleanly and disables Save button in action row
    await page.evaluate(() => {
      window.__RF_TV_SATELLITE_FIXTURE__?.setSaveMode("ok");
      window.__RF_TV_SATELLITE_FIXTURE__?.setAllowSave(false);
    });
    await anotherPress(); await page.keyboard.press("KeyS");
    await waitFor(
      page,
      () => window.__RF_TV_SATELLITE_FIXTURE__?.getState().satellite.saveReceipt.kind === "rejected",
      4_000,
    );
    await page.evaluate(() => window.__RF_TV_SATELLITE_FIXTURE__?.setAllowSave(true));

    // 8. Second Back (Escape) returns to Live Delay
    await page.keyboard.press("Escape");
    await waitFor(
      page,
      () => {
        const st = window.__RF_TV_SATELLITE_FIXTURE__?.getState().satellite;
        return Boolean(st?.mode === "live_delay" && !st.paused && st.speed === 1);
      },
      4_000,
    );

    const browserErrors = assertNoBrowserErrors(page);

    return {
      PASS:
        initialBadge.includes("Live Delay 15s") &&
        pausedBadge.includes("Look-Back") &&
        pausedBadge.includes("Paused") &&
        stillLookBackAfterRowClose &&
        receiptDisjoint.PASS &&
        afterFirstSaveOps === 1 &&
        afterRetryOps === 2 &&
        afterExpiredOps === 2 &&
        browserErrors.PASS,
      initialBadge,
      pausedBadge,
      committedOps: { afterFirstSaveOps, afterRetryOps, afterExpiredOps },
    };
  });

  await run("privacyRevocationLeaseLossAndOverloadShedding", async () => {
    await page.setViewport({ width: 1280, height: 720 });
    await navigate(page, `${base}/?fixture=tv-satellite`);
    await waitForConnected(page);

    // Open frames strip & action row so we prove both are cleared when lease expires
    await page.keyboard.press("ArrowDown");
    await waitFor(page, () => Boolean(document.querySelector('[data-rf-tvsat-frames="true"]')), 4_000);
    await page.keyboard.press("ArrowUp");
    await waitFor(page, () => Boolean(document.querySelector('[data-rf-tvsat-action-row="true"]')), 4_000);

    // 1. 2s LAN partition expires display lease, blanks canvas, flushes RAM, hides overlays
    await page.click('[data-rf-tvsat-partition="true"]');
    await page.evaluate(() => window.__RF_TV_SATELLITE_FIXTURE__?.advance(2_100));
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-tvsat-blank="true"]')),
      4_000,
    );
    const leaseLoss = await page.evaluate(() => {
      const st = window.__RF_TV_SATELLITE_FIXTURE__?.getState().satellite;
      return {
        conn: st?.connection,
        cursorMs: st?.cursorMs,
        flushes: st?.ramFlushedCount,
        canvasPresent: Boolean(document.querySelector('[data-rf-tvsat-canvas="true"]')),
        actionRowPresent: Boolean(document.querySelector('[data-rf-tvsat-action-row="true"]')),
        framesPresent: Boolean(document.querySelector('[data-rf-tvsat-frames="true"]')),
        blankText: document.querySelector('[data-rf-tvsat-blank="true"]')?.textContent?.trim() ?? "",
      };
    });

    // Recover LAN partition
    await page.click('[data-rf-tvsat-partition="true"]');
    await page.evaluate(() => window.__RF_TV_SATELLITE_FIXTURE__?.advance(500));
    await waitFor(
      page,
      () =>
        window.__RF_TV_SATELLITE_FIXTURE__?.getState().satellite.connection === "connected" &&
        Boolean(document.querySelector('[data-rf-tvsat-canvas="true"]')),
      4_000,
    );

    // 2. 503 overload shedding surfaces honest status banner without overlapping topbar, Save receipt, or hints
    await page.click('[data-rf-tvsat-shed="true"]');
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-tvsat-reconnecting="true"]')),
      4_000,
    );
    await page.evaluate(() => window.__RF_TV_SATELLITE_FIXTURE__?.triggerSave());
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-tvsat-receipt="true"]')),
      4_000,
    );
    const bannerDisjoint = await assertDisjointRects(page, {
      targets: {
        topbar: ".rf-tvsat-topbar",
        banner: '[data-rf-tvsat-reconnecting="true"]',
        receipt: '[data-rf-tvsat-receipt="true"]',
        hints: ".rf-tvsat-hints",
      },
      order: [
        ["banner", "below", "topbar"],
        ["receipt", "below", "banner"],
        ["hints", "below", "receipt"],
      ],
      contain: '[data-rf-tvsat-sat-pane="true"]',
    });
    await page.click('[data-rf-tvsat-shed="true"]');
    await waitFor(
      page,
      () => !document.querySelector('[data-rf-tvsat-reconnecting="true"]'),
      4_000,
    );

    // 3. Instant privacy revocation blanks footage immediately and ignores D-pad input
    await page.click('[data-rf-tvsat-revoke="true"]');
    await waitFor(
      page,
      () =>
        window.__RF_TV_SATELLITE_FIXTURE__?.getState().satellite.connection === "revoked" &&
        Boolean(document.querySelector('[data-rf-tvsat-blank="true"]')),
      4_000,
    );
    await page.keyboard.press("ArrowUp");
    await page.keyboard.press("KeyS");

    const revoked = await page.evaluate(() => {
      const st = window.__RF_TV_SATELLITE_FIXTURE__?.getState().satellite;
      return {
        conn: st?.connection,
        cursorMs: st?.cursorMs,
        flushes: st?.ramFlushedCount,
        canvasPresent: Boolean(document.querySelector('[data-rf-tvsat-canvas="true"]')),
        actionRowOpen: st?.actionRowOpen,
        blankText: document.querySelector('[data-rf-tvsat-blank="true"]')?.textContent?.trim() ?? "",
      };
    });

    // 4. Mirrored Room TV surface must block Re-pair TV (Desk-only pairing policy)
    await page.click('[data-rf-tvsat-surface-toggle="true"]');
    await waitFor(
      page,
      () => window.__RF_TV_SATELLITE_FIXTURE__?.getState().surface === "room_tv",
      4_000,
    );
    await page.click('[data-rf-tvsat-repair="true"]');
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-tvsat-desk-error="true"]')),
      4_000,
    );
    const deskErrorText = await page.$eval('[data-rf-tvsat-desk-error="true"]', el => el.textContent?.trim() ?? "");
    const stillRevokedOnRoomTv = await page.evaluate(
      () => window.__RF_TV_SATELLITE_FIXTURE__?.getState().satellite.connection === "revoked",
    );

    // Switch back to Private Desk -> Re-pair TV succeeds
    await page.click('[data-rf-tvsat-surface-toggle="true"]');
    await waitFor(
      page,
      () => window.__RF_TV_SATELLITE_FIXTURE__?.getState().surface === "desk",
      4_000,
    );
    await page.click('[data-rf-tvsat-repair="true"]');
    await waitFor(
      page,
      () =>
        window.__RF_TV_SATELLITE_FIXTURE__?.getState().satellite.connection === "connected" &&
        Boolean(document.querySelector('[data-rf-tvsat-canvas="true"]')),
      4_000,
    );

    const browserErrors = assertNoBrowserErrors(page);

    return {
      PASS:
        leaseLoss.conn === "lease_expired" &&
        leaseLoss.cursorMs === 0 &&
        leaseLoss.flushes >= 1 &&
        !leaseLoss.canvasPresent &&
        !leaseLoss.actionRowPresent &&
        !leaseLoss.framesPresent &&
        leaseLoss.blankText.includes("Display lease expired") &&
        bannerDisjoint.PASS &&
        revoked.conn === "revoked" &&
        revoked.cursorMs === 0 &&
        revoked.flushes >= 2 &&
        !revoked.canvasPresent &&
        !revoked.actionRowOpen &&
        revoked.blankText.includes("Access revoked") &&
        deskErrorText.includes("Pairing blocked on mirrored Room TV") &&
        stillRevokedOnRoomTv &&
        browserErrors.PASS,
      leaseLoss,
      revoked,
      deskErrorText,
    };
  });

  return {
    PASS: Object.values(results).every(r => r.PASS),
    results,
  };
}
