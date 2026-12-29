#!/usr/bin/env bun
// Only the synthetic camera. All navigation uses a remote's arrows, OK and Back.
import assert from "node:assert/strict";
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { createSectionRunner, navigate, standalone, waitFor, withBase } from "./lib/browser.mjs";

if (import.meta.main) await withBase(async base => { process.env.BASE = base; await standalone(replayHintsTest); });
const sleep = ms => new Promise(done => setTimeout(done, ms));
const shots = process.env.HINT_SHOTS_DIR;

export async function replayHintsTest(page, base) {
  const { results, run } = createSectionRunner(page, "replay-hints");
  const press = async (...keys) => { for (const key of keys) { await page.keyboard.press(key); await sleep(120); } };
  const focus = selector => waitFor(page, s => document.activeElement.matches(s), 4000, selector);
  const tip = () => page.$eval(".lb-range-tip", el => el.textContent);
  const shot = async name => {
    if (!shots) return;
    mkdirSync(shots, { recursive: true });
    await page.screenshot({ path: join(shots, `${name}.png`) });
  };
  const open = async (setup = false) => {
    await page.setViewport({ width: 1280, height: 720 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&undo=0&history=55&${setup ? "state=setup&surface=desk&stored=1&clock=manual" : "state=live&surface=room_tv"}`);
    if (setup) await focus("[data-rf-start-delay]:not(:disabled)");
    else await waitFor(page, () => document.querySelector(".lb-badge")?.dataset.mode === "live", 15_000);
    await sleep(1200); // An OK too close to the change of screen belongs to the screen before.
    await page.evaluate(() => {
      window.overlap = [];
      const look = () => {
        const hints = [...document.querySelectorAll(".lb-range-tip, .rf-live-menu-hint, [data-rf-hold-note], .rf-cap-keys")]
          .filter(el => el.textContent && el.checkVisibility({ opacityProperty: true, visibilityProperty: true }));
        if (hints.length > 1 && !window.overlap.length) window.overlap = hints.map(el => el.textContent);
        requestAnimationFrame(look);
      };
      look();
    });
  };
  const alone = async () => assert.deepEqual(await page.evaluate(() => window.overlap), []);
  const boxes = () => page.evaluate(() => [...document.querySelectorAll(".lb-panel, .lb-dock button, .lb-range-strip, .rf-live-menu button")]
    .map(el => { const r = el.getBoundingClientRect(); return [r.x, r.y, r.width, r.height]; }));
  const again = async (picture = false) => {
    for (let i = 0; i < 7 && !await page.evaluate(() => document.activeElement.matches("[data-rf-hints-again]")); i++) await press("ArrowDown");
    await focus("[data-rf-hints-again]");
    assert.equal(await page.$eval("[data-rf-hints-again]", el => el.textContent), "Show the hints again");
    if (picture) await shot("menu");
    await press("Enter");
    await waitFor(page, () => !document.querySelector("[data-rf-hints-again]"));
  };
  const menu = async () => {
    for (let i = 0; i < 6 && !await page.$("[data-rf-live-menu]"); i++) await press("Escape");
    await focus("[data-rf-menu-keep]");
  };
  const saved = () => page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.getLog().filter(e => e.category === "save.committed").length);

  await run("thePressThatWakesTheBarDoesNotTeachThePicture", async () => {
    for (const key of ["ArrowUp", "ArrowDown", "Enter"]) {
      await open();
      await waitFor(page, () => document.querySelector(".lb-panel")?.hasAttribute("data-hidden"));
      await press(key);
      if (key !== "Enter") await press("Escape", "ArrowLeft");
      await waitFor(page, () => document.querySelector(".lb-range-tip")?.textContent.includes("Up changes the clip"));
    }
    return { PASS: true };
  });

  await run("useEachControlThenOpenTheMenu", async () => {
    await open();
    await press("ArrowLeft");
    await waitFor(page, () => document.querySelector(".lb-badge")?.dataset.mode === "lookback");
    assert.match(await tip(), /Up changes the clip/); await sleep(550);
    await press("Enter");
    await waitFor(page, () => document.querySelector(".lb-range-tip").textContent === "");
    for (const part of ["start", "end", "whole"]) {
      await press("ArrowUp"); await focus(`.lb-range-${part}`);
      assert.match(await tip(), new RegExp(`moves the ${part}`));
      await sleep(550); await press("ArrowLeft");
      assert.equal(await tip(), "", part);
    }
    await press("ArrowDown"); await focus("[data-range-save]");
    assert.match(await tip(), /OK saves/);
    await sleep(550);
    assert.equal(await saved(), 0);
    await press("Enter");
    await waitFor(page, () => document.querySelector(".lb-range-tip")?.textContent.includes("OK goes back to Live"));
    assert.equal(await saved(), 1);
    await sleep(550); await press("ArrowLeft"); // This still says what happened to the Save.
    await press("Escape");
    await waitFor(page, () => document.querySelector(".lb-badge")?.dataset.mode === "live");
    await sleep(1200); await press("ArrowDown"); await focus("[data-range-save]");
    assert.equal(await tip(), "");
    await press("ArrowLeft"); await focus(".lb-live"); assert.match(await tip(), /OK presses/);
    await sleep(550); await press("ArrowLeft"); assert.equal(await tip(), "");
    await menu();
    const before = await boxes();
    const help = () => page.$eval(".rf-live-menu-hint", el => getComputedStyle(el).visibility);
    assert.equal(await help(), "visible"); await sleep(550);
    await press("ArrowDown"); assert.equal(await help(), "hidden");
    assert.deepEqual(await boxes(), before);
    await again(true);
    assert.match(await tip(), /OK pauses/);
    await waitFor(page, () => document.querySelector(".lb-panel")?.hasAttribute("data-hidden"), 5000);
    assert.equal(await page.$eval(".lb-badge", el => el.dataset.mode), "live");
    await press("ArrowUp"); await focus(".lb-range-start"); assert.match(await tip(), /moves the start/);
    await press("Enter"); await focus(".lb-range-end"); assert.match(await tip(), /moves the end/);
    await press("Enter"); await focus("[data-range-save]"); assert.match(await tip(), /OK saves/);
    assert.equal(await saved(), 1); await alone();
    return { PASS: true };
  });

  await run("onlyVisibleTimeCountsAndNothingMoves", async () => {
    await open();
    // Record the real delays and fire only the current reading timer early. No change to the camera or return clock.
    await page.evaluate(() => {
      const start = window.setTimeout, cancel = window.clearTimeout, pending = new Map();
      window.setTimeout = (fn, ms, ...args) => {
        const id = start(fn, ms, ...args);
        if (ms > 15000 && ms <= 20000) pending.set(id, { fn, ms });
        return id;
      };
      window.clearTimeout = id => { pending.delete(id); cancel(id); };
      window.finishReading = () => {
        if (pending.size !== 1) throw Error(`Expected one reading timer, got ${pending.size}`);
        const [id, { fn, ms }] = [...pending][0];
        window.clearTimeout(id); fn(); return ms;
      };
    });
    const times = {};
    for (const [place, key, text] of [["picture", "ArrowLeft", "Up changes"], ["start", "ArrowUp", "moves the start"],
      ["end", "ArrowUp", "moves the end"], ["whole", "ArrowUp", "moves the whole"], ["save", "ArrowDown", "OK saves"], ["other", "ArrowLeft", "OK presses"]]) {
      await press(key);
      await waitFor(page, t => document.querySelector(".lb-range-tip")?.textContent.includes(t), 4000, text);
      if (place === "start") {
        await sleep(400); await press("ArrowUp", "ArrowUp", "ArrowUp"); await focus(".lb-range-start");
        await shot("bar-with-hint");
      }
      const before = await boxes();
      times[place] = await page.evaluate(() => window.finishReading());
      await sleep(200);
      assert.equal(await tip(), "", place);
      assert.deepEqual(await boxes(), before, place);
      if (place === "start") await shot("bar-learned");
    }
    assert.equal(times.picture, 20000); assert.ok(times.start < 19600);
    await press("ArrowRight", "ArrowUp"); await focus(".lb-range-start");
    for (const selector of [".lb-range-end", ".lb-range-whole", ".lb-range-start"]) {
      await press("ArrowUp"); await focus(selector); assert.equal(await tip(), "");
    }
    await press("Enter", "Enter"); await focus("[data-range-save]"); assert.equal(await tip(), "");
    for (let i = 0; i < 6; i++) { await press("ArrowLeft"); assert.equal(await tip(), ""); }
    await focus('[title="Jump back 10s"]');
    for (let i = 0; i < 6; i++) await press("ArrowRight");
    await focus("[data-range-save]"); assert.equal(await saved(), 0);
    await press("Enter"); await waitFor(page, () => window.__RF_CAPTURE_FIXTURE__.getLog().some(e => e.category === "save.committed"));
    await alone(); return { PASS: true, times };
  });

  const hold = async () => {
    await press("Enter"); await focus("[data-rf-play-now]");
    await waitFor(page, () => !!window.__RF_CAPTURE_FIXTURE__.getState().anchorSeq);
    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.advance(6000));
    await waitFor(page, () => document.querySelector("[data-rf-elapsed]")?.dataset.rfElapsed === "6000");
    return page.$eval("[data-rf-hold-note]", el => el.textContent);
  };
  await run("restartThenAskForHelpWithOnlyArrowsAndOK", async () => {
    await open(true); assert.match(await hold(), /ready to watch/);
    await sleep(1100); await press("Enter"); await waitFor(page, () => !!document.querySelector(".lb-badge")); await alone();
    await open(true); assert.equal(await hold(), ""); await alone();
    await open(true); await press("ArrowUp", "ArrowUp", "ArrowUp", "ArrowRight", "ArrowRight");
    await focus("[data-rf-more-trigger]"); await press("Enter"); await again(); await focus("[data-rf-more-trigger]");
    await open(true); assert.match(await hold(), /ready to watch/); await alone();
    return { PASS: true };
  });
  await run("aReportPausesTheTimeToReadPlay", async () => {
    await open(true); assert.match(await hold(), /ready to watch/);
    await page.keyboard.down("Control"); await page.keyboard.down("Shift"); await press("KeyI");
    await page.keyboard.up("Shift"); await page.keyboard.up("Control");
    await page.waitForSelector("[data-rf-issue-sheet]"); await sleep(6500);
    await press("Escape"); await page.waitForSelector("[data-rf-issue-sheet]", { hidden: true });
    assert.match(await page.$eval("[data-rf-hold-note]", el => el.textContent), /ready to watch/);
    return { PASS: true };
  });

  await run("OKOnStopDuringReconnectionIsRemembered", async () => {
    for (const first of [true, false]) {
      await open(true); await hold(); await sleep(1100); await press("Enter");
      await page.waitForSelector(".lb-badge"); await sleep(1300);
      await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.setSignalLost(true));
      await focus("[data-rf-stop]"); await sleep(1200);
      assert.equal(await page.evaluate(() => !!document.querySelector("[data-rf-key-hint]")), first);
      await press("Enter"); await page.waitForSelector("[data-rf-start-delay]");
    }
    return { PASS: true };
  });
  return { PASS: Object.values(results).every(r => r.PASS), results };
}
