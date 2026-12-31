#!/usr/bin/env bun
// ui-checks.mjs: consolidated Studio UI regression sections (timeline strip, chapter flags,
// include-flash, theater, settings drag line, trick-play popup, design-style switching,
// font axis, and Studio geometry/a11y/theme oracles). Run via `bun run verify:ui`.
import { clickText, createSectionRunner, openProject, standalone, waitFor } from "./lib/browser.mjs";
import {
  assertAccessibleNames,
  assertFocusSurvival,
  assertThemeMediaInvariance,
  assertViewportMatrix,
  waitForSettledLayout,
} from "./lib/uiOracles.mjs";

if (import.meta.main) await standalone(uiChecks);

export async function uiChecks(p, base) {
  const { results, run: section } = createSectionRunner(p, "ui-checks");

  await openProject(p, base);
  const toggle = 'button[title="Export options"]';
  const menu = '[data-module="action-bar"] [role="menu"]';
  const quickExport = async () => {
    await p.click(toggle);
    const item = await p.$eval(`${menu} [role="menuitem"]:last-child`, el => {
      const rect = el.getBoundingClientRect();
      const panel = el.closest('[role="menu"]').getBoundingClientRect();
      const bar = el.closest('[data-module="action-bar"]');
      const scroll = bar.querySelector('.overflow-x-auto').getBoundingClientRect();
      const split = bar.querySelector('button[title^="Export "]').getBoundingClientRect();
      const x = rect.left + rect.width / 2, y = rect.top + rect.height / 2;
      return {
        x, y, hit: el.contains(document.elementFromPoint(x, y)),
        visible: panel.left >= 0 && panel.right <= innerWidth && panel.top >= 0 && panel.bottom <= bar.getBoundingClientRect().top,
        separate: scroll.right <= split.left,
      };
    });
    // A DOM click would activate the item even if a parent clipped the menu.
    await p.mouse.click(item.x, item.y);
    return { ...item, closed: !await p.$(menu) };
  };
  const fullMessage = text => [...document.querySelectorAll('[role="status"]')].some(el =>
    el.textContent.includes(text) && el.clientWidth > 0 && el.scrollWidth <= el.clientWidth && el.scrollHeight <= el.clientHeight);
  await section("emptyQuickExport", async () => {
    const original = p.viewport();
    const sizes = [];
    try {
      for (const [width, height] of [[1440, 900], [800, 500]]) {
        await p.setViewport({ width, height });
        await waitForSettledLayout(p, { selectors: [toggle] });
        const item = await quickExport();
        const message = await p.evaluate(fullMessage, "Nothing to export. Record a Take or mark one Good.");
        sizes.push({ width, ...item, message });
        if (!item.closed) await p.keyboard.press("Escape");
      }
    } finally {
      await p.setViewport(original);
    }
    return { sizes, PASS: sizes.every(s => s.hit && s.visible && s.separate && s.closed && s.message) };
  });
  await section("exportMenuKeys", async () => {
    await p.focus(toggle);
    await p.keyboard.press("Enter");
    const focused = text => {
      const item = document.activeElement;
      return item.textContent.includes(text) && getComputedStyle(item).outlineStyle !== "none";
    };
    const first = await p.evaluate(focused, "Review in Export-Prep");
    await p.keyboard.press("ArrowDown");
    const second = await p.evaluate(focused, "Quick export to MP4");
    await p.keyboard.press("Escape");
    const restored = !await p.$(menu) && await p.$eval(toggle, el => el === document.activeElement);
    await p.keyboard.press("Enter");
    await p.keyboard.press("Tab");
    const tab = await p.evaluate(focused, "Quick export to MP4");
    await p.keyboard.press("Enter");
    const activated = !await p.$(menu) && await p.$eval(toggle, el => el === document.activeElement);
    await p.click(toggle);
    await p.mouse.click(2, 100);
    const outside = !await p.$(menu);
    return { first, second, restored, tab, activated, outside, PASS: first && second && restored && tab && activated && outside };
  });
  await section("emptyExport", async () => {
    await clickText(p, /^Export-Prep/i, "button", "title");
    await p.keyboard.press("e");
    const message = "Nothing to export. Record a Take or mark one Good.";
    await waitFor(p, fullMessage, 2000, message);
    await new Promise(resolve => setTimeout(resolve, 8200));
    return { message, PASS: await p.evaluate(fullMessage, message) };
  });
  await clickText(p, /^Capture-Edit/i, "button", "title");
  await p.$eval('[data-rf-name="Start recording"]', el => el.click());
  // Retry must have a non-empty take to demote; the new take must ship in the cut.
  const growing = n => waitFor(p, count => {
    const duration = document.querySelector('[data-rf-recording="true"] [data-rf-name="Take duration"]');
    return document.querySelectorAll('[data-rf-name="Take row"]').length === count && /[1-9]/.test(duration?.textContent ?? "");
  }, 15_000, n);
  await growing(1);
  await clickText(p, /^Retry/i);
  await growing(2);

  await section("quickExportFeedback", async () => {
    const changed = "Project changed during export setup. Check the project and retry.";
    const warning = "Playback unverified. Open the MP4 to check it.";
    // Only mock desktop IPC for these clicks. The simulated project keeps running.
    await p.evaluate((changed, warning) => {
      let attempt = 0;
      window.__TAURI_INTERNALS__ = { invoke: async command => {
        if (command === "plugin:dialog|save") return "video.mp4";
        if (command !== "export_project") return;
        if (++attempt === 1) throw changed;
        return { success: true, warning };
      } };
    }, changed, warning);
    try {
      await quickExport();
      await waitFor(p, fullMessage, 2500, changed);
      await quickExport();
      await waitFor(p, fullMessage, 2500, warning);
      return { PASS: !await p.evaluate(fullMessage, changed) };
    } finally {
      await p.evaluate(() => { delete window.__TAURI_INTERNALS__; });
    }
  });

  await section("renameFocus", async () => {
    await p.focus('[data-rf-name="Collapse segment"]');
    await p.keyboard.press("Tab");
    const visible = await waitFor(p, () => {
      const button = document.activeElement;
      const style = getComputedStyle(button);
      return button.title === "Rename segment" && style.opacity === "1" && style.outlineStyle !== "none";
    }, 2000);
    return { PASS: visible };
  });
  await p.evaluate(() => document.activeElement.blur());

  await section("pausedUndo", async () => {
    const region = await p.$('[role="status"][data-rf-name="Undo status"]');
    const msg = "Undo and Redo work while recording is paused, or after you stop streaming in OBS";
    const reason = (el, text) => el.isConnected && el.textContent.includes(text);
    const empty = el => el.isConnected && !el.textContent.trim();
    const mounted = region && await region.evaluate(empty);
    // While actively recording (not paused), Undo is blocked via keyboard and button.
    await p.keyboard.down("Control");
    await p.keyboard.press("z");
    await p.keyboard.up("Control");
    const keys = mounted && await waitFor(p, reason, 1500, region, msg);
    await waitFor(p, text => !document.body.textContent.includes(text), 6000, msg);
    const cleared = mounted && await region.evaluate(empty);
    await p.click('[data-rf-name="Undo"]');
    const button = mounted && await waitFor(p, reason, 1500, region, msg);
    // Once paused, Undo and Redo unlock immediately and no longer show the blocked notice.
    await p.keyboard.press("Space");
    await p.waitForSelector('[data-rf-name="Capture paused"]', { timeout: 2000 });
    const unlocked = await p.evaluate(() =>
      document.querySelector('[data-rf-name="Undo"]')?.getAttribute("aria-disabled") !== "true"
      && document.querySelector('[data-rf-name="Redo"]')?.getAttribute("aria-disabled") !== "true",
    );
    await p.click('[data-rf-name="Undo"]');
    const quiet = mounted && await region.evaluate(empty);
    await p.evaluate(() => document.activeElement?.blur());
    await p.keyboard.press("Space");
    await region?.dispose();
    return { mounted, keys, cleared, button, unlocked, quiet, PASS: !!(keys && cleared && button && unlocked && quiet) };
  });

  // Studio-wide geometry, accessibility, and media-plane invariance on Capture-Edit + Export-Prep
  await section("studioOracles", async () => {
    await waitForSettledLayout(p, { selectors: ['[data-module="action-bar"]'] });
    const captureA11y = await assertAccessibleNames(p, { root: "body", strictIconLabels: false });
    const captureTheme = await assertThemeMediaInvariance(p);
    const captureMatrix = await assertViewportMatrix(p, {
      cases: [
        { name: "desktop", width: 1440, height: 900 },
        { name: "standard", width: 1280, height: 860 },
        { name: "compact", width: 1024, height: 768 },
      ],
      contain: ['[data-module="action-bar"]'],
    });

    await clickText(p, /^Export-Prep/i, "button", "title");
    await p.waitForSelector('[data-rf-name="Assembled timeline"] button');
    await waitForSettledLayout(p, { selectors: ['[data-rf-name="Assembled timeline"]'] });
    const exportA11y = await assertAccessibleNames(p, { root: "body", strictIconLabels: false });
    const exportOverflowX = await p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);

    await clickText(p, /^Capture-Edit/i, "button", "title");
    await p.waitForSelector('[data-module="action-bar"]', { visible: true });

    return {
      PASS:
        captureA11y.PASS &&
        captureTheme.PASS &&
        captureMatrix.PASS &&
        exportA11y.PASS &&
        exportOverflowX <= 1,
      matrixCases: captureMatrix.metrics.cases.length,
      exportOverflowX,
    };
  });

  // export split (#130): chevron opens a REAL menu (not just navigate); accent styling
  await section("exportMenu", async () => {
    await clickText(p, /export options/i, "button", "title");
    await p.waitForSelector('[role="menuitem"]');
    const menu = await p.evaluate(() => {
      const items = [...document.querySelectorAll('[role="menuitem"]')].map((e) => (e.textContent || "").trim());
      return { count: items.length, hasQuick: items.some((t) => /Quick export to MP4/i.test(t)), hasReview: items.some((t) => /Review in Export-Prep/i.test(t)) };
    });
    await p.click('[data-module="action-bar"] [role="menuitem"]:first-child');
    const switched = await waitFor(p, () => !!document.querySelector('[data-rf-name="Assembled timeline"]'));
    // Compact layouts shorten the mode labels. The full name stays in the title.
    await clickText(p, /^Capture-Edit/i, "button", "title");
    await p.waitForSelector('[data-module="action-bar"]', { visible: true });
    return { menu, switched, PASS: menu.count >= 2 && menu.hasQuick && menu.hasReview && switched };
  });

  // theater: opens via direct button, exit hittable, exits cleanly without trapping focus
  await section("theater", async () => {
    await clickText(p, /^Fullscreen/i, "button", "title");
    await p.waitForSelector('button[title^="Exit theater"]', { visible: true });
    const probe = await p.evaluate(() => {
      const x = [...document.querySelectorAll("button")].find((e) => /exit theater/i.test(e.title || ""));
      if (!x) return { exitBtn: false };
      const r = x.getBoundingClientRect();
      const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
      // #128: viewport-options button + manual-resize handle must be gone in theater.
      const vpControls = [...document.querySelectorAll("button")].some((e) => /viewport options/i.test(e.title || ""));
      return { exitBtn: true, hitIsBtn: x === hit || x.contains(hit), vpControlsHidden: !vpControls, cx: r.left + r.width / 2, cy: r.top + r.height / 2 };
    });
    if (!probe.exitBtn || !probe.hitIsBtn || !probe.vpControlsHidden) return { PASS: false, probe };
    const exitFocus = await assertFocusSurvival(
      p,
      async page => {
        await page.mouse.click(probe.cx, probe.cy);
      },
      {
        ready: () => !!document.querySelector('button[title="Viewport options"]'),
        allowBodyFallback: true,
      },
    );
    const after = await p.evaluate(() => ({
      exitGone: ![...document.querySelectorAll("button")].some((e) => /exit theater/i.test(e.title || "")),
      vpControlsBack: [...document.querySelectorAll("button")].some((e) => /viewport options/i.test(e.title || "")),
    }));
    return { PASS: after.exitGone && after.vpControlsBack && exitFocus.PASS, probe: { hitIsBtn: probe.hitIsBtn, vpControlsHidden: probe.vpControlsHidden }, after };
  });

  // export-prep: strip + chapter flag + include-flash + trick-play popup
  await section("timelineStrip", async () => {
    await clickText(p, /^Export-Prep/i, "button", "title");
    await p.waitForSelector('[data-rf-name="Assembled timeline"] button');
    const r = await p.evaluate(() => {
      const strip = document.querySelector('[data-rf-name="Assembled timeline"]');
      if (!strip) return { strip: false };
      return {
        strip: true,
        chapterFlags: strip.querySelectorAll(".truncate").length,
        blocks: strip.querySelectorAll("button").length,
        playheadHidden: !strip.querySelector('[data-rf-name="Timeline playhead"]'),
      };
    });
    return { ...r, PASS: r.strip && r.chapterFlags >= 1 && r.blocks >= 1 && r.playheadHidden };
  });

  await section("includeFlash", async () => {
    // Solid applies the optimistic edit synchronously. Observe the pulse in the
    // click turn, not after another CDP round trip that could outlast it.
    const { before, after } = await waitFor(p, () => {
      const include = [...document.querySelectorAll("button")].find(el => /\+ include/i.test(el.textContent));
      if (!include) return false;
      const selector = '[data-rf-name="Assembled timeline"] button';
      const before = document.querySelectorAll(selector).length;
      include.click();
      const blocks = document.querySelectorAll(selector).length;
      const flashing = document.querySelectorAll(`${selector}.animate-pulse`).length;
      return { before, after: { blocks, flashing } };
    });
    // The next simulated GOP publishes an authoritative snapshot after the
    // mutation promise reconciles. Capture stays mounted behind Export-Prep.
    const duration = '[data-rf-recording="true"] [data-rf-name="Take duration"]';
    const initial = await p.$eval(duration, el => el.textContent);
    const { blocks: reconciledBlocks } = await waitFor(p, (selector, previous) => {
      const current = document.querySelector(selector)?.textContent;
      if (!current || current === previous) return false;
      return { blocks: document.querySelectorAll('[data-rf-name="Assembled timeline"] button').length };
    }, 10_000, duration, initial);
    // Capture stays mounted behind Export-Prep. Both totals should now include the retry
    // and the earlier Take we just made Good. Read both in the same rendering frame.
    const totals = await p.evaluate(() => ({
      segment: document.querySelector('[data-rf-name="Segment duration"]')?.textContent,
      output: document.querySelector('[data-rf-name="Assembled timeline"] > span')?.textContent,
    }));
    const PASS = !!totals.output && totals.segment === totals.output.padStart(5, "0") && after.blocks === before + 1 && after.flashing === 1 && reconciledBlocks === after.blocks;
    return { before, after, reconciledBlocks, totals, PASS };
  });

  await section("trickPlay", async () => {
    const strip = await p.evaluate(() => {
      const el = document.querySelector('[data-rf-name="Assembled timeline"] .relative');
      if (!el) return null;
      const r = el.getBoundingClientRect();
      return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
    });
    if (!strip) return { PASS: false, why: "no strip" };
    await p.mouse.move(strip.x, strip.y);
    const during = await waitFor(p, () => {
      const t = document.querySelector('[data-rf-name="Trick-play thumb"]');
      return t && { shown: true, hasTime: /\d+:\d+/.test(t.textContent) };
    });
    await p.mouse.move(strip.x, strip.y - 250);
    const cleared = await waitFor(p, () => !document.querySelector('[data-rf-name="Trick-play thumb"]'));
    return { during, cleared, PASS: during.shown && during.hasTime && cleared };
  });

  // settings: action-bar drag line follows + clears
  await section("dragLine", async () => {
    await clickText(p, /^Settings/i, "button", "title");
    await clickText(p, /^Action bar$/);
    await p.waitForSelector('[data-action-row] [title="Drag to reorder"]', { visible: true });
    const grip = await p.evaluate(() => {
      const g = document.querySelector('[data-action-row] [title="Drag to reorder"]');
      if (!g) return null;
      const r = g.getBoundingClientRect();
      return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
    });
    if (!grip) return { PASS: false, why: "no grip" };
    const lineTop = previous => waitFor(p, prev => {
      const rows = document.querySelector("[data-action-row]")?.parentElement;
      const line = rows?.querySelector(".pointer-events-none.absolute");
      const top = line?.getBoundingClientRect().top;
      return line && (prev == null || Math.abs(top - prev) > 10) && { top };
    }, 10_000, previous);
    // One drag (line follows + clears) AND a second drag right after to guard against stale listeners (#125).
    const oneDrag = async () => {
      await p.mouse.move(grip.x, grip.y);
      await p.mouse.down();
      await p.mouse.move(grip.x, grip.y + 40, { steps: 5 });
      const { top: a } = await lineTop();
      await p.mouse.move(grip.x, grip.y + 110, { steps: 5 });
      const { top: b } = await lineTop(a);
      await p.mouse.up();
      const cleared = await waitFor(p, () => !document.querySelector("[data-action-row]")?.parentElement.querySelector(".pointer-events-none.absolute"));
      return { a, b, cleared, ok: Math.abs(b - a) > 10 && cleared };
    };
    const d1 = await oneDrag();
    const d2 = await oneDrag();
    return { d1, d2, PASS: d1.ok && d2.ok };
  });

  // automation: browser fallback names KWin limits and exposes no package mutation
  await section("automationFallback", async () => {
    await clickText(p, /^Automation$/);
    await waitFor(p, () => /Not available in this session/i.test(document.body.textContent));
    const state = await p.evaluate(() => {
      const text = document.body.textContent || "";
      const labels = [...document.querySelectorAll("button")].map((e) => (e.textContent || "").trim());
      return {
        hasKwinSection: /KWin sensor/i.test(text),
        honestSession: /Not available in this session/i.test(text),
        mappingHeld: /Output mappings appear after the KWin sensor has a current handshake/i.test(text),
        hasMutationControl: labels.some((label) => /Set up KWin sensor|Confirm remove|^Disable$/i.test(label)),
        hasSceneCreationControl: labels.some((label) => /Create monitor scenes|Create scenes/i.test(label)),
        horizontalOverflow: document.documentElement.scrollWidth > document.documentElement.clientWidth,
      };
    });
    return {
      ...state,
      PASS: state.hasKwinSection && state.honestSession && state.mappingHeld &&
        !state.hasMutationControl && !state.hasSceneCreationControl && !state.horizontalOverflow,
    };
  });

  // design styles: paper + contrast apply tokens, forge restores (settings still open)
  await section("designStyles", async () => {
    const read = () => p.evaluate(() => ({
      style: document.documentElement.getAttribute("data-style"),
      accent: getComputedStyle(document.documentElement).getPropertyValue("--token-accent").trim().toLowerCase(),
    }));
    // the style picker is a gallery of cards (button title = full label); pick by title.
    await clickText(p, /^Appearance$/);
    const out = {};
    for (const [btn, key] of [["Paper (editorial)", "paper"], ["Contrast (a11y)", "contrast"], ["Forge (orange)", "forge"]]) {
      await p.waitForSelector(`button[title="${btn}"]`);
      await p.$eval(`button[title="${btn}"]`, el => el.click());
      await waitFor(p, style => document.documentElement.dataset.style === style, 10_000, key);
      out[key] = await read();
    }
    const PASS = out.paper.style === "paper" && out.paper.accent === "#e05038" &&
      out.contrast.style === "contrast" && out.contrast.accent === "#ffd400" &&
      out.forge.style === "forge";
    return { out, PASS };
  });

  // font axis: Inter applies and the vendored face loads
  await section("fontAxis", async () => {
    // match by prefix: labels carry a benefit suffix ("Inter (bundled)", "System (OS default)")
    await clickText(p, /^Inter/);
    await waitFor(p, () => document.documentElement.dataset.font === "inter");
    const inter = await p.evaluate(async () => {
      await document.fonts.ready;
      return {
        attr: document.documentElement.getAttribute("data-font"),
        family: getComputedStyle(document.body).fontFamily,
        loaded: document.fonts.check('14px "Inter Variable"'),
      };
    });
    await clickText(p, /^System/);
    const restored = await waitFor(p, () => !/Inter Variable/.test(getComputedStyle(document.body).fontFamily));
    return { inter, restored, PASS: inter.attr === "inter" && /Inter Variable/.test(inter.family) && inter.loaded && restored };
  });

  const expected = [
    "emptyQuickExport",
    "exportMenuKeys",
    "emptyExport",
    "quickExportFeedback",
    "pausedUndo",
    "renameFocus",
    "studioOracles",
    "exportMenu",
    "theater",
    "timelineStrip",
    "includeFlash",
    "trickPlay",
    "dragLine",
    "automationFallback",
    "designStyles",
    "fontAxis",
  ];
  const PASS = expected.every(k => results[k]?.PASS);
  return { PASS, results };
}
