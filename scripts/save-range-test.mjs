#!/usr/bin/env bun
// Choosing what Save keeps, over the real playback state machine and a simulated camera:
// one-press Save, dragging each edge and the middle, keys, limits, roll-off, retry and layout.
// Set SAVE_RANGE_SHOTS_DIR to keep pictures of every state, SAVE_RANGE_ONLY=name,name to run some.
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { createSectionRunner, navigate, standalone, waitFor, withBase } from "./lib/browser.mjs";
import { assertAccessibleNames } from "./lib/uiOracles.mjs";

const shotsDir = process.env.SAVE_RANGE_SHOTS_DIR || "";
if (shotsDir) mkdirSync(shotsDir, { recursive: true });

if (import.meta.main) await withBase(async base => {
  process.env.BASE = base;
  await standalone(saveRangeTest);
});

function sleep(ms) { return new Promise(resolve => setTimeout(resolve, ms)); }

export async function saveRangeTest(page, base) {
  const { results, run: section } = createSectionRunner(page, "save-range-test");
  const only = process.env.SAVE_RANGE_ONLY?.split(",");
  const run = async (name, fn) => { if (!only || only.includes(name)) await section(name, fn); };
  const snap = async name => { if (shotsDir) await page.screenshot({ path: join(shotsDir, `${name}.png`) }); };
  const live = () => waitFor(page, () => document.querySelector(".lb-badge")?.textContent?.includes("Live Delay") &&
    !document.querySelector(".lb-range"), 15_000);
  const state = () => page.evaluate(() => {
    const tray = document.querySelector(".lb-range");
    const save = document.querySelector("[data-range-save]");
    const commits = window.__RF_CAPTURE_FIXTURE__.getLog().filter(e => e.category === "save.committed");
    return {
      state: tray?.dataset.state, start: Number(tray?.dataset.startMs), end: Number(tray?.dataset.endMs),
      label: tray?.querySelector(".lb-range-label")?.textContent?.trim(),
      save: save?.textContent?.trim(), saveDisabled: save?.disabled,
      tip: tray?.querySelector(".lb-range-tip")?.textContent, badge: document.querySelector(".lb-badge")?.textContent,
      receipt: document.querySelector(".rf-save-receipt")?.textContent?.trim(),
      commits: commits.map(e => e.detail ?? e.message ?? JSON.stringify(e)),
      head: parseFloat(tray?.querySelector(".lb-range-head")?.style.left ?? "NaN"),
      focus: document.activeElement?.getAttribute("aria-label") ?? document.activeElement?.textContent?.trim(),
    };
  });
  const stateIs = (want, ms = 6000) => waitFor(page, w => document.querySelector(".lb-range")?.dataset.state === w, ms, want);
  const saveReady = () => waitFor(page, () => {
    const save = document.querySelector("[data-range-save]");
    return save?.disabled === false && save.getAttribute("aria-disabled") !== "true";
  }, 6000);
  // "ring" starts from the whole buffer. The usual desk start only keeps video from after Start.
  async function open(width = 1920, height = 1080, startView = "held_frame") {
    await page.setViewport({ width, height });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=live&history=55&startView=${startView}`);
    await live();
    await waitFor(page, () => !!document.querySelector("[data-save-adjust]"), 10_000);
    await page.click("[data-save-adjust]");
    await stateIs("live"); await saveReady();
    await sleep(900);
  }
  const center = selector => page.$eval(selector, el => {
    const r = el.getBoundingClientRect();
    return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
  });
  const secondPx = () => page.evaluate(() => {
    const tray = document.querySelector(".lb-range"), strip = tray.querySelector(".lb-range-strip");
    return strip.clientWidth / (Number(tray.dataset.viewMs) / 1000);
  });
  async function drag(selector, secs, { release = true, name } = {}) {
    const from = await center(selector), px = await secondPx();
    await page.mouse.move(from.x, from.y); await page.mouse.down();
    for (let i = 1; i <= 8; i++) { await page.mouse.move(from.x + secs * px * i / 8, from.y); await sleep(45); }
    await sleep(350);
    if (name) await snap(name);
    if (release) await page.mouse.up();
  }

  await run("oneSaveStaysOnePress", async () => {
    await page.setViewport({ width: 1920, height: 1080 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=live&history=55`);
    await live();
    const button = () => [...document.querySelectorAll(".lb-dock .lb-save")].some(b => b.textContent?.trim() === "Save 6s" && !b.disabled);
    await waitFor(page, button, 10_000);
    await snap("00-quick-save-1920x1080");
    await page.click(".lb-dock .lb-save");
    await waitFor(page, () => document.querySelector(".rf-save-receipt")?.textContent?.includes("Saved clip"), 6000);
    const after = await state();
    return { PASS: after.commits.length === 1 && after.badge.includes("Live Delay"), after };
  });

  await run("lookingNeverSavesOrLeavesLive", async () => {
    await open();
    await snap("01-before-touching-1920x1080");
    const shown = await state();
    const a11y = await assertAccessibleNames(page, { root: ".lb-range", strictIconLabels: true });
    await page.click(".lb-range-back"); await live();
    const after = await state();
    return {
      PASS: shown.badge.includes("Live Delay") && /^Save keeps this \d+\.0s$/.test(shown.label) &&
        shown.save === `Save ${(shown.end - shown.start) / 1000}.0s` && !after.commits.length && a11y.PASS, shown, after, a11y,
    };
  });

  await run("dragPreviewLoopAndSaveExactRange", async () => {
    await open();
    const before = await state();
    await drag(".lb-range-start", -3, { release: false, name: "02-dragging-1920x1080" });
    const during = await state();
    await page.mouse.up(); await stateIs("chosen"); await saveReady();
    const heads = [];
    for (let i = 0; i < 50; i++) { await sleep(250); heads.push((await state()).head); }
    const looped = heads.some((h, i) => i && h < heads[i - 1] - 5);
    await snap("03-chosen-playing-1920x1080");
    const chosen = await state();
    await page.click("[data-range-save]");
    await sleep(150); await snap("04-saving-1920x1080");
    const saving = await state();
    await waitFor(page, () => document.querySelector("[data-range-save]")?.textContent?.trim() === "Saved", 6000);
    await snap("05-saved-1920x1080");
    const saved = await state();
    // Neither the button nor the Save key may store the same range twice.
    await page.keyboard.press("s"); await sleep(700);
    const again = await state();
    await drag(".lb-range-end", -2); await saveReady();
    const reopened = await state();
    const length = chosen.end - chosen.start;
    return {
      PASS: during.state === "dragging" && during.start < before.start && during.end - during.start === before.end - before.start + 3000 &&
        chosen.start === during.start && chosen.end === during.end && looped && saving.save === "Saving..." &&
        saved.commits.length === 1 && saved.commits[0].includes(`${length}ms from=${chosen.start}`) &&
        saved.receipt === `Saved clip, ${length / 1000}.0s` && saved.saveDisabled && again.commits.length === 1 &&
        reopened.end === chosen.end - 2000 && !reopened.saveDisabled,
      before, during, chosen, saving, saved, again: again.commits, reopened, heads,
    };
  });

  await run("wholeEndAndTwelveSecondLimit", async () => {
    await open(1920, 1080, "ring");
    const first = await state();
    await drag(".lb-range-whole", -8); await stateIs("chosen");
    const moved = await state();
    await drag(".lb-range-end", 2);
    const longer = await state();
    await drag(".lb-range-start", -14, { name: "06-longest-1920x1080" });
    const longest = await state();
    await snap("06-longest-full-buffer-1920x1080");
    await drag(".lb-range-start", 25);
    const shortest = await state();
    await drag(".lb-range-end", 9); await saveReady();
    await page.click("[data-range-save]");
    await waitFor(page, () => document.querySelector("[data-range-save]")?.textContent?.trim() === "Saved", 6000);
    const after = await state();
    return {
      PASS: moved.start === first.start - 8000 && moved.end === first.end - 8000 && longer.end === moved.end + 2000 &&
        longest.end - longest.start === 12_000 && longest.tip.includes("12 seconds is the longest") &&
        shortest.end - shortest.start === 1000 && after.commits.at(-1).includes(`${after.end - after.start}ms from=${after.start}`),
      first, moved, longer, longest, shortest, after,
    };
  });

  await run("keysAndRemote", async () => {
    await page.setViewport({ width: 1920, height: 1080 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=live&history=55`);
    await live(); await waitFor(page, () => !!document.querySelector(".lb-dock .lb-save"), 10_000);
    // Up opens Frames, and Up again opens the range: no pointer needed.
    await page.keyboard.press("ArrowUp"); await sleep(500);
    await page.keyboard.press("ArrowUp"); await stateIs("live"); await saveReady();
    const first = await state();
    await page.keyboard.press("ArrowLeft"); await page.keyboard.press("ArrowLeft"); await sleep(200);
    const start = await state();
    await snap("07-keyboard-1920x1080");
    await page.keyboard.press("ArrowUp"); await page.keyboard.press("ArrowLeft"); await sleep(200);
    const end = await state();
    await page.keyboard.press("ArrowUp"); await page.keyboard.press("ArrowLeft"); await sleep(200);
    const whole = await state();
    await page.keyboard.press("ArrowDown"); await saveReady();
    const onSave = await state();
    await page.keyboard.press("Enter");
    await waitFor(page, () => document.querySelector("[data-range-save]")?.textContent?.trim() === "Saved", 6000);
    const saved = await state();
    await page.keyboard.press("Escape"); await live();
    return {
      PASS: first.focus === "Start of the clip" && start.start === first.start - 2000 && start.end === first.end &&
        end.focus === "End of the clip" && end.end === first.end - 1000 && whole.focus === "Move the whole clip" &&
        whole.start === end.start - 1000 && whole.end === end.end - 1000 && !whole.commits.length &&
        onSave.focus.startsWith("Save") && saved.commits.length === 1 &&
        saved.commits[0].includes(`${whole.end - whole.start}ms from=${whole.start}`),
      first, start, end, whole, onSave, saved,
    };
  });

  await run("arrowsAndOkOnly", async () => {
    await page.setViewport({ width: 1920, height: 1080 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=room_tv&state=live&history=55&startView=ring`);
    await live(); await waitFor(page, () => !!document.querySelector(".lb-dock .lb-save"), 10_000);
    const steps = [];
    const press = async key => { await page.keyboard.press(key); await sleep(350); const s = await state(); steps.push({ key, focus: s.focus, tip: s.tip, badge: s.badge }); return s; };
    await press("ArrowUp");
    const opened = await press("ArrowUp");
    const moved = await press("ArrowLeft"); await snap("14-remote-start-1920x1080");
    const end = await press("Enter"); await snap("15-remote-end-1920x1080");
    const save = await press("Enter"); await snap("16-remote-save-1920x1080");
    await page.keyboard.press("Enter");
    await waitFor(page, () => document.querySelector("[data-range-save]")?.textContent?.trim() === "Saved", 6000);
    const saved = await state(), presses = steps.length + 1;
    const back = await press("Enter");
    await page.keyboard.press("Enter"); await live();
    // Pressing as fast as the keys go must never land on Back to Live and lose the choice.
    await page.keyboard.press("ArrowUp"); await sleep(400); await page.keyboard.press("ArrowUp"); await stateIs("live"); await saveReady();
    for (const key of ["ArrowLeft", "Enter", "Enter"]) await page.keyboard.press(key);
    const quick = await state();
    return {
      PASS: presses === 6 && opened.focus === "Start of the clip" && moved.end - moved.start === opened.end - opened.start + 1000 &&
        moved.tip.includes("move the start, then OK") && end.focus === "End of the clip" && end.tip.includes("move the end, then OK") &&
        !end.commits.length && save.focus.startsWith("Save") && !save.commits.length && saved.commits.length === 1 &&
        saved.commits[0].includes(`${moved.end - moved.start}ms from=${moved.start}`) && back.focus === "Back to Live" && quick.focus.startsWith("Save"),
      presses, steps, opened, moved, saved, quick,
    };
  });

  await run("retryAndExpiryKeepTheRange", async () => {
    await open(1280, 720);
    await drag(".lb-range-start", -2); await saveReady();
    const chosen = await state();
    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.setSaveMode("unconfirmed_once"));
    await page.click("[data-range-save]");
    await waitFor(page, () => !!document.querySelector(".rf-save-receipt-retry"), 6000);
    await snap("08-unconfirmed-1280x720");
    await drag(".lb-range-end", -3);
    const frozen = await state();
    await page.click(".rf-save-receipt-retry");
    await waitFor(page, () => document.querySelector("[data-range-save]")?.textContent?.trim() === "Saved", 6000);
    const saved = await state();
    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.setSaveMode("rolled_off"));
    await drag(".lb-range-start", 1); await saveReady();
    const next = await state();
    await page.click("[data-range-save]");
    await waitFor(page, () => document.querySelector(".rf-save-receipt")?.textContent?.includes("Already rolled off"), 6000);
    await snap("09-failed-1280x720");
    const failed = await state();
    return {
      PASS: frozen.start === chosen.start && frozen.end === chosen.end && saved.commits.length === 1 &&
        saved.commits[0].includes(`${chosen.end - chosen.start}ms from=${chosen.start}`) &&
        failed.commits.length === 1 && failed.start === next.start && failed.end === next.end,
      chosen, frozen, saved, next, failed,
    };
  });

  await run("rollOffShortensThenReturnsToLive", async () => {
    await open();
    await drag(".lb-range-whole", -4); await stateIs("chosen");
    const chosen = await state();
    const advance = ms => page.evaluate(n => window.__RF_CAPTURE_FIXTURE__.advance(n), ms);
    // Bring the oldest video up to the chosen part in one-second steps, as real time would.
    let near, shorter;
    for (let i = 0; i < 60 && !shorter; i++) {
      await advance(1000); await sleep(280);
      const now = await state();
      if (now.start > chosen.start) shorter = now;
      else if (now.tip?.includes("about to roll off")) near ??= now;
    }
    await snap("10-rolled-off-1920x1080");
    for (let i = 0; i < 12 && await page.$(".lb-range"); i++) { await advance(1000); await sleep(280); }
    await live();
    const after = await state();
    return { PASS: !!near && !!shorter && shorter.end === chosen.end && !after.commits.length, chosen, near, shorter, after };
  });

  await run("layouts", async () => {
    const shots = [];
    for (const [name, width, height, touch] of [["1280x720", 1280, 720], ["phone-390x844", 390, 844, true], ["small-640x400", 640, 400]]) {
      await open(width, height);
      await snap(`11-before-touching-${name}`);
      if (touch) {
        const from = await center(".lb-range-start"), px = await secondPx();
        const finger = await page.touchscreen.touchStart(from.x, from.y);
        for (let i = 1; i <= 6; i++) { await finger.move(from.x - px * 4 * i / 6, from.y); await sleep(60); }
        await sleep(300); await snap(`12-dragging-${name}`); await finger.end();
      } else await drag(".lb-range-start", -4, { name: `12-dragging-${name}` });
      await saveReady(); await snap(`13-chosen-${name}`);
      shots.push(await page.evaluate(label => {
        const box = s => document.querySelector(s).getBoundingClientRect();
        const tray = box(".lb-range"), badge = box(".lb-badge"), tall = [".lb-range-start", ".lb-range-end"].map(box);
        const el = document.querySelector(".lb-range");
        return {
          label, inside: tray.left >= 0 && tray.right <= innerWidth && tray.bottom <= innerHeight && tray.top >= badge.bottom,
          fits: el.scrollWidth <= el.clientWidth && document.documentElement.scrollWidth <= innerWidth,
          targets: tall.every(r => r.width >= 44 && r.height >= 44) &&
            [...document.querySelectorAll(".lb-range-dock button")].every(b => b.getBoundingClientRect().height >= 44),
          length: Number(el.dataset.endMs) - Number(el.dataset.startMs),
        };
      }, name));
    }
    return { PASS: shots.every(s => s.inside && s.fits && s.targets && s.length === 10_000), shots };
  });

  await run("walkingAwayGoesBackToLive", async () => {
    // One minute passes in three seconds.
    const { identifier } = await page.evaluateOnNewDocument(() => {
      const real = window.setTimeout;
      window.setTimeout = (fire, ms, ...rest) => real(fire, ms >= 55_000 ? ms / 20 : ms, ...rest);
    });
    try {
      await open(); await live();
      const untouched = await state();
      await page.click("[data-save-adjust]"); await stateIs("live");
      await drag(".lb-range-start", -2); await stateIs("chosen");
      // Holding a handle longer than the wait keeps the choice.
      await drag(".lb-range-end", -1, { release: false }); await sleep(4000);
      const held = await state();
      await page.mouse.up(); await live();
      const left = await state();
      return { PASS: untouched.badge.includes("Live Delay") && held.state === "dragging" && left.badge.includes("Live Delay") &&
        !left.commits.length, untouched, held, left };
    } finally { await page.removeScriptToEvaluateOnNewDocument(identifier); }
  });

  return { PASS: Object.keys(results).length > 0 && Object.values(results).every(r => r?.PASS), results };
}
