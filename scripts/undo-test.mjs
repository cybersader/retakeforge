#!/usr/bin/env bun
// Undo after every press on the way to Live Delay and back. Each time the screen has to be exactly as it was before the press.
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { createSectionRunner, navigate, standalone, waitFor, withBase } from "./lib/browser.mjs";

const shotsDir = process.env.UNDO_SHOTS_DIR || "";
if (shotsDir) mkdirSync(shotsDir, { recursive: true });

/** Sections about what is on the screen. They run as a scenario of their own, so that both stay within the time limit. */
const screens = new Set(["whatCannotBePutBackIsSaid", "nothingIsOfferedThatCouldNotBeKept", "thePlaceIsFixedAndTheOfferEnds", "theLivePictureCoversNothing",
  "aChangeOfTheScreensEmptiesTheLivePictureAndTheHeldOne", "anotherSourceOrNoPictureBeforeTheStartEndsUndo", "stopWithoutAMomentLeadsToTheStartAndOffersNothing"]);
export const undoScreensTest = (page, base) => undoTest(page, base, "undo-screens", name => screens.has(name));
export const undoPressesTest = (page, base) => undoTest(page, base, "undo-presses", name => !screens.has(name));

export async function undoTest(page, base, title = "undo-test", wanted = () => true) {
  const { results, run: section } = createSectionRunner(page, title);
  const run = async (name, fn) => { if (wanted(name)) await section(name, fn); };
  const snap = async name => { if (shotsDir) await page.screenshot({ path: join(shotsDir, `${name}.png`) }); };
  const fixture = (name, ...args) => page.evaluate((n, a) => window.__RF_CAPTURE_FIXTURE__[n](...a), name, args);
  const state = () => fixture("getState");
  const advance = ms => fixture("advance", ms);
  const sleep = ms => new Promise(done => setTimeout(done, ms));
  const until = (what, ms = 8000, ...args) => waitFor(page, what, ms, ...args);
  const offered = () => page.evaluate(() => !!document.querySelector('[data-rf-undo][data-on="true"]'));
  const canUndo = () => until(() => !!document.querySelector('[data-rf-undo][data-on="true"]'), 3000);
  const waited = () => page.evaluate(() => Number(document.querySelector("[data-rf-elapsed]")?.dataset.rfElapsed ?? -1));
  const isLive = () => until(() => !!document.querySelector("[data-rf-start-delay]:not(:disabled)"));
  const isHeld = () => until(() => !!document.querySelector("[data-rf-holding]") && !!window.__RF_CAPTURE_FIXTURE__.getState().anchorSeq);
  const plays = () => until(() => !!document.querySelector(".lb-badge")?.textContent.includes("Live Delay"));
  /** Colours of a small copy of the held picture. */
  const heldPicture = () => page.evaluate(() => {
    const held = document.querySelector("[data-rf-held-frame]");
    if (!held) return null;
    const small = document.createElement("canvas"); small.width = 32; small.height = 18;
    small.getContext("2d").drawImage(held, 0, 0, 32, 18);
    return [...small.getContext("2d").getImageData(0, 0, 32, 18).data].join();
  });
  async function open(query = "", surface = "desk") {
    await page.setViewport({ width: 1440, height: 810 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&clock=manual&undo=1&surface=${surface}&${query}`);
    await isLive();
    if (surface === "desk") await until(() => document.querySelector("[data-rf-live-host]")?.dataset.showing === "true");
  }
  async function hold(selector = "[data-rf-start-delay]") { await page.click(selector); await isHeld(); }
  async function play(ms = 7300) {
    const before = await waited(); await advance(ms - Math.max(0, before)); await until(wanted => Number(document.querySelector("[data-rf-elapsed]")?.dataset.rfElapsed) >= wanted, 5000, ms);
    await page.click("[data-rf-play-now]"); await plays();
  }
  const ways = { button: () => page.click("[data-rf-undo]"), escape: () => page.keyboard.press("Escape"), back: () => page.evaluate(() => {
    (document.activeElement ?? document.body).dispatchEvent(new KeyboardEvent("keydown", { key: "BrowserBack", code: "BrowserBack", bubbles: true, cancelable: true })); }) };

  for (const surface of ["desk", "tv"]) for (const how of Object.keys(ways)) await run(`undoOfStart_${surface}_${how}`, async () => {
    await open("", surface); const before = await state();
    await hold(); await canUndo(); if (how === "button") await snap(`01-undo-after-start-${surface}`);
    await ways[how](); await isLive(); await sleep(400);
    const after = await state(), seen = await page.evaluate(() => ({ held: !!document.querySelector("[data-rf-held-frame], [data-rf-holding]"), live: document.querySelector("[data-rf-live-host]").dataset.showing === "true" }));
    return { PASS: !seen.held && after.readerMode !== "live" === (before.readerMode !== "live") && seen.live === (surface === "desk") && !(await offered()) &&
      (surface === "tv" ? !after.activeCaptureRunId : after.activeCaptureRunId === before.activeCaptureRunId), seen, runs: [before.activeCaptureRunId, after.activeCaptureRunId] };
  });

  for (const surface of ["desk", "tv"]) await run(`undoOfPlayHoldsTheSameMomentAgain_${surface}`, async () => {
    await open("", surface); await hold(); const anchor = (await state()).anchorSeq, picture = await heldPicture();
    await page.evaluate(() => {
      window.__still = document.querySelector("[data-rf-held-frame]") ?? undefined;
      new MutationObserver(() => { if (window.__still && !window.__still.isConnected) window.__stillLeft = true; }).observe(document.body, { childList: true, subtree: true });
    });
    await play(7300); await canUndo(); await advance(2000);
    await page.evaluate(() => { const host = document.querySelector("[data-rf-live-host] .rf-live-picture"); window.__liveNew = 0;
      new MutationObserver(all => { window.__liveNew += all.reduce((n, m) => n + m.addedNodes.length, 0); }).observe(host, { childList: true }); });
    await snap(`02-undo-after-play-${surface}`);
    await ways.escape(); await isHeld(); await sleep(500);
    const now = await state(), ms = await waited(), same = await heldPicture(); await snap(`03-held-again-${surface}`);
    // It never left the page, because WebKit does not draw a picture again that was taken away.
    const stayed = await page.evaluate(() => window.__still === (document.querySelector("[data-rf-held-frame]") ?? undefined) && !window.__stillLeft);
    const liveNew = await page.evaluate(() => window.__liveNew); // The live picture goes on through Undo.
    await advance(700); await sleep(500); await page.click("[data-rf-play-now]"); await plays();
    const again = await state();
    return { PASS: liveNew === 0 && stayed && now.anchorSeq === anchor && ms >= 9300 && ms <= 9400 && same === picture && (surface === "desk") === (picture !== null) &&
      again.anchorSeq === anchor && again.configuredDelayMs >= 10_000 && again.configuredDelayMs <= 10_100 && again.captureStarts === 1,
      liveNew, anchor, now: now.anchorSeq, ms, samePicture: same === picture, delay: again.configuredDelayMs };
  });

  await run("undoOfPlayThatCameTooEarly", async () => {
    await open(); await hold(); const anchor = (await state()).anchorSeq;
    await advance(1000); await until(() => Number(document.querySelector("[data-rf-elapsed]").dataset.rfElapsed) >= 1000);
    await page.click("[data-rf-play-now]"); await until(() => document.querySelector("[data-rf-hold-note]").textContent === "Starts in a moment");
    await ways.button(); await isHeld(); await until(() => document.querySelector("[data-rf-hold-note]").textContent === ""); // They have pressed Play, so they know it.
    await advance(5000); await sleep(900);
    return { PASS: (await state()).anchorSeq === anchor && !(await page.evaluate(() => !!document.querySelector(".lb-badge"))) && await waited() >= 6000, ms: await waited() };
  });

  await run("undoOfSameAsBefore", async () => {
    await open("last=9"); await hold("[data-rf-same]"); await advance(3000); await sleep(400); await ways.button(); await isLive(); await sleep(300);
    const text = await page.evaluate(() => document.querySelector("[data-rf-same]")?.textContent);
    // It has started by itself meanwhile, and the press before is still the last one.
    await hold("[data-rf-same]"); await advance(9000); await plays(); const late = await offered(); await ways.escape(); await isLive();
    return { PASS: text === "Same as before, 9 seconds late" && late, text, late };
  });

  for (const surface of ["desk", "tv"]) await run(`undoOfStopPlaysOnAtTheSamePlace_${surface}`, async () => {
    await open("last=20", surface); await hold(); await play(8000); const before = await state();
    // Past the ten seconds of the press before, so Back opens the menu.
    await fixture("freezeClock", false); await until(() => !document.querySelector("[data-rf-undo][data-on]"), 12_000);
    for (let i = 0; i < 5 && !(await page.evaluate(() => !!document.querySelector("[data-rf-menu-stop]"))); i++) { await page.keyboard.press("Escape"); await sleep(500); }
    await page.click("[data-rf-menu-stop]"); await isLive(); await canUndo(); await sleep(1500);
    const stopped = await state(); await snap(`04-undo-after-stop-${surface}`);
    await ways.button(); await plays(); const began = performance.now(); await sleep(300);
    const after = await state(); await snap(`05-playing-again-${surface}`);
    // Without Undo, the camera of a mirrored screen closes when the offer ends.
    for (let i = 0; i < 5 && !(await page.evaluate(() => !!document.querySelector("[data-rf-menu-stop]"))); i++) { await page.keyboard.press("Escape"); await sleep(500); }
    await page.click("[data-rf-menu-stop]"); await isLive(); await until(() => !document.querySelector("[data-rf-undo][data-on]"), 12_000); await sleep(600);
    const later = await state();
    return { PASS: before.configuredDelayMs === 8000 && after.configuredDelayMs === 8000 && after.anchorSeq !== null && after.captureStarts === 1 &&
      stopped.activeCaptureRunId === before.activeCaptureRunId && after.activeCaptureRunId === before.activeCaptureRunId && !!later.activeCaptureRunId === (surface === "desk"),
      delays: [before.configuredDelayMs, after.configuredDelayMs], runs: [before.activeCaptureRunId, stopped.activeCaptureRunId, after.activeCaptureRunId, later.activeCaptureRunId], began };
  });

  await run("undoOfStopWhileAMomentIsHeld", async () => {
    await open(); await hold(); const anchor = (await state()).anchorSeq, picture = await heldPicture();
    await advance(6000); await sleep(400); await page.click("[data-rf-hold-stop]"); await isLive(); await canUndo(); await advance(1000);
    await ways.escape(); await isHeld(); await sleep(400);
    const ms = await waited();
    return { PASS: (await state()).anchorSeq === anchor && ms >= 7000 && ms <= 7100 && await heldPicture() === picture, ms };
  });

  await run("undoOfBackToLiveReturnsToThePlace", async () => {
    await open(); await hold(); await play(7300); await advance(20_000); await fixture("freezeClock", false); await plays(); await sleep(1500);
    await page.mouse.move(700, 300); await page.mouse.move(720, 320);
    await page.keyboard.press("ArrowLeft"); await until(() => document.querySelector(".lb-badge")?.textContent.includes("Look-Back")); await sleep(900);
    const gone = !(await offered()); // Looking back is something new, so Back means what it always means there.
    const read = () => page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.getLog().filter(e => e.category === "delay.look_back").at(-1)?.detail ?? "");
    const place = () => page.evaluate(() => document.querySelector(".lb-badge")?.textContent);
    const before = await place(), first = await read();
    await page.keyboard.press("Escape"); await until(() => document.querySelector(".lb-badge")?.textContent.includes("Live Delay")); await canUndo(); await snap("06-undo-after-back-to-live"); await sleep(700); // A press on its own.
    await ways.escape(); await until(() => document.querySelector(".lb-badge")?.textContent.includes("Look-Back")); await sleep(900);
    const after = await place(), second = await read(); await snap("07-looking-back-again");
    const at = text => text.match(/cursor=(\S+)/)?.[1];
    return { PASS: gone && !(await offered()) && (await state()).readerMode === "replay" && !!at(first) && at(first) === at(second) && first !== second, gone, before, after, first, second };
  });

  await run("undoWhileLiveIsOnItsWay", async () => {
    const badge = () => page.evaluate(() => document.querySelector(".lb-badge-mode")?.textContent), badgeIs = text => until(t => document.querySelector(".lb-badge-mode")?.textContent === t, 9000, text);
    const reads = () => page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.getLog().filter(e => e.category === "delay.look_back").length);
    const seen = {};
    for (const how of ["escape", "button", "waitingPress"]) {
      await open(); await hold(); await play(7300); await advance(20_000); await fixture("freezeClock", false); await plays(); await sleep(1500);
      await page.keyboard.press("ArrowLeft"); await badgeIs("Look-Back"); await sleep(1200); const first = await reads();
      await fixture("holdReply", "return_live"); await page.keyboard.press("Escape"); await badgeIs("Going to Live"); await canUndo(); await sleep(how === "waitingPress" ? 0 : 650);
      const step = seen[how] = {};
      if (how === "waitingPress") {
        // A press that waits for Live is the newest one, so Back takes only that back. The next Back is Undo.
        await page.keyboard.press("j"); await sleep(150); await ways.escape(); await sleep(700); step.still = await badge(); step.offered = await offered();
      }
      if (how === "button") { await page.keyboard.press("j"); await sleep(100); } // This one waits too, and must not run after Undo.
      await ways[how === "button" ? "button" : "escape"](); await sleep(200); await fixture("releaseReply"); await badgeIs("Look-Back"); await sleep(2500);
      step.after = await badge(); step.opened = await reads() - first; step.offeredAfter = await offered();
    }
    return { PASS: seen.waitingPress.still === "Going to Live" && seen.waitingPress.offered && Object.values(seen).every(s => s.after === "Look-Back" && s.opened === 1 && !s.offeredAfter), seen };
  });

  await run("whatCannotBePutBackIsSaid", async () => {
    await open(); await hold(); await play(7300); await canUndo();
    // The camera starts again right before the press on Undo.
    await fixture("newRun");
    const still = await offered();
    if (still) await ways.button();
    await until(() => !!document.querySelector("[data-rf-undo-note]"), 6000);
    const said = await page.evaluate(() => document.querySelector("[data-rf-undo-note]").textContent); await snap("08-could-not-be-undone");
    return { PASS: still && said === "That moment is gone. A new one is held.", still, said };
  });

  await run("anotherSourceOrNoPictureBeforeTheStartEndsUndo", async () => {
    const seen = {};
    const closed = async () => { const from = performance.now(); await until(() => !document.querySelector('[data-rf-undo][data-on="true"]'), 3000); return Math.round(performance.now() - from); };
    for (const surface of ["desk", "tv"]) for (const what of ["camera", "obs", "setting"]) {
      if (surface === "tv" && what === "setting") continue; // The settings are only on a private screen.
      await open("", surface); await hold(); await advance(6000); await sleep(400); const run = (await state()).activeCaptureRunId;
      await page.click("[data-rf-hold-stop]"); await isLive(); await canUndo(); const kept = (await state()).activeCaptureRunId === run;
      if (what === "setting") {
        await page.click("[data-rf-more-trigger]"); await page.click("[data-rf-start-settings-trigger]"); await until(() => !!document.querySelector("[data-overlay], dialog[open]"));
        await page.evaluate(() => [...document.querySelectorAll('[role="switch"], input[type="checkbox"]')].find(e => (e.closest("label") ?? e).textContent.includes("Show the camera before the start") || e.getAttribute("aria-label")?.includes("Show the camera"))?.click());
      } else {
        await page.click("[data-rf-change-camera]"); await until(() => document.querySelector("[data-rf-camera-source]")?.options.length > 1);
        await page.evaluate(w => { const list = document.querySelector("[data-rf-camera-source]"), at = [...list.options].findIndex((o, i) => w === "obs" ? /OBS/.test(o.textContent) : i !== list.selectedIndex && !/OBS/.test(o.textContent) && !o.disabled);
          list.selectedIndex = at; list.dispatchEvent(new Event("change", { bubbles: true })); }, what);
      }
      const ms = await closed(); await sleep(1500); const after = await state();
      seen[`${surface}_${what}`] = { kept, ms, camera: after.activeCaptureRunId === run ? "the old one is still open" : "released", again: await offered() };
    }
    return { PASS: Object.values(seen).every(s => s.kept && s.ms < 1500 && s.camera === "released" && !s.again), seen };
  });

  await run("stopWithoutAMomentLeadsToTheStartAndOffersNothing", async () => {
    const seen = {};
    for (const surface of ["desk", "tv"]) for (const source of ["obs", "camera"]) {
      await open("", surface); if (source === "obs") await fixture("setLegacyDisabled", true);
      await fixture("setSignalLost", true); await isLive(); await sleep(300); await page.click("[data-rf-start-delay]");
      await until(() => !!document.querySelector("[data-rf-no-moment], .rf-capture-slate [data-rf-stop]"), 4000); const started = await offered();
      await page.click("[data-rf-hold-stop], .rf-capture-slate [data-rf-stop]"); await isLive(); await sleep(300); const after = await offered();
      seen[`${surface}_${source}`] = { started, after, old: await page.evaluate(() => /stopped/i.test(document.querySelector(".rf-capture-slate")?.innerText ?? "")) };
    }
    return { PASS: Object.values(seen).every(s => s.started && !s.after && !s.old), seen };
  });

  await run("nothingIsOfferedThatCouldNotBeKept", async () => {
    await open(); await hold(); await play(44_000); const late = await offered();
    await open(); await hold(); await play(40_000); const some = await offered(); await sleep(4300); const over = await offered();
    return { PASS: !late && some && !over, late, some, over };
  });

  await run("thePlaceIsFixedAndTheOfferEnds", async () => {
    const box = () => page.evaluate(() => { const r = document.querySelector("[data-rf-undo]").getBoundingClientRect(); return [r.left, r.top, r.width, r.height].map(Math.round).join(); });
    const covers = () => page.evaluate(() => { const u = document.querySelector("[data-rf-undo]").getBoundingClientRect();
      return [...document.querySelectorAll("main.rf-capture button")].filter(b => b !== document.querySelector("[data-rf-undo]") && !b.closest("[inert]") && getComputedStyle(b).visibility !== "hidden")
        .filter(b => { const r = b.getBoundingClientRect(); return r.width && r.left < u.right && r.right > u.left && r.top < u.bottom && r.bottom > u.top; }).map(b => b.textContent.trim()); });
    const seen = {};
    for (const [width, height] of [[1440, 810], [1920, 1080], [1280, 720], [390, 844], [844, 390]]) {
      await open("last=12"); await page.setViewport({ width, height }); await sleep(300);
      const places = [await box()], over = [await covers()];
      await hold(); await sleep(600); places.push(await box()); over.push(await covers());
      await play(7300); await sleep(500); await page.mouse.move(width / 2, height / 3); await page.mouse.move(width / 2 + 9, height / 3 + 4); await sleep(600);
      places.push(await box()); over.push(await covers());
      if (width === 390) await snap("09-undo-on-a-narrow-screen"); if (width === 1920) await snap("09-undo-with-the-controls-1920");
      seen[width] = { places, over };
    }
    await open(); await hold(); const began = performance.now(); await until(() => !document.querySelector("[data-rf-undo][data-on]"), 12_000); const ms = Math.round(performance.now() - began);
    return { PASS: Object.values(seen).every(s => new Set(s.places).size === 1 && s.over.every(o => o.length === 0)) && ms > 8500 && ms < 10_600, seen, ms };
  });

  // The live picture is only a help. Everything that a person reads or presses stays free of it.
  await run("theLivePictureCoversNothing", async () => {
    const under = () => page.evaluate(() => {
      const box = e => e.getBoundingClientRect(), live = document.querySelector("[data-rf-live-host]");
      if (live.dataset.showing !== "true" || live.dataset.place !== "corner") return [`live picture: showing ${live.dataset.showing}, place ${live.dataset.place}`];
      const room = [live, live.querySelector(".rf-live-label")].filter(Boolean).map(box);
      const reads = [...document.querySelectorAll("main.rf-capture *")].filter(e => !live.contains(e) && !e.closest("[inert]") &&
        (e.tagName === "BUTTON" || [...e.childNodes].some(n => n.nodeType === 3 && n.textContent.trim())) && e.checkVisibility({ opacityProperty: true, visibilityProperty: true }));
      const hit = reads.filter(e => { const r = box(e); return r.width > 1 && r.height > 1 && room.some(l => r.left < l.right && r.right > l.left && r.top < l.bottom && r.bottom > l.top); });
      return hit.map(e => e.textContent.trim().slice(0, 60) || e.getAttribute("aria-label"));
    });
    const sees = text => page.evaluate(wanted => [...document.querySelectorAll("main.rf-capture *")].some(e => e.checkVisibility({ opacityProperty: true, visibilityProperty: true }) && !e.closest("[inert]") && e.childElementCount === 0 && e.textContent.includes(wanted)), text);
    const seen = {};
    for (const [width, height] of [[1280, 720], [1366, 768], [1920, 1080], [3840, 2160]]) {
      const at = seen[`${width}x${height}`] = {};
      const look = async (name, needs) => { at[name] = { under: await under(), there: await sees(needs) }; };
      await open("last=12&corner=stay"); await page.setViewport({ width, height }); await sleep(300);
      await hold(); await sleep(900); await look("held", "Stop");
      await play(7300); await fixture("freezeClock", false); await sleep(900); await look("undo", "Undo"); await sleep(1000); await until(() => document.querySelector("[data-rf-live-host]").dataset.showing === "true"); // The simulated clock jumped, so the live player starts once more.
      await page.mouse.move(width / 2, height / 3); await page.mouse.move(width / 2 + 9, height / 3 + 4); await sleep(900);
      await look("badge", "Live Delay"); await look("clips", "Saved clips"); await snap(`10-corner-and-controls-${width}`);
      await page.keyboard.press("s"); await until(() => document.querySelector(".rf-save-receipt")?.checkVisibility({ opacityProperty: true })); await sleep(700);
      at.receipt = { under: await under(), there: true }; await snap(`11-corner-and-receipt-${width}`);
      await open("corner=stay"); await page.setViewport({ width, height }); await hold(); await play(7300); await canUndo(); await fixture("newRun"); await ways.button(); await fixture("freezeClock", false);
      await until(() => !!document.querySelector("[data-rf-undo-note]"), 6000); await sleep(2500); await until(() => document.querySelector("[data-rf-live-host]").dataset.showing === "true"); await sleep(300);
      await look("message", "That moment is gone");
    }
    return { PASS: Object.values(seen).every(size => Object.values(size).every(s => s.there && s.under.length === 0)), seen };
  });

  await run("aChangeOfTheScreensEmptiesTheLivePictureAndTheHeldOne", async () => {
    // Everything that shows or holds an undelayed picture, looked at in the same step as the change.
    const change = () => page.evaluate(() => {
      const video = [...document.querySelectorAll("[data-rf-live-host] video, [data-rf-live-host] canvas")]; window.__RF_CAPTURE_FIXTURE__.changeScreens();
      return { before: video.length, live: document.querySelectorAll("[data-rf-live-host] video, [data-rf-live-host] canvas").length, held: document.querySelectorAll(".rf-held-frame").length, kept: video.filter(v => v.isConnected || v.src).length };
    });
    const none = seen => seen.before === 1 && seen.live === 0 && seen.held === 0 && seen.kept === 0;
    await open(); const start = await change(); await until(() => document.querySelector("[data-rf-live-host]").dataset.showing === "true"); // Still private, so it comes back.
    await hold(); const held = await change(); await advance(5000); await sleep(1200);
    const later = await page.evaluate(() => document.querySelectorAll(".rf-held-frame").length); // A later picture would not be the held moment.
    await open(); await hold(); await play(7300); await canUndo(); const playing = await change();
    await ways.button(); await isHeld(); await sleep(1200); const undone = await page.evaluate(() => document.querySelectorAll(".rf-held-frame").length);
    return { PASS: none(start) && none(held) && later === 0 && none(playing) && undone === 0, start, held, later, playing, undone };
  });

  await run("quickBacksOutOfLookBackEndAtLive", async () => {
    const mode = () => page.evaluate(() => document.querySelector(".lb-badge-mode")?.textContent);
    await open(); await hold(); await play(7300); await advance(20_000); await fixture("freezeClock", false); await plays(); await sleep(1500);
    const seen = {};
    for (const gap of [0, 150, 400]) {
      await page.keyboard.press("ArrowLeft"); await until(() => document.querySelector(".lb-badge-mode")?.textContent === "Look-Back", 8000); await sleep(1100);
      for (let i = 0; i < 4; i++) { await page.keyboard.press("Escape"); await sleep(gap); }
      await until(() => document.querySelector(".lb-badge-mode")?.textContent === "Live Delay", 8000); await sleep(1500); seen[gap] = await mode();
    }
    // A press on its own still takes that back.
    await canUndo(); await page.keyboard.press("Escape"); await sleep(1800); const undone = await mode();
    return { PASS: Object.values(seen).every(m => m === "Live Delay") && undone === "Look-Back", seen, undone };
  });

  await run("twoBacksOnPurposeAreUndoAndLaterTheMenu", async () => {
    const mode = () => page.evaluate(() => document.querySelector(".lb-badge-mode")?.textContent), modeIs = text => until(t => document.querySelector(".lb-badge-mode")?.textContent === t, 9000, text);
    const menu = () => page.evaluate(() => !!document.querySelector("[data-rf-live-menu]"));
    await open(); await hold(); await play(7300); await advance(20_000); await fixture("freezeClock", false); await plays(); await sleep(1500);
    await page.keyboard.press("ArrowLeft"); await modeIs("Look-Back"); await sleep(1100);
    // One second apart: the first leaves Look-Back, and the second takes that back. The menu never opens in between.
    await page.keyboard.press("Escape"); await modeIs("Live Delay"); await canUndo(); await sleep(1000);
    await page.keyboard.press("Escape"); await modeIs("Look-Back"); await sleep(1000); const undone = await mode(), early = await menu();
    // Back to Live again. Once the offer is over, Back opens the menu, after it has hidden the controls if they are there.
    await page.keyboard.press("Escape"); await modeIs("Live Delay"); await until(() => !document.querySelector('[data-rf-undo][data-on="true"]'), 12_000);
    let presses = 0; while (!await menu() && presses < 3) { presses++; await page.keyboard.press("Escape"); await sleep(1000); }
    return { PASS: undone === "Look-Back" && !early && await menu() && presses <= 2 && (await state()).readerMode === "live", undone, early, presses };
  });

  await run("escapeClosesTheCameraWindowWhileUndoIsOffered", async () => {
    const seen = {}, now = () => page.evaluate(() => ({ window: !!document.querySelector("[data-rf-camera-window]"), start: !!document.querySelector("[data-rf-start-delay]"), held: !!document.querySelector("[data-rf-holding]"), undo: !!document.querySelector('[data-rf-undo][data-on="true"]') }));
    for (const wait of [300, 2500]) {
      await open(); await hold(); await advance(6000); await sleep(400); await page.click("[data-rf-hold-stop]"); await isLive(); await canUndo();
      await page.click("[data-rf-change-camera]"); await until(() => !!document.querySelector("[data-rf-camera-window]")); await sleep(wait); const opened = await now();
      await page.keyboard.press("Escape"); await sleep(900); const closed = await now();
      await page.click("[data-rf-start-delay]"); await sleep(1200); seen[wait] = { opened, closed, after: await now() };
    }
    return { PASS: Object.values(seen).every(s => s.opened.window && !s.closed.window && s.closed.start && s.closed.undo && s.after.held && !s.after.window), seen };
  });

  await run("quickPressesNeverUndoTheUndo", async () => {
    await open(); await hold(); await play(7300); await canUndo();
    await page.keyboard.press("Escape"); await page.keyboard.press("Escape"); await page.keyboard.press("Escape"); await isHeld(); await sleep(700);
    const now = await state();
    return { PASS: now.readerMode === "live" && await page.evaluate(() => !!document.querySelector("[data-rf-holding]")) && now.captureStarts === 1, starts: now.captureStarts };
  });

  return { PASS: Object.values(results).every(r => r.PASS), results };
}

if (import.meta.main) await withBase(async base => {
  process.env.BASE = base;
  await standalone({ screens: undoScreensTest, presses: undoPressesTest }[process.argv[2]] ?? undoTest);
});
