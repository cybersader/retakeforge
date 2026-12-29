#!/usr/bin/env bun
import { navigate, standalone, waitFor } from "./lib/browser.mjs";

if (import.meta.main) await standalone(diagFlightRecorderTest);

export async function diagFlightRecorderTest(page, base) {
  const results = {};
  const run = async (name, fn) => {
    try {
      results[name] = await fn();
    } catch (error) {
      results[name] = { PASS: false, error: error.stack ?? String(error) };
    }
  };

  await run("deskIssueCaptureShortcutInspectAndExport", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=setup`);
    await waitFor(page, () => !!document.querySelector('[data-rf-more-trigger="true"]'));

    const tuckedBeforeMenu = await page.evaluate(() => ({
      reportHiddenOnMainScreen: !document.querySelector('[data-rf-report-issue-trigger="true"]'),
    }));

    await page.keyboard.down("Control");
    await page.keyboard.down("Shift");
    await page.keyboard.press("KeyI");
    await page.keyboard.up("Shift");
    await page.keyboard.up("Control");

    await waitFor(page, () => !!document.querySelector('[data-rf-issue-sheet="true"]'));

    const beforeInspect = await page.evaluate(() => {
      const sheet = document.querySelector('[data-rf-issue-sheet="true"]');
      const summary = document.querySelector('[data-rf-issue-summary="true"]')?.textContent?.trim() ?? "";
      const details = document.querySelector('[data-rf-issue-inspect="true"]');
      const toggle = details?.querySelector("summary");
      const chevron = toggle?.querySelector("svg");
      return {
        hasSheet: !!sheet,
        summary,
        summaryMatches: /^60s timeline, \d+ events, 0 personal files, 0 video frames$/.test(summary),
        inspectCollapsedByDefault: !!details && !details.hasAttribute("open"),
        listNone: !!toggle && getComputedStyle(toggle).listStyleType === "none",
        chevronClosed: !!chevron && getComputedStyle(chevron).rotate === "none",
      };
    });

    await waitFor(page, () => !!document.activeElement?.closest('[data-rf-issue-sheet="true"]'));

    let focusedSummary = false;
    for (let step = 0; step < 20; step += 1) {
      focusedSummary = await page.evaluate(() => {
        const summary = document.querySelector('[data-rf-issue-inspect="true"] summary');
        return !!summary && document.activeElement === summary;
      });
      if (focusedSummary) break;
      await page.keyboard.press("Tab");
    }

    await page.keyboard.press("Enter");
    await waitFor(page, () => !!document.querySelector('[data-rf-issue-inspect="true"]')?.hasAttribute("open"));
    await waitFor(page, () => {
      const chevron = document.querySelector('[data-rf-issue-inspect="true"] summary svg');
      return !!chevron && getComputedStyle(chevron).rotate === "90deg";
    });
    const afterEnter = await page.evaluate(() => {
      const details = document.querySelector('[data-rf-issue-inspect="true"]');
      const chevron = details?.querySelector("summary svg");
      return {
        open: !!details?.hasAttribute("open"),
        rotated: !!chevron && getComputedStyle(chevron).rotate === "90deg",
      };
    });

    let reducedNoTransition = false;
    await page.emulateMediaFeatures([{ name: "prefers-reduced-motion", value: "reduce" }]);
    try {
      reducedNoTransition = await page.evaluate(() => {
        const chevron = document.querySelector('[data-rf-issue-inspect="true"] summary svg');
        return !!chevron && getComputedStyle(chevron).transitionProperty === "none";
      });
    } finally {
      await page.emulateMediaFeatures([]);
    }

    await page.keyboard.press("Space");
    await waitFor(page, () => !document.querySelector('[data-rf-issue-inspect="true"]')?.hasAttribute("open"));
    await waitFor(page, () => {
      const chevron = document.querySelector('[data-rf-issue-inspect="true"] summary svg');
      return !!chevron && getComputedStyle(chevron).rotate === "none";
    });
    const closedBySpace = await page.evaluate(() => !document.querySelector('[data-rf-issue-inspect="true"]')?.hasAttribute("open"));

    await page.keyboard.press("Enter");
    await waitFor(page, () => !!document.querySelector('[data-rf-issue-inspect="true"]')?.hasAttribute("open"));
    await waitFor(page, () => (document.querySelector('[data-rf-issue-inspect="true"] pre')?.textContent ?? "").includes('"personal_files": 0'));

    await page.evaluate(() => {
      const chip = [...document.querySelectorAll('[data-rf-issue-sheet="true"] button')]
        .find(b => b.textContent?.trim() === "Dock shifted");
      chip?.click();
    });

    const inspectText = await page.evaluate(() => {
      return document.querySelector('[data-rf-issue-inspect="true"] pre')?.textContent ?? "";
    });

    await page.evaluate(() => {
      const exportBtn = [...document.querySelectorAll('[data-rf-issue-sheet="true"] button')]
        .find(b => b.textContent?.trim() === "Export .rfbug");
      exportBtn?.click();
    });

    await waitFor(page, () => !!document.querySelector('[data-rf-issue-export-status="true"]'));

    const exported = await page.evaluate(() => {
      const statusText = document.querySelector('[data-rf-issue-export-status="true"]')?.textContent?.trim() ?? "";
      const archive = window.__RF_LAST_BUNDLE__;
      const manifest = archive?.files?.["manifest.json"] ? JSON.parse(archive.files["manifest.json"]) : null;
      return {
        statusText,
        fileCount: archive?.files ? Object.keys(archive.files).length : 0,
        personalFiles: manifest?.personal_files,
        videoFrames: manifest?.video_frames,
        symptoms: manifest?.symptoms ?? [],
      };
    });

    return {
      PASS:
        tuckedBeforeMenu.reportHiddenOnMainScreen &&
        beforeInspect.hasSheet &&
        beforeInspect.summaryMatches &&
        beforeInspect.inspectCollapsedByDefault &&
        beforeInspect.listNone &&
        beforeInspect.chevronClosed &&
        focusedSummary &&
        afterEnter.open &&
        afterEnter.rotated &&
        reducedNoTransition &&
        closedBySpace &&
        inspectText.includes('"personal_files": 0') &&
        exported.fileCount === 6 &&
        exported.personalFiles === 0 &&
        exported.videoFrames === 0 &&
        exported.symptoms.includes("dock_shift"),
      beforeInspect,
      focusedSummary,
      afterEnter,
      reducedNoTransition,
      closedBySpace,
      exported,
    };
  });

  await run("roomTvMirrorRevocationUnmountsImmediatelyAndBlocksShortcut", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=setup`);
    await waitFor(page, () => !!document.querySelector('[data-rf-more-trigger="true"]'));

    await page.evaluate(() => {
      document.querySelector('[data-rf-more-trigger="true"]')?.click();
    });
    await waitFor(page, () => !!document.querySelector('[data-rf-report-issue-trigger="true"]'));

    await page.evaluate(() => {
      document.querySelector('[data-rf-report-issue-trigger="true"]')?.click();
    });
    await waitFor(page, () => !!document.querySelector('[data-rf-issue-sheet="true"]'));

    // Revoke private Desk into Room TV without remounting the stage.
    await page.evaluate(() => {
      window.__RF_CAPTURE_FIXTURE__?.setSurface("room_tv", { remount: false });
    });

    await waitFor(
      page,
      () =>
        !document.querySelector('[data-rf-issue-sheet="true"]') &&
        !document.querySelector('[data-rf-more-trigger="true"]') &&
        !document.querySelector('[data-rf-report-issue-trigger="true"]'),
    );

    // Pressing Ctrl+Shift+I on Room TV must never open UI.
    await page.keyboard.down("Control");
    await page.keyboard.down("Shift");
    await page.keyboard.press("KeyI");
    await page.keyboard.up("Shift");
    await page.keyboard.up("Control");
    await new Promise(r => setTimeout(r, 250));

    const roomTvState = await page.evaluate(() => ({
      sheetAbsent: !document.querySelector('[data-rf-issue-sheet="true"]'),
      moreMenuAbsent: !document.querySelector('[data-rf-more-trigger="true"]'),
      triggerAbsent: !document.querySelector('[data-rf-report-issue-trigger="true"]'),
      noReportCopy: !document.body.innerText.includes("Report a problem"),
    }));

    return {
      PASS: roomTvState.sheetAbsent && roomTvState.moreMenuAbsent && roomTvState.triggerAbsent && roomTvState.noReportCopy,
      roomTvState,
    };
  });

  await run("deskLibraryReportIssueAndRevocation", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=library`);
    await waitFor(page, () => !!document.querySelector('[data-rf-library-more-trigger="true"]'));

    await page.evaluate(() => {
      document.querySelector('[data-rf-library-more-trigger="true"]')?.click();
    });
    await waitFor(page, () => !!document.querySelector('[data-rf-library-report-issue="true"]'));

    await page.evaluate(() => {
      document.querySelector('[data-rf-library-report-issue="true"]')?.click();
    });
    await waitFor(page, () => !!document.querySelector('[data-rf-issue-sheet="true"]'));

    await page.evaluate(() => {
      window.__RF_CAPTURE_FIXTURE__?.setSurface("room_tv", { remount: false });
    });
    await waitFor(page, () => !document.querySelector('[data-rf-issue-sheet="true"]'));

    const afterRevoke = await page.evaluate(() => ({
      sheetAbsent: !document.querySelector('[data-rf-issue-sheet="true"]'),
      libraryMenuAbsent: !document.querySelector('[data-rf-library-more-trigger="true"]'),
      libraryTriggerAbsent: !document.querySelector('[data-rf-library-report-issue="true"]'),
    }));

    return {
      PASS: afterRevoke.sheetAbsent && afterRevoke.libraryMenuAbsent && afterRevoke.libraryTriggerAbsent,
      afterRevoke,
    };
  });

  await run("offlineReplayViewerRendersWireframeAndFlagsAnomalies", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await navigate(page, `${base}/?fixture=rfbug-replay`);
    await waitFor(page, () => !!document.querySelector('[data-rf-replay-viewer="true"]'));

    const autoLoaded = await page.evaluate(() => ({
      nodes: [...document.querySelectorAll("[data-rf-wireframe-node]")].map(el =>
        el.getAttribute("data-rf-wireframe-node"),
      ),
    }));

    await page.evaluate(() => {
      const btn = [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Load sample");
      btn?.click();
    });
    await waitFor(page, () => !!document.querySelector('[data-rf-wireframe-node="lb-dock"]'));

    const sample = await page.evaluate(() => {
      const nodes = [...document.querySelectorAll("[data-rf-wireframe-node]")].map(el =>
        el.getAttribute("data-rf-wireframe-node"),
      );
      const shifts = document.querySelectorAll('[data-rf-anomaly-item="layout_shift"]').length;
      const jolts = document.querySelectorAll('[data-rf-anomaly-item="ruler_jolt"]').length;
      return { nodes, shifts, jolts };
    });

    await page.evaluate(() => {
      document.querySelector('[data-rf-anomaly-item="layout_shift"]')?.click();
    });

    const afterClick = await page.evaluate(() => {
      const dock = document.querySelector('[data-rf-wireframe-node="lb-dock"]')?.textContent ?? "";
      return { dock };
    });

    return {
      PASS:
        autoLoaded.nodes.includes("rf-capture-slate") &&
        sample.nodes.includes("lb-dock") &&
        sample.nodes.includes("strip-canvas") &&
        sample.shifts >= 1 &&
        sample.jolts >= 1 &&
        afterClick.dock.includes("dx"),
      autoLoaded,
      sample,
      afterClick,
    };
  });

  const PASS = Object.values(results).every(r => r.PASS);
  return { PASS, results };
}
