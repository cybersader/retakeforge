#!/usr/bin/env bun
// Automated mobile portrait (390x844) and landscape (844x390) layout collision and clipping
// oracles across Phone Remote (?fixture=remote), Capture (?fixture=capture: Setup, Live Delay,
// Look-Back), and Library (?fixture=library: Gallery, Watch, Forge Queue/Details/Export).
import { createSectionRunner, navigate, standalone, waitFor, withBase } from "./lib/browser.mjs";
import {
  assertDisjointRects,
  assertNoBrowserErrors,
  assertNoInteractiveOverlaps,
  assertViewportMatrix,
  waitForSettledLayout,
} from "./lib/uiOracles.mjs";

const MOBILE_VIEWPORTS = [
  { name: "mobile-portrait", width: 390, height: 844 },
  { name: "mobile-landscape", width: 844, height: 390 },
];

if (import.meta.main) {
  if (process.env.BASE) {
    await standalone(responsiveLayoutOraclesTest);
  } else {
    await withBase(async base => {
      process.env.BASE = base;
      await standalone(responsiveLayoutOraclesTest);
    });
  }
}

async function clickButtonByText(page, label, selector = "button") {
  const clicked = await page.evaluate(
    (text, sel) => {
      const buttons = [...document.querySelectorAll(sel)];
      const match = buttons.find(b => !b.disabled && !b.closest("[inert]") && b.textContent?.trim() === text);
      if (!match) return false;
      match.click();
      return true;
    },
    label,
    selector,
  );
  if (!clicked) throw new Error(`Button not found or disabled: ${label} (${selector})`);
}

export async function responsiveLayoutOraclesTest(page, base) {
  const { results, run } = createSectionRunner(page, "responsive-layout-oracles-test");

  await run("remoteMobilePortraitAndLandscape", async () => {
    // 1. Standalone Phone Remote (?fixture=remote&chrome=0&view=phone)
    const phoneOnlyMatrix = await assertViewportMatrix(page, {
      cases: MOBILE_VIEWPORTS,
      prepare: async p => {
        await navigate(p, `${base}/?fixture=remote&chrome=0&view=phone`);
        await waitFor(
          p,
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
      },
      contain: [
        '[data-rf-remote-top="true"]',
        '[data-rf-remote-readout="true"]',
        '[data-rf-remote-rewind="true"]',
        '[data-rf-remote-play="true"]',
        '[data-rf-remote-live="true"]',
        '[data-rf-remote-save="true"]',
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

        const buttons = await assertDisjointRects(p, {
          targets: {
            rewind: '[data-rf-remote-rewind="true"]',
            play: '[data-rf-remote-play="true"]',
            live: '[data-rf-remote-live="true"]',
            save: '[data-rf-remote-save="true"]',
            receipt: '[data-rf-remote-receipt="true"]',
          },
          order: [
            ["rewind", "leftOf", "play"],
            ["play", "leftOf", "live"],
            ["save", "below", "play"],
            ["receipt", "below", "save"],
          ],
          contain: "viewport",
        });

        const overlaps = await assertNoInteractiveOverlaps(p, {
          root: '[data-rf-remote-panel="true"]',
        });

        // Trigger Save and verify receipt appears inside viewport with no collision
        await p.click('[data-rf-remote-save="true"]');
        await waitFor(
          p,
          () => document.querySelector('[data-rf-remote-receipt="true"]')?.textContent?.includes("Saved clip"),
          6_000,
        );
        const receiptVisible = await assertDisjointRects(p, {
          targets: {
            save: '[data-rf-remote-save="true"]',
            receipt: '[data-rf-remote-receipt="true"]',
          },
          order: [["receipt", "below", "save"]],
          contain: "viewport",
        });

        return {
          disjoint: disjoint.PASS && buttons.PASS && receiptVisible.PASS,
          checkedControls: overlaps.metrics.checkedElements,
        };
      },
    });

    // 2. Full Remote Sandbox (?fixture=remote with Mini-TV + Phone Remote + Demo pill)
    const sandboxMatrix = await assertViewportMatrix(page, {
      cases: MOBILE_VIEWPORTS,
      prepare: async p => {
        await navigate(p, `${base}/?fixture=remote`);
        await waitFor(
          p,
          () => {
            const st = window.__RF_REMOTE_FIXTURE__?.getState();
            return Boolean(
              st?.phone?.connection === "connected" &&
                st?.phone?.state?.can_control &&
                st?.phone?.state?.save_window,
            );
          },
          10_000,
        );
      },
      contain: [
        '[data-rf-remote-tv="true"]',
        '[data-rf-remote-panel="true"]',
        '[data-rf-remote-rewind="true"]',
        '[data-rf-remote-play="true"]',
        '[data-rf-remote-live="true"]',
        '[data-rf-remote-save="true"]',
        '[data-rf-remote-receipt="true"]',
        '[data-rf-remote-demo-pill="true"]',
      ],
      overflowRoots: ['[data-rf-remote-panel="true"]'],
      check: async (p, vp) => {
        const isPortrait = vp.height > vp.width;
        const layout = await assertDisjointRects(p, {
          targets: {
            tv: '[data-rf-remote-tv="true"]',
            phone: '[data-rf-remote-panel="true"]',
          },
          order: [isPortrait ? ["phone", "below", "tv"] : ["tv", "leftOf", "phone"]],
          contain: "viewport",
        });
        const overlaps = await assertNoInteractiveOverlaps(p, {
          root: '[data-rf-remote-fixture="true"]',
        });

        // Verify Save receipt stays clear of both Save button and Demo controls pill
        await p.click('[data-rf-remote-save="true"]');
        await waitFor(
          p,
          () => document.querySelector('[data-rf-remote-receipt="true"]')?.textContent?.includes("Saved clip"),
          6_000,
        );
        const receiptAndDemo = await assertDisjointRects(p, {
          targets: {
            save: '[data-rf-remote-save="true"]',
            receipt: '[data-rf-remote-receipt="true"]',
            demoPill: '[data-rf-remote-demo-pill="true"]',
          },
          contain: "viewport",
        });

        return {
          layout: layout.PASS,
          receiptAndDemo: receiptAndDemo.PASS,
          checkedControls: overlaps.metrics.checkedElements,
        };
      },
    });

    const browserErrors = assertNoBrowserErrors(page);

    return {
      PASS: phoneOnlyMatrix.PASS && sandboxMatrix.PASS && browserErrors.PASS,
      phoneOnlyCases: phoneOnlyMatrix.metrics.cases.length,
      sandboxCases: sandboxMatrix.metrics.cases.length,
    };
  });

  await run("captureMobilePortraitAndLandscape", async () => {
    // 1. Setup (?fixture=capture&chrome=0&surface=desk&state=setup)
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=setup`);
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-start-delay="true"]:not(:disabled)')),
      10_000,
    );

    const setupMatrix = await assertViewportMatrix(page, {
      cases: MOBILE_VIEWPORTS,
      contain: [".rf-cap-header h1", '[data-rf-start-delay="true"]'],
      overflowRoots: [".rf-capture-slate"],
      check: async p => {
        const overlaps = await assertNoInteractiveOverlaps(p, {
          root: "main.rf-capture",
        });
        const topClear = await assertDisjointRects(p, {
          targets: {
            topActions: ".rf-cap-top-actions",
            heading: ".rf-cap-header h1",
            startBtn: '[data-rf-start-delay="true"]',
          },
          optional: ["topActions"],
          contain: false,
        });
        return {
          topClear: topClear.PASS,
          checkedControls: overlaps.metrics.checkedElements,
        };
      },
    });

    // 2. Live Delay (?fixture=capture&chrome=0&surface=desk&state=live)
    const liveMatrix = await assertViewportMatrix(page, {
      cases: MOBILE_VIEWPORTS,
      prepare: async p => {
        await navigate(p, `${base}/?fixture=capture&chrome=0&surface=desk&state=live`);
        await waitFor(
          p,
          () =>
            Boolean(
              document.querySelector(".lb-badge")?.textContent?.includes("Live Delay") &&
                document.querySelector('[data-rf-stage-actions="true"]') &&
                document.querySelector('[data-rf-live-inset="true"]'),
            ),
          10_000,
        );
      },
      contain: [".lb-badge", '[data-rf-stage-actions="true"]', '[data-rf-live-inset="true"]', ".lb-dock"],
      overflowRoots: ["main.rf-capture"],
      check: async p => {
        // Keep HUD awake during check
        await p.mouse.move(10, 10);
        await waitFor(p, () => !document.querySelector(".lb-dock")?.hasAttribute("inert"), 4_000);
        await waitForSettledLayout(p, {
          selectors: [".lb-badge", '[data-rf-stage-actions="true"]', '[data-rf-live-inset="true"]', ".lb-dock"],
        });

        const liveDisjoint = await assertDisjointRects(p, {
          targets: {
            badge: ".lb-badge",
            actions: '[data-rf-stage-actions="true"]',
            inset: '[data-rf-live-inset="true"]',
            dock: ".lb-dock",
          },
          order: [
            ["inset", "below", "actions"],
            ["dock", "below", "inset"],
            ["dock", "below", "badge"],
          ],
          contain: "viewport",
        });
        const liveOverlaps = await assertNoInteractiveOverlaps(p, {
          root: "main.rf-capture",
        });

        // Hide live inset so both "Show live" and "Saved clips" appear in top-right actions
        await p.click(".rf-live-inset-hide");
        await waitFor(p, () => Boolean(document.querySelector('[data-rf-live-show="true"]')), 4_000);
        await waitForSettledLayout(p, { selectors: [".lb-badge", '[data-rf-stage-actions="true"]', ".lb-dock"] });

        const topBarWithShowLive = await assertDisjointRects(p, {
          targets: {
            badge: ".lb-badge",
            actions: '[data-rf-stage-actions="true"]',
            dock: ".lb-dock",
          },
          order: [
            ["dock", "below", "badge"],
            ["dock", "below", "actions"],
          ],
          contain: "viewport",
        });
        const showLiveOverlaps = await assertNoInteractiveOverlaps(p, {
          root: "main.rf-capture",
        });

        // Restore live inset for next viewport
        await p.click('[data-rf-live-show="true"]');
        await waitFor(p, () => Boolean(document.querySelector('[data-rf-live-inset="true"]')), 4_000);

        // Trigger Save 6s and verify receipt stays clear of badge, live inset, and dock
        await p.click(".lb-save");
        await waitFor(p, () => Boolean(document.querySelector(".rf-save-receipt")), 4_000);
        await waitForSettledLayout(p, { selectors: [".lb-badge", ".rf-save-receipt", ".lb-dock"] });
        const hasInsetDuringReceipt = await p.evaluate(() => Boolean(document.querySelector('[data-rf-live-inset="true"]')));
        const receiptDisjoint = await assertDisjointRects(p, {
          targets: {
            badge: ".lb-badge",
            receipt: ".rf-save-receipt",
            ...(hasInsetDuringReceipt ? { inset: '[data-rf-live-inset="true"]' } : {}),
            dock: ".lb-dock",
          },
          contain: "viewport",
        });

        return {
          liveDisjoint: liveDisjoint.PASS,
          topBarWithShowLive: topBarWithShowLive.PASS,
          receiptDisjoint: receiptDisjoint.PASS,
          checkedControls: Math.max(liveOverlaps.metrics.checkedElements, showLiveOverlaps.metrics.checkedElements),
        };
      },
    });

    // 3. Look-Back with filmstrip drawer open (?fixture=capture&chrome=0&surface=desk&state=lookback)
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=lookback&adjust=off`);
    await waitFor(
      page,
      () =>
        Boolean(
          document.querySelector('.lb-badge[data-mode="lookback"]') &&
            document.querySelector(".lb-drawer") &&
            !document.querySelector(".lb-drawer")?.hasAttribute("inert"),
        ),
      10_000,
    );

    const lookbackMatrix = await assertViewportMatrix(page, {
      cases: [...MOBILE_VIEWPORTS, { name: "compact-phone", width: 360, height: 800 }],
      contain: [".lb-badge", ".lb-drawer", ".lb-dock"],
      overflowRoots: ["main.rf-capture"],
      check: async p => {
        await p.mouse.move(10, 10);
        await waitFor(p, () => !document.querySelector(".lb-dock")?.hasAttribute("inert"), 4_000);
        await waitForSettledLayout(p, {
          selectors: [".lb-badge", ".lb-drawer", ".lb-dock"],
        });

        const hasInset = await p.evaluate(() => Boolean(document.querySelector('[data-rf-live-inset="true"]')));
        const lookbackDisjoint = await assertDisjointRects(p, {
          targets: {
            badge: ".lb-badge",
            actions: '[data-rf-stage-actions="true"]',
            ...(hasInset ? { inset: '[data-rf-live-inset="true"]' } : {}),
            drawer: ".lb-drawer",
            dock: ".lb-dock",
          },
          optional: ["actions"],
          order: [
            ["drawer", "below", "badge"],
            ["dock", "below", "drawer"],
            ...(hasInset ? [["drawer", "below", "inset"]] : []),
          ],
          contain: "viewport",
        });

        const overlaps = await assertNoInteractiveOverlaps(p, {
          root: "main.rf-capture",
        });

        // Also check top bar in Look-Back when both "Show live" and "Saved clips" are visible
        let lookbackShowLiveOk = true;
        if (hasInset) {
          await p.click(".rf-live-inset-hide");
          await waitFor(p, () => Boolean(document.querySelector('[data-rf-live-show="true"]')), 4_000);
          await waitForSettledLayout(p, { selectors: [".lb-badge", '[data-rf-stage-actions="true"]', ".lb-drawer"] });
          const topBarCheck = await assertDisjointRects(p, {
            targets: {
              badge: ".lb-badge",
              actions: '[data-rf-stage-actions="true"]',
              drawer: ".lb-drawer",
            },
            order: [
              ["drawer", "below", "badge"],
              ["drawer", "below", "actions"],
            ],
            contain: "viewport",
          });
          lookbackShowLiveOk = topBarCheck.PASS;
          await p.click('[data-rf-live-show="true"]');
          await waitFor(p, () => Boolean(document.querySelector('[data-rf-live-inset="true"]')), 4_000);
        }

        return {
          lookbackDisjoint: lookbackDisjoint.PASS,
          lookbackShowLiveOk,
          checkedControls: overlaps.metrics.checkedElements,
        };
      },
    });

    const browserErrors = assertNoBrowserErrors(page);

    return {
      PASS: setupMatrix.PASS && liveMatrix.PASS && lookbackMatrix.PASS && browserErrors.PASS,
      setupCases: setupMatrix.metrics.cases.length,
      liveCases: liveMatrix.metrics.cases.length,
      lookbackCases: lookbackMatrix.metrics.cases.length,
    };
  });

  await run("libraryMobilePortraitAndLandscape", async () => {
    // 1. Gallery (?fixture=library)
    await navigate(page, `${base}/?fixture=library`);
    await page.waitForSelector("button[data-take-id]", { timeout: 10_000 });

    const galleryMatrix = await assertViewportMatrix(page, {
      cases: MOBILE_VIEWPORTS,
      contain: ["header", 'input[aria-label="Search clips"]', '[role="group"][aria-label="Filter clips"]'],
      overflowRoots: ["main", "header"],
      check: async p => {
        const headerOverlaps = await assertNoInteractiveOverlaps(p, { root: "header" });
        const bodyOverlaps = await assertNoInteractiveOverlaps(p, { root: "main" });

        // Verify Packs and More popovers stay completely inside mobile viewport bounds
        await clickButtonByText(p, "Packs", "header button");
        await waitFor(p, () => Boolean(document.querySelector('input[role="switch"]')), 4_000);
        const packsPop = await assertDisjointRects(p, {
          targets: { switchEl: 'input[role="switch"]' },
          contain: "viewport",
        });
        await clickButtonByText(p, "Packs", "header button");
        await waitFor(p, () => !document.querySelector('input[role="switch"]'), 4_000);

        await p.click('[data-rf-library-more-trigger="true"]');
        await waitFor(p, () => Boolean(document.querySelector('[role="menu"]')), 4_000);
        const morePop = await assertDisjointRects(p, {
          targets: { menu: '[role="menu"]' },
          contain: "viewport",
        });
        await p.click('[data-rf-library-more-trigger="true"]');
        await waitFor(p, () => !document.querySelector('[role="menu"]'), 4_000);

        return {
          headerControls: headerOverlaps.metrics.checkedElements,
          bodyControls: bodyOverlaps.metrics.checkedElements,
          popoversInViewport: packsPop.PASS && morePop.PASS,
        };
      },
    });

    // 2. Watch mode (?fixture=library&mode=watch)
    await page.click("button[data-take-id]");
    await waitFor(page, () => Boolean(document.querySelector('[data-fr="library-header"]')), 8_000);

    const watchMatrix = await assertViewportMatrix(page, {
      cases: MOBILE_VIEWPORTS,
      contain: ['[data-fr="library-header"]', '[aria-label="Clip timeline"]', '[role="group"][aria-label="Playback"]'],
      overflowRoots: ["main", '[data-fr="library-header"]'],
      check: async p => {
        const headerOverlaps = await assertNoInteractiveOverlaps(p, { root: '[data-fr="library-header"]' });
        const playerOverlaps = await assertNoInteractiveOverlaps(p, { root: '[aria-label="Watch saved clips"]' });
        const headerAndStage = await assertDisjointRects(p, {
          targets: {
            header: '[data-fr="library-header"]',
            stage: '[aria-label="Watch saved clips"]',
          },
          order: [["stage", "below", "header"]],
          contain: false,
        });
        return {
          headerAndStage: headerAndStage.PASS,
          headerControls: headerOverlaps.metrics.checkedElements,
          playerControls: playerOverlaps.metrics.checkedElements,
        };
      },
    });

    // 3. Forge mode (Queue, Details, and Export tabs)
    await clickButtonByText(page, "Forge");
    await waitFor(
      page,
      () => Boolean(document.querySelector('[role="tablist"][aria-label="Inspector sections"]')),
      8_000,
    );

    const forgeMatrix = await assertViewportMatrix(page, {
      cases: MOBILE_VIEWPORTS,
      contain: [
        '[data-fr="library-header"]',
        '[aria-label="Clip timeline"]',
        '[role="group"][aria-label="Playback"]',
        '[role="tablist"][aria-label="Inspector sections"]',
      ],
      overflowRoots: ["main", '[data-fr="library-header"]', '[aria-label="Forge inspector"]'],
      check: async p => {
        const headerOverlaps = await assertNoInteractiveOverlaps(p, { root: '[data-fr="library-header"]' });
        const playerOverlaps = await assertNoInteractiveOverlaps(p, {
          root: '[aria-label="Watch saved clips"]',
          exclude: ['button[aria-label="Trim In handle"]', 'button[aria-label="Trim Out handle"]'],
        });

        // Verify Forge header Packs popover stays inside viewport bounds on mobile
        await clickButtonByText(p, "Packs", '[data-fr="library-header"] button');
        await waitFor(p, () => Boolean(document.querySelector('input[role="switch"]')), 4_000);
        const forgePacksPop = await assertDisjointRects(p, {
          targets: { switchEl: 'input[role="switch"]' },
          contain: "viewport",
        });
        await clickButtonByText(p, "Packs", '[data-fr="library-header"] button');
        await waitFor(p, () => !document.querySelector('input[role="switch"]'), 4_000);

        const tabCounts = {};
        for (const tabLabel of ["Queue", "Details", "Export"]) {
          await clickButtonByText(p, tabLabel, '[role="tab"]');
          await waitFor(
            p,
            label => {
              const tabs = [...document.querySelectorAll('[role="tab"]')];
              const match = tabs.find(el => el.textContent?.trim() === label);
              return match?.getAttribute("aria-selected") === "true";
            },
            4_000,
            tabLabel,
          );
          await waitForSettledLayout(p, { selectors: ['[aria-label="Forge inspector"]'] });
          const inspectorOverlaps = await assertNoInteractiveOverlaps(p, {
            root: '[aria-label="Forge inspector"]',
          });
          tabCounts[tabLabel] = inspectorOverlaps.metrics.checkedElements;
        }

        // Also check prepared export controls inside Export tab do not collide on mobile
        await clickButtonByText(p, "Export", '[aria-label="Watch saved clips"] button');
        await waitFor(
          p,
          () => [...document.querySelectorAll("button")].some(b => b.textContent?.trim() === "Confirm export"),
          4_000,
        );
        await waitForSettledLayout(p, { selectors: ['[aria-label="Forge inspector"]'] });
        const preparedExportOverlaps = await assertNoInteractiveOverlaps(p, {
          root: '[aria-label="Forge inspector"]',
        });
        await clickButtonByText(p, "Cancel", '[aria-label="Forge inspector"] button');
        await waitFor(
          p,
          () => ![...document.querySelectorAll("button")].some(b => b.textContent?.trim() === "Confirm export"),
          4_000,
        );

        // Return to Queue tab before next viewport
        await clickButtonByText(p, "Queue", '[role="tab"]');

        return {
          headerControls: headerOverlaps.metrics.checkedElements,
          playerControls: playerOverlaps.metrics.checkedElements,
          forgePacksInViewport: forgePacksPop.PASS,
          tabCounts,
          preparedExportControls: preparedExportOverlaps.metrics.checkedElements,
        };
      },
    });

    const browserErrors = assertNoBrowserErrors(page);

    return {
      PASS: galleryMatrix.PASS && watchMatrix.PASS && forgeMatrix.PASS && browserErrors.PASS,
      galleryCases: galleryMatrix.metrics.cases.length,
      watchCases: watchMatrix.metrics.cases.length,
      forgeCases: forgeMatrix.metrics.cases.length,
    };
  });

  return {
    PASS: Object.values(results).every(r => r.PASS),
    results,
  };
}
