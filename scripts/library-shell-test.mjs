#!/usr/bin/env bun
// Deterministic browser coverage for the shared v5 Library / Watch / Forge shell
// across both DVR and Creator sources, using shared geometry, focus, a11y, and theme oracles.
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { clickText, createSectionRunner, navigate, standalone, waitFor } from "./lib/browser.mjs";
import {
  assertAccessibleNames,
  assertDisjointRects,
  assertFocusSurvival,
  assertTabularNumerals,
  assertThemeMediaInvariance,
  assertViewportMatrix,
  assertZeroNestedBorders,
  waitForSettledLayout,
} from "./lib/uiOracles.mjs";

if (import.meta.main) await standalone(process.argv[2] === "unsaved" ? libraryUnsavedTest : libraryShellTest);

async function clickButtonByText(page, label) {
  const clicked = await page.evaluate(text => {
    const buttons = [...document.querySelectorAll("button")];
    const match = buttons.find(b => !b.disabled && b.textContent?.trim() === text);
    if (!match) return false;
    match.click();
    return true;
  }, label);
  if (!clicked) throw new Error(`Button not found or disabled: ${label}`);
}

export async function libraryShellTest(page, base) {
  const { results, run } = createSectionRunner(page, "library-shell-test");

  await run("dvrLibraryWatchForge", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await navigate(page, `${base}/?fixture=library`);
    await page.waitForSelector("button[data-take-id]", { timeout: 10_000 });

    // Cold-open decoded posters: all 4 cards must render distinct 384x216 JPEGs before opening any clip
    await waitFor(
      page,
      () => {
        const imgs = [...document.querySelectorAll('button[data-take-id] img[src^="data:image/jpeg;base64,"]')];
        return imgs.length === 4 && imgs.every(img => img.complete && img.naturalWidth === 384 && img.naturalHeight === 216);
      },
    );
    const coldPosters = await page.evaluate(() => {
      const imgs = [...document.querySelectorAll('button[data-take-id] img[src^="data:image/jpeg;base64,"]')];
      const srcs = imgs.map(img => img.getAttribute("src"));
      return {
        count: imgs.length,
        distinct: new Set(srcs).size,
        allDecoded: imgs.every(img => img.complete && img.naturalWidth === 384 && img.naturalHeight === 216),
      };
    });

    const initial = await page.evaluate(() => ({
      cards: document.querySelectorAll("button[data-take-id]").length,
      bodyText: document.body.innerText,
      overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
    }));

    // Craft, a11y, and media-plane theme invariance oracles on Library gallery
    const galleryBorders = await assertZeroNestedBorders(page, { root: "main" });
    const galleryTabular = await assertTabularNumerals(page, { root: "main" });
    const galleryA11y = await assertAccessibleNames(page, { root: "main" });
    const galleryTheme = await assertThemeMediaInvariance(page);

    // P01: zero diving strings when Diving Forge pack is off
    const noDivingDefault = !/\b105B\b|Diving Forge|By dive/i.test(initial.bodyText);
    const hasDays = initial.bodyText.includes("Today") && initial.bodyText.includes("Yesterday");

    // Filter to Trimmed
    await clickButtonByText(page, "Trimmed");
    await waitFor(page, () => document.querySelectorAll("button[data-take-id]").length === 2);
    const trimmedCount = await page.$$eval("button[data-take-id]", els => els.length);

    // Search filter + clear
    await clickButtonByText(page, "All");
    await waitFor(page, () => document.querySelectorAll("button[data-take-id]").length === 4);
    await page.type('input[aria-label="Search clips"]', "Clip 4");
    await waitFor(page, () => document.querySelectorAll("button[data-take-id]").length === 1);
    await page.click('button[aria-label="Clear search"]');
    await waitFor(page, () => document.querySelectorAll("button[data-take-id]").length === 4);

    // Play group on Today (3 clips) must scope queue to 1 of 3
    await clickButtonByText(page, "Play group");
    await waitFor(page, () => document.body.innerText.includes("1 of 3"));
    const groupScopedQueue = await page.evaluate(() => document.body.innerText.includes("1 of 3"));
    await clickButtonByText(page, "Library");
    await page.waitForSelector("button[data-take-id]");

    // Open first card -> Watch
    await page.click("button[data-take-id]");
    await waitFor(page, () => document.body.innerText.includes("1 of 4"));

    // Real Space press on focused Clip Info button activates Clip Info without losing focus or changing playback
    const spaceBeforePlayText = await page.evaluate(() => {
      const playBtn = [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Play" || b.textContent?.trim() === "Pause");
      return playBtn?.textContent?.trim() ?? "";
    });
    const spaceOpenFocus = await assertFocusSurvival(
      page,
      async p => {
        await p.evaluate(() => {
          const btn = [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Clip Info");
          btn?.focus();
        });
        await p.keyboard.press("Space");
      },
      {
        ready: () => {
          const btn = [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Clip Info");
          return btn?.getAttribute("aria-pressed") === "true" && /clip details/i.test(document.body.innerText);
        },
      },
    );
    const spacePlayUnchanged = await page.evaluate(prev => {
      const playBtn = [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Play" || b.textContent?.trim() === "Pause");
      return (playBtn?.textContent?.trim() ?? "") === prev;
    }, spaceBeforePlayText);
    const spaceCloseFocus = await assertFocusSurvival(
      page,
      async p => {
        await p.keyboard.press("Space");
      },
      {
        ready: () => {
          const btn = [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Clip Info");
          return btn?.getAttribute("aria-pressed") === "false";
        },
      },
    );

    // P03: zero frame-stepping controls (sign-aware regex)
    const noFrameStep = await page.evaluate(
      () => !/(?:^|[\s(])[-+]1f(?:$|[\s)])/i.test(document.body.innerText),
    );

    // Real decoded filmstrip tiles on timeline (12 distinct 192x108 JPEGs for 8.4s clip)
    await waitFor(
      page,
      () => {
        const imgs = [...document.querySelectorAll('[data-filmstrip-tiles] img[src^="data:image/jpeg;base64,"]')];
        return imgs.length === 12 && imgs.every(img => img.complete && img.naturalWidth === 192 && img.naturalHeight === 108);
      },
    );
    const filmstripInfo = await page.evaluate(() => {
      const imgs = [...document.querySelectorAll('[data-filmstrip-tiles] img[src^="data:image/jpeg;base64,"]')];
      const srcs = imgs.map(img => img.getAttribute("src"));
      return {
        count: imgs.length,
        distinct: new Set(srcs).size,
        allDecoded: imgs.every(img => img.complete && img.naturalWidth === 192 && img.naturalHeight === 108),
      };
    });

    // Watch craft & a11y oracles
    const watchBorders = await assertZeroNestedBorders(page, { root: "main" });
    const watchTabular = await assertTabularNumerals(page, { root: "main" });
    const watchA11y = await assertAccessibleNames(page, { root: "main" });

    // Speed 0.5x & Next -> 2 of 4 -> Previous -> 1 of 4
    await clickButtonByText(page, "0.5x");
    await clickButtonByText(page, "Next");
    await waitFor(page, () => document.body.innerText.includes("2 of 4"));
    await clickButtonByText(page, "Previous");
    await waitFor(page, () => document.body.innerText.includes("1 of 4"));

    // Watch Clip Info toggle + Mark highlight at current time + dedicated marker pin lane below timeline
    await clickButtonByText(page, "Clip Info");
    await waitFor(page, () => /clip details/i.test(document.body.innerText));
    await clickButtonByText(page, "Mark");
    await waitFor(page, () => document.body.innerText.includes("Marked highlight at"));
    const markerPinVisible = await page.evaluate(
      () => !!document.querySelector('button[aria-label^="Jump to Highlight at"]'),
    );
    const markerLaneBelow = await assertDisjointRects(page, {
      targets: {
        timeline: '[aria-label="Clip timeline"]',
        markers: '[aria-label="Clip markers"]',
      },
      order: [["markers", "below", "timeline"]],
      contain: "viewport",
    });

    // Multi-viewport matrix on Watch surface (1440 / 728 / 390 / 360)
    const watchMatrix = await assertViewportMatrix(page, {
      contain: ['[aria-label="Clip timeline"]', '[role="group"][aria-label="Playback"]'],
    });

    // Switch to Forge -> Details -> Keep status, custom title, tag, note + dirty lock check
    await clickButtonByText(page, "Forge");
    await waitFor(page, () => !!document.querySelector('button[aria-label^="Move In later by"]'));
    await clickButtonByText(page, "Details");
    await waitFor(page, () => !!document.querySelector('input[aria-label="Clip title"]'));
    await clickButtonByText(page, "Good");
    await waitFor(page, () => {
      const btn = [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Good");
      return btn?.getAttribute("aria-pressed") === "true" && !btn.disabled;
    });

    await page.type('input[aria-label="Clip title"]', "Opening clean run");
    await page.type('input[aria-label="Add tag"]', "keeper");
    await page.keyboard.press("Enter");
    await page.type('textarea[aria-label="Clip note"]', "Hold steady finish");

    // Unsaved details switch nothing off without a word. These buttons ask first, see libraryUnsavedTest.
    const unsavedKeepsButtonsOn = await page.evaluate(() => {
      const buttons = [...document.querySelectorAll("button")];
      return ["Library", "Watch", "Export", "Back to camera"].every(label =>
        buttons.find(b => b.textContent?.trim() === label)?.disabled === false);
    });

    await clickButtonByText(page, "Save details");
    await waitFor(page, () => {
      const btn = [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Save details");
      return !btn && document.body.innerText.includes("Opening clean run");
    });

    // Trim -> +1s stays under the pointer when Save trim / Discard mount, then server-snapped save
    const plusInXBefore = await page.evaluate(
      () => document.querySelector('button[aria-label^="Move In later by"]')?.getBoundingClientRect().left ?? -1,
    );
    await page.click('button[aria-label^="Move In later by"]');
    await waitFor(page, () => [...document.querySelectorAll("button")].some(b => b.textContent?.trim() === "Save trim"));
    const plusInXAfter = await page.evaluate(
      () => document.querySelector('button[aria-label^="Move In later by"]')?.getBoundingClientRect().left ?? -999,
    );
    const plusInStayedPut = plusInXBefore >= 0 && Math.abs(plusInXAfter - plusInXBefore) <= 1;
    await page.click('button[aria-label^="Move In later by"]');
    await clickButtonByText(page, "Save trim");
    await waitFor(page, () => document.body.innerText.includes("Trim saved."));

    // 800x500 in Replay Forge: picture and playback/trim/inspector controls stay on screen together
    await page.setViewport({ width: 800, height: 500 });
    await waitForSettledLayout(page);
    const dvrForge800x500 = await page.evaluate(() => {
      const play = [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Play" || b.textContent?.trim() === "Pause");
      const setIn = [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Set In");
      const inspector = document.querySelector('aside[aria-label="Forge inspector"]');
      const pb = play?.getBoundingClientRect();
      const sb = setIn?.getBoundingClientRect();
      const ib = inspector?.getBoundingClientRect();
      return Boolean(
        pb && pb.bottom <= 500 && pb.top >= 0 &&
        sb && sb.bottom <= 500 && sb.top >= 0 &&
        ib && ib.right <= 801 && ib.top < 500,
      );
    });
    await page.setViewport({ width: 1440, height: 900 });
    await waitForSettledLayout(page);

    // Export two-step confirmation + Escape cancel focus survival + confirm receipt (P09)
    await clickButtonByText(page, "Export");
    await waitFor(page, () => !!document.querySelector('fieldset input[type="checkbox"]'));
    const exportFilenamePrivate = await page.evaluate(() => {
      const fieldsetText = document.querySelector("fieldset")?.textContent ?? "";
      return fieldsetText.includes(".mp4") && !/Opening|clean/i.test(fieldsetText);
    });
    const exportTabSelected = await page.evaluate(() => {
      const tabs = [...document.querySelectorAll('[role="tab"]')];
      const exp = tabs.find(t => t.textContent?.trim() === "Export");
      const que = tabs.find(t => t.textContent?.trim() === "Queue");
      return exp?.getAttribute("aria-selected") === "true" && que?.getAttribute("aria-selected") === "false";
    });
    const confirmDisabledBefore = await page.evaluate(() => {
      const btn = [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Confirm export");
      return !!btn?.disabled;
    });
    const exportLocksNavigation = await page.evaluate(() => {
      const buttons = [...document.querySelectorAll("button")];
      const lib = buttons.find(b => b.textContent?.trim() === "Library");
      const watch = buttons.find(b => b.textContent?.trim() === "Watch");
      const queueTab = [...document.querySelectorAll('[role="tab"]')].find(t => t.textContent?.trim() === "Queue");
      return !!lib?.disabled && !!watch?.disabled && !!(queueTab && queueTab.disabled);
    });
    const exportEscFocus = await assertFocusSurvival(
      page,
      async p => {
        await p.keyboard.press("Escape");
      },
      {
        ready: () => !document.body.innerText.includes("Confirm export"),
      },
    );

    await clickButtonByText(page, "Prepare codec-copy export");
    await waitFor(page, () => document.body.innerText.includes("Confirm export"));
    await page.evaluate(() => {
      const box = [...document.querySelectorAll('fieldset input[type="checkbox"]')].find(
        el => el.parentElement?.textContent?.includes("shareable copy"),
      );
      if (box) box.click();
    });
    await clickButtonByText(page, "Confirm export");
    await waitFor(page, () => document.body.innerText.includes("Exported copy:"));

    // Return to Library: verify Moments strip, filters, Diving Forge pack toggle, Escape focus, and viewport matrix
    await clickButtonByText(page, "Library");
    await page.waitForSelector("button[data-take-id]");
    const hasMomentsStripAndMeta = await page.evaluate(() => {
      const text = document.body.innerText;
      return text.includes("Opening clean run") && text.includes("keeper") && !!document.querySelector('section[aria-label="Marked moments"]');
    });
    await clickButtonByText(page, "Good");
    await waitFor(page, () => document.querySelectorAll("button[data-take-id]").length === 1);
    await clickButtonByText(page, "Moments");
    await waitFor(page, () => document.querySelectorAll("button[data-take-id]").length === 1);
    await clickButtonByText(page, "All");
    await waitFor(page, () => document.querySelectorAll("button[data-take-id]").length === 4);

    await clickButtonByText(page, "Packs");
    await page.waitForSelector('input[role="switch"]');
    await page.click('input[role="switch"]');
    await waitFor(page, () => document.body.innerText.includes("By dive"));
    await clickButtonByText(page, "By dive");
    await waitFor(page, () => document.body.innerText.includes("105B"));
    const diveGroupShown = await page.evaluate(() => document.body.innerText.includes("105B"));

    await page.click('input[role="switch"]');
    await waitFor(page, () => !document.body.innerText.includes("By dive"));
    const diveHiddenAgain = await page.evaluate(() => !/\b105B\b/.test(document.body.innerText));

    // Escape closes Packs menu and restores focus to Packs trigger
    await waitFor(page, () => {
      const sw = document.querySelector('input[role="switch"]');
      return Boolean(sw && !sw.disabled);
    });
    const packsEscFocus = await assertFocusSurvival(
      page,
      async p => {
        await p.keyboard.press("Escape");
      },
      {
        focusSelector: 'input[role="switch"]',
        ready: () => !document.querySelector('input[role="switch"]'),
      },
    );

    // Single clear icon: search box must not use native type="search" (WebKitGTK renders a second clear glyph)
    const searchSingleClear = await page.evaluate(() => {
      const input = document.querySelector('input[aria-label="Search clips"]');
      return Boolean(input && input.getAttribute("type") === "text" && input.getAttribute("role") === "searchbox");
    });

    // Multi-viewport matrix across 1440 / 728 / 390 / 360 on Library gallery
    const galleryMatrix = await assertViewportMatrix(page, {
      contain: ["button[data-take-id]"],
    });

    return {
      PASS:
        searchSingleClear &&
        initial.cards === 4 &&
        coldPosters.count === 4 &&
        coldPosters.distinct === 4 &&
        coldPosters.allDecoded &&
        galleryBorders.PASS &&
        galleryTabular.PASS &&
        galleryA11y.PASS &&
        galleryTheme.PASS &&
        filmstripInfo.count === 12 &&
        filmstripInfo.distinct === 12 &&
        filmstripInfo.allDecoded &&
        watchBorders.PASS &&
        watchTabular.PASS &&
        watchA11y.PASS &&
        markerLaneBelow.PASS &&
        watchMatrix.PASS &&
        initial.overflowX <= 1 &&
        galleryMatrix.PASS &&
        noDivingDefault &&
        hasDays &&
        trimmedCount === 2 &&
        groupScopedQueue &&
        spaceOpenFocus.PASS &&
        spacePlayUnchanged &&
        spaceCloseFocus.PASS &&
        noFrameStep &&
        markerPinVisible &&
        unsavedKeepsButtonsOn &&
        plusInStayedPut &&
        dvrForge800x500 &&
        exportFilenamePrivate &&
        hasMomentsStripAndMeta &&
        exportTabSelected &&
        confirmDisabledBefore &&
        exportLocksNavigation &&
        exportEscFocus.PASS &&
        diveGroupShown &&
        diveHiddenAgain &&
        packsEscFocus.PASS,
      initialCards: initial.cards,
      coldPosters,
      filmstripInfo,
      galleryMatrixCases: galleryMatrix.metrics.cases.length,
      watchMatrixCases: watchMatrix.metrics.cases.length,
      markerLaneBelow: markerLaneBelow.metrics,
    };
  });

  await run("damagedSidecarRecovery", async () => {
    await page.setViewport({ width: 1280, height: 840 });
    await navigate(page, `${base}/?fixture=library&damaged=1`);
    await page.waitForSelector('button[data-take-id="66666666666666666666666666666666"]', { timeout: 10_000 });
    await waitFor(page, () => document.body.innerText.includes("Damaged details"));

    await page.click('button[data-take-id="66666666666666666666666666666666"]');
    await waitFor(page, () => document.body.innerText.includes("Clip Info"));
    await clickButtonByText(page, "Clip Info");
    await waitFor(page, () => document.body.innerText.includes("Recover in Forge"));

    await clickButtonByText(page, "Recover in Forge");
    await waitFor(page, () => document.body.innerText.includes("Replace damaged details"));
    const damagedBorders = await assertZeroNestedBorders(page, { root: "main" });
    const replaceDisabledBeforeCheck = await page.evaluate(() => {
      const btn = [...document.querySelectorAll("button")].find(
        b => b.textContent?.trim() === "Replace damaged details",
      );
      return !!btn?.disabled;
    });

    await page.evaluate(() => {
      const box = [...document.querySelectorAll('section[aria-label="Clip curation details"] input[type="checkbox"]')][0];
      if (box) box.click();
    });
    await clickButtonByText(page, "Replace damaged details");
    await waitFor(page, () => !!document.querySelector('input[aria-label="Clip title"]'));
    await page.type('input[aria-label="Clip title"]', "Recovered take");
    await clickButtonByText(page, "Save details");
    await waitFor(page, () => {
      const saveBtn = [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Save details");
      return !saveBtn && document.body.innerText.includes("Recovered take") && document.body.innerText.includes("Details saved.");
    });

    return {
      PASS: replaceDisabledBeforeCheck && damagedBorders.PASS,
      replaceDisabledBeforeCheck,
    };
  });

  await run("honestTwoGopFilmstrip", async () => {
    await page.setViewport({ width: 1280, height: 840 });
    await navigate(page, `${base}/?fixture=library&short=1`);
    await page.waitForSelector("button[data-take-id]", { timeout: 10_000 });
    await page.click("button[data-take-id]");
    await waitFor(
      page,
      () => {
        const imgs = [...document.querySelectorAll('[data-filmstrip-tiles] img[src^="data:image/jpeg;base64,"]')];
        return imgs.length === 2 && imgs.every(img => img.complete && img.naturalWidth > 0);
      },
    );
    const shortStrip = await page.evaluate(() => {
      const imgs = [...document.querySelectorAll('[data-filmstrip-tiles] img[src^="data:image/jpeg;base64,"]')];
      const srcs = imgs.map(img => img.getAttribute("src"));
      return { count: imgs.length, distinct: new Set(srcs).size };
    });
    return {
      PASS: shortStrip.count === 2 && shortStrip.distinct === 2,
      shortStrip,
    };
  });

  await run("creatorTransferProof", async () => {
    await page.setViewport({ width: 1280, height: 840 });
    await navigate(page, `${base}/?fixture=library&source=creator`);
    await page.waitForSelector("button[data-take-id]", { timeout: 10_000 });
    await waitFor(
      page,
      () => {
        const imgs = [...document.querySelectorAll('button[data-take-id] img[src^="data:image/jpeg;base64,"]')];
        return imgs.length === 3 && imgs.every(img => img.complete && img.naturalWidth > 0);
      },
    );
    const creatorPosters = await page.evaluate(() => {
      const imgs = [...document.querySelectorAll('button[data-take-id] img[src^="data:image/jpeg;base64,"]')];
      return {
        count: imgs.length,
        distinct: new Set(imgs.map(i => i.getAttribute("src"))).size,
      };
    });
    const text = await page.evaluate(() => document.body.innerText);
    const hasCreatorTakes =
      text.includes("Intro hook, take 3") &&
      text.includes("Desk overhead walkthrough") &&
      text.includes("Outro CTA, clean read");
    const noPacksButton = await page.evaluate(
      () => ![...document.querySelectorAll("button")].some(b => b.textContent?.trim() === "Packs"),
    );
    const noDiving = !/diving|105B|dryland/i.test(text);

    const creatorMatrix = await assertViewportMatrix(page, {
      cases: [
        { name: "desktop", width: 1280, height: 840 },
        { name: "phone", width: 390, height: 844 },
      ],
      contain: ["button[data-take-id]"],
    });

    await page.click("button[data-take-id]");
    await waitFor(page, () => document.body.innerText.includes("1 of 3"));

    return {
      PASS:
        hasCreatorTakes &&
        noPacksButton &&
        noDiving &&
        creatorPosters.count === 3 &&
        creatorPosters.distinct === 3 &&
        creatorMatrix.PASS,
      hasCreatorTakes,
      noPacksButton,
      noDiving,
      creatorPosters,
    };
  });

  await run("creatorForgeDemoLibrary", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await page.evaluate(() => {
      try {
        sessionStorage.removeItem("rf-opened-project");
        for (const key of Object.keys(localStorage)) {
          if (key.startsWith("rf-creator-library-")) localStorage.removeItem(key);
        }
      } catch {
        // Fresh about:blank context has no origin storage yet.
      }
    });
    await navigate(page, `${base}/?ui=forge&data=demo`);
    await waitFor(
      page,
      () =>
        !!document.querySelector('[data-rf-name="Open library"]') ||
        [...document.querySelectorAll("button,a")].some(el => /new project/i.test(el.textContent ?? "")),
      30_000,
    );
    const needsPicker = await page.evaluate(() => !document.querySelector('[data-rf-name="Open library"]'));
    if (needsPicker) {
      await clickText(page, /new project/i);
      await clickText(page, /open\s*→|^open$/i);
    }
    await page.waitForSelector('[data-rf-name="Open library"]', { timeout: 15_000 });
    await page.waitForSelector('[data-rf-name="Take row"]', { timeout: 10_000 });

    const beforeFirstTakeTitle = await page.evaluate(
      () => document.querySelector('[data-rf-name="Take row"]')?.getAttribute("title") ?? "",
    );

    const openLibNoTitle = await page.evaluate(
      () => !document.querySelector('[data-rf-name="Open library"]')?.hasAttribute("title"),
    );

    await page.click('[data-rf-name="Open library"]');
    await waitFor(page, () => document.querySelectorAll("button[data-take-id]").length === 18);

    // Arrow keys move focus across cards inside Creator Library's [data-overlay]
    await page.keyboard.press("ArrowRight");
    const firstFocusedId = await page.evaluate(() => (document.activeElement)?.getAttribute?.("data-take-id") ?? "");
    await page.keyboard.press("ArrowRight");
    const secondFocusedId = await page.evaluate(() => (document.activeElement)?.getAttribute?.("data-take-id") ?? "");
    const creatorArrowsWork = Boolean(firstFocusedId && secondFocusedId && firstFocusedId !== secondFocusedId);

    await waitFor(
      page,
      () => {
        const imgs = [...document.querySelectorAll('button[data-take-id] img[src^="data:image/jpeg;base64,"]')];
        return imgs.length >= 4 && imgs.every(img => img.complete && img.naturalWidth === 384 && img.naturalHeight === 216);
      },
    );
    const galleryCheck = await page.evaluate(() => {
      const imgs = [...document.querySelectorAll('button[data-take-id] img[src^="data:image/jpeg;base64,"]')];
      const srcs = imgs.map(img => img.getAttribute("src"));
      const allDecoded384 = imgs.every(
        img => img.complete && img.naturalWidth === 384 && img.naturalHeight === 216,
      );
      const sectionNames = [...document.querySelectorAll("[data-overlay] section[aria-label]")]
        .map(s => s.getAttribute("aria-label"))
        .filter(label => label && label !== "Marked moments");
      const buttons = [...document.querySelectorAll("[data-overlay] button")].map(b => b.textContent?.trim() ?? "");
      const bodyText = document.querySelector("[data-overlay]")?.textContent ?? "";
      return {
        cardCount: document.querySelectorAll("button[data-take-id]").length,
        posterCount: imgs.length,
        distinctPosters: new Set(srcs).size,
        allDecoded384,
        sectionNames,
        noReleasedFilter: !buttons.includes("Released"),
        noPacksButton: !buttons.includes("Packs"),
        noDiving: !/Diving Forge|\b105B\b|By dive/i.test(bodyText),
      };
    });

    const expectedSections = [
      "Intro",
      "Problem hook",
      "Demo walkthrough",
      "Pricing",
      "Q&A",
      "Wrap-up",
      "Outro / CTA",
    ];
    const sectionsMatch =
      JSON.stringify(galleryCheck.sectionNames) === JSON.stringify(expectedSections);

    await page.click('section[aria-label="Intro"] button[data-take-id]');
    await waitFor(
      page,
      () => {
        const imgs = [...document.querySelectorAll('[data-filmstrip-tiles] img[src^="data:image/jpeg;base64,"]')];
        return imgs.length === 12 && imgs.every(img => img.complete && img.naturalWidth === 192 && img.naturalHeight === 108);
      },
    );
    const watchCheck = await page.evaluate(() => {
      const imgs = [...document.querySelectorAll('[data-overlay] [data-filmstrip-tiles] img[src^="data:image/jpeg;base64,"]')];
      const buttons = [...document.querySelectorAll("[data-overlay] button")].map(b => b.textContent?.trim() ?? "");
      return {
        tileCount: imgs.length,
        allDecoded192: imgs.every(
          img => img.complete && img.naturalWidth === 192 && img.naturalHeight === 108,
        ),
        noExportButton: !buttons.includes("Export"),
      };
    });

    await clickButtonByText(page, "Mark");
    await waitFor(page, () => document.body.innerText.includes("Marked highlight at"));
    const markerPinVisible = await page.evaluate(
      () => !!document.querySelector('button[aria-label^="Jump to Highlight at"]'),
    );

    await clickButtonByText(page, "Forge");
    await waitFor(page, () => !!document.querySelector('button[aria-label^="Move In later by"]'));
    await clickButtonByText(page, "Details");
    await waitFor(page, () => !!document.querySelector('input[aria-label="Clip title"]'));

    const forgeNoExport = await page.evaluate(() => {
      const tabs = [...document.querySelectorAll('[role="tab"]')].map(t => t.textContent?.trim() ?? "");
      const dts = [...document.querySelectorAll("dl dt")].map(dt => dt.textContent?.trim() ?? "");
      return !tabs.includes("Export") && !dts.includes("Exports");
    });

    await clickButtonByText(page, "Good");
    await waitFor(page, () => {
      const btn = [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Good");
      return btn?.getAttribute("aria-pressed") === "true" && !btn.disabled;
    });

    // 800x500 in Creator Forge: picture, playback, trim, and inspector stay on screen together
    await page.setViewport({ width: 800, height: 500 });
    await waitForSettledLayout(page);
    const creatorForge800x500 = await page.evaluate(() => {
      const play = [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Play" || b.textContent?.trim() === "Pause");
      const setIn = [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Set In");
      const inspector = document.querySelector('aside[aria-label="Forge inspector"]');
      const pb = play?.getBoundingClientRect();
      const sb = setIn?.getBoundingClientRect();
      const ib = inspector?.getBoundingClientRect();
      return Boolean(
        pb && pb.bottom <= 500 && pb.top >= 0 &&
        sb && sb.bottom <= 500 && sb.top >= 0 &&
        ib && ib.right <= 801 && ib.top < 500,
      );
    });
    await page.setViewport({ width: 1440, height: 900 });
    await waitForSettledLayout(page);

    // Escape returns from clip -> gallery -> Forge in Creator Library
    await page.evaluate(() => (document.activeElement)?.blur?.());
    await page.keyboard.press("Escape");
    await waitFor(page, () => document.querySelectorAll("button[data-take-id]").length === 18);
    await page.keyboard.press("Escape");
    await waitFor(page, () => !document.querySelector("[data-overlay]"));
    const afterFirstTakeTitle = await page.evaluate(
      () => document.querySelector('[data-rf-name="Take row"]')?.getAttribute("title") ?? "",
    );
    const keepStatusSynced =
      beforeFirstTakeTitle !== "Good" && afterFirstTakeTitle === "Good";

    return {
      PASS:
        openLibNoTitle &&
        creatorArrowsWork &&
        creatorForge800x500 &&
        galleryCheck.cardCount === 18 &&
        galleryCheck.posterCount >= 4 &&
        galleryCheck.distinctPosters === galleryCheck.posterCount &&
        galleryCheck.allDecoded384 &&
        sectionsMatch &&
        galleryCheck.noReleasedFilter &&
        galleryCheck.noPacksButton &&
        galleryCheck.noDiving &&
        watchCheck.tileCount === 12 &&
        watchCheck.allDecoded192 &&
        watchCheck.noExportButton &&
        markerPinVisible &&
        forgeNoExport &&
        keepStatusSynced,
      galleryCheck,
      sectionsMatch,
      watchCheck,
      markerPinVisible,
      forgeNoExport,
      beforeFirstTakeTitle,
      afterFirstTakeTitle,
      keepStatusSynced,
    };
  });

  await run("creatorForgeSimLibrary", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await page.evaluate(() => {
      try {
        sessionStorage.removeItem("rf-opened-project");
        for (const key of Object.keys(localStorage)) {
          if (key.startsWith("rf-creator-library-")) localStorage.removeItem(key);
        }
      } catch {
        // Fresh about:blank context has no origin storage yet.
      }
    });
    await navigate(page, `${base}/?ui=forge&data=sim`);
    await waitFor(
      page,
      () =>
        !!document.querySelector('[data-rf-name="Start recording"]') ||
        [...document.querySelectorAll("button,a")].some(el => /new project/i.test(el.textContent ?? "")),
      30_000,
    );
    const needsPicker = await page.evaluate(() => !document.querySelector('[data-rf-name="Start recording"]'));
    if (needsPicker) {
      await clickText(page, /new project/i);
      await clickText(page, /open\s*→|^open$/i);
    }
    await page.waitForSelector('[data-rf-name="Start recording"]', { timeout: 15_000 });
    await page.click('[data-rf-name="Start recording"]');
    await waitFor(
      page,
      () =>
        [...document.querySelectorAll('[data-rf-name="Take row"] [data-rf-name="Take duration"]')].some(
          el => {
            const text = el.textContent?.trim() ?? "";
            return text.length > 0 && text !== "00:00";
          },
        ),
      15_000,
    );

    await page.click('[data-rf-name="Open library"]');
    await waitFor(
      page,
      () => {
        const img = document.querySelector('button[data-take-id] img[src^="data:image/jpeg;base64,"]');
        return Boolean(img && img.complete && img.naturalWidth === 384 && img.naturalHeight === 216);
      },
      10_000,
    );
    const simGallery = await page.evaluate(() => {
      const img = document.querySelector('button[data-take-id] img[src^="data:image/jpeg;base64,"]');
      return {
        cards: document.querySelectorAll("button[data-take-id]").length,
        hasSegment1: document.body.innerText.includes("Segment 1"),
        decoded384: !!img && img.complete && img.naturalWidth === 384 && img.naturalHeight === 216,
      };
    });

    await page.click("button[data-take-id]");
    await waitFor(
      page,
      () => {
        const imgs = [...document.querySelectorAll('[data-filmstrip-tiles] img[src^="data:image/jpeg;base64,"]')];
        return imgs.length >= 1 && imgs.every(img => img.complete && img.naturalWidth > 0);
      },
      10_000,
    );

    // Wait for underlying live recording duration to tick at least once while Watch stays open and alert-free
    const initialDur = await page.evaluate(
      () => document.querySelector('[data-rf-name="Take duration"]')?.textContent?.trim() ?? "",
    );
    await waitFor(
      page,
      prev => {
        const cur = document.querySelector('[data-rf-name="Take duration"]')?.textContent?.trim() ?? "";
        return cur !== prev && cur.length > 0;
      },
      8_000,
      initialDur,
    );
    await waitForSettledLayout(page, { selectors: ["[data-overlay]"] });

    const simWatchStable = await page.evaluate(() => ({
      alerts: document.querySelectorAll('[role="alert"]').length,
      tiles: document.querySelectorAll('[data-filmstrip-tiles] img[src^="data:image/jpeg;base64,"]').length,
    }));

    await clickButtonByText(page, "Back to Forge");
    await waitFor(page, () => !document.querySelector("[data-overlay]"));

    return {
      PASS:
        simGallery.cards >= 1 &&
        simGallery.hasSegment1 &&
        simGallery.decoded384 &&
        simWatchStable.alerts === 0 &&
        simWatchStable.tiles >= 1,
      simGallery,
      simWatchStable,
    };
  });

  const expected = [
    "dvrLibraryWatchForge",
    "damagedSidecarRecovery",
    "honestTwoGopFilmstrip",
    "creatorTransferProof",
    "creatorForgeDemoLibrary",
    "creatorForgeSimLibrary",
  ];
  const PASS = expected.every(k => results[k]?.PASS);
  return { PASS, results };
}

/** Nothing typed or trimmed disappears without a question. */
export async function libraryUnsavedTest(page, base) {
  const { results, run } = createSectionRunner(page, "library-unsaved");
  const shotsDir = process.env.CAPTURE_SHOTS_DIR || "";
  if (shotsDir) mkdirSync(shotsDir, { recursive: true });
  const snap = async name => {
    if (!shotsDir) return;
    for (const [width, height] of [[1440, 900], [1280, 720]]) {
      await page.setViewport({ width, height });
      await page.screenshot({ path: join(shotsDir, `${name}-${width}.png`) });
    }
  };
  // The browser's own question before a page with unsaved work goes away.
  const browserAsks = [];
  page.on("dialog", dialog => { browserAsks.push(dialog.type()); void dialog.accept(); });
  const title = 'input[aria-label="Clip title"]';
  const asked = () => waitFor(page, () => document.querySelector("dialog")?.open, 3_000);
  const closed = () => waitFor(page, () => !document.querySelector("dialog"), 3_000);
  const question = () => page.evaluate(() => ({
    text: document.querySelector("dialog")?.innerText ?? "",
    focus: document.activeElement?.textContent?.trim() ?? "",
    fits: (r => !!r && r.top >= 0 && r.bottom <= innerHeight && r.left >= 0 && r.right <= innerWidth)(document.querySelector("dialog")?.getBoundingClientRect()),
  }));
  const typed = () => page.evaluate(sel => document.querySelector(sel)?.value, title);
  const position = () => page.evaluate(() => document.body.innerText.match(/(\d) of 4/)?.[1]);
  const left = () => waitFor(page, () => document.body.innerText.includes("Returned from Library"), 3_000);
  const edit = async () => {
    await page.setViewport({ width: 1280, height: 720 });
    await navigate(page, `${base}/?fixture=library`);
    await page.waitForSelector("button[data-take-id]");
    await openFirst();
  };
  const openFirst = async () => {
    await page.click("button[data-take-id]");
    await waitFor(page, () => [...document.querySelectorAll("button")].some(b => b.textContent?.trim() === "Forge"));
    await clickButtonByText(page, "Forge");
    await clickButtonByText(page, "Details");
    await page.waitForSelector(title);
  };

  await run("backToCameraAsksAboutATitle", async () => {
    await edit();
    await page.type(title, "Good entry");
    await clickButtonByText(page, "Back to camera");
    await asked();
    const first = await question();
    await snap("10-title-question");
    await page.keyboard.press("Escape");
    await closed();
    const stayed = await typed();
    // Only the keyboard from here on: Stay has the focus, two steps back is Save and leave.
    await page.evaluate(() => [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Back to camera").focus());
    await page.keyboard.press("Enter");
    await asked();
    await page.keyboard.down("Shift");
    await page.keyboard.press("Tab");
    await page.keyboard.press("Tab");
    await page.keyboard.up("Shift");
    const chosen = (await question()).focus;
    await page.keyboard.press("Enter");
    await left();
    await clickButtonByText(page, "Reopen Library");
    await waitFor(page, () => document.body.innerText.includes("Good entry"));
    return { PASS: first.focus === "Stay" && first.fits && first.text.includes("the details") && stayed === "Good entry" && chosen === "Save and leave",
      first, stayed, chosen };
  });

  await run("leavingWithoutSavingDropsOnlyTheChange", async () => {
    await edit();
    await page.click('button[aria-label^="Move In later by"]');
    await waitFor(page, () => [...document.querySelectorAll("button")].some(b => b.textContent?.trim() === "Save trim"));
    await clickButtonByText(page, "Back to camera");
    await asked();
    const trim = await question();
    await clickButtonByText(page, "Leave without saving");
    await left();
    await clickButtonByText(page, "Reopen Library");
    await page.waitForSelector("button[data-take-id]");
    await new Promise(done => setTimeout(done, 300));
    const again = await page.evaluate(() => !!document.querySelector("dialog"));
    await openFirst();
    const text = await page.evaluate(() => document.body.innerText);
    await clickButtonByText(page, "Next");
    await waitFor(page, () => document.body.innerText.includes("2 of 4"));
    await page.click('button[aria-label^="Move In later by"]');
    await clickButtonByText(page, "Trim");
    await asked();
    await clickButtonByText(page, "Leave without saving");
    await closed();
    const trimClosed = await page.evaluate(() => [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Trim").getAttribute("aria-pressed") === "false");
    return { PASS: trimClosed && trim.text.includes("the trim") && !again && text.includes("Full clip"), trim, again };
  });

  await run("everyWayOutAsks", async () => {
    await edit();
    await page.type(title, "Draft");
    const seen = {};
    for (const label of ["Library", "Watch", "Next", "Export", "Queue"]) {
      await clickButtonByText(page, label);
      await asked();
      seen[label] = await typed();
      await clickButtonByText(page, "Stay");
      await closed();
    }
    await page.evaluate(() => { history.back(); });
    await asked();
    seen.history = await typed();
    await page.evaluate(() => { history.back(); }); // Back again means Stay.
    await closed();
    // Forward is not Back, so it asks nothing.
    await page.evaluate(() => { dispatchEvent(new PopStateEvent("popstate", { state: { rfBack: true } })); });
    seen.forward = await page.evaluate(() => document.querySelector("dialog") ? "asked" : "Draft");
    // The side button on Linux and macOS, as the desktop host sends it. The history may ignore it there.
    const sideButton = () => page.evaluate(() => {
      history.back = () => {};
      const event = new MouseEvent("mouseup", { button: 3, bubbles: true, cancelable: true });
      document.elementFromPoint(400, 300).dispatchEvent(event);
      if (!event.defaultPrevented) history.back();
      delete history.back;
    });
    await sideButton();
    await asked();
    seen.sideButton = await typed();
    // Another way back is another press here, however soon it comes.
    await page.keyboard.press("Escape");
    await closed();
    await sideButton();
    await asked();
    await sideButton();
    await closed();
    // The same on Windows. One press asks once, a second one means Stay.
    const altLeft = async () => { await page.keyboard.down("Alt"); await page.keyboard.press("ArrowLeft"); await page.keyboard.up("Alt"); };
    for (const press of [() => page.mouse.click(400, 300, { button: "back" }), altLeft]) {
      await press();
      await asked();
      await new Promise(done => setTimeout(done, 300));
      if (!await page.evaluate(() => document.querySelector("dialog")?.open)) seen.twice = "one press acted twice";
      await press();
      await closed();
    }
    await clickButtonByText(page, "Next");
    await asked();
    await clickButtonByText(page, "Save and leave");
    await waitFor(page, () => document.body.innerText.includes("2 of 4"));
    await page.click('button[aria-label^="Move In later by"]');
    await clickButtonByText(page, "Previous");
    await asked();
    const before = await position();
    await clickButtonByText(page, "Leave without saving");
    await waitFor(page, () => document.body.innerText.includes("1 of 4"));
    await waitFor(page, sel => document.querySelector(sel)?.value === "Draft", 3_000, title);
    return { PASS: Object.values(seen).every(v => v === "Draft") && before === "2", seen, before };
  });

  await run("aFailedSaveKeepsTheText", async () => {
    await edit();
    await page.type(title, "Keep me");
    await page.evaluate(() => { window.__RF_LIBRARY_FIXTURE__.intercept = request => request.op === "set_meta"
      ? { kind: "rejected", code: "storage_error", message: "The local library could not verify or save these details." } : undefined; });
    await clickButtonByText(page, "Back to camera");
    await asked();
    await clickButtonByText(page, "Save and leave");
    await waitFor(page, () => document.querySelector("dialog")?.innerText.includes("could not be saved"), 3_000);
    const failed = await question();
    await snap("11-save-failed");
    await page.keyboard.press("Enter");
    await closed();
    const kept = await typed();
    await page.evaluate(() => { window.__RF_LIBRARY_FIXTURE__.intercept = undefined; });
    await clickButtonByText(page, "Back to camera");
    await asked();
    await clickButtonByText(page, "Save and leave");
    await left();
    return { PASS: failed.focus === "Stay" && failed.fits && kept === "Keep me", failed, kept };
  });

  await run("aTypedTagAndANoteCount", async () => {
    await edit();
    await page.type('input[aria-label="Add tag"]', "keeper");
    await snap("12-typed-tag");
    await clickButtonByText(page, "Library");
    await asked();
    await clickButtonByText(page, "Save and leave");
    await page.waitForSelector("button[data-take-id]");
    await waitFor(page, () => document.body.innerText.includes("keeper"));
    await clickButtonByText(page, "Packs");
    await page.click('input[role="switch"]');
    await waitFor(page, () => document.body.innerText.includes("By dive"));
    await openFirst();
    await clickButtonByText(page, "Dive note");
    await page.waitForSelector('input[placeholder^="e.g. 105B"]');
    await page.type('input[placeholder^="e.g. 105B"]', "203C");
    await page.keyboard.press("Escape");
    await asked();
    const note = await question();
    await clickButtonByText(page, "Save and leave");
    await closed();
    await waitFor(page, () => !document.querySelector('input[placeholder^="e.g. 105B"]'), 3_000);
    await clickButtonByText(page, "Dive note");
    const saved = await waitFor(page, () => document.querySelector('input[placeholder^="e.g. 105B"]')?.value, 3_000);
    return { PASS: note.text.includes("the note") && saved === "105B203C", note, saved };
  });

  await run("closingTheWindowAsksOnlyWhileSomethingIsUnsaved", async () => {
    await edit();
    // Stands in for the desktop host, which waits for the page only while it listens.
    await page.evaluate(() => {
      const handlers = new Map();
      let id = 0;
      window.__closing = { listening: 0, destroyed: 0, request: () => handlers.forEach(h => h({ event: "tauri://close-requested", id: 1, payload: null })) };
      window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
      window.__TAURI_INTERNALS__ = {
        metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
        transformCallback: callback => { handlers.set(++id, callback); return id; },
        async invoke(command) {
          if (command === "plugin:event|listen") { window.__closing.listening++; return id; }
          if (command === "plugin:event|unlisten") window.__closing.listening--;
          if (command === "plugin:window|destroy") window.__closing.destroyed++;
        },
      };
    });
    const state = () => page.evaluate(() => ({ listening: window.__closing.listening, destroyed: window.__closing.destroyed }));
    const calm = await state();
    await page.type(title, "Late idea");
    await waitFor(page, () => window.__closing.listening === 1, 3_000);
    await page.evaluate(() => window.__closing.request());
    await asked();
    const held = await state();
    await clickButtonByText(page, "Save and leave");
    await waitFor(page, () => window.__closing.destroyed === 1, 3_000);
    await waitFor(page, () => window.__closing.listening === 0, 3_000);
    return { PASS: calm.listening === 0 && held.destroyed === 0, calm, held };
  });

  await run("reloadingAsksOnlyWithUnsavedWork", async () => {
    const before = browserAsks.length;
    await edit();
    await page.type(title, "Late idea");
    await edit();
    return { PASS: before === 0 && browserAsks.join() === "beforeunload", before, browserAsks };
  });

  const first = "4".repeat(32);
  const codeField = 'input[placeholder^="e.g. 105B"]';
  const openWithPack = async (reload = true) => {
    if (reload) {
      await page.setViewport({ width: 1280, height: 720 });
      await navigate(page, `${base}/?fixture=library`);
      await page.waitForSelector("button[data-take-id]");
      await clickButtonByText(page, "Packs");
      await page.click('input[role="switch"]');
      await waitFor(page, () => document.body.innerText.includes("By dive"));
    }
    await openFirst();
  };
  const openNote = async () => {
    await clickButtonByText(page, "Dive note");
    await page.waitForSelector(codeField);
  };
  const retype = async (selector, text) => {
    await page.$eval(selector, field => { field.focus(); field.select(); });
    await page.keyboard.press("Backspace");
    if (text) await page.type(selector, text);
  };
  const codeValue = () => page.evaluate(sel => document.querySelector(sel)?.value, codeField);
  const later = '[aria-label^="Move In later by"]';
  const problem = text => waitFor(page, t => document.querySelector("dialog")?.innerText.includes(t), 3_000, text);
  const library = (port, request) => page.evaluate((port, request) => window.__RF_LIBRARY_FIXTURE__.library[port].step(request), port, request);
  const noteElsewhere = () => library("packPort", { op: "set_annotation", pack_id: "diving-forge", take_id: first, expected_revision: "1",
    payload: { dive_code: "101A", board: "1m", note: "Newer" } });
  const savedNote = async () => (await library("packPort", { op: "list_annotations", pack_id: "diving-forge" })).annotations.find(a => a.take_id === first);
  const savedTake = async () => (await library("reviewPort", { op: "list" })).takes.find(t => t.take_id === first);
  /** A TV mirrors the private screen, and then it is private again. */
  const loseTheScreen = async () => {
    await page.evaluate(() => {
      const fixture = window.__RF_LIBRARY_FIXTURE__;
      fixture.intercept = r => r.op === "describe" ? { kind: "blocked", code: "mirrored_display", message: "Shared screen.", only_tv: false } : undefined;
      fixture.recheck();
    });
    await waitFor(page, () => document.body.innerText.includes("Shared screen."));
    const silent = await page.evaluate(() => !document.querySelector("dialog"));
    await page.evaluate(() => { window.__RF_LIBRARY_FIXTURE__.intercept = undefined; });
    await clickButtonByText(page, "Back to camera");
    await left();
    return silent;
  };

  await run("aNoteConflictKeepsTheText", async () => {
    await openWithPack();
    await openNote();
    await retype(codeField, "203C");
    await noteElsewhere();
    await clickButtonByText(page, "Back to camera");
    await asked();
    await clickButtonByText(page, "Save and leave");
    await problem("changed somewhere else");
    await clickButtonByText(page, "Stay");
    await closed();
    const kept = await codeValue();
    return { PASS: kept === "203C" && (await savedNote()).data.dive_code === "101A", kept };
  });

  await run("aNoteAndATrimAreSavedTogether", async () => {
    await openWithPack();
    await openNote();
    await retype(codeField, "203C");
    await page.click(later);
    await clickButtonByText(page, "Back to camera");
    await asked();
    await clickButtonByText(page, "Save and leave");
    await left();
    const note = await savedNote(), take = await savedTake();
    return { PASS: note.data.dive_code === "203C" && take.trim_start_ms === 500, note, take };
  });

  await run("aNoteThatCannotBeSavedSaysWhy", async () => {
    await openWithPack();
    await openNote();
    await retype(codeField, "a drill with far too long a name");
    await clickButtonByText(page, "Back to camera");
    await asked();
    await clickButtonByText(page, "Save and leave");
    await problem("at most 24 characters");
    await clickButtonByText(page, "Stay");
    await closed();
    // The same text as before is not a change.
    await retype(codeField, "105B");
    await clickButtonByText(page, "Back to camera");
    await left();
    return { PASS: true };
  });

  await run("aTrimDoesNotLockANote", async () => {
    await openWithPack();
    await openNote();
    await retype(codeField, "a drill with far too long a name");
    await page.click(later);
    await clickButtonByText(page, "Back to camera");
    await asked();
    await clickButtonByText(page, "Save and leave");
    await problem("at most 24 characters");
    await clickButtonByText(page, "Stay");
    await closed();
    const locked = await page.$eval(codeField, field => field.matches(":disabled"));
    await retype(codeField, "203C");
    await clickButtonByText(page, "Save note");
    await waitFor(page, () => document.body.innerText.includes("Note saved."));
    await clickButtonByText(page, "Cancel");
    await waitFor(page, sel => !document.querySelector(sel), 3_000, codeField);
    return { PASS: !locked && (await savedNote()).data.dive_code === "203C" && (await savedTake()).trim_start_ms === 0, locked };
  });

  for (const [op, port] of [["set_meta", "metaPort"], ["set_trim", "reviewPort"]]) {
    await run(`leavingLeavesAHungSave_${op}`, async () => {
      await edit();
      if (op === "set_meta") await page.type(title, "Mine");
      else await page.click(later);
      await page.evaluate((op, port) => {
        const fixture = window.__RF_LIBRARY_FIXTURE__;
        fixture.intercept = r => r.op === op ? new Promise(done => { window.__late = () => done(fixture.library[port].step(r)); }) : undefined;
      }, op, port);
      await clickButtonByText(page, "Next");
      await asked();
      await clickButtonByText(page, "Save and leave");
      await waitFor(page, () => [...document.querySelectorAll("dialog button")].some(b => !b.disabled && b.textContent.trim() === "Leave without saving"), 8_000);
      await clickButtonByText(page, "Leave without saving");
      await waitFor(page, () => document.body.innerText.includes("2 of 4"), 3_000);
      await waitFor(page, sel => document.querySelector(sel)?.value === "", 3_000, title);
      await page.type(title, "Next clip");
      await page.evaluate(() => { window.__RF_LIBRARY_FIXTURE__.intercept = undefined; window.__late(); });
      await new Promise(done => setTimeout(done, 300));
      const kept = await typed(), at = await position();
      const clean = await page.evaluate(() => !/Trim saved|Details saved/.test(document.body.innerText));
      await clickButtonByText(page, "Save details");
      await waitFor(page, () => document.body.innerText.includes("Details saved."), 3_000);
      await clickButtonByText(page, "Library");
      await page.waitForSelector("button[data-take-id]");
      return { PASS: kept === "Next clip" && at === "2" && clean, kept, at, clean };
    });
  }

  await run("aFilterDoesNotDropATitle", async () => {
    await openWithPack();
    await clickButtonByText(page, "Queue");
    await page.type('input[aria-label="Filter by dive code"]', "105B");
    await waitFor(page, () => document.body.innerText.includes("1 of 2"));
    await clickButtonByText(page, "Details");
    await page.waitForSelector(title);
    await page.type(title, "Good entry");
    await openNote();
    await retype(codeField, "203C");
    await clickButtonByText(page, "Save note");
    await waitFor(page, () => document.body.innerText.includes("Note saved."));
    const kept = await typed();
    await clickButtonByText(page, "Save details");
    await waitFor(page, () => document.body.innerText.includes("1 of 1")); // Only now the filter may move on.
    const meta = await library("metaPort", { op: "get_meta", take_id: first });
    return { PASS: kept === "Good entry" && meta.meta?.body.title === "Good entry", kept, meta };
  });

  await run("aTrimConflictKeepsATitle", async () => {
    await edit();
    await page.type(title, "Good entry");
    await page.click(later);
    await library("reviewPort", { op: "set_trim", take_id: first, expected_revision: "0", trim_start_ms: 2000, trim_end_ms: 8000 });
    await clickButtonByText(page, "Save trim");
    await waitFor(page, () => document.body.innerText.includes("The latest trim is loaded"));
    const kept = await typed();
    return { PASS: kept === "Good entry" && (await savedTake()).trim_start_ms === 2000, kept };
  });

  await run("keptNoteWaitsForItsOwnClip", async () => {
    await openWithPack();
    await openNote();
    await retype(codeField, "203C");
    const silent = await loseTheScreen();
    await page.evaluate(() => {
      window.__RF_LIBRARY_FIXTURE__.intercept = r => r.op === "list_annotations" ? new Promise(done => { window.__packs = () => done(undefined); }) : undefined;
    });
    await clickButtonByText(page, "Reopen Library");
    await asked();
    await clickButtonByText(page, "Continue");
    await closed();
    await clickButtonByText(page, "Next"); // The pack is still loading, but the note exists.
    await asked();
    const waiting = await question();
    await page.evaluate(() => window.__packs());
    await new Promise(done => setTimeout(done, 300));
    const stillAsking = await page.evaluate(() => !!document.querySelector("dialog"));
    await clickButtonByText(page, "Stay");
    await waitFor(page, sel => document.querySelector(sel)?.value === "203C", 3_000, codeField);
    return { PASS: silent && waiting.text.includes("the note") && stillAsking && await position() === "1", silent, waiting, stillAsking };
  });

  await run("keptWorkNeverOverwritesNewerWork", async () => {
    await openWithPack();
    await page.type(title, "Mine");
    await openNote();
    await retype(codeField, "203C");
    await page.click(later);
    await loseTheScreen();
    await noteElsewhere();
    await library("reviewPort", { op: "set_trim", take_id: first, expected_revision: "0", trim_start_ms: 2000, trim_end_ms: 8000 });
    await library("metaPort", { op: "set_meta", take_id: first, expected_revision: "0", body: { keep_status: "good", title: "Theirs", note: "", tags: [], markers: [] } });
    await clickButtonByText(page, "Reopen Library");
    await asked();
    await clickButtonByText(page, "Continue");
    await closed();
    await page.waitForSelector(codeField);
    await waitFor(page, () => /This note was changed somewhere else/.test(document.body.innerText) && /trim of this clip was changed somewhere else/.test(document.body.innerText), 3_000);
    const shown = { title: await typed(), code: await codeValue() };
    await clickButtonByText(page, "Back to camera");
    await asked();
    await clickButtonByText(page, "Save and leave");
    await problem("could not be saved");
    const note = await savedNote(), take = await savedTake(), meta = await library("metaPort", { op: "get_meta", take_id: first });
    return { PASS: shown.title === "Mine" && shown.code === "203C" && note.data.dive_code === "101A" && take.trim_start_ms === 2000 && meta.meta.body.title === "Theirs",
      shown, note, take, meta };
  });

  for (const others of [true, false]) await run(`keptWorkOfADeletedClipSaysSo_${others ? "others" : "none"}Left`, async () => {
    await edit();
    await page.type(title, "Mine");
    await loseTheScreen();
    await page.evaluate(async (id, others) => {
      const { takes } = await window.__RF_LIBRARY_FIXTURE__.library.reviewPort.step({ op: "list" });
      window.__RF_LIBRARY_FIXTURE__.intercept = r => r.op === "list" ? { kind: "takes", takes: takes.filter(t => others && t.take_id !== id) } : undefined;
    }, first, others);
    await clickButtonByText(page, "Reopen Library");
    await asked();
    const shown = await question();
    await clickButtonByText(page, "Discard changes");
    await closed();
    return { PASS: shown.text.includes("no longer in the Library") && !shown.text.includes("Continue"), shown };
  });

  await run("theQuestionOwnsTheKeys", async () => {
    await edit();
    await page.type(title, "Mine");
    const player = () => page.evaluate(() => ({
      play: [...document.querySelectorAll("button")].some(b => b.textContent?.trim() === "Play"),
      trim: [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Trim")?.getAttribute("aria-pressed"),
      markers: document.body.innerText.match(/\d+ moments?/)?.[0],
    }));
    const before = await player();
    await clickButtonByText(page, "Back to camera");
    await asked();
    await page.mouse.click(5, 5);
    for (const key of ["i", "o", "m"]) await page.keyboard.press(key);
    const inside = await page.evaluate(() => !!document.activeElement?.closest("dialog"));
    // A save that never answers switches off the button that has the focus.
    await page.evaluate(() => { window.__RF_LIBRARY_FIXTURE__.intercept = r => r.op === "set_meta" ? new Promise(() => {}) : undefined; });
    await page.focus("dialog button");
    await page.keyboard.press("Enter");
    await new Promise(done => setTimeout(done, 200));
    for (const key of ["i", "o", "m"]) await page.keyboard.press(key);
    const after = await player();
    const saving = await question();
    await waitFor(page, () => [...document.querySelectorAll("dialog button")].some(b => !b.disabled && b.textContent.trim() === "Leave without saving"), 8_000);
    const slow = await question();
    await clickButtonByText(page, "Leave without saving");
    await left();
    return { PASS: JSON.stringify(before) === JSON.stringify(after) && inside && saving.focus === "Stay" && /longer than usual/.test(slow.text), before, after, inside, saving, slow };
  });

  await run("theQuestionWorksOverTheReportSheet", async () => {
    await edit();
    await page.evaluate(() => {
      window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
      window.__TAURI_INTERNALS__ = {
        metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
        transformCallback: callback => { window.__close = () => callback({ event: "tauri://close-requested", id: 1, payload: null }); return 1; },
        async invoke(command) { if (command === "plugin:event|listen") { window.__heard = true; return 1; } },
      };
    });
    await page.type(title, "Mine");
    await waitFor(page, () => window.__heard, 3_000);
    await page.evaluate(() => { delete window.__TAURI_INTERNALS__; });
    await page.keyboard.down("Control"); await page.keyboard.down("Shift");
    await page.keyboard.press("KeyI");
    await page.keyboard.up("Shift"); await page.keyboard.up("Control");
    await waitFor(page, () => document.body.innerText.includes("Report"));
    await page.waitForSelector('[data-overlay]:not(dialog)');
    await page.evaluate(() => window.__close());
    await asked();
    await page.keyboard.press("Enter"); // Stay has the focus.
    await closed();
    await page.evaluate(() => window.__close());
    await asked();
    await page.keyboard.press("Escape");
    await closed();
    const sheet = await page.evaluate(() => !!document.querySelector("[data-overlay]:not(dialog)"));
    return { PASS: sheet, sheet };
  });

  await run("aMarkerLabelCanBeSettled", async () => {
    await edit();
    await page.type('input[aria-label="Marker label"]', "Splash");
    await clickButtonByText(page, "Save details");
    await waitFor(page, () => document.body.innerText.includes("no marker for it yet"), 3_000);
    await clickButtonByText(page, "Discard");
    await clickButtonByText(page, "Back to camera");
    await left();
    return { PASS: true };
  });

  await run("textFieldsKeepTheirMenu", async () => {
    await edit();
    await page.evaluate(() => {
      window.__menus = [];
      window.addEventListener("contextmenu", e => window.__menus.push(e.defaultPrevented));
    });
    await page.click(title, { button: "right" });
    await page.keyboard.press("Escape");
    await page.click('[aria-label="Clip timeline"]', { button: "right" }); // No menu opens here, so there is none to close.
    await page.evaluate(sel => { document.querySelector(sel).readOnly = true; }, title);
    await page.click(title, { button: "right" });
    await page.keyboard.press("Escape");
    // Selected text can be copied, other text has no menu.
    await page.evaluate(() => getSelection().selectAllChildren(document.querySelector("dd")));
    await page.click("dd", { button: "right" });
    await page.keyboard.press("Escape");
    await page.evaluate(() => getSelection().removeAllRanges());
    await page.evaluate(() => document.querySelector("dt").dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })));
    const menus = await page.evaluate(() => window.__menus);
    return { PASS: menus.join() === "false,true,false,false,true", menus };
  });

  await run("brokenClipCardSaysProblemOnce", async () => {
    await navigate(page, `${base}/?ui=library&source=dvr`);
    await waitFor(page, () => Boolean(window.__RF_LIBRARY_FIXTURE__) && document.querySelectorAll("button[data-take-id]").length > 0);
    await page.evaluate(() => {
      const fixture = window.__RF_LIBRARY_FIXTURE__;
      fixture.intercept = req =>
        req.op === "describe"
          ? { kind: "blocked", code: "mirrored_display", message: "Shared screen.", only_tv: false }
          : undefined;
      fixture.recheck();
    });
    await waitFor(page, () => document.body.innerText.includes("Shared screen."));
    await page.evaluate(() => {
      const fixture = window.__RF_LIBRARY_FIXTURE__;
      fixture.intercept = async req => {
        if (req.op === "list") {
          const reply = await fixture.library.reviewPort.step(req);
          if (reply.kind === "takes") {
            return {
              ...reply,
              broken: [
                { take_id: "b".repeat(32), created_at_utc: "2026-12-28T12:00:00.000Z", problem: "missing" },
              ],
            };
          }
        }
        return undefined;
      };
      fixture.recheck();
    });
    await page.waitForSelector('[data-broken-clip="missing"]', { timeout: 10_000 });
    const check = await page.evaluate(() => {
      const card = document.querySelector('[data-broken-clip="missing"]');
      const media = card?.querySelector(".rf-media-edge")?.textContent ?? "";
      const words = card?.querySelector(".rf-clip-words")?.textContent ?? "";
      const all = card?.textContent ?? "";
      const matches = all.match(/Video file is missing/g) ?? [];
      return {
        count: matches.length,
        inMedia: media.includes("Video file is missing"),
        inWords: words.includes("Video file is missing"),
      };
    });
    return { PASS: check.count === 1 && check.inMedia && !check.inWords, ...check };
  });

  return { PASS: Object.values(results).every(r => r.PASS), results };
}
