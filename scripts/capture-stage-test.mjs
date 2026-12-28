#!/usr/bin/env bun
// Deterministic browser coverage for Sprint 2D Capture UI (DelayStage, CameraSetup,
// LookBackOverlay, SaveControl, SaveReceipt) over the real production state machine,
// powered by shared stability, motion, geometry, a11y, theme, and privacy oracles.
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { createSectionRunner, navigate, standalone, waitFor, withBase } from "./lib/browser.mjs";
import {
  assertAccessibleNames,
  assertDisjointRects,
  assertFocusSurvival,
  assertMediaOverlayContrast,
  assertMonotonicRuler,
  assertNoLayoutJitter,
  assertRoomTvPrivacyIsolation,
  assertTabularNumerals,
  assertThemeMediaInvariance,
  assertViewportMatrix,
  assertZeroNestedBorders,
  installFilmstripProbe,
  waitForSettledLayout,
} from "./lib/uiOracles.mjs";

const shotsDir = process.env.CAPTURE_SHOTS_DIR || "";
if (shotsDir) mkdirSync(shotsDir, { recursive: true });
async function snap(page, name) {
  if (!shotsDir) return;
  await page.screenshot({ path: join(shotsDir, name) });
}

if (import.meta.main) await withBase(async base => {
  process.env.BASE = base;
  await standalone(process.argv[2] === "back" ? backAndStartAgainTest : captureStageTest);
});

async function clickButtonByText(page, matchText) {
  const clicked = await page.evaluate(text => {
    const buttons = [...document.querySelectorAll("button")];
    const match = buttons.find(b => !b.disabled && !b.closest("[inert]") && b.textContent?.trim() === text);
    if (!match) return false;
    match.click();
    return true;
  }, matchText);
  if (!clicked) throw new Error(`Button not found or disabled: ${matchText}`);
}

/** One movement has to bring the controls back. Give them a moment to appear, as a person would. */
async function moveThenClick(page, text) {
  await page.mouse.move(400, 300); await page.mouse.move(420, 310);
  await waitFor(page, wanted => [...document.querySelectorAll("button")]
    .some(b => !b.disabled && !b.closest("[inert]") && b.textContent?.trim() === wanted), 2_000, text);
  await clickButtonByText(page, text);
}

async function readSaveAudit(page) {
  return page.evaluate(() => {
    const state = window.__RF_CAPTURE_FIXTURE__?.getState();
    const log = window.__RF_CAPTURE_FIXTURE__?.getLog() ?? [];
    const saveEntries = log.filter(e => String(e.category ?? "").startsWith("save."));
    return {
      savedCount: state?.savedCount ?? 0,
      saveLogCount: saveEntries.length,
      saveCategories: saveEntries.map(e => e.category),
    };
  });
}

/** Sections about saving, stopping and coming back. They run as a scenario of their own, so that both stay within
 * the time limit for one scenario. A section that is not named here runs with the others. */
const comingBack = new Set(["saveDurableAndOpenReceipt", "aSaveConfirmedWhileTheClipsAreOpenIsInTheList",
  "aBusySaveEndsWhenLiveDelayIsStoppedAndStartedAgain", "signalLostAndDeskLibraryRevocation",
  "liveDelayReturnsAfterRepeatedPlayerFailures", "startsAgainAfterSleep", "keepsTheScreenOnOnlyWhileItRuns",
  "warmDeskReviewReturn"]);
export const captureScreensTest = (page, base) => captureStageTest(page, base, "capture-stage-test", name => !comingBack.has(name));
export const captureComingBackTest = (page, base) => captureStageTest(page, base, "capture-coming-back", name => comingBack.has(name));

export async function captureStageTest(page, base, title = "capture-stage-test", wanted = () => true) {
  const { results, run: section } = createSectionRunner(page, title);
  const run = async (name, fn) => { if (wanted(name)) await section(name, fn); };

  await run("deskSetupAndStrictRoomTv", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=setup`);
    await waitFor(page, () => document.body.innerText.includes("Saved clips (4)"));
    await waitForSettledLayout(page, { selectors: ["main.rf-capture"] });
    await snap(page, "01-setup-desk-1440.png");

    const desk = await page.evaluate(() => ({
      heading: document.querySelector("h1")?.textContent?.trim(),
      cameraLine: document.querySelector("[data-rf-camera-line]")?.textContent,
      quiet: !document.querySelector("main select, [data-rf-camera-check]"),
      hasStart12: !!document.querySelector('[data-rf-delay-ms="12000"]'),
      hasStart45: !!document.querySelector('[data-rf-delay-ms="45000"]'),
      hasReview: document.body.innerText.includes("Saved clips (4)"),
      noDiving: !/\b105B\b|Diving Forge|By dive/i.test(document.body.innerText),
      overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
    }));

    const deskA11y = await assertAccessibleNames(page, { root: "main.rf-capture" });
    const deskBorders = await assertZeroNestedBorders(page, { root: "main.rf-capture" });

    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=tv&state=setup`);
    await waitFor(page, () => {
      const start = document.querySelector('[data-rf-start-delay="true"]');
      const log = window.__RF_CAPTURE_FIXTURE__?.getLog() ?? [];
      const blocked = log.some(e => e.category === "review.blocked");
      return Boolean(start && !start.disabled && blocked);
    }, 10_000);
    await waitForSettledLayout(page, { selectors: ["main.rf-capture"] });

    const roomTv = await page.evaluate(() => ({
      heading: document.querySelector("h1")?.textContent?.trim(),
      cameraLine: document.querySelector("[data-rf-camera-line]")?.textContent,
      canChange: document.querySelector("[data-rf-change-camera]")?.disabled === false,
      hasStart12: !!document.querySelector('[data-rf-delay-ms="12000"]'),
      overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
    }));
    const roomTvPrivacy = await assertRoomTvPrivacyIsolation(page);

    return {
      PASS:
        desk.heading === "This screen shows the camera 12 seconds late" &&
        desk.cameraLine === "Studio Camera A, without sound" && desk.quiet &&
        roomTv.cameraLine === desk.cameraLine && roomTv.canChange &&
        desk.hasStart12 &&
        desk.hasStart45 &&
        desk.hasReview &&
        desk.noDiving &&
        desk.overflowX === 0 &&
        deskA11y.PASS &&
        deskBorders.PASS &&
        roomTv.heading === "This screen shows the camera 12 seconds late" &&
        roomTv.hasStart12 &&
        roomTv.overflowX === 0 &&
        roomTvPrivacy.PASS,
      desk,
      roomTv,
      roomTvPrivacy: roomTvPrivacy.metrics,
    };
  });

  await run("circularBufferingRing", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=buffering&startView=ring`);
    await waitFor(page, () => {
      const bar = document.querySelector('[role="progressbar"]');
      return !!bar && bar.getAttribute("aria-valuemax") === "23";
    }, 10_000);

    const before = await page.evaluate(() => {
      const bar = document.querySelector('[role="progressbar"]');
      const svg = bar?.querySelector("svg");
      const circles = svg?.querySelectorAll("circle").length ?? 0;
      return {
        label: bar?.getAttribute("aria-label"),
        max: Number(bar?.getAttribute("aria-valuemax")),
        now: Number(bar?.getAttribute("aria-valuenow")),
        valuetext: bar?.getAttribute("aria-valuetext"),
        circles,
        hasRingReadout: !!document.querySelector(".rf-ring-readout strong"),
        hasStop: [...document.querySelectorAll("button")].some(b => b.textContent?.trim() === "Stop"),
      };
    });

    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__?.advance(3000));
    await page.waitForFunction(
      prev => {
        const bar = document.querySelector('[role="progressbar"]');
        return !!bar && Number(bar.getAttribute("aria-valuenow")) > prev;
      },
      { timeout: 6_000 },
      before.now,
    );
    await snap(page, "02-buffering-ring-1440.png");

    const afterNow = await page.evaluate(() =>
      Number(document.querySelector('[role="progressbar"]')?.getAttribute("aria-valuenow") ?? -1),
    );

    return {
      PASS:
        before.label === "Buffering delayed video" &&
        before.max === 23 &&
        before.circles === 2 &&
        before.hasRingReadout &&
        before.hasStop &&
        afterNow > before.now,
      before,
      afterNow,
    };
  });

  await run("liveDelayLookBackAndFrames", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=live&adjust=off`);
    await waitFor(page, () => document.querySelector(".lb-badge")?.textContent?.includes("Live Delay 12s"), 10_000);
    await waitForSettledLayout(page, { selectors: [".lb-badge", ".lb-dock"] });
    await snap(page, "03-live-delay-1440.png");

    const beforeSave = await readSaveAudit(page);

    // Media-plane theme + style invariance across dark/light + forge/carbon/slate/paper/contrast
    const themeOracle = await assertThemeMediaInvariance(page, {
      surfaces: {
        mainBg: { selector: "main.rf-capture", property: "backgroundColor" },
        badgeBg: { selector: ".lb-badge", property: "backgroundColor" },
        playRadius: { selector: ".lb .lb-play", property: "borderRadius" },
      },
    });
    const contrastOracle = await assertMediaOverlayContrast(page, {
      selectors: [".lb-badge", ".lb-dock"],
    });
    const tabularOracle = await assertTabularNumerals(page, { root: "main.rf-capture" });
    const a11yOracle = await assertAccessibleNames(page, { root: "main.rf-capture" });
    const hasFrameStep = await page.evaluate(() => /(?:^|[\s(])[-+]1f(?:$|[\s)])/i.test(document.body.innerText));

    // Dragging across open video must stay in Live Delay (no accidental scrub out of live)
    await page.mouse.move(720, 400);
    await page.mouse.down();
    await page.mouse.move(540, 400, { steps: 6 });
    await page.mouse.up();
    await new Promise(r => setTimeout(r, 200));
    const stayedLiveOnStageDrag = await page.evaluate(() =>
      !!document.querySelector(".lb-badge")?.textContent?.includes("Live Delay 12s"),
    );

    // Click -10s -> Look-Back + Frames drawer
    await clickButtonByText(page, "-10s");
    await waitFor(page, () => {
      const badge = document.querySelector(".lb-badge")?.textContent ?? "";
      const drawer = document.querySelector("#delay-frames");
      return badge.includes("Look-Back") && / s back$/.test(document.querySelector(".lb-where")?.textContent ?? "") && drawer && !drawer.hasAttribute("inert");
    }, 10_000);

    await clickButtonByText(page, "0.5x");
    await waitFor(page, () => {
      const btn = [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "0.5x");
      return btn?.getAttribute("aria-pressed") === "true";
    });
    await snap(page, "04-lookback-frames-1440.png");

    const afterLookBackSave = await readSaveAudit(page);
    const lookback = await page.evaluate(() => {
      const drawer = document.querySelector("#delay-frames");
      const canvas = drawer?.querySelector("canvas");
      const lamp = document.querySelector(".lb-badge .lb-lamp");
      return {
        badgeText: document.querySelector(".lb-badge")?.textContent?.trim(),
        hollowLamp: !!lamp?.classList.contains("replay"),
        drawerOpen: !!drawer && !drawer.hasAttribute("inert"),
        canvasWidth: canvas?.width ?? 0,
        canvasHeight: canvas?.height ?? 0,
      };
    });

    // Click Live -> returns cleanly to Live Delay and tucks Frames
    await clickButtonByText(page, "Live");
    await waitFor(page, () => {
      const badge = document.querySelector(".lb-badge")?.textContent ?? "";
      const drawer = document.querySelector("#delay-frames");
      return badge.includes("Live Delay 12s") && !!drawer?.hasAttribute("inert");
    }, 10_000);

    const tuckedCanvas = await page.evaluate(() => {
      const canvas = document.querySelector("#delay-frames canvas");
      return { width: canvas?.width ?? -1, height: canvas?.height ?? -1 };
    });
    const afterReturnSave = await readSaveAudit(page);

    return {
      PASS:
        themeOracle.PASS &&
        contrastOracle.PASS &&
        tabularOracle.PASS &&
        a11yOracle.PASS &&
        !hasFrameStep &&
        stayedLiveOnStageDrag &&
        lookback.hollowLamp &&
        lookback.drawerOpen &&
        lookback.canvasWidth > 0 &&
        lookback.canvasHeight > 0 &&
        afterLookBackSave.savedCount === beforeSave.savedCount &&
        afterLookBackSave.saveLogCount === beforeSave.saveLogCount &&
        afterReturnSave.savedCount === beforeSave.savedCount &&
        afterReturnSave.saveLogCount === beforeSave.saveLogCount &&
        tuckedCanvas.width === 0 &&
        tuckedCanvas.height === 0,
      theme: themeOracle.metrics,
      contrast: contrastOracle.metrics,
      lookback,
      tuckedCanvas,
      saveAudit: { beforeSave, afterLookBackSave, afterReturnSave },
    };
  });

  await run("lookBackDockStability", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=live&adjust=off`);
    await waitFor(
      page,
      () =>
        document.querySelector(".lb-badge")?.textContent?.includes("Live Delay 12s") &&
        !document.querySelector(".lb-dock")?.hasAttribute("inert") &&
        [...document.querySelectorAll(".lb-dock button")].some(b => b.textContent?.trim() === "Save 6s"),
      10_000,
    );

    const beforeSave = await readSaveAudit(page);
    const beforeRunId = await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__?.getState().activeCaptureRunId ?? null);

    // Stationary dock controls must not jump when entering Look-Back via J, changing speed, pausing, or toggling Frames
    const dockTargets = {
      dock: ".lb-dock",
      play: ".lb-dock .lb-play",
      rates: ".lb-dock .lb-rates",
      live: ".lb-dock .lb-live",
      framesBtn: '.lb-dock button[aria-controls="delay-frames"]',
      saveSlot: ".lb-dock .lb-save-slot",
    };

    const enterJitter = await assertNoLayoutJitter(page, {
      targets: dockTargets,
      requireSameNode: ["dock", "play", "rates", "live", "framesBtn", "saveSlot"],
      frames: 12,
      tolerancePx: 1,
      action: async p => {
        await p.evaluate(() => document.querySelector('.lb-dock button[aria-controls="delay-frames"]')?.focus());
        await p.keyboard.press("KeyJ");
      },
      ready: () => {
        const badge = document.querySelector(".lb-badge")?.textContent ?? "";
        const drawer = document.querySelector("#delay-frames");
        return badge.includes("Look-Back") && !!drawer && !drawer.hasAttribute("inert");
      },
    });

    const drawerDisjoint = await assertDisjointRects(page, {
      targets: {
        badge: ".lb-badge",
        drawer: "#delay-frames",
        dock: ".lb-dock",
      },
      order: [["drawer", "above", "dock"]],
      contain: "viewport",
    });

    // Needle centered inside the filmstrip drawer within 1px
    const needleCentered = await page.evaluate(() => {
      const drawer = document.querySelector("#delay-frames")?.getBoundingClientRect();
      const needle = document.querySelector("#delay-frames .lb-needle")?.getBoundingClientRect();
      if (!drawer || !needle) return { ok: false };
      const drawerMid = drawer.left + drawer.width / 2;
      const needleMid = needle.left + needle.width / 2;
      return { ok: Math.abs(drawerMid - needleMid) <= 1.5, deltaPx: Number(Math.abs(drawerMid - needleMid).toFixed(2)) };
    });

    // Speed 0.5x -> Pause -> Play -> Frames toggle must not shift dock controls or drop focus into inert
    const speedJitter = await assertNoLayoutJitter(page, {
      targets: dockTargets,
      requireSameNode: ["dock", "play", "rates", "live", "framesBtn", "saveSlot"],
      frames: 10,
      tolerancePx: 1,
      action: async p => {
        await clickButtonByText(p, "0.5x");
        await clickButtonByText(p, "1x");
        await p.click(".lb-dock .lb-play");
        await p.click(".lb-dock .lb-play");
      },
    });

    const focusToggle = await assertFocusSurvival(
      page,
      async p => {
        await p.keyboard.press("Space");
      },
      {
        focusSelector: '.lb-dock button[aria-controls="delay-frames"]',
        expectReturnTo: '.lb-dock button[aria-controls="delay-frames"]',
      },
    );

    // Reopen Frames and check multi-viewport matrix (1440 / 728 / 390 / 360) with Look-Back + Frames active
    await waitFor(page, () => !!document.querySelector("#delay-frames")?.hasAttribute("inert"), 6_000);
    await clickButtonByText(page, "Frames");
    await waitFor(page, () => !document.querySelector("#delay-frames")?.hasAttribute("inert"), 6_000);

    const matrix = await assertViewportMatrix(page, {
      overflowRoots: [".lb-dock"],
      contain: [".lb-badge", ".lb-dock", "#delay-frames", ".lb .lb-save"],
      check: async p => {
        const targets = { badge: ".lb-badge", drawer: "#delay-frames", dock: ".lb-dock" };
        if (await p.evaluate(() => !!document.querySelector(".rf-stage-actions"))) {
          targets.actions = ".rf-stage-actions";
        }
        const res = await assertDisjointRects(p, {
          targets,
          order: [["drawer", "above", "dock"]],
          contain: "viewport",
        });
        return res.metrics;
      },
    });

    const borders = await assertZeroNestedBorders(page, { root: "main.rf-capture" });

    // Return Live: drawer becomes inert, canvas backing dims return to 0, same capture run, zero Save
    await clickButtonByText(page, "Live");
    await waitFor(
      page,
      () =>
        document.querySelector(".lb-badge")?.textContent?.includes("Live Delay 12s") &&
        !!document.querySelector("#delay-frames")?.hasAttribute("inert"),
      10_000,
    );
    const afterReturn = await page.evaluate(() => {
      const canvas = document.querySelector("#delay-frames canvas");
      return {
        runId: window.__RF_CAPTURE_FIXTURE__?.getState().activeCaptureRunId ?? null,
        canvasW: canvas?.width ?? -1,
        canvasH: canvas?.height ?? -1,
      };
    });
    const afterSave = await readSaveAudit(page);

    return {
      PASS:
        enterJitter.PASS &&
        drawerDisjoint.PASS &&
        needleCentered.ok &&
        speedJitter.PASS &&
        focusToggle.PASS &&
        matrix.PASS &&
        borders.PASS &&
        afterReturn.runId === beforeRunId &&
        afterReturn.canvasW === 0 &&
        afterReturn.canvasH === 0 &&
        afterSave.savedCount === beforeSave.savedCount &&
        afterSave.saveLogCount === beforeSave.saveLogCount,
      enterJitter: enterJitter.metrics,
      speedJitter: speedJitter.metrics,
      needleCentered,
      matrixCases: matrix.metrics.cases.length,
      afterReturn,
      saveAudit: { beforeSave, afterSave },
    };
  });

  await run("filmstripMotionContinuity", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=live&adjust=off`);
    await waitFor(
      page,
      () =>
        document.querySelector(".lb-badge")?.textContent?.includes("Live Delay 12s") &&
        !document.querySelector(".lb-dock")?.hasAttribute("inert"),
      10_000,
    );
    const beforeSave = await readSaveAudit(page);

    // Install scoped probe on the filmstrip canvas BEFORE opening Frames
    const probe = await installFilmstripProbe(page);
    try {
      // (1) Open Frames directly in Live Delay
      await clickButtonByText(page, "Frames");
      await waitFor(page, () => {
        const drawer = document.querySelector("#delay-frames");
        const canvas = drawer?.querySelector("canvas");
        return !!drawer && !drawer.hasAttribute("inert") && (canvas?.width ?? 0) > 0;
      }, 6_000);
      await waitForSettledLayout(page, { selectors: ["#delay-frames"] });

      // Live Delay stationary ruler must hold within <= 2px (previously wiggled 4-5px on 250ms steps)
      const liveRuler = await assertMonotonicRuler(page, {
        probe,
        mode: "live",
        minFrames: 18,
        minSpanMs: 650,
        stationaryTolPx: 2,
      });

      // (2) Enter Look-Back via J (1x playback)
      await page.keyboard.press("KeyJ");
      await waitFor(page, () => document.querySelector(".lb-badge")?.textContent?.includes("Look-Back"), 10_000);
      await waitForSettledLayout(page, { selectors: ["#delay-frames"] });
      // Allow initial 10s rewind glide (~350ms) to converge before steady-state sampling
      await waitFor(page, () => {
        const frames = window.__rfStripProbe?.frames ?? [];
        if (frames.length < 25) return false;
        const a = frames[frames.length - 1];
        const b = frames[frames.length - 4];
        const la = a.labels[0];
        const lb = b.labels.find(l => l.text === la?.text);
        return Boolean(la && lb && Math.abs(la.x - lb.x) < 2.5);
      }, 5_000);

      const lookback1x = await assertMonotonicRuler(page, {
        probe,
        mode: "lookback-1x",
        minFrames: 18,
        minSpanMs: 650,
        stationaryTolPx: 2,
      });

      // (3) 0.5x slow-motion: ruler advances right smoothly without reversals, tiles still move left
      await clickButtonByText(page, "0.5x");
      await waitFor(page, () => {
        const btn = [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "0.5x");
        return btn?.getAttribute("aria-pressed") === "true";
      });
      const lookbackHalf = await assertMonotonicRuler(page, {
        probe,
        mode: "lookback-0.5x",
        minFrames: 20,
        minSpanMs: 800,
        reversalTolPx: 2.5,
        minDisplacementPx: 3,
      });

      // (4) Paused: ruler continues moving right as ingest wall advances; source tiles hold steady
      await page.click(".lb-dock .lb-play");
      await waitFor(page, () => document.querySelector(".lb-dock .lb-play")?.getAttribute("aria-label") === "Play", 6_000);
      const lookbackPaused = await assertMonotonicRuler(page, {
        probe,
        mode: "paused",
        minFrames: 20,
        minSpanMs: 800,
        reversalTolPx: 2.5,
        minDisplacementPx: 4,
      });

      // Return Live and confirm cleanup + zero accidental Save
      await clickButtonByText(page, "Live");
      await waitFor(
        page,
        () =>
          document.querySelector(".lb-badge")?.textContent?.includes("Live Delay 12s") &&
          !!document.querySelector("#delay-frames")?.hasAttribute("inert"),
        10_000,
      );
      const afterSave = await readSaveAudit(page);
      const tucked = await page.evaluate(() => {
        const canvas = document.querySelector("#delay-frames canvas");
        return { width: canvas?.width ?? -1, height: canvas?.height ?? -1 };
      });

      return {
        PASS:
          liveRuler.PASS &&
          lookback1x.PASS &&
          lookbackHalf.PASS &&
          lookbackPaused.PASS &&
          tucked.width === 0 &&
          tucked.height === 0 &&
          afterSave.savedCount === beforeSave.savedCount &&
          afterSave.saveLogCount === beforeSave.saveLogCount,
        liveRuler: liveRuler.metrics,
        lookback1x: lookback1x.metrics,
        lookbackHalf: lookbackHalf.metrics,
        lookbackPaused: lookbackPaused.metrics,
        tucked,
        saveAudit: { beforeSave, afterSave },
      };
    } finally {
      await probe.restore();
    }
  });

  await run("saveDurableAndOpenReceipt", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=live`);
    await waitFor(page, () => [...document.querySelectorAll("button")].some(b => b.textContent?.trim() === "Save 6s"), 10_000);

    const beforeCount = await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__?.getState().savedCount ?? 0);
    await clickButtonByText(page, "Save 6s");
    await waitFor(page, () => document.querySelector(".rf-save-receipt")?.textContent?.includes("Saved clip"), 10_000);
    const afterSaveCount = await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__?.getState().savedCount ?? 0);

    // Wait for auto-dismiss (3000 ms, during which the 2600 ms dock auto-hide tucks the dock)
    await waitFor(page, () => !document.querySelector(".rf-save-receipt"), 6_000);
    // Wake the tucked dock with deterministic pointer motion
    await page.mouse.move(0, 0);
    await page.mouse.move(720, 450);
    await waitFor(page, () => {
      const btn = [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Save 6s");
      return !!btn && !btn.disabled && !btn.closest("[inert]");
    }, 6_000);
    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__?.setSaveMode("unconfirmed"));
    await clickButtonByText(page, "Save 6s");
    await waitFor(page, () => document.querySelector(".rf-save-receipt")?.textContent?.includes("Checking if the clip was saved"), 10_000);

    const retryVisible = await page.evaluate(() => {
      const receipt = document.querySelector(".rf-save-receipt");
      const saveBtn = document.querySelector(".lb-save");
      return {
        text: receipt?.textContent?.trim(),
        needsAPerson: !!receipt?.querySelector("button"),
        saveOffWhileChecking: !!saveBtn && (saveBtn.disabled || saveBtn.getAttribute("aria-disabled") === "true"),
      };
    });

    // Nobody presses anything. The same Save ends by itself.
    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__?.setSaveMode("ok"));
    await waitFor(page, () => document.querySelector(".rf-save-receipt")?.textContent?.includes("Saved clip"), 10_000);
    const afterRetryCount = await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__?.getState().savedCount ?? 0);

    return {
      PASS:
        afterSaveCount === beforeCount + 1 &&
        retryVisible.saveOffWhileChecking && !retryVisible.needsAPerson &&
        afterRetryCount === beforeCount + 2,
      beforeCount,
      afterSaveCount,
      retryVisible,
      afterRetryCount,
    };
  });

  await run("aSaveConfirmedWhileTheClipsAreOpenIsInTheList", async () => {
    const fixture = (name, value) => page.evaluate((n, v) => window.__RF_CAPTURE_FIXTURE__[n](v), name, value);
    const receipt = text => waitFor(page, t => document.querySelector(".rf-save-receipt")?.textContent?.includes(t), 8_000, text);
    await page.setViewport({ width: 1440, height: 900 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=live`);
    await waitFor(page, () => document.querySelector(".lb-badge")?.textContent?.includes("Live Delay 12s"), 10_000);
    await fixture("setSaveMode", "unconfirmed");
    await moveThenClick(page, "Save 6s");
    await receipt("Checking if the clip was saved");
    await fixture("setSignalLost", true);
    await waitFor(page, () => document.body.innerText.includes("Video disconnected. Reconnecting"), 10_000);
    await clickButtonByText(page, "Stop");
    await waitFor(page, () => document.body.innerText.includes("Saved clips (4)"), 10_000);
    await clickButtonByText(page, "Saved clips (4)");
    const clips = n => waitFor(page, want => document.querySelectorAll("button[data-take-id]").length === want &&
      !!document.querySelector('button[data-take-id][aria-current="true"]'), 10_000, n);
    const watched = () => page.evaluate(() => document.querySelector('button[data-take-id][aria-current="true"]').dataset.takeId);
    await clips(4); const before = await watched();
    await fixture("setSaveMode", "ok");
    await clips(5); const after = await watched();
    // The message about that Save ends while the clips are open, so it does not come up on the way back.
    await page.evaluate(() => new Promise(done => setTimeout(done, 3300)));
    await clickButtonByText(page, "Back to camera");
    await waitFor(page, () => !!document.querySelector("main.rf-capture"), 10_000);
    const old = await page.evaluate(() => document.querySelector(".rf-save-receipt")?.textContent ?? "");
    return { PASS: before === after && old === "", before, after, old };
  });

  await run("aBusySaveEndsWhenLiveDelayIsStoppedAndStartedAgain", async () => {
    const fixture = (name, value) => page.evaluate((n, v) => window.__RF_CAPTURE_FIXTURE__[n](v), name, value);
    const receipt = () => page.evaluate(() => document.querySelector(".rf-save-receipt")?.textContent ?? "");
    await page.setViewport({ width: 1440, height: 900 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=live`);
    await waitFor(page, () => document.querySelector(".lb-badge")?.textContent?.includes("Live Delay 12s"), 10_000);
    await fixture("setSaveMode", "busy");
    await moveThenClick(page, "Save 6s");
    // The first questions come quickly. After the sixth, Replay waits three seconds each time.
    const asked = n => waitFor(page, n => window.__RF_CAPTURE_FIXTURE__.getLog().filter(e => e.category === "save.rejected").length >= n, 15_000, n);
    await asked(5);
    await fixture("setSignalLost", true);
    await waitFor(page, () => document.body.innerText.includes("Video disconnected. Reconnecting"), 10_000);
    await asked(6);
    await page.evaluate(async () => {
      const press = async find => {
        const until = performance.now() + 5000;
        let b;
        while (!(b = find()) || b.disabled) {
          if (performance.now() > until) throw new Error(`No button for ${find}`);
          await new Promise(r => setTimeout(r, 10));
        }
        b.click();
      };
      const named = text => () => [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === text);
      await press(named("Stop"));
      window.__RF_CAPTURE_FIXTURE__.setSignalLost(false);
      await press(named("Start again"));
      await press(() => document.querySelector("[data-rf-start-delay]"));
    });
    await waitFor(page, () => document.body.innerText.includes("The delayed video starts in about"), 5_000);
    const atOnce = await receipt();
    await page.evaluate(() => new Promise(done => setTimeout(done, 4000)));
    const later = await receipt();
    const ended = t => t.includes("Nothing was saved") || t.includes("not saved");
    return { PASS: ended(atOnce) && !later.includes("Still"), atOnce, later };
  });

  await run("signalLostAndDeskLibraryRevocation", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=live`);
    await waitFor(page, () => document.querySelector(".lb-badge")?.textContent?.includes("Live Delay 12s"), 10_000);

    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__?.setSignalLost(true));
    await waitFor(page, () => document.body.innerText.includes("Video disconnected. Reconnecting"), 10_000);
    const lost = await page.evaluate(() => ({
      hasSwitch: [...document.querySelectorAll("button")].some(b => b.textContent?.trim() === "Change camera"),
      hasRing: !!document.querySelector(".rf-ring--indeterminate"),
    }));

    // Return to setup via Change camera, open Library, verify cold-open posters, then revoke via Room TV switch
    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__?.setSignalLost(false));
    await clickButtonByText(page, "Change camera");
    await waitFor(page, () => document.body.innerText.includes("Saved clips (4)"), 10_000);
    await clickButtonByText(page, "Saved clips (4)");
    await waitFor(
      page,
      () => document.querySelectorAll('button[data-take-id] img[src^="data:image/jpeg;base64,"]').length === 4,
      10_000,
    );

    // Flip to Room TV mid-Library -> live privacy revocation
    const requestsBeforeRevoke = await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__?.getState().liveStillRequests ?? 0);
    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__?.setSurface("room_tv", { remount: false }));
    await waitFor(page, () => document.body.innerText.includes("Review closed. A private, idle display is required."), 10_000);
    const revokedPrivacy = await assertRoomTvPrivacyIsolation(page, { maxLiveStillRequests: requestsBeforeRevoke });

    return {
      PASS: lost.hasSwitch && lost.hasRing && revokedPrivacy.PASS,
      lost,
      revokedPrivacy: revokedPrivacy.metrics,
    };
  });

  await run("liveDelayReturnsAfterRepeatedPlayerFailures", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=room_tv&state=live`);
    const playing = () => document.querySelector(".lb-badge")?.textContent?.includes("Live Delay 12s");
    const waiting = () => document.body.innerText.includes("The delayed video stopped. It will come back by itself.");
    const fail = async () => {
      await waitFor(page, playing, 10_000);
      await page.evaluate(() => new Promise(done => setTimeout(done, 1300))); // Past the start of a new player.
      await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.failPlayer());
    };
    for (let i = 0; i < 3; i++) await fail();
    await waitFor(page, waiting, 2_000);
    await waitForSettledLayout(page, { selectors: ["main.rf-capture"] });
    await snap(page, "07b-waiting-to-return-1440.png");
    const look = () => page.evaluate(() => ({
      picture: document.querySelectorAll("main.rf-capture canvas, main.rf-capture video").length,
      buttons: [...document.querySelectorAll("main.rf-capture button")].map(b => b.textContent?.trim()),
      overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
    }));
    const during = await look();
    // Nobody touches the page. The picture has to return by itself.
    await waitFor(page, playing, 10_000);
    const returned = await look();

    await fail();
    await waitFor(page, waiting, 2_000);
    await page.setViewport({ width: 390, height: 844 });
    await waitForSettledLayout(page, { selectors: ["main.rf-capture"] });
    const phone = await look();
    await clickButtonByText(page, "Stop");
    await waitFor(page, () => document.body.innerText.includes("Live Delay stopped."), 1_000);
    const stopped = await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.getLog().filter(e => e.category === "delay.stop").length);

    return {
      PASS: during.picture === 0 && during.buttons.includes("Stop") && during.buttons.includes("Change camera") &&
        during.overflowX === 0 && returned.picture > 0 && phone.picture === 0 && phone.overflowX === 0 && stopped === 2,
      during,
      returned,
      phone,
      stopped,
    };
  });

  await run("startsAgainAfterSleep", async () => {
    const pill = () => Boolean(document.querySelector(".lb-badge")?.textContent?.includes("Live Delay 12s"));
    const waiting = () => document.body.innerText.includes("The computer was asleep. Starting Live Delay again.");
    const look = () => page.evaluate(() => ({
      text: document.querySelector("main.rf-capture")?.innerText ?? "",
      picture: document.querySelectorAll("main.rf-capture canvas, main.rf-capture video, main.rf-capture img").length,
      buttons: [...document.querySelectorAll("main.rf-capture button")].map(b => b.textContent?.trim()),
      overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
      starts: window.__RF_CAPTURE_FIXTURE__.getState().captureStarts,
    }));
    const open = async surface => {
      await navigate(page, `${base}/?fixture=capture&chrome=0&surface=${surface}&state=live`);
      await waitFor(page, pill, 10_000);
      await page.evaluate(() => new Promise(done => setTimeout(done, 1500)));
    };
    const night = display => page.evaluate(d => {
      const f = window.__RF_CAPTURE_FIXTURE__;
      f.setDisplay(d); f.sleep(28_800_000);
    }, display);

    await page.setViewport({ width: 1920, height: 1080 });
    await open("tv");
    // The clip is written, but the computer sleeps before Replay hears about it.
    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.setSaveMode("lost"));
    const before = (await readSaveAudit(page)).savedCount;
    await page.mouse.move(400, 300); await page.mouse.move(420, 310);
    await waitFor(page, () => [...document.querySelectorAll("button")].some(b => !b.disabled && b.textContent?.startsWith("Save ")), 5_000);
    await page.evaluate(() => [...document.querySelectorAll("button")].find(b => !b.disabled && b.textContent?.startsWith("Save ")).click());
    await waitFor(page, () => window.__RF_CAPTURE_FIXTURE__.getLog().some(e => e.category === "save.committed"), 3_000);
    await night("missing");
    await waitFor(page, waiting, 3_000);
    await waitFor(page, () => document.body.innerText.includes("Waiting for the screen to come back."), 3_000);
    await waitForSettledLayout(page, { selectors: ["main.rf-capture"] });
    await snap(page, "07c-after-sleep-waiting-1920.png");
    const during = await look();
    // Nobody helps, and the clip from before the sleep is confirmed. One question may take 15 seconds.
    await waitFor(page, () => document.querySelector(".rf-save-receipt")?.textContent?.includes("Saved clip"), 25_000);
    const saves = (await readSaveAudit(page)).savedCount - before;

    // The TV is back. Nobody touches the page.
    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.setDisplay("same"));
    await waitFor(page, () => document.body.innerText.includes("Live Delay starts in about"), 12_000);
    await snap(page, "07d-after-sleep-filling-1920.png");
    const filling = await look();
    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.advance(14_000));
    await waitFor(page, pill, 10_000);
    const back = await look();

    await page.setViewport({ width: 390, height: 844 });
    await open("desk");
    await night("other");
    await waitFor(page, () => document.body.innerText.includes("Waiting for the screen it used before."), 3_000);
    await waitForSettledLayout(page, { selectors: ["main.rf-capture"] });
    await snap(page, "07e-after-sleep-other-screen-390.png");
    const phone = await look();
    await clickButtonByText(page, "Stop");
    await waitFor(page, () => document.body.innerText.includes("Live Delay stopped."), 1_000);
    await page.evaluate(() => { window.__RF_CAPTURE_FIXTURE__.setDisplay("same"); });
    await page.evaluate(() => new Promise(done => setTimeout(done, 3000)));
    const stopped = await look();

    return {
      PASS: saves === 1 && during.picture === 0 && during.buttons.includes("Stop") && during.overflowX === 0 &&
        filling.picture === 0 && filling.starts === during.starts + 1 && back.picture > 0 &&
        phone.picture === 0 && phone.overflowX === 0 && phone.buttons.join() === "Stop" &&
        stopped.text.includes("Live Delay stopped.") && !stopped.text.includes("Waiting") && stopped.starts === phone.starts,
      during, filling, back, phone, stopped, saves,
    };
  });

  await run("keepsTheScreenOnOnlyWhileItRuns", async () => {
    const kept = () => page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.getState().keptAwake);
    const notice = () => page.evaluate(() => document.querySelector('[data-rf-awake-refused="true"]')?.textContent?.trim() ?? "");
    const pill = text => waitFor(page, t => Boolean(document.querySelector(".lb-badge")?.textContent?.includes(t)), 10_000, text);
    // The camera is unplugged for a moment. That screen has a Stop button.
    const unplugThenStop = async () => {
      await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.setSignalLost(true));
      await waitFor(page, () => [...document.querySelectorAll("button")].some(b => b.textContent?.trim() === "Stop"), 5_000);
      const waiting = await kept();
      await clickButtonByText(page, "Stop");
      await waitFor(page, () => document.body.innerText.includes("Live Delay stopped."), 3_000);
      return waiting;
    };
    await page.setViewport({ width: 1920, height: 1080 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=tv&state=setup`);
    await page.evaluate(() => new Promise(done => setTimeout(done, 500)));
    const setup = await kept();
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=tv&state=live`);
    await pill("Live Delay 12s");
    const playing = await kept();
    await page.keyboard.press("ArrowLeft");
    await waitFor(page, () => window.__RF_CAPTURE_FIXTURE__.getState().readerMode === "replay", 5_000);
    const lookBack = await kept();
    const unplugged = await unplugThenStop();
    const stopped = { kept: await kept(), notice: await notice() };

    // A computer that refuses: nothing changes on the shared TV, and the reason waits until after Stop.
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=tv&state=live`);
    await pill("Live Delay 12s");
    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.setAwakeRefused(true));
    await page.evaluate(() => new Promise(done => setTimeout(done, 5500)));
    await pill("Live Delay 12s");
    const during = await notice();
    await unplugThenStop();
    const after = await notice();
    await waitForSettledLayout(page, { selectors: ["main.rf-capture"] });
    await snap(page, "07f-screen-may-go-dark-1920.png");
    return { PASS: !setup && playing && lookBack && unplugged && !stopped.kept && !stopped.notice && !during && after.includes("could not keep this screen on"),
      setup, playing, lookBack, unplugged, stopped, during, after };
  });

  await run("warmDeskReviewReturn", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=live`);
    await waitFor(
      page,
      () =>
        document.querySelector(".lb-badge")?.textContent?.includes("Live Delay 12s") &&
        [...document.querySelectorAll("button")].some(b => b.textContent?.trim() === "Saved clips"),
      10_000,
    );

    const before = await page.evaluate(() => {
      const state = window.__RF_CAPTURE_FIXTURE__?.getState();
      return { runId: state?.activeCaptureRunId ?? null, edgePtsMs: state?.edgePtsMs ?? 0 };
    });

    // The controls stay away while Live Delay starts, until someone wants them.
    await moveThenClick(page, "Saved clips");
    await waitFor(
      page,
      () =>
        document.querySelectorAll('button[data-take-id] img[src^="data:image/jpeg;base64,"]').length === 4 &&
        [...document.querySelectorAll("button")].some(b => b.textContent?.trim() === "Back to camera"),
      10_000,
    );

    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__?.advance(2000));
    const duringReview = await page.evaluate(() => {
      const state = window.__RF_CAPTURE_FIXTURE__?.getState();
      return { runId: state?.activeCaptureRunId ?? null, edgePtsMs: state?.edgePtsMs ?? 0 };
    });

    await page.click("button[data-take-id]");
    await waitFor(
      page,
      () =>
        [...document.querySelectorAll("button")].some(b => b.textContent?.trim() === "Back to camera") &&
        [...document.querySelectorAll("button")].some(b => b.textContent?.trim() === "Watch"),
      10_000,
    );

    await clickButtonByText(page, "Back to camera");
    await waitFor(
      page,
      () =>
        document.querySelector(".lb-badge")?.textContent?.includes("Live Delay 12s") &&
        !!document.querySelector('canvas[data-rf-stage-canvas="true"]') &&
        [...document.querySelectorAll("button")].some(b => b.textContent?.trim() === "Saved clips"),
      10_000,
    );

    const afterReturn = await page.evaluate(() => {
      const state = window.__RF_CAPTURE_FIXTURE__?.getState();
      return { runId: state?.activeCaptureRunId ?? null, edgePtsMs: state?.edgePtsMs ?? 0 };
    });

    // Mid-review mirror revocation from parked live must keep capture warm without auto-resuming playback
    await moveThenClick(page, "Saved clips");
    await waitFor(
      page,
      () => {
        const imgs = [...document.querySelectorAll('button[data-take-id] img[src^="data:image/jpeg;base64,"]')];
        return imgs.length === 4 && imgs.every(img => img.complete && img.naturalWidth > 0);
      },
      10_000,
    );
    const requestsBeforeParkedRevoke = await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__?.getState().liveStillRequests ?? 0);
    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__?.setSurface("room_tv", { remount: false }));
    await waitFor(
      page,
      () =>
        document.body.innerText.includes("Review closed. A private, idle display is required.") &&
        [...document.querySelectorAll("button")].some(b => b.textContent?.trim() === "Resume 12-second delay"),
      10_000,
    );

    const parkedRevoked = await page.evaluate(() => {
      const state = window.__RF_CAPTURE_FIXTURE__?.getState();
      return {
        runId: state?.activeCaptureRunId ?? null,
        hasBadge: !!document.querySelector(".lb-badge"),
        hasResume12: [...document.querySelectorAll("button")].some(b => b.textContent?.trim() === "Resume 12-second delay"),
        hasStopCamera: [...document.querySelectorAll("button")].some(b => b.textContent?.trim() === "Stop camera"),
      };
    });

    await clickButtonByText(page, "Resume 12-second delay");
    await waitFor(page, () => document.querySelector(".lb-badge")?.textContent?.includes("Live Delay 12s"), 10_000);
    const resumedPrivacy = await assertRoomTvPrivacyIsolation(page, { maxLiveStillRequests: requestsBeforeParkedRevoke });
    const resumedRunId = await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__?.getState().activeCaptureRunId ?? null);

    return {
      PASS:
        !!before.runId &&
        duringReview.runId === before.runId &&
        duringReview.edgePtsMs > before.edgePtsMs &&
        afterReturn.runId === before.runId &&
        parkedRevoked.runId === before.runId &&
        !parkedRevoked.hasBadge &&
        parkedRevoked.hasResume12 &&
        parkedRevoked.hasStopCamera &&
        resumedRunId === before.runId &&
        resumedPrivacy.PASS,
      before,
      duringReview,
      afterReturn,
      parkedRevoked,
      resumedRunId,
    };
  });

  await run("phoneViewportNoOverflow", async () => {
    await page.setViewport({ width: 390, height: 844 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=setup`);
    await waitFor(page, () => !!document.querySelector("[data-rf-start-delay]"), 10_000);
    const setupMatrix = await assertViewportMatrix(page, {
      contain: ["main.rf-capture"],
    });

    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=lookback`);
    await waitFor(
      page,
      () =>
        document.querySelector(".lb-badge")?.textContent?.includes("Look-Back") &&
        !!document.querySelector(".lb .lb-save"),
      10_000,
    );
    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__?.setSaveMode("unconfirmed"));
    await page.click(".lb .lb-save");
    await waitFor(page, () => document.querySelector(".rf-save-receipt")?.textContent?.includes("Checking if the clip was saved"), 10_000);
    await snap(page, "05-lookback-phone-390.png");

    const lookbackMatrix = await assertViewportMatrix(page, {
      overflowRoots: [".lb-dock"],
      contain: [".lb-badge", ".lb-dock", ".lb .lb-save", ".rf-save-receipt"],
      check: async (p, vp) => {
        const order = vp.width <= 480 ? [["receipt", "below", "badge"]] : [];
        const res = await assertDisjointRects(p, {
          targets: {
            badge: ".lb-badge",
            receipt: ".rf-save-receipt",
            dock: ".lb-dock",
          },
          order,
          contain: "viewport",
        });
        return res.metrics;
      },
    });

    return {
      PASS: setupMatrix.PASS && lookbackMatrix.PASS,
      setupCases: setupMatrix.metrics.cases.length,
      lookbackCases: lookbackMatrix.metrics.cases.length,
    };
  });

  await run("cameraProbeMorphInPlace", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=setup`);
    await waitFor(page, () => document.querySelector("[data-rf-change-camera]")?.disabled === false);
    await page.click("[data-rf-change-camera]");
    await waitFor(page, () => {
      const btn = document.querySelector('[data-rf-camera-check="true"]');
      return document.body.innerText.includes("Saved clips (4)") && btn?.getAttribute("data-view") === "idle";
    });
    await page.evaluate(() => document.fonts.ready);

    const probeTargets = {
      btn: '[data-rf-camera-check="true"]',
      h1: "h1",
      cam: "[data-rf-camera-source]",
    };

    const readProbe = () =>
      page.evaluate(() => {
        const btn = document.querySelector('[data-rf-camera-check="true"]');
        const start = document.querySelector('[data-rf-start-delay="true"]');
        return {
          view: btn?.getAttribute("data-view") ?? "",
          fill: Number(btn?.getAttribute("data-rf-probe-fill") ?? "0"),
          text: btn?.textContent?.trim() ?? "",
          startDisabled: !!start?.disabled,
          hasCopyReport: document.body.innerText.includes("Copy report"),
          hasCancelCheck: document.body.innerText.includes("Cancel check"),
          hasProgressBar: !!document.querySelector('[role="progressbar"][aria-label="Camera test progress"]'),
          overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
        };
      });

    const idle = await readProbe();

    const runningJitter = await assertNoLayoutJitter(page, {
      targets: probeTargets,
      requireSameNode: ["btn"],
      frames: 8,
      tolerancePx: 1,
      action: async p => {
        await p.click('[data-rf-camera-check="true"]');
      },
      ready: () => {
        const btn = document.querySelector('[data-rf-camera-check="true"]');
        const fill = Number(btn?.getAttribute("data-rf-probe-fill") ?? "0");
        return btn?.getAttribute("data-view") === "running" && fill > 0 && fill < 1;
      },
    });
    await snap(page, "09-camera-check-running-1440.png");
    const running = await readProbe();

    const readyJitter = await assertNoLayoutJitter(page, {
      targets: probeTargets,
      requireSameNode: ["btn"],
      frames: 6,
      tolerancePx: 1,
      ready: () => document.querySelector('[data-rf-camera-check="true"]')?.getAttribute("data-view") === "ready",
      timeoutMs: 10_000,
    });
    await snap(page, "10-camera-check-ready-1440.png");
    const ready = await readProbe();

    // Verify re-check + cancel returns cleanly to idle without stale ready state or focus loss
    await page.click('[data-rf-camera-check="true"]');
    await waitFor(page, () => {
      const btn = document.querySelector('[data-rf-camera-check="true"]');
      return btn?.getAttribute("data-view") === "running" && Number(btn?.getAttribute("data-rf-probe-fill") ?? "0") > 0;
    }, 8_000);
    const cancelFocus = await assertFocusSurvival(
      page,
      async p => {
        await p.click('[data-rf-camera-check="true"]');
      },
      {
        ready: () => document.querySelector('[data-rf-camera-check="true"]')?.getAttribute("data-view") === "idle",
        allowBodyFallback: true,
      },
    );
    const cancelled = await readProbe();

    // Phone viewport geometry + in-place morph without fixed sleep
    await page.setViewport({ width: 390, height: 844 });
    await waitForSettledLayout(page, { selectors: Object.values(probeTargets) });
    const phoneJitter = await assertNoLayoutJitter(page, {
      targets: probeTargets,
      requireSameNode: ["btn"],
      frames: 6,
      tolerancePx: 1,
      action: async p => {
        await p.click('[data-rf-camera-check="true"]');
      },
      ready: () => {
        const btn = document.querySelector('[data-rf-camera-check="true"]');
        return btn?.getAttribute("data-view") === "running" && Number(btn?.getAttribute("data-rf-probe-fill") ?? "0") > 0;
      },
    });
    const phoneRunning = await readProbe();
    await page.click('[data-rf-camera-check="true"]');
    await waitFor(page, () => document.querySelector('[data-rf-camera-check="true"]')?.getAttribute("data-view") === "idle", 6_000);

    return {
      PASS:
        idle.view === "idle" &&
        idle.text === "Test the camera" &&
        running.view === "running" &&
        running.fill > 0 &&
        running.fill < 1 &&
        running.startDisabled &&
        running.hasProgressBar &&
        !running.hasCancelCheck &&
        runningJitter.PASS &&
        ready.view === "ready" &&
        ready.text.includes("The camera works") &&
        !ready.startDisabled &&
        !ready.hasCopyReport &&
        readyJitter.PASS &&
        cancelled.view === "idle" &&
        cancelFocus.PASS &&
        phoneJitter.PASS &&
        phoneRunning.overflowX === 0,
      idle,
      running,
      ready,
      cancelled,
      runningJitter: runningJitter.metrics,
      phoneJitter: phoneJitter.metrics,
    };
  });

  await run("demoControlsCleanAndPrivate", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await navigate(page, `${base}/?fixture=capture`);
    await waitFor(page, () => document.querySelector("h1")?.textContent?.trim() === "This screen shows the camera 12 seconds late");
    await snap(page, "11-demo-default-clean-1440.png");

    const initial = await page.evaluate(() => ({
      railOpen: window.__RF_CAPTURE_FIXTURE__?.getState().railOpen,
      hasPill: !!document.querySelector(".rf-demo-pill"),
      hasSheet: !!document.querySelector(".rf-demo-sheet"),
      overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
    }));

    await page.click(".rf-demo-pill");
    await waitFor(page, () => !!document.querySelector(".rf-demo-sheet"));
    await snap(page, "12-demo-sheet-open-1440.png");

    const sheetBorderless = await assertZeroNestedBorders(page, {
      root: ".rf-demo-sheet",
      mode: "borderless",
    });

    const deskSheet = await page.evaluate(() => ({
      steps: [...document.querySelectorAll(".rf-demo-steps strong")].map(el => el.textContent?.trim()),
      edgeClosed: !document.querySelector(".rf-demo-edge")?.hasAttribute("open"),
    }));

    // Escape closes the sheet and restores focus to .rf-demo-pill
    const escFocus = await assertFocusSurvival(
      page,
      async p => {
        await p.keyboard.press("Escape");
      },
      {
        focusSelector: ".rf-demo-sheet button",
        ready: () => !document.querySelector(".rf-demo-sheet"),
        expectReturnTo: ".rf-demo-pill",
      },
    );

    await page.click(".rf-demo-pill");
    await waitFor(page, () => !!document.querySelector(".rf-demo-sheet"));

    await clickButtonByText(page, "Room TV");
    await waitFor(page, () => {
      const steps = [...document.querySelectorAll(".rf-demo-steps strong")].map(el => el.textContent?.trim());
      return !steps.includes("Library");
    });
    const tvSteps = await page.evaluate(() =>
      [...document.querySelectorAll(".rf-demo-steps strong")].map(el => el.textContent?.trim()),
    );

    await clickButtonByText(page, "Desk");
    await waitFor(page, () => {
      const steps = [...document.querySelectorAll(".rf-demo-steps strong")].map(el => el.textContent?.trim());
      return steps.includes("Library");
    });

    // Picking a journey row closes the sheet and transitions cleanly to Live Delay
    await page.evaluate(() => {
      const btn = [...document.querySelectorAll(".rf-demo-steps button")].find(b => b.textContent?.includes("Live Delay"));
      btn?.click();
    });
    await waitFor(page, () => !document.querySelector(".rf-demo-sheet") && !!document.querySelector(".lb-badge"), 10_000);
    await waitFor(page, () => document.querySelector('.rf-demo[data-playing="true"]'), 4_000);

    await page.mouse.move(700, 300); await page.mouse.move(720, 310);
    // Wait for the fade too: the layout check counts a transparent element as missing.
    await waitFor(page, () => {
      const panel = document.querySelector(".lb-panel");
      return panel && !panel.hasAttribute("data-hidden") && getComputedStyle(panel).opacity === "1";
    }, 4_000);
    const playingDisjoint = await assertDisjointRects(page, {
      targets: {
        pill: ".rf-demo-pill",
        badge: ".lb-badge",
        dock: ".lb-dock",
      },
      contain: "viewport",
    });
    const playingCheck = await page.evaluate(() => {
      const pill = document.querySelector(".rf-demo-pill")?.getBoundingClientRect();
      return {
        railOpen: window.__RF_CAPTURE_FIXTURE__?.getState().railOpen,
        pillCompact: !!pill && pill.width < 60,
      };
    });

    await page.setViewport({ width: 390, height: 844 });
    await navigate(page, `${base}/?fixture=capture`);
    await waitFor(page, () => document.querySelector("h1")?.textContent?.trim() === "This screen shows the camera 12 seconds late");
    await snap(page, "13-demo-phone-390.png");
    const phoneClosed = await page.evaluate(() => ({
      railOpen: window.__RF_CAPTURE_FIXTURE__?.getState().railOpen,
      overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
    }));
    await page.click(".rf-demo-pill");
    await waitFor(page, () => !!document.querySelector(".rf-demo-sheet"));
    const phoneSheetContained = await assertDisjointRects(page, {
      targets: { sheet: ".rf-demo-sheet" },
      pairs: [],
      contain: "viewport",
    });
    const phoneOverflowX = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);

    return {
      PASS:
        initial.railOpen === false &&
        initial.hasPill &&
        !initial.hasSheet &&
        initial.overflowX === 0 &&
        sheetBorderless.PASS &&
        escFocus.PASS &&
        deskSheet.steps.length === 4 &&
        deskSheet.steps.includes("Library") &&
        deskSheet.edgeClosed &&
        tvSteps.length === 3 &&
        !tvSteps.includes("Library") &&
        playingCheck.railOpen === false &&
        playingCheck.pillCompact &&
        playingDisjoint.PASS &&
        phoneClosed.railOpen === false &&
        phoneClosed.overflowX === 0 &&
        phoneSheetContained.PASS &&
        phoneOverflowX === 0,
      initial,
      deskSheet,
      tvSteps,
      playingCheck,
      phoneClosed,
    };
  });

  await run("startViewHeldFrameRoomTvAndRingOnly", async () => {
    await page.setViewport({ width: 1440, height: 900 });

    // (a) Desk + setting on: held frame stays pinned while top-right Live now inset refreshes,
    //     and Ready hands the big picture to delayed playback while keeping Hide/Show live.
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=buffering&startView=held_frame`);
    await waitFor(
      page,
      () => {
        const held = document.querySelector('[data-rf-held-frame="true"]');
        const inset = document.querySelector('[data-rf-live-inset="true"]');
        const insetImg = inset?.querySelector("img");
        const holding = document.querySelector('[data-rf-holding]');
        return (
          !!holding &&
          !!held &&
          held.complete &&
          held.naturalWidth > 0 &&
          !!inset &&
          !!insetImg &&
          insetImg.complete &&
          insetImg.naturalWidth > 0
        );
      },
      10_000,
    );
    await snap(page, "14-held-frame-warming-1440.png");

    const warmingFirst = await page.evaluate(() => {
      const held = document.querySelector('[data-rf-held-frame="true"]');
      const inset = document.querySelector('[data-rf-live-inset="true"]');
      const hideBtn = inset?.querySelector(".rf-live-inset-hide");
      return {
        heldSeq: held?.getAttribute("data-seq") ?? "",
        heldPts: held?.getAttribute("data-pts-ms") ?? "",
        insetSeq: inset?.getAttribute("data-seq") ?? "",
        insetPts: inset?.getAttribute("data-pts-ms") ?? "",
        insetText: inset?.textContent?.trim() ?? "",
        hasHideDuringWarming: !!hideBtn,
        holding: !!document.querySelector('[data-rf-holding]'),
        hasCountdown: document.body.innerText.includes("The delayed video starts in about"),
        requests: window.__RF_CAPTURE_FIXTURE__?.getState().liveStillRequests ?? 0,
      };
    });

    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__?.advance(3000));
    await waitFor(
      page,
      prevSeq => {
        const inset = document.querySelector('[data-rf-live-inset="true"]');
        const nextSeq = inset?.getAttribute("data-seq") ?? "";
        return !!nextSeq && BigInt(nextSeq) > BigInt(prevSeq);
      },
      10_000,
      warmingFirst.insetSeq,
    );

    const warmingAfter = await page.evaluate(() => {
      const held = document.querySelector('[data-rf-held-frame="true"]');
      const inset = document.querySelector('[data-rf-live-inset="true"]');
      return {
        heldSeq: held?.getAttribute("data-seq") ?? "",
        heldPts: held?.getAttribute("data-pts-ms") ?? "",
        insetSeq: inset?.getAttribute("data-seq") ?? "",
        insetPts: inset?.getAttribute("data-pts-ms") ?? "",
      };
    });

    // Advance to Ready -> delayed playback takes big picture, inset stays with Hide live
    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__?.advance(23_000));
    await waitFor(
      page,
      () => {
        const inset = document.querySelector('[data-rf-live-inset="true"]');
        const savedBtn = [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Saved clips");
        const settled =
          !savedBtn ||
          !inset ||
          inset.getBoundingClientRect().top >= savedBtn.getBoundingClientRect().bottom - 1;
        return (
          document.querySelector(".lb-badge")?.textContent?.includes("Live Delay 12s") &&
          !!document.querySelector('canvas[data-rf-stage-canvas="true"]') &&
          !document.querySelector('[data-rf-held-frame="true"]') &&
          !!document.querySelector('[data-rf-live-inset="true"] .rf-live-inset-hide') &&
          settled
        );
      },
      10_000,
    );
    await snap(page, "15-held-frame-ready-inset-1440.png");

    const readyDisjoint = await assertDisjointRects(page, {
      targets: {
        saved: '[data-rf-saved-clips="true"]',
        inset: '[data-rf-live-inset="true"]',
      },
      order: [["inset", "below", "saved"]],
      contain: "viewport",
    });

    const readyCheck = await page.evaluate(() => {
      const hideBtn = document.querySelector('[data-rf-live-inset="true"] .rf-live-inset-hide');
      return {
        hideRadius: hideBtn ? getComputedStyle(hideBtn).borderRadius : "",
        hasHeldFrame: !!document.querySelector('[data-rf-held-frame="true"]'),
        overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
      };
    });

    await clickButtonByText(page, "Hide live");
    await waitFor(
      page,
      () => !document.querySelector('[data-rf-live-inset="true"]') && !!document.querySelector('[data-rf-live-show="true"]'),
      6_000,
    );
    // Click off onto open video -> both dock and top-right stage actions (Show live + Saved clips) tuck away immediately
    await page.mouse.click(720, 450);
    await waitFor(
      page,
      () =>
        !!document.querySelector(".lb-dock")?.hasAttribute("inert") &&
        !!document.querySelector('[data-rf-stage-actions="true"]')?.hasAttribute("inert"),
      4_000,
    );
    const tuckedByTap = await page.evaluate(() => ({
      dockInert: !!document.querySelector(".lb-dock")?.hasAttribute("inert"),
      actionsInert: !!document.querySelector('[data-rf-stage-actions="true"]')?.hasAttribute("inert"),
    }));
    // Tap again -> both dock and top-right actions return cleanly
    await page.mouse.click(720, 450);
    await waitFor(
      page,
      () =>
        !document.querySelector(".lb-dock")?.hasAttribute("inert") &&
        !document.querySelector('[data-rf-stage-actions="true"]')?.hasAttribute("inert"),
      4_000,
    );
    await clickButtonByText(page, "Show live");
    await waitFor(page, () => !!document.querySelector('[data-rf-live-inset="true"]'), 6_000);

    // Phone viewport with active Save receipt: live corner must sit cleanly below the receipt (no overlap)
    await page.setViewport({ width: 390, height: 844 });
    await waitForSettledLayout(page, { selectors: ['[data-rf-live-inset="true"]'] });
    await clickButtonByText(page, "Save 6s");
    await waitFor(
      page,
      () => {
        const receipt = document.querySelector(".rf-save-receipt")?.getBoundingClientRect();
        const inset = document.querySelector('[data-rf-live-inset="true"]')?.getBoundingClientRect();
        return !!receipt && !!inset && inset.top >= receipt.bottom - 1;
      },
      6_000,
    );
    await snap(page, "16-held-frame-phone-receipt-390.png");
    const phoneReceiptDisjoint = await assertDisjointRects(page, {
      targets: {
        receipt: ".rf-save-receipt",
        inset: '[data-rf-live-inset="true"]',
      },
      order: [["inset", "below", "receipt"]],
      contain: "viewport",
    });
    const phoneOverflowX = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    await page.setViewport({ width: 1440, height: 900 });

    // (b) Room TV never exposes Start view and never requests or shows a live still.
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=tv&state=setup`);
    await waitFor(page, () => {
      const start = document.querySelector('[data-rf-start-delay="true"]');
      const blocked = (window.__RF_CAPTURE_FIXTURE__?.getLog() ?? []).some(e => e.category === "review.blocked");
      return Boolean(start && !start.disabled && blocked);
    }, 10_000);
    const tvSetupPrivacy = await assertRoomTvPrivacyIsolation(page);

    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=tv&state=buffering&startView=held_frame`);
    await waitFor(page, () => !!document.querySelector('[role="progressbar"]'), 10_000);
    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__?.advance(3000));
    // Observe across one full 700ms live-still poll interval to prove Room TV never initiates a poll
    await new Promise(r => setTimeout(r, 850));
    const tvWarmingPrivacy = await assertRoomTvPrivacyIsolation(page);

    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__?.advance(23_000));
    await waitFor(page, () => document.querySelector(".lb-badge")?.textContent?.includes("Live Delay 12s"), 10_000);
    await new Promise(r => setTimeout(r, 850));
    const tvPlayingPrivacy = await assertRoomTvPrivacyIsolation(page);

    // (c) Ring only on Desk is unchanged: zero live still requests and no held frame / inset.
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=buffering&startView=ring`);
    await waitFor(page, () => !!document.querySelector('[role="progressbar"]'), 10_000);
    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__?.advance(3000));
    await new Promise(r => setTimeout(r, 850));
    const ringWarming = await page.evaluate(() => ({
      hasRing: !!document.querySelector('[role="progressbar"]'),
      hasHeld: !!document.querySelector('[data-rf-held-frame="true"]'),
      hasInset: !!document.querySelector('[data-rf-live-inset="true"]'),
      requests: window.__RF_CAPTURE_FIXTURE__?.getState().liveStillRequests ?? -1,
    }));

    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__?.advance(23_000));
    await waitFor(page, () => document.querySelector(".lb-badge")?.textContent?.includes("Live Delay 12s"), 10_000);
    await new Promise(r => setTimeout(r, 850));
    const ringPlaying = await page.evaluate(() => ({
      hasInset: !!document.querySelector('[data-rf-live-inset="true"]'),
      requests: window.__RF_CAPTURE_FIXTURE__?.getState().liveStillRequests ?? -1,
    }));

    return {
      PASS:
        warmingFirst.holding &&
        warmingFirst.hasCountdown &&
        warmingFirst.insetText === "Live now" &&
        !warmingFirst.hasHideDuringWarming &&
        warmingFirst.requests > 0 &&
        warmingAfter.heldSeq === warmingFirst.heldSeq &&
        warmingAfter.heldPts === warmingFirst.heldPts &&
        BigInt(warmingAfter.insetSeq) > BigInt(warmingFirst.insetSeq) &&
        readyDisjoint.PASS &&
        readyCheck.hideRadius === "0px" &&
        !readyCheck.hasHeldFrame &&
        readyCheck.overflowX === 0 &&
        tuckedByTap.dockInert &&
        tuckedByTap.actionsInert &&
        phoneReceiptDisjoint.PASS &&
        phoneOverflowX === 0 &&
        tvSetupPrivacy.PASS &&
        tvWarmingPrivacy.PASS &&
        tvPlayingPrivacy.PASS &&
        ringWarming.hasRing &&
        !ringWarming.hasHeld &&
        !ringWarming.hasInset &&
        ringWarming.requests === 0 &&
        !ringPlaying.hasInset &&
        ringPlaying.requests === 0,
      warmingFirst,
      warmingAfter,
      readyCheck,
      tuckedByTap,
      ringWarming,
      ringPlaying,
    };
  });

  const state = () => page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.getState());
  const advance = ms => page.evaluate(delta => window.__RF_CAPTURE_FIXTURE__.advance(delta), ms);
  async function setup(params = "") {
    await page.setViewport({ width: 1440, height: 900 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&clock=manual&${params}`);
    await waitFor(page, () => !!document.querySelector("[data-rf-start-delay]:not(:disabled)"));
  }
  async function hold(mode = "manual") {
    await setup(`startMode=${mode}`);
    await waitFor(page, () => document.querySelector("[data-rf-live-preview]")?.naturalWidth > 0);
    const pressed = await page.evaluate(() => {
      const img = document.querySelector("[data-rf-live-preview]");
      const before = { seq: img.dataset.seq, src: img.src, ...window.__RF_CAPTURE_FIXTURE__.getState() };
      document.querySelector("[data-rf-start-delay]").click();
      const held = document.querySelector("[data-rf-held-frame]");
      return { ...before, exact: held?.src === before.src && held.dataset.seq === before.seq };
    });
    await waitFor(page, () => !!document.querySelector("[data-rf-holding]") && !!window.__RF_CAPTURE_FIXTURE__.getState().anchorSeq);
    return pressed;
  }
  const expectElapsed = text => waitFor(page, value => document.querySelector("[data-rf-elapsed]")?.dataset.rfElapsed === value, 5000, text);
  const expectPlaying = label => waitFor(page, value => document.querySelector(".lb-badge")?.textContent?.includes(value), 6000, label);
  await run("deskPreviewAnchorsPressedFrame", async () => {
    const pressed = await hold("auto");
    const during = await state();
    await advance(12000);
    await expectPlaying("Live Delay 12s");
    const after = await state();
    return { PASS: pressed.previewActive && pressed.exact && pressed.seq === during.anchorSeq && after.firstSeq === pressed.seq &&
      !during.previewActive && after.captureStarts === 1 && after.activeCaptureRunId === pressed.activeCaptureRunId,
      exact: pressed.exact, seq: pressed.seq, first: after.firstSeq, starts: after.captureStarts };
  });
  await run("delayModeBoundaries", async () => {
    await hold();
    await advance(3900);
    await expectElapsed("3900");
    const disabled = await page.evaluate(() => document.querySelector("[data-rf-play-now]").disabled &&
      document.querySelector("[data-rf-play-now]").textContent === "You can start in 1 second" &&
      document.body.innerText.includes("Press Start now when you want to begin"));
    await advance(100);
    await expectElapsed("4000");
    const enabled = await page.evaluate(() => !document.querySelector("[data-rf-play-now]").disabled);
    await advance(3300);
    await expectElapsed("7300");
    const named = await page.evaluate(() => document.querySelector("[data-rf-play-now]").textContent);
    await page.click("[data-rf-play-now]");
    await expectPlaying("Live Delay 7.3s");
    const custom = await state();
    await hold();
    await advance(40000);
    await waitFor(page, () => document.body.innerText.includes("The delayed video starts in about 5 seconds"));
    await advance(5000);
    await expectPlaying("Live Delay 45s");
    await hold("early_play");
    await advance(4000);
    await expectElapsed("4000");
    const countdown = await page.evaluate(() => document.body.innerText.includes("The delayed video starts in about 8 seconds"));
    await page.click("[data-rf-play-now]");
    await expectPlaying("Live Delay 4s");
    await navigate(page, `${base}/?fixture=capture&chrome=0&clock=manual&startView=ring&state=buffering`);
    await waitFor(page, () => !!document.querySelector('[role="progressbar"][aria-valuemax="23"]'));
    await advance(20900);
    await waitFor(page, () => !!document.querySelector('[role="progressbar"][aria-valuenow="22"]'));
    await advance(100);
    await expectPlaying("Live Delay 12s");
    return { PASS: disabled && enabled && countdown && named === "Start now, about 7 seconds late" && custom.configuredDelayMs === 7300, disabled, enabled, countdown, named };
  });
  await run("holdingTransportStable", async () => {
    await hold("early_play");
    const checks = [];
    // Each step changes the number of digits in the line, the words on the button, the digits on the button, or
    // "seconds" to "second" in the line. Nothing may move.
    for (const [delta, before, after] of [[1900, "1900", "2000"], [900, "2900", "3000"], [900, "3900", "4000"], [5400, "9400", "9500"], [1400, "10900", "11000"]]) {
      await advance(delta);
      await expectElapsed(before);
      const says = () => page.evaluate(() => [document.querySelector("[data-rf-elapsed]").innerText.trim(), document.querySelector("[data-rf-play-now]").textContent,
        document.querySelector("[data-rf-elapsed] > span").getBoundingClientRect().left]);
      const from = await says();
      const result = await assertNoLayoutJitter(page, {
        targets: { line: "[data-rf-elapsed]", play: "[data-rf-play-now]", stop: "[data-rf-hold-stop]" },
        requireSameNode: ["line", "play", "stop"], tolerancePx: 1,
        action: async () => { await advance(100); await expectElapsed(after); },
      });
      checks.push({ from, to: await says(), metrics: result.metrics });
    }
    const [a, b, c, d, e] = checks, digits = text => text.match(/\d+/)?.[0].length;
    return { PASS: checks.every(step => Math.abs(step.from[2] - step.to[2]) <= 1) && a.from[0] !== a.to[0] && digits(b.from[0]) === 2 && digits(b.to[0]) === 1 && c.from[1].startsWith("You can") && c.to[1].startsWith("Start now") &&
      digits(d.from[1]) === 1 && digits(d.to[1]) === 2 && /seconds$/.test(e.from[0]) && /second$/.test(e.to[0]), checks };
  });
  await run("previewProbeExclusiveOwnership", async () => {
    await setup();
    await waitFor(page, () => !!document.querySelector("[data-rf-live-preview]"));
    await page.click("[data-rf-change-camera]");
    await waitFor(page, () => !!document.querySelector("[data-rf-camera-window]"));
    await page.click("[data-rf-camera-check]");
    await waitFor(page, () => !!document.querySelector('[data-rf-camera-check][data-view="running"]'));
    const checking = await state();
    const order = await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.getLog().map(e => e.category));
    await waitFor(page, () => Number(document.querySelector("[data-rf-camera-check]")?.dataset.rfProbeFill) > 0);
    // Closing the window stops the test, and the picture comes back.
    await page.keyboard.press("Escape");
    await waitFor(page, () => !document.querySelector("[data-rf-camera-window]") && !!document.querySelector("[data-rf-live-preview]"));
    await page.click("[data-rf-change-camera]");
    await waitFor(page, () => document.querySelector("[data-rf-camera-source]")?.disabled === false);
    await page.select("[data-rf-camera-source]", "Video from OBS");
    await page.keyboard.press("Escape");
    await waitFor(page, () => document.querySelector("[data-rf-camera-line]")?.textContent === "Video from OBS" && !document.querySelector("[data-rf-live-preview]"));
    return { PASS: !checking.activeCaptureRunId && !checking.previewActive && !(await state()).activeCaptureRunId &&
      order.indexOf("world.capture_stop") >= 0 && order.indexOf("world.capture_stop") < order.indexOf("capture.probe_start"), order };
  });
  await run("startDelaySettingsIsolation", async () => {
    await setup("preview=off");
    await waitFor(page, () => !!document.querySelector("[data-rf-more-trigger]"));
    const isolated = await page.evaluate(() => !/While the delayed video gets ready|When does the delayed video start|live picture stay in the corner|Show the live camera before|Saving a clip on the TV|Show saved clips when/.test(document.body.innerText));
    await page.click("[data-rf-more-trigger]");
    await page.click("[data-rf-start-settings-trigger]");
    const selector = "[data-rf-start-settings]";
    await waitFor(page, () => document.querySelectorAll("[data-rf-start-settings] [aria-pressed=true]").length === 5 &&
      document.querySelectorAll("[data-rf-start-settings] [role=switch]").length === 1);
    const borders = await assertZeroNestedBorders(page, { root: selector });
    const theme = await assertThemeMediaInvariance(page, { surfaces: { settings: { selector, property: "backgroundColor" } } });
    const contrast = await assertMediaOverlayContrast(page, { selectors: [selector] });
    await page.keyboard.press("Escape");
    await waitFor(page, () => !document.querySelector("[data-rf-start-settings]") && document.activeElement?.matches("[data-rf-more-trigger]"));
    return { PASS: isolated && borders.PASS && theme.PASS && contrast.PASS && (await state()).captureStarts === 0, isolated };
  });
  await run("roomTvNeverPreviews", async () => {
    await setup("surface=tv&startMode=manual&preview=desk");
    await assertRoomTvPrivacyIsolation(page);
    await page.click("[data-rf-start-delay]");
    await expectPlaying("Live Delay 12s");
    return assertRoomTvPrivacyIsolation(page);
  });
  await run("mirrorRevokesMidTransition", async () => {
    for (const warming of [false, true]) {
      if (warming) await hold();
      else {
        await setup();
        await waitFor(page, () => !!document.querySelector("[data-rf-live-preview]"));
      }
      const prior = await state();
      await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.setSurface("room_tv", { remount: false }));
      await waitFor(page, () => !document.querySelector("[data-rf-live-preview], [data-rf-held-frame], [data-rf-more-trigger], [data-rf-play-now]"));
      await assertRoomTvPrivacyIsolation(page, { maxLiveStillRequests: prior.liveStillRequests });
      if (!warming && (await state()).activeCaptureRunId) throw new Error("Preview retained camera after mirror");
    }
    return { PASS: true };
  });

  const expected = [
    "deskPreviewAnchorsPressedFrame", "delayModeBoundaries", "holdingTransportStable", "previewProbeExclusiveOwnership",
    "startDelaySettingsIsolation", "roomTvNeverPreviews", "mirrorRevokesMidTransition",
    "deskSetupAndStrictRoomTv",
    "circularBufferingRing",
    "liveDelayLookBackAndFrames",
    "lookBackDockStability",
    "filmstripMotionContinuity",
    "saveDurableAndOpenReceipt",
    "aBusySaveEndsWhenLiveDelayIsStoppedAndStartedAgain",
    "signalLostAndDeskLibraryRevocation",
    "liveDelayReturnsAfterRepeatedPlayerFailures",
    "warmDeskReviewReturn",
    "phoneViewportNoOverflow",
    "cameraProbeMorphInPlace",
    "demoControlsCleanAndPrivate",
    "startViewHeldFrameRoomTvAndRingOnly",
  ];
  // The list only proves that nothing was left out. Every section has to pass.
  const PASS = expected.filter(wanted).every(k => results[k]) && Object.values(results).every(r => r?.PASS);
  return { PASS, results };
}

/** A stray Back press or right-click never ends practice, and every stop can be undone in the app. */
export async function backAndStartAgainTest(page, base) {
  const { results, run } = createSectionRunner(page, "back-and-start-again");
  const pause = ms => new Promise(done => setTimeout(done, ms));
  const pill = text => waitFor(page, t => Boolean(document.querySelector(".lb-badge")?.textContent?.includes(t)), 10_000, text);
  const look = () => page.evaluate(() => ({
    text: document.querySelector("main")?.innerText ?? document.body.innerText,
    badge: document.querySelector(".lb-badge")?.textContent ?? "",
    samePage: window.__samePage === true,
    stops: window.__RF_CAPTURE_FIXTURE__?.getLog().filter(e => e.category === "delay.stop").length,
    fits: document.documentElement.scrollWidth <= innerWidth && [...document.querySelectorAll("main button")].every(b => {
      const r = b.getBoundingClientRect();
      return r.left >= 0 && r.right <= innerWidth && r.top >= 0 && r.bottom <= innerHeight;
    }),
  }));
  const back = async how => {
    if (how === "mouse") await page.mouse.click(640, 300, { button: "back" });
    // The desktop hosts on Linux and macOS turn the side button into exactly this call.
    else await page.evaluate(() => { history.back(); });
    await pause(400);
  };
  const open = async (state, surface = "tv") => {
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=${surface}&state=${state}`);
    await waitFor(page, () => Boolean(window.__RF_CAPTURE_FIXTURE__));
    await page.evaluate(() => { window.__samePage = true; });
  };

  for (const how of ["history", "mouse"]) {
    await run(`backDuringLiveDelay_${how}`, async () => {
      await page.setViewport({ width: 1280, height: 720 });
      await open("live");
      await pill("Live Delay 12s");
      const presses = [];
      await pause(3600); // The controls introduce themselves, and the first Back hides them.
      for (let i = 0; i < 4; i++) { await back(how); await pause(1000); presses.push(await look()); }
      if (await page.evaluate(() => !!document.querySelector("[data-rf-live-menu]"))) await back(how);
      await page.keyboard.press("ArrowLeft");
      await pill("Look-Back");
      await back("history");
      await pill("Live Delay 12s");
      const after = await look();
      return { PASS: [...presses, after].every(p => p.badge.includes("Live Delay 12s") && p.samePage && p.stops === 0), presses, after };
    });
  }

  await run("backWhileLiveDelayFills", async () => {
    await open("buffering");
    await waitFor(page, () => document.body.innerText.includes("Live Delay starts in about"));
    await back("history");
    const after = await look();
    return { PASS: after.samePage && after.stops === 0 && after.text.includes("Live Delay starts in about"), after };
  });

  await run("noBrowserMenuOnThePicture", async () => {
    await open("live");
    await pill("Live Delay 12s");
    await page.evaluate(() => {
      window.__menus = [];
      window.addEventListener("contextmenu", e => window.__menus.push(e.defaultPrevented));
    });
    await page.mouse.click(640, 300, { button: "right" });
    await pause(300);
    const menus = await page.evaluate(() => window.__menus);
    const after = await look();
    return { PASS: menus.length === 1 && menus[0] && after.badge.includes("Live Delay 12s"), menus, after };
  });

  for (const source of ["camera", "obs"]) {
    await run(`startsAgainWithoutRestart_${source}`, async () => {
      await page.setViewport({ width: 1440, height: 900 });
      await open("setup");
      if (source === "obs") await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.setObs("arriving"));
      if (source === "obs") await waitFor(page, () => document.querySelector("[data-rf-camera-line]")?.textContent === "Video from OBS");
      const startDelay = async () => {
        await waitFor(page, () => document.querySelector('[data-rf-start-delay="true"]')?.disabled === false);
        await page.click('[data-rf-start-delay="true"]');
        await waitFor(page, () => window.__RF_CAPTURE_FIXTURE__.getState().readerMode === "live");
        await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.advance(24_000));
        await pill("Live Delay 12s");
      };
      await startDelay();
      await page.evaluate(() => { window.dispatchEvent(new PageTransitionEvent("pagehide")); });
      await waitFor(page, () => document.body.innerText.includes("Live Delay stopped."));
      await waitForSettledLayout(page, { selectors: ["main.rf-capture"] });
      const stopped = await look();
      await snap(page, `08-stopped-${source}-1440.png`);
      await page.setViewport({ width: 1280, height: 720 });
      const small = await look();
      await snap(page, `08-stopped-${source}-1280.png`);
      await clickButtonByText(page, "Start again");
      await waitFor(page, () => document.querySelector("h1")?.textContent?.trim() === "This screen shows the camera 12 seconds late");
      await startDelay();
      const again = await look();
      return { PASS: !/restart/i.test(stopped.text) && stopped.fits && small.fits && again.samePage && again.badge.includes("Live Delay 12s"),
        stopped, small, again };
    });
  }

  await run("aFailedPlayerStillWatchesTheScreen", async () => {
    await page.setViewport({ width: 1280, height: 720 });
    await open("setup", "desk");
    await waitFor(page, () => document.querySelector('[data-rf-start-delay="true"]')?.disabled === false);
    // A clock that never settles ends in "unsupported", like a computer that cannot play the video.
    await page.evaluate(() => { const now = performance.now.bind(performance); let n = 0; window.__now = now; performance.now = () => now() + 400 * (n++ % 7); });
    await page.click('[data-rf-start-delay="true"]');
    await page.waitForSelector('[data-rf-start-again="true"]');
    await page.evaluate(() => { performance.now = window.__now; });
    const more = () => !!document.querySelector('button[aria-label="More options"]');
    await waitFor(page, more);
    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.setSurface("room_tv", { remount: false }));
    await waitFor(page, () => !document.querySelector('button[aria-label="More options"]'), 3_000);
    return { PASS: true };
  });

  await run("unsavedTitleSurvivesARevokedScreen", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await open("live", "desk");
    await pill("Live Delay 12s");
    await moveThenClick(page, "Saved clips");
    await page.waitForSelector("button[data-take-id]");
    await page.click("button[data-take-id]");
    await waitFor(page, () => [...document.querySelectorAll("button")].some(b => b.textContent?.trim() === "Forge"));
    await clickButtonByText(page, "Forge");
    await clickButtonByText(page, "Details");
    await page.type('input[aria-label="Clip title"]', "Good entry");
    await page.click('button[aria-label^="Move In later by"]');
    // A TV starts to mirror the private screen. It has to close at once, without a question.
    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.setSurface("room_tv", { remount: false }));
    await waitFor(page, () => document.body.innerText.includes("Review closed."));
    const shared = await page.evaluate(() => ({ dialog: !!document.querySelector("dialog"), title: document.body.innerText.includes("Good entry") }));
    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.setSurface("desk", { remount: false }));
    await waitFor(page, () => [...document.querySelectorAll("button")].some(b => !b.disabled && /^Saved clips \(/.test(b.textContent?.trim() ?? "")));
    await page.evaluate(() => [...document.querySelectorAll("button")].find(b => /^Saved clips \(/.test(b.textContent?.trim() ?? "")).click());
    await waitFor(page, () => document.querySelector("dialog")?.open);
    await snap(page, "09-unsaved-still-here-1440.png");
    await page.setViewport({ width: 1280, height: 720 });
    await snap(page, "09-unsaved-still-here-1280.png");
    await clickButtonByText(page, "Continue");
    await waitFor(page, () => document.querySelector('input[aria-label="Clip title"]')?.value === "Good entry");
    const buttons = await page.evaluate(() => [...document.querySelectorAll("button")].map(b => b.textContent?.trim()));
    return { PASS: !shared.dialog && !shared.title && buttons.includes("Save details") && buttons.includes("Save trim"), shared };
  });

  return { PASS: Object.values(results).every(r => r.PASS), results };
}
