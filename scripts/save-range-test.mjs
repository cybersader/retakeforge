#!/usr/bin/env bun
// What Save keeps, over the real playback state machine and a simulated camera: the panel that comes
// up with the controls, one-press Save, dragging, keys, limits, roll-off, retry, the TV setting and layout.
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

/** Sections about playback changing hands. They run as a scenario of their own, so that both stay within the
 * time limit for one scenario. A section that is not named here runs with the others. */
const handover = new Set(["aHungReloadKeepsThePictureAndSaysSo", "repeatingAChosenClipDoesNotReloadOrCover", "aPressWhileLookBackOpensCounts",
  "rollOffShortensThenReturnsToLive", "aPartThatRollsOffPlaysUntilItIsGone", "lettingGoWhileTheSwitchWaitsPlaysThePart",
  "aFailedSwitchLeavesNoReturnMessage", "aRefusedSwitchNeverTouchesTheLivePicture",
  "walkingAwayGoesBackToLive"]);
export const saveRangeControlsTest = (page, base) => saveRangeTest(page, base, "save-range-controls", name => !handover.has(name));
export const saveRangeHandoverTest = (page, base) => saveRangeTest(page, base, "save-range-handover", name => handover.has(name));

export async function saveRangeTest(page, base, title = "save-range-test", wanted = () => true) {
  const { results, run: section } = createSectionRunner(page, title);
  const only = process.env.SAVE_RANGE_ONLY?.split(",");
  const run = async (name, fn) => { if (wanted(name) && (!only || only.includes(name))) await section(name, fn); };
  const snap = async name => { if (shotsDir) await page.screenshot({ path: join(shotsDir, `${name}.png`) }); };
  const live = () => waitFor(page, () => document.querySelector(".lb-badge")?.textContent?.includes("Live Delay"), 15_000);
  const state = () => page.evaluate(() => {
    const strip = document.querySelector(".lb-range"), save = document.querySelector("[data-range-save]");
    const fixture = window.__RF_CAPTURE_FIXTURE__, panel = document.querySelector(".lb-panel");
    return {
      state: strip?.dataset.state, start: Number(strip?.dataset.startMs), end: Number(strip?.dataset.endMs),
      save: save?.textContent?.trim(), saveDisabled: save?.disabled, hidden: panel?.hasAttribute("data-hidden"),
      tip: document.querySelector(".lb-range-tip")?.textContent, badge: document.querySelector(".lb-badge")?.textContent,
      receipt: document.querySelector(".rf-save-receipt")?.textContent?.trim(),
      commits: fixture.getLog().filter(e => e.category === "save.committed").map(e => e.detail),
      thumbs: fixture.getState().thumbRequests,
      head: parseFloat(strip?.querySelector(".lb-range-head")?.style.left ?? "NaN"),
      focus: document.activeElement === document.body ? null
        : document.activeElement?.getAttribute("aria-label") ?? document.activeElement?.textContent?.trim(),
    };
  });
  const stateIs = want => waitFor(page, w => document.querySelector(".lb-range")?.dataset.state === w, 6000, want);
  const hiddenIs = want => waitFor(page, w => document.querySelector(".lb-panel")?.hasAttribute("data-hidden") === w, 8000, want);
  const saveReady = () => waitFor(page, () => {
    const save = document.querySelector("[data-range-save]");
    return /\d/.test(save?.textContent ?? "") && !save.disabled && save.getAttribute("aria-disabled") !== "true";
  }, 6000);
  const savedShown = () => waitFor(page, () => document.querySelector("[data-range-save]")?.textContent?.trim() === "Saved", 6000);
  async function open(width = 1920, height = 1080, query = "surface=desk&corner=stay") {
    await page.setViewport({ width, height });
    await navigate(page, `${base}/?fixture=capture&chrome=0&state=live&history=55&${query}`);
    await live();
    await page.mouse.move(width / 2, height / 3); await page.mouse.move(width / 2 + 9, height / 3);
    await stateIs("live"); await saveReady();
    await sleep(700);
  }
  const TV = "surface=room_tv";
  const wake = async () => { await page.mouse.move(300, 300); await page.mouse.move(340, 320); await hiddenIs(false); await saveReady(); };
  const center = async selector => {
    const at = await page.evaluate(s => {
      const r = document.querySelector(s)?.getBoundingClientRect();
      return r ? { x: r.left + r.width / 2, y: r.top + r.height / 2 } : { seen: document.querySelector("main")?.innerText,
        log: window.__RF_CAPTURE_FIXTURE__.getLog().slice(-8) };
    }, selector);
    if (at.x === undefined) throw new Error(`${selector} is not on screen: ${JSON.stringify(at)}`);
    return at;
  };
  const secondPx = () => page.evaluate(() => document.querySelector(".lb-range-strip").clientWidth /
    (Number(document.querySelector(".lb-range").dataset.viewMs) / 1000));
  async function drag(selector, secs, { release = true, name } = {}) {
    const from = await center(selector), px = await secondPx();
    await page.mouse.move(from.x, from.y); await page.mouse.down();
    for (let i = 1; i <= 8; i++) { await page.mouse.move(from.x + secs * px * i / 8, from.y); await sleep(45); }
    await sleep(350);
    if (name) await snap(name);
    if (release) await page.mouse.up();
  }
  const keeps = (s, commit) => commit?.includes(`${s.end - s.start}ms from=${s.start}`);
  const fixture = (name, ...args) => page.evaluate((n, a) => window.__RF_CAPTURE_FIXTURE__[n](...a), name, args);
  const replyHeld = () => waitFor(page, () => window.__RF_CAPTURE_FIXTURE__.getState().replyHeld, 4000);
  /** Take an edge and move it at once, without the pauses of a careful drag. */
  async function grab(selector, secs) {
    const from = await center(selector), px = await secondPx();
    await page.mouse.move(from.x, from.y); await page.mouse.down();
    await page.mouse.move(from.x + secs * px / 2, from.y); await page.mouse.move(from.x + secs * px, from.y);
    return { x: from.x, y: from.y, px };
  }
  /** What a person sees, many times a second: the badge, the picture and where the replay is. */
  const watch = (ms, { untilLive = false, saveWhenShorter = false } = {}) => page.evaluate(async (ms, untilLive, saveWhenShorter) => {
    const seen = [], from = performance.now(), first = Number(document.querySelector(".lb-range")?.dataset.startMs);
    let pressed;
    while (performance.now() - from < ms) {
      const strip = document.querySelector(".lb-range"), held = document.querySelector(".lb-held");
      const canvases = [...document.querySelectorAll("canvas[data-rf-stage-canvas]")].map(el => el.getBoundingClientRect());
      const left = part => parseFloat(strip?.querySelector(part)?.style.left ?? "NaN");
      const now = {
        at: Math.round(performance.now() - from), badge: document.querySelector(".lb-badge")?.textContent ?? "",
        state: strip?.dataset.state, start: Number(strip?.dataset.startMs), end: Number(strip?.dataset.endMs),
        head: left(".lb-range-head"), from: left(".lb-range-start"), to: left(".lb-range-end"),
        paused: document.querySelector(".lb-play")?.getAttribute("aria-label") === "Play",
        notice: document.querySelector(".lb-notice")?.textContent,
        covered: !!document.querySelector(".lb .bg-media-hold") && (!held || held.hidden),
        players: canvases.length, holding: !!held && !held.hidden,
        onScreen: canvases.some(r => r.top === 0 && r.left === 0 && r.height > 0),
      };
      seen.push(now);
      if (untilLive && now.badge.includes("Live Delay")) break;
      if (saveWhenShorter && !pressed && now.start > first) {
        const save = document.querySelector("[data-range-save]");
        if (/\d/.test(save.textContent) && !save.disabled && save.getAttribute("aria-disabled") !== "true") {
          pressed = { start: now.start, end: now.end }; save.click();
        }
      }
      await new Promise(resolve => setTimeout(resolve, 25));
    }
    return { seen, pressed };
  }, ms, untilLive, saveWhenShorter);
  /** The chosen part really plays: running, inside its edges, and back to its start at least once. */
  function repeats(seen) {
    const heads = seen.filter(s => Number.isFinite(s.head));
    return {
      turns: heads.filter((s, i) => i && s.head < heads[i - 1].head - 3).length,
      inside: heads.length > 10 && heads.every(s => s.head >= s.from - 0.5 && s.head <= s.to + 0.5),
      running: seen.every(s => !s.paused && s.badge.includes("Look-Back")), covered: seen.filter(s => s.covered).length,
    };
  }
  const playsWell = r => r.turns >= 1 && r.inside && r.running && r.covered === 0;
  /** Make long waits this many times shorter, on pages opened inside `fn`. */
  async function hurry(times, fn, from = 55_000) {
    const { identifier } = await page.evaluateOnNewDocument((n, from) => {
      const real = window.setTimeout;
      window.setTimeout = (fire, ms, ...rest) => real(fire, ms >= from ? ms / n : ms, ...rest);
    }, times, from);
    try { return await fn(); } finally { await page.removeScriptToEvaluateOnNewDocument(identifier); }
  }

  await run("comesUpWithTheControls", async () => {
    await open(1920, 1080, TV);
    await snap("01-first-view-1920x1080");
    const first = await state();
    const area = await page.evaluate(() => {
      const r = document.querySelector(".lb-panel").getBoundingClientRect();
      return { width: r.width, height: r.height, share: r.width * r.height / (innerWidth * innerHeight),
        bars: [...document.querySelectorAll(".lb-drawer, .lb-dock")].filter(el => el.getClientRects().length).length,
        buttons: [...document.querySelectorAll(".lb-dock button")].map(b => b.getAttribute("aria-label") ?? b.textContent.trim()) };
    });
    const a11y = await assertAccessibleNames(page, { root: ".lb-panel", strictIconLabels: true });
    // Nobody touches it, so it leaves by itself and playback never changed.
    const from = Date.now(); await page.mouse.move(900, 300); await hiddenIs(true);
    const idleMs = Date.now() - from, away = await state();
    await snap("02-hidden-again-1920x1080");
    await wake();
    // One press keeps what the strip shows.
    const shown = await state(); await page.click("[data-range-save]");
    await waitFor(page, () => document.querySelector(".rf-save-receipt")?.textContent?.includes("Saved clip"), 6000);
    const saved = await state();
    return {
      PASS: first.badge.includes("Live Delay") && first.save === "Save 6s" && area.share <= 1 / 6 &&
        area.bars === 1 && ["Pause", "1x", "0.5x", "0.25x", "Live", "Save 6s"].every(name => area.buttons.includes(name)) &&
        !area.buttons.includes("Frames") && !area.buttons.includes("Adjust") && a11y.PASS &&
        idleMs > 2000 && idleMs < 4500 && away.badge.includes("Live Delay") && !away.commits.length &&
        saved.commits.length === 1 && saved.badge.includes("Live Delay") && saved.end - saved.start === shown.end - shown.start,
      first, area, idleMs, away, saved, a11y,
    };
  });

  await run("liveDelayStartsBeforeTheControls", async () => {
    // The controls come up once by themselves, only when Live Delay has been steady.
    await page.setViewport({ width: 1920, height: 1080 });
    await page.mouse.move(5, 5);
    await navigate(page, `${base}/?fixture=capture&chrome=0&state=live&history=55&${TV}`);
    await live();
    const from = Date.now(), atStart = await state();
    await hiddenIs(false);
    const cameUpMs = Date.now() - from;
    await hiddenIs(true);
    // Coming back from Look-Back keeps the controls for a moment, leaves the picture alone, and loads nothing.
    await page.keyboard.press("j"); await sleep(1500); await page.keyboard.press("Escape"); await sleep(150); await live();
    const back = await state(), seen = [];
    for (let i = 0; i < 20; i++) { await sleep(200); seen.push((await state()).hidden); }
    const later = await state();
    // Someone who does want them gets the marked part and Save at once. Pictures wait for a steady player.
    await page.keyboard.press("j"); await sleep(1500); await page.keyboard.press("Escape"); await sleep(150); await live(); await page.keyboard.press("Escape");
    const before = (await state()).thumbs, asked = Date.now();
    await page.mouse.move(700, 300); await page.mouse.move(720, 310); await hiddenIs(false); await saveReady();
    const readyMs = Date.now() - asked; await sleep(800);
    const early = (await state()).thumbs - before;
    return { PASS: atStart.hidden && cameUpMs > 2000 && cameUpMs < 4500 && !seen[0] && seen.slice(16).every(Boolean) && later.thumbs === back.thumbs &&
      !later.commits.length && readyMs < 1000 && early === 0, cameUpMs, seen, readyMs, early, back, later };
  });

  await run("thumbnailsAreCheapAndNeverBlock", async () => {
    await open(1920, 1080, TV);
    // Thumbnails start once Live Delay is steady, so someone has to keep the controls up until then.
    for (let i = 0; i < 40 && (await state()).thumbs < 10; i++) { await page.mouse.move(600 + i % 2 * 12, 300); await sleep(250); }
    await sleep(600);
    const first = (await state()).thumbs;
    await page.mouse.move(900, 300); await hiddenIs(true);
    const quiet = (await state()).thumbs; await sleep(3000);
    const hidden = (await state()).thumbs - quiet;
    await wake(); await sleep(1500);
    const again = (await state()).thumbs - quiet - hidden;
    // Late thumbnails must not hold back the range or Save.
    await navigate(page, `${base}/?fixture=capture&chrome=0&state=live&history=55&${TV}`);
    await waitFor(page, () => !!window.__RF_CAPTURE_FIXTURE__, 6000);
    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.setThumbDelay(60_000));
    await live(); await stateIs("live"); await saveReady();
    const late = await state();
    await snap("03-thumbnails-late-1920x1080");
    return { PASS: first >= 10 && first <= 14 && hidden === 0 && again <= 6 && late.save === "Save 6s", first, hidden, again, late };
  });

  await run("lookBackThenSaveOnTheSameStrip", async () => {
    await open(1920, 1080, TV);
    await page.click('.lb-dock button[title^="Jump back"]');
    await waitFor(page, () => document.querySelector(".lb-badge")?.textContent?.includes("Look-Back"), 6000);
    await sleep(1500);
    const playing = await state();
    // Press the film well outside the marked part to look at an earlier moment.
    const box = await page.$eval(".lb-range-strip", el => { const r = el.getBoundingClientRect(); return { x: r.left, y: r.top + r.height / 2, w: r.width }; });
    await page.mouse.click(box.x + box.w * 0.4, box.y); await sleep(900); await saveReady();
    const earlier = await state();
    await snap("04-look-back-1920x1080");
    await page.click("[data-range-save]");
    await waitFor(page, () => document.querySelector(".rf-save-receipt")?.textContent?.includes("Saved clip"), 6000);
    const saved = await state();
    await page.click(".lb-live"); await live();
    return { PASS: playing.state === "live" && playing.head > 0 && earlier.end < playing.start && Math.abs(earlier.head - 40) < 5 &&
      keeps(earlier, saved.commits[0]), playing, earlier, saved };
  });

  await run("dragPreviewLoopAndSaveExactRange", async () => {
    await open(1920, 1080, TV);
    const before = await state();
    await drag(".lb-range-start", -3, { release: false, name: "05-dragging-1920x1080" });
    const during = await state();
    await page.mouse.up(); await stateIs("chosen"); await saveReady();
    const heads = [];
    for (let i = 0; i < 48; i++) { await sleep(250); heads.push((await state()).head); }
    const looped = heads.some((h, i) => i && h < heads[i - 1] - 5);
    await snap("06-chosen-playing-1920x1080");
    const chosen = await state();
    await page.click("[data-range-save]");
    await sleep(150); await snap("07-saving-1920x1080");
    const saving = await state();
    await savedShown(); await snap("08-saved-1920x1080");
    const saved = await state();
    // Neither the button nor the Save key may store the same range twice.
    await page.keyboard.press("s"); await sleep(700);
    const again = await state();
    await drag(".lb-range-end", -2); await saveReady();
    const reopened = await state();
    return {
      PASS: during.state === "dragging" && during.end - during.start === before.end - before.start + 3000 && !chosen.hidden &&
        chosen.start === during.start && chosen.end === during.end && looped && saving.save === "Saving..." &&
        saved.commits.length === 1 && keeps(chosen, saved.commits[0]) && saved.receipt === `Saved clip, ${(chosen.end - chosen.start) / 1000}s` &&
        saved.saveDisabled && again.commits.length === 1 && reopened.end === chosen.end - 2000 && !reopened.saveDisabled,
      before, during, chosen, saving, saved, again: again.commits, reopened, heads,
    };
  });

  await run("wholeEndAndTwelveSecondLimit", async () => {
    await open(1920, 1080, TV);
    const first = await state();
    await drag(".lb-range-whole", -8); await stateIs("chosen");
    const moved = await state();
    await drag(".lb-range-end", 2);
    const longer = await state();
    await drag(".lb-range-start", -14);
    const longest = await state();
    await snap("09-longest-1920x1080");
    await drag(".lb-range-start", 25);
    const shortest = await state();
    await drag(".lb-range-end", 9); await saveReady();
    await page.click("[data-range-save]"); await savedShown();
    const after = await state();
    return {
      PASS: Math.abs(moved.start - first.start + 8000) <= 1000 && moved.end - moved.start === 6000 && longer.end === moved.end + 2000 &&
        longest.end - longest.start === 12_000 && longest.tip.includes("12 seconds is the longest") &&
        shortest.end - shortest.start === 1000 && keeps(after, after.commits.at(-1)),
      first, moved, longer, longest, shortest, after,
    };
  });

  await run("aHungReloadKeepsThePictureAndSaysSo", async () => {
    await open(1920, 1080, TV);
    await drag(".lb-range-start", -2); await stateIs("chosen"); await sleep(1000);
    const timeline = await page.evaluate(async () => {
      const seen = [], from = performance.now();
      window.__RF_CAPTURE_FIXTURE__.setSeekStall(true);
      document.querySelector(".lb-range-end").focus();
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft", code: "ArrowLeft", bubbles: true }));
      while (performance.now() - from < 2500) {
        const held = document.querySelector(".lb-held"), now = held && !held.hidden ? "held"
          : document.querySelector(".lb .bg-media-hold") ? "covered" : "picture";
        const said = document.querySelector(".lb-where").textContent;
        if (seen.at(-1)?.now !== now || seen.at(-1).said !== said) seen.push({ now, said, at: Math.round(performance.now() - from) });
        await new Promise(resolve => setTimeout(resolve, 10));
      }
      window.__RF_CAPTURE_FIXTURE__.setSeekStall(false);
      return seen;
    });
    const held = timeline.find(t => t.now === "held")?.at, saidMs = timeline.find(t => t.said === "Loading...")?.at - held;
    return { PASS: timeline.every(t => t.now !== "covered") && saidMs >= 900 && saidMs <= 1300, saidMs, timeline };
  });

  await run("repeatingAChosenClipDoesNotReloadOrCover", async () => {
    await open(1920, 1080, TV);
    // Pick a 2-second part so two repeats happen quickly.
    await drag(".lb-range-start", 4); await stateIs("chosen"); await saveReady();
    await sleep(400);
    const sample = await page.evaluate(async () => {
      const strip = document.querySelector(".lb-range");
      const start = Number(strip.dataset.startMs), end = Number(strip.dataset.endMs);
      let shields = 0, repeats = 0, lastHead = NaN;
      const from = performance.now();
      while (performance.now() - from < 5500) {
        if (document.querySelector(".lb .bg-media-hold")) shields++;
        const head = parseFloat(strip.querySelector(".lb-range-head")?.style.left ?? "NaN");
        if (Number.isFinite(lastHead) && Number.isFinite(head) && head < lastHead - 3) repeats++;
        if (Number.isFinite(head)) lastHead = head;
        await new Promise(resolve => setTimeout(resolve, 15));
      }
      return { start, end, shields, repeats };
    });
    await page.click(".lb-live"); await live();
    const after = await state();
    return {
      PASS: sample.end - sample.start <= 3000 && sample.repeats >= 2 && sample.shields === 0 && after.badge.includes("Live Delay"),
      sample, after,
    };
  });

  await run("theVeryFirstPressCounts", async () => {
    // Press the moment the panel is there, with no pause at all, on Save and then on an edge.
    const saves = [], drags = [];
    for (let i = 0; i < 3; i++) {
      await open(1920, 1080, TV);
      const save = await center("[data-range-save]"), edge = await center(".lb-range-start"), px = await secondPx();
      await page.mouse.move(900, 300); await hiddenIs(true);
      await page.mouse.move(save.x, save.y); await page.mouse.down(); await page.mouse.up();
      await waitFor(page, () => window.__RF_CAPTURE_FIXTURE__.getLog().some(e => e.category === "save.committed"), 4000);
      saves.push((await state()).commits.length);
      await page.mouse.move(900, 300); await hiddenIs(true);
      await page.mouse.move(edge.x, edge.y); await page.mouse.down();
      for (let step = 1; step <= 6; step++) { await page.mouse.move(edge.x - px * 3 * step / 6, edge.y); await sleep(60); }
      await page.mouse.up(); await sleep(300);
      const s = await state(); drags.push({ state: s.state, badge: s.badge, ms: s.end - s.start });
    }
    return { PASS: saves.every(n => n === 1) && drags.every(d => d.badge.includes("Look-Back")), saves, drags };
  });

  await run("movingOverTheLiveCornerBringsTheControls", async () => {
    await open();
    await page.mouse.move(900, 300); await hiddenIs(true);
    const live = await center(".rf-live-picture");
    await page.mouse.move(live.x, live.y); await page.mouse.move(live.x + 6, live.y + 4);
    await hiddenIs(false);
    return { PASS: true };
  });

  await run("aPressWhileLookBackOpensCounts", async () => {
    // Press Save in the first moment it exists. In Look-Back it works from then on.
    const { identifier } = await page.evaluateOnNewDocument(() => {
      const watch = () => {
        const save = document.querySelector("[data-range-save]");
        const lookBack = document.querySelector(".lb-badge")?.textContent?.includes("Look-Back");
        if (!save || (location.hash === "#opening" && !lookBack)) return requestAnimationFrame(watch);
        window.__early = save.getAttribute("aria-disabled") === "true";
        save.click();
      };
      requestAnimationFrame(watch);
    });
    const tries = [];
    try {
      // "opening" waits for Look-Back. The others press before the picture changes, so nothing may be saved then.
      for (const [i, when] of ["opening", "opening", "opening", "before", "before", "before"].entries()) {
        await page.setViewport({ width: 390, height: 844 });
        await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=lookback&n=${i}#${when}`);
        await waitFor(page, () => window.__early !== undefined, 15_000);
        await sleep(3000);
        tries.push({ when, early: await page.evaluate(() => window.__early), saved: (await state()).commits.length, tip: (await state()).tip });
      }
    } finally { await page.removeScriptToEvaluateOnNewDocument(identifier); }
    return { PASS: tries.every(t => !t.early || t.when === "before") && tries.every(t => t.saved === 1 ||
      (t.when === "before" && t.saved === 0 && /Nothing was saved/.test(t.tip))), tries };
  });

  await run("arrowsAndOkOnly", async () => {
    await open(1920, 1080, TV);
    await page.mouse.move(900, 300); await hiddenIs(true);
    const steps = [];
    const press = async key => {
      await page.keyboard.press(key); await sleep(350);
      const s = await state(); steps.push({ key, focus: s.focus, tip: s.tip, badge: s.badge }); return s;
    };
    // Four presses: Up, Left, Down, OK.
    const up = await press("ArrowUp"); await snap("10-remote-up-1920x1080");
    const left = await press("ArrowLeft"); await snap("11-remote-left-1920x1080");
    const down = await press("ArrowDown"); await snap("12-remote-save-1920x1080");
    await page.keyboard.press("Enter"); await savedShown();
    await sleep(400); const saved = await state(); // Someone reads "Saved" first. A quicker OK is the second half of a double press.
    await page.keyboard.press("Enter"); await live();
    // Two presses keep the clip as shown.
    await page.mouse.move(700, 300); await page.mouse.move(900, 300); await hiddenIs(true);
    await page.keyboard.press("ArrowDown"); await saveReady();
    const asShown = await state(); await page.keyboard.press("Enter");
    await waitFor(page, () => window.__RF_CAPTURE_FIXTURE__.getLog().filter(e => e.category === "save.committed").length === 2, 6000);
    // OK walks start, end, Save. Up and Down reach the rest, and quick fingers lose nothing.
    await page.keyboard.press("Escape"); await hiddenIs(true); await sleep(600);
    for (const key of ["ArrowUp", "ArrowLeft", "ArrowLeft", "Enter"]) await page.keyboard.press(key);
    await sleep(500); const fast = await state();
    await page.keyboard.press("ArrowLeft"); await page.keyboard.press("Enter"); await saveReady();
    const walked = await state();
    await page.keyboard.press("ArrowLeft"); await sleep(100);
    const other = await state();
    await page.keyboard.press("Enter"); await live(); await sleep(400);
    const back = await state();
    // Left on its own still looks back, and OK still pauses.
    await page.keyboard.press("Escape"); await hiddenIs(true);
    await page.keyboard.press("ArrowLeft"); await sleep(600);
    const lookBack = await state(); await page.keyboard.press("Escape"); await live();
    return {
      PASS: up.focus === "Start of the clip" && !up.hidden && up.badge.includes("Live Delay") && up.tip.includes("moves the start") &&
        left.end - left.start === 7000 && down.focus.startsWith("Save") && down.tip.includes("OK saves this 7s") && !down.commits.length &&
        saved.commits.length === 1 && keeps(left, saved.commits[0]) && saved.focus === "Live" && saved.tip.includes("OK goes back to Live") && asShown.focus === "Save 6s" && asShown.tip.includes("OK saves this 6s") &&
        fast.focus === "End of the clip" && fast.end - fast.start === 8000 && walked.focus === "Save 7s" &&
        other.focus === "Live" && other.tip.includes("OK presses") && back.badge.includes("Live Delay") && back.commits.length === 2 &&
        lookBack.badge.includes("Look-Back") && lookBack.state === "live",
      steps, saved, asShown, fast, walked, other, back, lookBack,
    };
  });

  const tipSays = text => waitFor(page, t => document.querySelector(".lb-range-tip")?.textContent?.includes(t), 6000, text);
  await run("anOpenSaveEndsByItselfAndKeepsTheRange", async () => {
    await open(1280, 720, TV);
    await drag(".lb-range-start", -2); await saveReady();
    const chosen = await state();
    await fixture("setSaveMode", "unconfirmed");
    await page.click("[data-range-save]");
    await tipSays("Replay is checking if this clip was saved.");
    await snap("13-checking-1280x720");
    await drag(".lb-range-end", -3);
    const frozen = await state();
    await fixture("setSaveMode", "ok"); await savedShown();
    const saved = await state();
    await fixture("setSaveMode", "rolled_off");
    await drag(".lb-range-start", 1); await saveReady();
    const next = await state();
    await page.click("[data-range-save]");
    await tipSays("Nothing was saved, because that video has rolled off.");
    await snap("14-failed-1280x720");
    const failed = await state();
    return {
      PASS: frozen.start === chosen.start && frozen.end === chosen.end && !frozen.commits.length &&
        frozen.receipt === "Checking if the clip was saved" && saved.commits.length === 1 && keeps(chosen, saved.commits[0]) &&
        failed.commits.length === 1 && failed.start === next.start && failed.end === next.end &&
        failed.receipt === "Nothing was saved. That video is gone." && !failed.saveDisabled,
      chosen, frozen, saved, next, failed,
    };
  });

  await run("aBusySaveNeedsOnlyArrowsAndOk", async () => {
    await open(1440, 900, TV);
    await fixture("setSaveMode", "busy");
    await page.keyboard.press("ArrowDown"); await saveReady();
    // OK twice within one press, while Replay is busy.
    await page.keyboard.press("Enter"); await sleep(300); await page.keyboard.press("Enter");
    await tipSays("Replay is busy and is still trying to save this clip.");
    await snap("13-busy-1440x900");
    const busy = await state();
    await page.keyboard.press("ArrowLeft"); const left = await state();
    await page.keyboard.press("ArrowRight"); const right = await state();
    await fixture("setSaveMode", "ok");
    await waitFor(page, () => document.querySelector(".rf-save-receipt")?.textContent?.includes("Saved clip"), 6000);
    await sleep(100); const saved = await state();
    await page.keyboard.press("Enter"); await sleep(700); const after = await state();
    // Refused: it is said in the panel, the outline is still on Save, and one more OK saves.
    await fixture("setSaveMode", "rolled_off");
    await page.keyboard.press("ArrowRight"); await saveReady(); await page.keyboard.press("Enter");
    await tipSays("Nothing was saved, because that video has rolled off.");
    await snap("14-failed-1440x900");
    const failed = await state();
    await fixture("setSaveMode", "ok"); await page.keyboard.press("Enter");
    await waitFor(page, () => window.__RF_CAPTURE_FIXTURE__.getLog().filter(e => e.category === "save.committed").length === 2, 6000);
    const asked = await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.getLog()
      .filter(e => e.category === "save.rejected" && e.detail.startsWith("busy")).map(e => e.detail));
    return {
      PASS: !busy.commits.length && busy.focus === "Saving..." && busy.badge.includes("Live Delay") &&
        busy.receipt === "Still saving the clip" && left.focus === "Live" && right.focus === "Saving..." &&
        saved.commits.length === 1 && saved.focus === "Live" && after.commits.length === 1 && after.badge.includes("Live Delay") &&
        failed.commits.length === 1 && failed.focus.startsWith("Save") && new Set(asked).size === 1 && asked.length < 12,
      busy, left, right, saved, after, failed, asked,
    };
  });

  await run("aFailedSaveIsSaidInThePanelAndSaveStaysWithinReach", async () => {
    const goes = hidden => waitFor(page, h => document.querySelector(".lb-panel")?.hasAttribute("data-hidden") === h, 14_000, hidden);
    await open(1280, 720, TV);
    await fixture("setSaveMode", "busy");
    await page.keyboard.press("ArrowDown"); await saveReady(); await page.keyboard.press("Enter");
    await tipSays("still trying");
    const asking = await state();
    await fixture("setSaveMode", "rolled_off");
    await tipSays("Nothing was saved"); await goes(false); await sleep(100);
    const remote = await state();
    // Changing the part answers the message, so the usual hints come back at once.
    await page.keyboard.press("ArrowUp"); await page.keyboard.press("ArrowLeft"); await sleep(100);
    const changed = await state();
    await page.keyboard.press("Escape"); await live();

    await fixture("setSaveMode", "busy"); await wake();
    await page.click("[data-range-save]"); await page.mouse.move(300, 300);
    await tipSays("still trying");
    await sleep(5000); const reading = await state();
    await fixture("setSaveMode", "rolled_off");
    await tipSays("Nothing was saved"); await goes(false); await sleep(100);
    const mouse = await state();
    return {
      PASS: asking.focus === "Saving..." && !!remote.focus?.startsWith("Save") && remote.badge.includes("Live Delay") &&
        !changed.tip.includes("Nothing was saved") && !changed.receipt && !reading.hidden && reading.tip.includes("still trying") && !mouse.hidden,
      asking, remote, changed, reading, mouse,
    };
  });

  await run("aRemoteKeepsItsPlaceHoweverLongSaveIsBusy", () => hurry(8, async () => {
    await open(1280, 720, TV);
    await fixture("setSaveMode", "busy");
    await page.keyboard.press("ArrowDown"); await saveReady(); await page.keyboard.press("Enter");
    await tipSays("still trying");
    await sleep(4000); // More than twice the time after which the panel would hide here.
    const asking = await state();
    await fixture("setSaveMode", "rolled_off");
    await tipSays("Nothing was saved"); await sleep(100);
    const failed = await state();
    return { PASS: !asking.hidden && asking.focus === "Saving..." && !!failed.focus?.startsWith("Save ") && failed.badge.includes("Live Delay"), asking, failed };
  }, 10_000));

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
    await snap("15-rolled-off-1920x1080");
    for (let i = 0; i < 12 && !(await state()).badge?.includes("Live Delay"); i++) { await advance(1000); await sleep(280); }
    await live();
    const after = await state();
    // The badge alone proves nothing. The one player left has to be on the screen.
    await sleep(600);
    // The live picture in the corner is a player of its own.
    const players = await page.evaluate(() => [...document.querySelectorAll("canvas[data-rf-stage-canvas]")].filter(el => !el.closest("[data-rf-live-host]")).map(el => {
      const r = el.getBoundingClientRect();
      return { top: r.top, left: r.left, width: r.width, height: r.height };
    }));
    const visible = players.length === 1 && players[0].top === 0 && players[0].left === 0 && players[0].height > 0;
    await snap("15-back-to-live-1920x1080");
    return { PASS: !!near && !!shorter && shorter.end === chosen.end && !after.commits.length && visible,
      players, chosen, near, shorter, after };
  });

  await run("aPartThatRollsOffPlaysUntilItIsGone", async () => {
    await open(1920, 1080, TV);
    await drag(".lb-range-whole", -4); await drag(".lb-range-start", -4); await stateIs("chosen");
    const chosen = await state();
    // Slow motion falls behind the video that rolls off, so the picture meets the end of the buffer.
    await page.evaluate(() => [...document.querySelectorAll(".lb-rates button")].at(-1).click());
    for (let i = 0; i < 60 && !(await state()).tip?.includes("about to roll off"); i++) { await fixture("advance", 1000); await sleep(280); }
    for (let i = 0; i < 3; i++) { await fixture("advance", 1000); await sleep(280); }
    const near = await state();
    const { seen, pressed } = await watch(25_000, { untilLive: true, saveWhenShorter: true });
    const replay = seen.filter(s => s.badge.includes("Look-Back")), last = replay.at(-1), after = await state();
    await sleep(500);
    const live = (await watch(500)).seen;
    return {
      PASS: near.start === chosen.start && last.end === chosen.end && new Set(replay.map(s => s.start)).size >= 6 &&
        // Nothing but the last second or two may be left when it gives up.
        last.end - last.start <= 2000 && seen.at(-1).badge.includes("Live Delay") &&
        replay.every(s => !s.covered && (s.holding || !Number.isFinite(s.head) || s.head >= s.from - 0.5)) &&
        after.commits.length === 1 && keeps(pressed, after.commits[0]) && live.every(s => s.onScreen && !s.covered),
      chosen, near, pressed, last, commits: after.commits, covered: replay.filter(s => s.covered).length,
      early: replay.filter(s => s.head < s.from - 0.5).length, leftAt: seen.at(-1), live: live.at(-1),
    };
  });

  await run("lettingGoWhileTheSwitchWaitsPlaysThePart", async () => {
    await open(1920, 1080, TV);
    const before = await state();
    await fixture("holdReply", "query"); await replyHeld();
    await grab(".lb-range-start", 4); await page.mouse.up();
    const waiting = await state();
    await fixture("releaseReply");
    await waitFor(page, () => document.querySelector(".lb-badge")?.textContent?.includes("Look-Back"), 4000);
    await sleep(600);
    const { seen } = await watch(4500), plays = repeats(seen), chosen = await state();
    await page.click("[data-range-save]"); await savedShown();
    const saved = await state();
    return { PASS: waiting.badge.includes("Live Delay") && chosen.start === before.start + 4000 && chosen.end === before.end &&
      playsWell(plays) && saved.commits.length === 1 && keeps(chosen, saved.commits[0]), before, waiting, chosen, plays, last: seen.at(-1), saved };
  });

  await run("aFailedSwitchLeavesNoReturnMessage", () => hurry(5, async () => {
    // One minute passes in twelve seconds. The switch gets no answer, so Live Delay starts again.
    await open(1920, 1080, TV);
    await fixture("holdReply", "look_back");
    await grab(".lb-range-start", -2); await replyHeld(); await page.mouse.up();
    await page.mouse.move(900, 300);
    await waitFor(page, () => window.__RF_CAPTURE_FIXTURE__.getLog().some(e => e.category === "delay.cancel_switch"), 4000);
    await fixture("releaseReply");
    const from = Date.now(); await live();
    const backMs = Date.now() - from;
    const { seen } = await watch(14_000 - backMs), after = await state();
    return { PASS: seen.every(s => !s.notice && s.badge.includes("Live Delay") && !s.covered) && seen.at(-1).onScreen && !after.commits.length,
      backMs, notice: seen.find(s => s.notice), last: seen.at(-1), after };
  }));

  await run("aRefusedSwitchNeverTouchesTheLivePicture", () => hurry(10, async () => {
    const cases = [];
    for (const [hand, times] of [["moving", 1], ["moving", 1_000_000], ["let go", 1_000_000]]) {
      await open(1920, 1080, TV);
      await page.evaluate(() => { window.__player = document.querySelector("canvas[data-rf-stage-canvas]"); });
      await fixture("holdReply", "look_back"); await fixture("refuseLookBack", times);
      const at = await grab(".lb-range-start", 2); await replyHeld();
      if (hand === "let go") await page.mouse.up();
      else await page.mouse.move(at.x + 4 * at.px, at.y);
      // Longer than the read lease of Live Delay, which lasts one second.
      const watching = watch(3000);
      await fixture("releaseReply");
      if (hand === "moving") {
        for (let i = 0; i < 8; i++) { await page.mouse.move(at.x + (2 + i % 3) * at.px, at.y); await sleep(120); }
        await page.mouse.up();
      }
      const { seen } = await watching, after = await state();
      const same = await page.evaluate(() => window.__player === document.querySelector("canvas[data-rf-stage-canvas]"));
      const bad = seen.filter(s => s.players !== 1 || !s.onScreen || s.covered || !s.badge || s.notice);
      cases.push({ hand, times, same, bad: [bad.length, bad[0]], commits: after.commits.length,
        ok: !bad.length && same && !after.commits.length && seen.every(s => s.at < 500 || (s.badge.includes("Live Delay") && s.state === "live")),
        changes: seen.filter((s, i) => !i || s.badge.slice(0, 9) !== seen[i - 1].badge.slice(0, 9) || s.state !== seen[i - 1].state || s.players !== seen[i - 1].players)
          .map(s => [s.at, s.badge, s.state, s.players]) });
    }
    // The next try works, and with nobody touching it Live Delay still comes back.
    await fixture("refuseLookBack", 0);
    await wake(); await drag(".lb-range-start", 2); await stateIs("chosen"); await sleep(400);
    const plays = repeats((await watch(4500)).seen);
    await live();
    return { PASS: cases.every(c => c.ok) && playsWell(plays), cases, plays };
  }));

  await run("walkingAwayGoesBackToLive", async () => {
    // One minute passes in three seconds.
    const { identifier } = await page.evaluateOnNewDocument(() => {
      const real = window.setTimeout;
      window.setTimeout = (fire, ms, ...rest) => real(fire, ms >= 55_000 ? ms / 20 : ms, ...rest);
    });
    try {
      await open(1920, 1080, TV);
      // A mouse left lying on the panel does not keep it up for good.
      const rest = await center(".lb-range-tip"); await page.mouse.move(rest.x, rest.y); await hiddenIs(true);
      const parked = await state();
      await wake(); await drag(".lb-range-start", -2); await stateIs("chosen");
      // Holding a handle longer than the wait keeps the choice.
      await drag(".lb-range-end", -1, { release: false }); await sleep(4000);
      const held = await state();
      await page.mouse.up(); await live();
      const left = await state();
      return { PASS: parked.badge.includes("Live Delay") && held.state === "dragging" && left.badge.includes("Live Delay") &&
        !left.commits.length, parked, held, left };
    } finally { await page.removeScriptToEvaluateOnNewDocument(identifier); }
  });

  await run("tvSettingTurnsAdjustingOff", async () => {
    const plain = () => page.evaluate(() => ({
      strip: !!document.querySelector(".lb-range"), handles: document.querySelectorAll('.lb-panel [role="slider"]').length,
      buttons: [...document.querySelectorAll(".lb-dock button")].map(b => b.getAttribute("aria-label") ?? b.textContent.trim()),
    }));
    // Turn it off where the other display settings are, on a private Desk screen.
    await page.setViewport({ width: 1920, height: 1080 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=setup`);
    for (const button of ["[data-rf-more-trigger]", "[data-rf-start-settings-trigger]"]) {
      await waitFor(page, sel => !!document.querySelector(sel), 10_000, button); await page.click(button);
    }
    await waitFor(page, () => !!document.querySelector("[data-rf-start-settings]"), 6000);
    await page.evaluate(() => [...document.querySelectorAll('[aria-label="Saving a clip on the TV"] button')][1].scrollIntoView({ block: "center" }));
    const before = await page.evaluate(() => document.querySelector('[aria-label="Saving a clip on the TV"] [aria-pressed="true"]').textContent);
    await page.evaluate(() => [...document.querySelectorAll('[aria-label="Saving a clip on the TV"] button')][1].click());
    await snap("16-setting-1920x1080");
    try {
      await navigate(page, `${base}/?fixture=capture&chrome=0&state=live&history=55&${TV}`);
      await live(); await page.mouse.move(700, 300); await page.mouse.move(720, 300);
      await waitFor(page, () => [...document.querySelectorAll(".lb-dock .lb-save")].some(b => b.textContent.trim() === "Save 6s"), 10_000);
      const tv = await plain(); await snap("17-setting-off-1920x1080");
      for (const key of ["ArrowUp", "ArrowUp", "ArrowUp"]) { await page.keyboard.press(key); await sleep(250); }
      const keys = await plain(), stillLive = (await state()).badge;
      await page.keyboard.press("ArrowDown"); await sleep(200);
      await page.evaluate(() => document.querySelector(".lb-dock .lb-save").click());
      await waitFor(page, () => document.querySelector(".rf-save-receipt")?.textContent?.includes("Saved clip, 6s"), 6000);
      const saved = await state();
      // A private Desk screen has no audience, so the TV setting leaves it alone.
      await open(1920, 1080);
      const desk = await plain();
      return { PASS: before === "People can choose which part to save" && !tv.strip && !tv.handles && tv.buttons.includes("Frames") && !keys.strip && !keys.handles &&
        stillLive.includes("Live Delay") && saved.commits.length === 1 && desk.strip, before, tv, keys, saved, desk };
    } finally { await page.evaluate(() => localStorage.removeItem("rf.delay.adjustOnTv")); }
  });

  await run("layouts", async () => {
    const shots = [];
    for (const [name, width, height, touch] of [["1280x720", 1280, 720], ["phone-390x844", 390, 844, true], ["small-640x400", 640, 400]]) {
      await open(width, height, TV);
      await snap(`18-first-view-${name}`);
      if (touch) {
        const from = await center(".lb-range-start"), px = await secondPx();
        const finger = await page.touchscreen.touchStart(from.x, from.y);
        for (let i = 1; i <= 6; i++) { await finger.move(from.x - px * 4 * i / 6, from.y); await sleep(60); }
        await sleep(300); await snap(`19-dragging-${name}`); await finger.end();
      } else await drag(".lb-range-start", -4, { name: `19-dragging-${name}` });
      await saveReady(); await snap(`20-chosen-${name}`);
      shots.push(await page.evaluate(label => {
        const box = s => document.querySelector(s).getBoundingClientRect();
        const panel = box(".lb-panel"), badge = box(".lb-badge"), edges = [".lb-range-start", ".lb-range-end"].map(box);
        const el = document.querySelector(".lb-panel"), data = document.querySelector(".lb-range").dataset;
        return {
          label, inside: panel.left >= 0 && panel.right <= innerWidth && panel.bottom <= innerHeight && panel.top >= badge.bottom,
          fits: el.scrollWidth <= el.clientWidth && document.documentElement.scrollWidth <= innerWidth,
          targets: edges.every(r => r.width >= 44 && r.height >= 44) && box(".lb-save").height >= 38,
          share: panel.width * panel.height / (innerWidth * innerHeight), length: Number(data.endMs) - Number(data.startMs),
          tip: document.querySelector(".lb-range-tip").textContent,
        };
      }, name));
    }
    return { PASS: shots.every(s => s.inside && s.fits && s.targets && s.length === 10_000 && !/Left or right/.test(s.tip)), shots };
  });

  return { PASS: Object.keys(results).length > 0 && Object.values(results).every(r => r?.PASS), results };
}
