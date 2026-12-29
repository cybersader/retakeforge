#!/usr/bin/env bun
// A coach with only a TV remote: arrows, OK (Enter) and Back (Escape, BrowserBack, Backspace), over the real
// playback state machine and a simulated camera. No scenario here clicks anything unless it is about a mouse.
// Set REMOTE_SHOTS_DIR to keep pictures. Run one part with `bun scripts/remote-only-test.mjs edges`, `windows`, `start` or `press`,
// or some sections with REMOTE_ONLY=name,name.
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { createSectionRunner, navigate, standalone, waitFor, withBase } from "./lib/browser.mjs";

const shotsDir = process.env.REMOTE_SHOTS_DIR || "";
if (shotsDir) mkdirSync(shotsDir, { recursive: true });
const sleep = ms => new Promise(done => setTimeout(done, ms));

function sections(page, title) {
  const { results, run: section } = createSectionRunner(page, title), only = process.env.REMOTE_ONLY?.split(",");
  return { results, run: async (name, fn) => { if (!only || only.some(part => name.startsWith(part))) await section(name, fn); } };
}

/** Undo is there as people have it, only for a shorter time. Back takes the last press back that long. */
const undo = 1000;
const undoOver = page => waitFor(page, () => !document.querySelector('[data-rf-undo][data-on="true"]'), 4000).catch(() => { throw new Error("The offer of Undo never ended"); });

function helpers(page, base) {
  const press = async (key, times = 1) => {
    // `undo-test.mjs` covers Back while Undo is offered. Here it has its later meaning.
    if (["Escape", "BrowserBack", "Backspace"].includes(key)) await undoOver(page);
    for (let i = 0; i < times; i++) {
      // The browser driver does not know this key, which many remotes send for Back.
      if (key === "BrowserBack") await page.evaluate(() => (document.activeElement ?? document.body).dispatchEvent(
        new KeyboardEvent("keydown", { key: "BrowserBack", code: "BrowserBack", bubbles: true, cancelable: true })));
      else await page.keyboard.press(key);
    }
  };
  const fixture = (name, ...args) => page.evaluate((n, a) => window.__RF_CAPTURE_FIXTURE__[n](...a), name, args);
  const look = () => page.evaluate(() => {
    const active = document.activeElement, log = window.__RF_CAPTURE_FIXTURE__.getLog(), box = active?.getBoundingClientRect();
    return {
      on: active === document.body ? null : active?.firstChild?.textContent?.trim() || active?.getAttribute("aria-label"),
      ring: !!active && active !== document.body && getComputedStyle(active).outlineStyle !== "none" && parseFloat(getComputedStyle(active).outlineWidth) >= 3,
      inside: !!box && box.left >= 0 && box.top >= 0 && box.right <= innerWidth && box.bottom <= innerHeight,
      menu: !!document.querySelector("[data-rf-live-menu]"),
      badge: document.querySelector(".lb-badge")?.textContent ?? "",
      text: document.querySelector("main")?.innerText ?? "",
      stops: log.filter(e => e.category === "delay.stop").length,
      saves: log.filter(e => e.category === "save.committed").length,
      starts: window.__RF_CAPTURE_FIXTURE__.getState().captureStarts,
      mode: window.__RF_CAPTURE_FIXTURE__.getState().readerMode,
    };
  });
  /** Waits until this is selected, and says what was selected instead. */
  async function selected(text, ms = 6000) {
    try {
      await waitFor(page, t => document.activeElement !== document.body && (t === "Change camera" ? document.activeElement.matches("[data-rf-change-camera]")
        : document.activeElement?.textContent?.trim().startsWith(t)), ms, text);
    } catch {
      const now = await look();
      throw new Error(`"${text}" was not selected within ${ms} ms. Selected: ${now.on}. On screen: ${now.text.slice(0, 300)}`);
    }
  }
  const badge = async (text, ms = 12_000) => {
    try { await waitFor(page, t => !!document.querySelector(".lb-badge")?.textContent?.includes(t), ms, text); } catch {
      throw new Error(`"${text}" did not come within ${ms} ms. On screen: ${await page.evaluate(() => document.querySelector("main")?.innerText.slice(0, 300))}`);
    }
  };
  const menuIs = want => waitFor(page, w => !!document.querySelector("[data-rf-live-menu]") === w, 4000, want);
  const controlsHidden = () => waitFor(page, () => document.querySelector(".lb-panel")?.hasAttribute("data-hidden"), 8000);
  const snap = async name => { if (shotsDir) await page.screenshot({ path: join(shotsDir, `${name}.png`) }); };
  async function open(state, surface = "tv", history = 55) {
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=${surface}&state=${state}&undo=${undo}&history=${history}`);
    await waitFor(page, () => !!window.__RF_CAPTURE_FIXTURE__, 8000);
  }
  /** From Start: "Same as before" with OK. It then starts by itself after 12 seconds. */
  async function same(wait = 0) {
    await press("ArrowRight"); await selected("Same as before"); await press("Enter");
    await waitFor(page, () => !!window.__RF_CAPTURE_FIXTURE__.getState().anchorSeq, 6000); await selected("Play from here");
    if (wait) await fixture("advance", wait);
  }
  /** From Start to the name of the camera, which opens the choices, and back. */
  const toCamera = async () => { await press("ArrowRight", 2); await selected("Change camera"); };
  const toStart = async () => { await press("ArrowLeft", 2); await selected("Start the delay"); };
  /** Live Delay with its controls out of the way, a moment after it started. */
  async function live(surface = "tv") {
    await open("live", surface);
    await badge("Live Delay 12s");
    // The controls introduce themselves once after three seconds. On a busy computer the picture can start again
    // meanwhile, so go on until it has played for a while with nothing over it.
    await sleep(3400);
    for (let quiet = 0, i = 0; quiet < 12; i++) {
      if (i > 150) throw new Error(`Live Delay never came to rest. On screen: ${(await look()).text.slice(0, 200)}`);
      const now = await page.evaluate(() => ({ plays: !!document.querySelector(".lb-badge")?.textContent.includes("Live Delay"),
        over: !!document.querySelector("[data-rf-live-menu]") || document.querySelector(".lb-panel")?.hasAttribute("data-hidden") === false }));
      if (now.plays && now.over) await press("Escape");
      quiet = now.plays && !now.over ? quiet + 1 : 0;
      await sleep(100);
    }
  }
  async function menu(surface) { await live(surface); await press("Escape"); await menuIs(true); await selected("Keep watching"); }
  /** From any moment of Live Delay. The controls may have come up by themselves, and Back hides them first. */
  async function openMenu() {
    for (let i = 0; i < 6; i++) {
      if ((await look()).menu) break;
      await press("Escape"); await sleep(500);
    }
    await menuIs(true); await selected("Keep watching");
  }
  return { same, toCamera, toStart, openMenu, press, fixture, look, selected, badge, menuIs, controlsHidden, snap, open, live, menu };
}

function finish(results) { return { PASS: Object.values(results).every(r => r?.PASS), results }; }

/** A whole practice, and every place a remote can reach around Live Delay. */
export async function remoteAroundLiveDelayTest(page, base) {
  const { results, run } = sections(page, "remote-only-practice");
  const { same, toCamera, toStart, press, fixture, look, selected, badge, menuIs, controlsHidden, snap, open, openMenu, menu } = helpers(page, base);

  for (const [width, height] of [[1920, 1080], [1280, 720]]) {
    await run(`aWholePractice_${width}`, async () => {
      const shot = name => snap(`${name}-${width}`);
      await page.setViewport({ width, height });
      await open("setup");
      await selected("Start the delay"); await sleep(1100);
      const start = await look(); await shot("10-start");
      await press("ArrowRight"); const right = await look();
      await press("ArrowLeft"); const left = await look();
      await same(12_000);
      const waiting = await look(); await shot("11-waiting");
      await badge("Live Delay 12s"); await sleep(1100);

      // Look back, choose, save.
      await press("ArrowLeft"); await badge("Look-Back"); await sleep(700); await shot("12-look-back"); // Keys do nothing while it opens.
      await press("ArrowDown");
      await waitFor(page, () => /^Save \d/.test(document.activeElement?.textContent?.trim() ?? "") && document.activeElement.getAttribute("aria-disabled") !== "true", 6000);
      await press("Enter");
      await waitFor(page, () => window.__RF_CAPTURE_FIXTURE__.getLog().some(e => e.category === "save.committed"), 6000);
      await shot("13-saved");
      await press("Escape"); await badge("Live Delay"); await sleep(1300);
      const returned = await look();

      await openMenu(); await shot("14-menu");
      const opened = await look();
      await sleep(1100); await press("Enter"); await menuIs(false); await sleep(1100);
      const watching = await look();

      await openMenu();
      await press("ArrowDown"); await selected("Stop Live Delay"); await sleep(1000); await press("Enter");
      await selected("Start the delay"); await sleep(1100); await shot("15-after-stop");
      const stopped = await look();

      await press("Enter"); await selected("Play from here"); await sleep(1100); await fixture("advance", 20_000);
      await waitFor(page, () => /Play from here, 2\d seconds late/.test(document.activeElement?.textContent ?? ""), 4000);
      await press("Enter"); await badge("Live Delay 2");
      const again = await look();
      const checks = {
        startSelected: start.ring && start.inside, picks: start.on === "Start the delay" && right.on.startsWith("Same as before") && left.on === "Start the delay",
        stopSelected: waiting.ring && !waiting.badge, backToLiveFirst: returned.badge.includes("Live Delay") && !returned.menu,
        savedOnce: returned.saves === 1 && again.saves === 1,
        menuOverVideo: opened.ring && opened.badge.includes("Live Delay"), noNumberOfClips: !/\(\d+\)/.test(opened.text),
        keepsWatching: !watching.menu && watching.mode === "live" && watching.stops === opened.stops,
        startScreenAfterStop: stopped.ring && stopped.on === "Start the delay",
      };
      return {
        PASS: Object.values(checks).every(Boolean), checks,
        start, right, left, waiting, returned, opened, watching, stopped, again,
      };
    });
  }

  await run("everyPartOfTheStartScreen", async () => {
    await page.setViewport({ width: 1280, height: 720 });
    await open("setup", "desk");
    await selected("Start the delay"); await sleep(1100);
    await waitFor(page, () => !!document.querySelector("[data-rf-review-clips]"), 6000);
    await toCamera(); await toStart();
    await press("ArrowUp"); await selected("Saved clips"); await snap("16-review-1280");
    await press("ArrowDown"); const list = await page.evaluate(() => !!document.activeElement.closest("[data-rf-start]"));
    const seen = [];
    for (let i = 0; i < 5; i++) { await press("ArrowUp"); seen.push((await look()).on); }
    await press("ArrowRight", 2);
    const more = await page.evaluate(() => document.activeElement.getAttribute("aria-label"));
    await press("Enter"); await selected("Settings"); await snap("17-more-1280");
    await press("ArrowDown"); await selected("Use a phone as the remote");
    await press("Escape");
    const closed = await page.evaluate(() => document.activeElement.getAttribute("aria-label"));
    await sleep(1100); await press("Enter"); await selected("Settings"); await sleep(1100); await press("Enter");
    await waitFor(page, () => !!document.querySelector("dialog[open]")?.contains(document.activeElement), 3000);
    await press("ArrowDown", 3);
    const inWindow = await page.evaluate(() => !!document.activeElement?.closest("dialog"));
    await press("Backspace"); await waitFor(page, () => !document.querySelector("dialog[open]"), 3000);
    await sleep(100); const last = await look();
    return { PASS: !!list && more === "More options" && closed === "More options" && inWindow && !!last.on && last.starts <= 1 && last.mode === "idle",
      list, seen, more, closed, inWindow, last };
  });

  await run("obsStopsToTheStartScreen", async () => {
    await open("setup");
    await fixture("setLegacyDisabled", true);
    await selected("Start the delay"); await sleep(1100);
    await same(12_000); await badge("Live Delay 12s");
    await sleep(1100); await openMenu(); await press("ArrowDown"); await selected("Stop Live Delay"); await sleep(1100);
    const asked = await page.evaluate(() => { window.__RF_CAPTURE_FIXTURE__.clearLog(); return true; });
    await press("Enter"); await selected("Start the delay");
    const after = await look(); await snap("18-obs-stopped-1280");
    return { PASS: asked && after.on === "Start the delay" && !after.text.includes("Start again"), after };
  });

  await run("savedClipsFromTheMenuAndBack", async () => {
    await menu("desk"); await snap("19-menu-private-1280");
    await press("ArrowDown"); await selected("Saved clips"); await sleep(1000); await press("Enter");
    await waitFor(page, () => document.querySelectorAll("button[data-take-id]").length === 4, 8000);
    await sleep(1200); await press("BrowserBack");
    await badge("Live Delay 12s");
    const after = await look();
    return { PASS: !after.menu && after.starts === 1, after };
  });

  await run("theMenuClosesByItself", async () => {
    await menu(); await sleep(15_000); await press("ArrowDown");
    // Only input restarts the 20 seconds. Two player restarts must not extend it.
    const pressed = performance.now();
    for (let i = 0; i < 2; i++) {
      await sleep(4000); await fixture("failPlayer"); await badge("Live Delay 12s", 3000);
    }
    const kept = await look();
    await waitFor(page, () => !document.querySelector("[data-rf-live-menu]"), 15_000);
    const elapsed = performance.now() - pressed, after = await look();
    return { PASS: kept.menu && elapsed >= 19_500 && elapsed < 23_000 && after.badge.includes("Live Delay 12s") &&
      after.stops === kept.stops && !after.on, elapsed, kept, after };
  });
  return finish(results);
}

/** Impatient fingers, and everything that can happen while the menu is open. */
export async function remoteEdgesTest(page, base) {
  const { results, run } = sections(page, "remote-only-edges");
  const { same, toCamera, toStart, press, fixture, look, selected, badge, menuIs, controlsHidden, snap, open, live, openMenu, menu } = helpers(page, base);
  await page.setViewport({ width: 1280, height: 720 });
  const hold = async (key, ms) => {
    const until = performance.now() + ms;
    // Repeats without letting go, as a held button sends them.
    while (performance.now() < until) { await page.keyboard.down(key); await sleep(40); }
    await page.keyboard.up(key);
  };

  await run("aDoubleOkNeverPressesTheNextScreen", async () => {
    await open("setup"); await selected("Start the delay"); await sleep(1100);
    await press("ArrowRight"); await selected("Same as before"); await press("Enter", 2); await selected("Play from here"); await sleep(300); await press("Enter");
    const waiting = await look(), early = await page.evaluate(() => document.querySelector("[data-rf-hold-note]").textContent);
    await fixture("advance", 12_000); await badge("Live Delay 12s"); await press("Enter"); await sleep(300);
    const playing = await look();
    await menu(); await press("Enter"); const tooEarly = await look();
    await sleep(1000); await press("Enter", 2); await sleep(500);
    const kept = await look();
    await sleep(600); await press("Escape"); await menuIs(true); await press("ArrowDown"); await sleep(1000);
    await press("Enter", 2); await selected("Start the delay"); await press("Enter"); await sleep(400);
    const stopped = await look();
    return { PASS: early === "Starts by itself at 12 seconds" && waiting.stops === 0 && !waiting.text.includes("stopped") && playing.mode === "live" && tooEarly.menu && !kept.menu && kept.mode === "live" &&
      stopped.on === "Start the delay" && stopped.starts === kept.starts, waiting, playing, tooEarly, kept, stopped };
  });

  await run("aHeldOkStartsOnlyOnce", async () => {
    await open("setup"); await selected("Start the delay"); await sleep(1100);
    await press("ArrowRight"); await selected("Same as before"); await hold("Enter", 2500);
    const held = await look();
    await fixture("advance", 12_000); await badge("Live Delay 12s"); await sleep(300);
    const after = await look();
    return { PASS: held.starts === 1 && held.stops === 0 && !held.text.includes("Start again") && after.stops === 0 && after.mode === "live", held, after };
  });

  for (const key of ["Escape", "BrowserBack", "Backspace"]) await run(`fiveQuickBacks_${key}`, async () => {
    await live(); await press("ArrowLeft"); await badge("Look-Back"); await sleep(700);
    await press(key, 5); await sleep(1500); await badge("Live Delay 12s");
    const fromLookBack = await look();
    await controlsHidden(); await press(key, 5); await sleep(500);
    const fromLive = await look();
    return { PASS: !fromLookBack.menu && fromLookBack.badge.includes("Live Delay 12s") && fromLive.badge.includes("Live Delay 12s") &&
      !fromLive.text.includes("stopped") && fromLive.mode === "live", fromLookBack, fromLive };
  });

  await run("backExactlyWhenLookBackOpensOrReturns", async () => {
    await live();
    const seen = [];
    for (const wait of [0, 15, 40, 90, 180]) {
      await press("ArrowLeft"); await sleep(wait); await press("Escape");
      const now = await look();
      await badge("Live Delay 12s"); await sleep(1300);
      const later = await look();
      seen.push({ wait, menuAtOnce: now.menu, menu: later.menu, mode: later.mode });
      if (!(await page.evaluate(() => document.querySelector(".lb-panel").hasAttribute("data-hidden")))) { await press("Escape"); await controlsHidden(); }
    }
    await press("ArrowLeft"); await badge("Look-Back"); await sleep(500);
    for (const gap of [0, 60, 0]) { await page.keyboard.press("Escape"); await sleep(gap); }
    await badge("Live Delay 12s");
    const twice = await look();
    return { PASS: seen.every(s => !s.menuAtOnce && !s.menu && s.mode === "live") && !twice.menu, seen, twice };
  });

  // A stalled player is replaced without losing the camera. Hold the replacement's first picture until we choose.
  async function stallBehindMenu(choice) {
    await menu(choice === "Saved clips" ? "desk" : "tv");
    await press("ArrowDown"); await selected(choice);
    await fixture("setSeekStall", true); await fixture("failPlayer");
    await waitFor(page, () => document.querySelector("[data-rf-stage-canvas]:not([data-pts]):not([data-rf-live-host] *)"), 2500);
    // The waiting screen has its own Stop. Even a direct request for focus must not steal the next OK.
    const waiting = await page.evaluate(() => {
      const stop = document.querySelector(".rf-capture-slate [data-rf-stop]");
      stop?.focus();
      return !!stop && !document.querySelector(".lb");
    });
    const held = await look();
    if (!waiting || !held.menu || held.on !== choice || !held.ring || held.mode !== "live")
      throw new Error(`While the player restarted with ${choice} selected: ${JSON.stringify(held)}`);
    return held;
  }

  await run("theMenuKeepsStopThroughAStall", async () => {
    const held = await stallBehindMenu("Stop Live Delay");
    await fixture("setSeekStall", false); await badge("Live Delay 12s", 3000);
    const back = await look();
    await press("Enter"); await selected("Start the delay");
    const stopped = await look();
    return { PASS: back.menu && back.on === held.on && back.ring && !stopped.menu && stopped.mode === "idle" &&
      stopped.stops === held.stops + 1 && !stopped.saves, held, back, stopped };
  });

  await run("stopWhileThePictureIsStalled", async () => {
    const held = await stallBehindMenu("Stop Live Delay");
    // Like the waiting screen without a menu, there is no picture to save or offer to put back.
    await press("s", 2); await press("Enter"); await selected("Start the delay");
    const stopped = await look();
    const saves = (await fixture("getLog")).filter(e => e.category.startsWith("save."));
    const undo = await page.evaluate(() => !!document.querySelector('[data-rf-undo][data-on="true"]'));
    return { PASS: !stopped.menu && stopped.mode === "idle" && stopped.stops === held.stops + 1 && !saves.length && !undo,
      stopped, saves, undo };
  });

  await run("savedClipsWhileThePictureIsStalled", async () => {
    await stallBehindMenu("Saved clips");
    await press("Enter");
    await waitFor(page, () => document.querySelectorAll("button[data-take-id]").length === 4, 8000);
    const opens = (await fixture("getLog")).filter(e => e.category === "review.open").length;
    const clips = await look();
    return { PASS: opens === 1 && !clips.menu && clips.mode === "idle" && !clips.saves, opens, clips };
  });

  const waitingWithFocus = ms => waitFor(page, () => !document.querySelector("[data-rf-live-menu], .lb") &&
    document.activeElement?.matches(".rf-capture-slate [data-rf-stop]"), ms);

  await run("backWhileThePictureIsStalled", async () => {
    const held = await stallBehindMenu("Stop Live Delay");
    await press("Escape"); await waitingWithFocus(1000);
    const waiting = await look();
    await fixture("setSeekStall", false); await badge("Live Delay 12s");
    const closed = await look();
    return { PASS: waiting.ring && !closed.menu && closed.mode === "live" && closed.stops === held.stops && !closed.saves, waiting, closed };
  });

  await run("aLongStallClearsTheMenu", async () => {
    await stallBehindMenu("Stop Live Delay"); await waitingWithFocus(5000);
    const lost = await look();
    return { PASS: lost.ring && !lost.saves, lost };
  });

  await run("theVideoDropsOutBehindTheMenu", async () => {
    await menu(); await press("ArrowDown"); await selected("Stop Live Delay"); await sleep(1000);
    await fixture("setSignalLost", true);
    // Not the menu line "Stop Live Delay", which has the same first word.
    await waitFor(page, () => document.activeElement?.matches("[data-rf-stop]"), 6000); await press("Enter"); await press("Escape");
    await waitFor(page, () => document.body.innerText.includes("Video disconnected"), 5000);
    const lost = await look(); await snap("20-lost-behind-menu-1280");
    await fixture("setSignalLost", false); await sleep(1500); await fixture("advance", 30_000); await badge("Live Delay 12s");
    const back = await look();
    return { PASS: !lost.menu && lost.ring && lost.text.includes("disconnected") && !back.menu && back.starts === 1, lost, back };
  });

  await run("anotherScreenCopiesThisOneBehindTheMenu", async () => {
    await menu("desk"); await press("ArrowDown"); await selected("Saved clips"); await sleep(1000);
    await fixture("setSurface", "room_tv", { remount: false });
    await waitFor(page, () => !!document.querySelector("[data-rf-menu-note]"), 3000);
    await selected("Keep watching"); await snap("21-menu-shared-1280");
    const shared = await look();
    // The screen changes in the same moment as the press. The clips must not open.
    await menu("desk"); await press("ArrowDown"); await selected("Saved clips"); await sleep(1000);
    await page.evaluate(() => { const f = window.__RF_CAPTURE_FIXTURE__; f.setSurface("room_tv", { remount: false }); document.querySelector("[data-rf-menu-clips]")?.click(); });
    await sleep(800);
    const raced = await look(), cards = await page.evaluate(() => document.querySelectorAll("button[data-take-id]").length);
    return { PASS: shared.menu && shared.text.includes("Saved clips are private") && !/\(\d+\)|\b4\b/.test(shared.text) && cards === 0 && raced.badge.includes("Live Delay 12s"),
      shared, raced, cards };
  });

  await run("aTvAsTheOnlyScreenSaysWhy", async () => {
    await menu("desk&onlyScreen=tv");
    const closed = await look(); await snap("26-menu-only-tv-1280");
    return { PASS: closed.text.includes("a TV is the only screen") && !closed.text.includes("The camera keeps running") && !/\(\d+\)/.test(closed.text), closed };
  });

  await run("saveStillWorksWithTheMenuOpen", async () => {
    await menu(); await press("s");
    await waitFor(page, () => document.querySelector(".rf-save-receipt")?.textContent?.includes("Saved clip"), 8000);
    const after = await look();
    return { PASS: after.menu && after.saves === 1 && after.on === "Keep watching", after };
  });

  await run("aPhoneLooksBackBehindTheMenu", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await navigate(page, `${base}/?fixture=remote`);
    await badge("Live Delay", 20_000);
    await waitFor(page, () => !!window.__RF_REMOTE_FIXTURE__, 5000);
    await page.evaluate(() => window.__RF_REMOTE_FIXTURE__.pairPhone());
    const phone = () => [...document.querySelectorAll("button")].find(b => !b.closest(".rf-capture") && /10/.test(b.textContent) && !b.disabled);
    await waitFor(page, `(${phone})()`, 10_000);
    await sleep(3500); await page.evaluate(() => document.activeElement?.blur());
    for (let i = 0; i < 9 && !(await page.evaluate(() => !!document.querySelector("[data-rf-live-menu]"))); i++) { await press("Escape"); await sleep(400); }
    if (!(await page.evaluate(() => !!document.querySelector("[data-rf-live-menu]")))) {
      throw new Error(`The menu did not open: ${await page.evaluate(() => JSON.stringify({ badge: document.querySelector(".lb-badge")?.textContent,
        hidden: document.querySelector(".lb-panel")?.hasAttribute("data-hidden"), on: document.activeElement?.outerHTML.slice(0, 120),
        windows: [...document.querySelectorAll("[data-overlay], dialog[open]")].map(el => el.className) }))}`);
    }
    await page.evaluate(`(${phone})().click()`);
    await badge("Look-Back"); await menuIs(false);
    return { PASS: true };
  });

  await run("aMouseSeesNoRingAndNoJump", async () => {
    await page.setViewport({ width: 1280, height: 720 });
    await open("setup", "tv", 3); await selected("Start the delay");
    await page.mouse.move(200, 600); await page.mouse.move(260, 620);
    const ring = await look();
    await page.click("[data-rf-start-delay]");
    await waitFor(page, () => !!document.querySelector("[data-rf-stop]"), 6000); await sleep(200);
    const waiting = await look();
    await page.click("[data-rf-stop]"); await waitFor(page, () => !!document.querySelector("[data-rf-start-delay]"), 4000).catch(async () => { throw new Error(`Stop did not stop. On screen: ${(await look()).text}`); }); await sleep(200);
    const stopped = await look(); await page.keyboard.press("ArrowDown"); await sleep(100);
    const keys = await look(); await snap("22-stopped-1280");
    // The side button of a mouse opens the same menu, and a click beside the list closes it.
    await live(); await page.mouse.move(300, 300); await page.mouse.move(320, 320);
    await page.mouse.click(640, 200, { button: "back" }); await sleep(100);
    if (!(await look()).menu) await page.mouse.click(640, 200, { button: "back" });
    await menuIs(true); const menuRing = await look();
    await page.mouse.click(30, 400); await menuIs(false);
    return { PASS: !ring.ring && !waiting.ring && !stopped.ring && keys.ring && keys.on === "Start the delay" && !menuRing.ring && menuRing.badge.includes("Live Delay"),
      ring, waiting, stopped, keys, menuRing };
  });
  return finish(results);
}

const onePress = name => name.startsWith("onePress");
const startScreen = name => /^(changeTheCamera|theCameraWindow|aCameraT|noCamera|theTwoSwitches|okOnPlay|aDelayThat|theSelectionThat|lookingAt|aTestThat|closingTheWindow|theWindows|quickPresses|aPressOnPlay|aWindowKeeps)/.test(name);
/** Remotes that send Back in other ways, a mouse and a remote in turns, and the windows over the stage. */
export const remoteWindowsTest = (page, base) => windowsAndForms(page, base, "remote-only-windows", name => !onePress(name) && !startScreen(name));
/** Scenarios of their own, so that each stays within the time limit for one scenario. Every section belongs to exactly one. */
export const remoteStartScreensTest = (page, base) => windowsAndForms(page, base, "remote-only-start-screens", startScreen);
export const remoteOnePressTest = (page, base) => windowsAndForms(page, base, "remote-only-one-press", onePress);
async function windowsAndForms(page, base, title, wanted) {
  const { results, run: section } = sections(page, title);
  const run = async (name, fn) => { if (wanted(name)) await section(name, fn); };
  const { same, toCamera, toStart, press, fixture, look, selected, badge, menuIs, controlsHidden, snap, open, live, menu } = helpers(page, base);
  await page.setViewport({ width: 1280, height: 720 });
  /** One physical press can arrive in several forms, a few milliseconds apart. */
  const send = async (...forms) => { if (forms[0] === "BrowserBack") await undoOver(page); return page.evaluate(async forms => {
    for (const form of forms) {
      const on = document.activeElement ?? document.body, init = { bubbles: true, cancelable: true };
      if (form === "history") history.back();
      else if (form === "button") {
        on.dispatchEvent(new PointerEvent("pointerdown", { ...init, button: 3, buttons: 8, clientX: 640, clientY: 200 }));
        on.dispatchEvent(new MouseEvent("mousedown", { ...init, button: 3 }));
        on.dispatchEvent(new MouseEvent("mouseup", { ...init, button: 3 }));
      } else {
        const key = form === "code" ? { key: "Unidentified", code: "BrowserBack" } : { key: form, code: form };
        on.dispatchEvent(new KeyboardEvent("keydown", { ...init, ...key }));
        (document.activeElement ?? document.body).dispatchEvent(new KeyboardEvent("keyup", { ...init, ...key }));
      }
      await new Promise(done => setTimeout(done, 12));
    }
  }, forms); };
  const where = () => page.evaluate(() => {
    const windows = [...document.querySelectorAll("[data-overlay], dialog[open]")], active = document.activeElement;
    return { open: windows.length > 0, inside: windows.some(w => w.contains(active)), ring: !!active && getComputedStyle(active).outlineStyle !== "none" && parseFloat(getComputedStyle(active).outlineWidth) >= 3,
      on: active?.getAttribute("aria-label") || active?.textContent?.trim().slice(0, 40), all: windows.map(w => w.querySelectorAll("button:not(:disabled), input, select, summary").length).join() };
  });
  const windowIs = want => waitFor(page, w => !!document.querySelector("[data-overlay], dialog[open]") === w, 5000, want);
  const mouseMoves = async () => { await page.mouse.move(300, 300); await page.mouse.move(340, 320); };

  for (const form of ["BrowserBack", "GoBack", "code"]) await run(`aMouseMovedBefore_${form}`, async () => {
    await live(); await mouseMoves();
    await waitFor(page, () => document.querySelector(".lb-panel")?.hasAttribute("data-hidden") === false, 3000);
    await controlsHidden(); await send(form); await menuIs(true); await sleep(100);
    const opened = await look();
    return { PASS: opened.on === "Keep watching" && opened.ring, opened };
  });

  for (const pair of [["BrowserBack", "button"], ["button", "BrowserBack"], ["Escape", "button"], ["button", "Escape"],
    ["button", "history"], ["history", "button"], ["code", "Escape"]]) await run(`onePressInTwoForms_${pair.join("_")}`, async () => {
    await live();
    await send(...pair); await sleep(350); const once = await look();
    await sleep(400); await send(...pair); await sleep(350); const twice = await look();
    // Two quick real presses are still two.
    await sleep(1100); await send(...pair); await sleep(150); await send(...pair); await sleep(350); const quick = await look();
    return { PASS: once.menu && !twice.menu && !quick.menu && quick.badge.includes("Live Delay") && quick.stops === once.stops,
      once: once.menu, twice: twice.menu, quick: quick.menu };
  });

  for (const other of ["button", "Escape"]) await run(`onePressHeldInTwoForms_${other}`, async () => {
    await live();
    // The key goes down, stays down for longer than a moment, and the other form comes when it is let go.
    const held = () => page.evaluate(async other => {
      const back = (type, repeat = false) => (document.activeElement ?? document.body).dispatchEvent(
        new KeyboardEvent(type, { key: "BrowserBack", code: "BrowserBack", repeat, bubbles: true, cancelable: true }));
      back("keydown");
      for (let i = 0; i < 8; i++) { await new Promise(done => setTimeout(done, 100)); back("keydown", true); }
      if (other === "button") document.body.dispatchEvent(new MouseEvent("mouseup", { button: 3, bubbles: true, cancelable: true }));
      else document.activeElement.dispatchEvent(new KeyboardEvent("keydown", { key: other, code: other, bubbles: true, cancelable: true }));
      back("keyup");
    }, other);
    await held(); await sleep(400); const opened = (await look()).menu;
    // A later press in the other form is a press of its own.
    await send(other); await sleep(200); const closed = !(await look()).menu;
    await sleep(1100); await send("BrowserBack"); await sleep(400); await held(); await sleep(1300);
    const shut = !(await look()).menu;
    return { PASS: opened && closed && shut, opened, closed, shut };
  });

  for (const only of ["", "&onlyScreen=tv"]) await run(`startingDuringTheScreenCheck${only ? "OnAnAllowedTv" : ""}`, async () => {
    await open("setup", `desk${only}`);
    await selected("Start the delay");
    if (only) await fixture("setTvClips", true);
    // The stage starts anew, and a person presses Start before the screen has been checked.
    await fixture("setScreenCheckDelay", 900); await fixture("setSurface", "desk");
    await waitFor(page, () => document.querySelector("[data-rf-start-delay]")?.disabled === false, 5000);
    await page.evaluate(() => document.querySelector("[data-rf-same]").click());
    await waitFor(page, () => !!window.__RF_CAPTURE_FIXTURE__.getState().anchorSeq, 6000); await fixture("advance", 12_000);
    await badge("Live Delay 12s"); await fixture("setScreenCheckDelay", 0); await sleep(3500);
    for (let i = 0; i < 6 && !(await look()).menu; i++) { await press("Escape"); await sleep(500); }
    const now = await look(), offered = await page.evaluate(() => !!document.querySelector("[data-rf-menu-clips]"));
    return { PASS: now.menu && offered && !now.text.includes("You can allow them"), offered, text: now.text };
  });

  await run("updatesKeepTheSelectionNearTheResult", async () => {
    await open("setup", "desk&updates=1"); await selected("Start the delay"); await sleep(1100);
    await page.focus("[data-rf-more-trigger]"); await press("Enter"); await selected("Settings"); await sleep(1100);
    await press("ArrowDown", 6); await press("Enter"); await windowIs(true); await sleep(1100);
    const on = () => page.evaluate(() => ({ text: document.activeElement?.textContent?.trim().slice(0, 40), in: !!document.activeElement?.closest("[data-rf-updates-panel]") && document.activeElement.matches("button, input, summary") }));
    const reach = async text => { for (let i = 0; i < 12 && !(await on()).text?.startsWith(text); i++) await press("ArrowDown"); return on(); };
    const turnOn = await reach("Turn on"); await press("Enter"); await sleep(1500);
    const after = await on(), check = await reach("Check now"); await press("Enter"); await sleep(1500);
    const found = await on(); await snap("27-updates-found-1280");
    await press("ArrowDown"); const next = await on();
    return { PASS: turnOn.text.startsWith("Turn on") && after.in && check.text.startsWith("Check now") && found.in && next.in, turnOn, after, check, found, next };
  });

  await run("theReportOverTheSettings", async () => {
    await open("setup", "desk"); await selected("Start the delay"); await sleep(1100);
    await page.focus("[data-rf-more-trigger]"); await press("Enter"); await selected("Settings"); await sleep(1100);
    await press("Enter"); await windowIs(true); await sleep(200);
    await page.keyboard.down("Control"); await page.keyboard.down("Shift"); await page.keyboard.press("KeyI"); await page.keyboard.up("Shift"); await page.keyboard.up("Control");
    await sleep(400); const opened = await where(), settings = await page.evaluate(() => !!document.querySelector("dialog[open]"));
    await press("ArrowDown"); const moved = await where(); await press("Escape"); await windowIs(false); await sleep(100);
    const after = await look();
    return { PASS: !settings && opened.inside && moved.inside && moved.on !== opened.on && after.on !== null, opened, moved, settings, after };
  });

  await run("backFromTheClipsShowsTheSelection", async () => {
    await open("setup", "desk"); await selected("Start the delay");
    await waitFor(page, () => !!document.querySelector("[data-rf-review-clips]"), 6000);
    await mouseMoves(); await page.click("[data-rf-review-clips]"); await page.waitForSelector("button[data-take-id]"); await sleep(300);
    await send("BrowserBack"); await selected("Start the delay"); await sleep(100);
    const back = await look();
    return { PASS: back.ring, back };
  });

  await run("theControlsAKeyWokeWithoutAdjusting", async () => {
    await live("tv&adjust=off");
    await press("ArrowDown"); await sleep(200);
    const shown = await page.evaluate(() => !document.querySelector(".lb-panel").hasAttribute("data-hidden"));
    await send("BrowserBack"); await sleep(400); const first = (await look()).menu;
    await send("BrowserBack"); await sleep(200);
    return { PASS: shown && !first && (await look()).menu, shown, first };
  });

  await run("theControlsAMouseWokeNeedNoExtraBack", async () => {
    const seen = {};
    for (const form of ["Escape", "Backspace", "BrowserBack"]) {
      await live(); await mouseMoves();
      await waitFor(page, () => document.querySelector(".lb-panel")?.hasAttribute("data-hidden") === false, 3000);
      await send(form); await sleep(200); seen[form] = (await look()).menu;
    }
    await live(); await press("ArrowDown"); await sleep(300); await send("BrowserBack"); await sleep(200);
    const byKeys = (await look()).menu;
    await send("BrowserBack"); await sleep(200);
    return { PASS: Object.values(seen).every(Boolean) && !byKeys && (await look()).menu, seen, byKeys };
  });

  for (const [name, item] of [["settings", "Settings"], ["pair", "Use a phone as the remote"], ["report", "Report a problem"], ["share", "Share clips"], ["updates", "Updates"]]) {
    await run(`aWindowKeepsTheRemote_${name}`, async () => {
      await page.setViewport({ width: 1280, height: 720 });
      await open("setup", "desk&phone=1"); await selected("Start the delay");
      await waitFor(page, () => !!document.querySelector("[data-rf-more-trigger]"), 5000);
      const openWindow = async () => {
        await page.focus("[data-rf-more-trigger]"); await press("ArrowLeft"); await press("ArrowRight"); await press("Enter");
        await selected("Settings");
        for (let i = 0; i < 6 && !(await look()).on?.startsWith(item.slice(0, 12)); i++) await press("ArrowDown");
        await sleep(1100); await press("Enter"); await windowIs(true); await sleep(300);
      };
      await openWindow();
      const first = await where(); await snap(`23-window-${name}-1280`);
      const reached = new Set(), lost = [];
      for (const key of [...Array(8).fill("ArrowDown"), "ArrowRight", "ArrowLeft", "ArrowUp", ...Array(24).fill("Tab")]) {
        await press(key); const now = await where();
        reached.add(now.on); if (!now.inside || !now.ring) lost.push([key, now.on]);
      }
      await send("BrowserBack"); await windowIs(false); await sleep(100);
      const back = await where();
      await openWindow(); await sleep(1100);
      // The way out with OK. Every window has a button for it at the top.
      await press("Enter"); await windowIs(false); await sleep(100);
      const again = await where(), { starts } = await look();
      return { PASS: first.inside && first.ring && lost.length === 0 && reached.size >= Math.min(2, Number(first.all)) && back.on === "More options" && again.on === "More options" && starts <= 1,
        first, lost: lost.slice(0, 5), reached: [...reached].slice(0, 12), back, again, starts };
    });
  }

  const line = () => page.evaluate(() => document.querySelector("[data-rf-camera-line]")?.textContent);
  const lineIs = text => waitFor(page, t => document.querySelector("[data-rf-camera-line]")?.textContent === t, 6000, text);
  const list = name => page.evaluate(n => { const s = document.querySelector(`[data-rf-camera-${n}]`); return { on: document.activeElement === s, value: s?.value, at: s?.selectedIndex }; }, name);

  await run("changeTheCameraWithTheLivePreview", async () => {
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=setup`);
    const preview = () => waitFor(page, () => document.querySelector("[data-rf-live-host]")?.dataset.showing === "true", 8000);
    await preview(); await selected("Start the delay"); await sleep(1100);
    const before = await line();
    await toCamera(); await press("Enter"); await windowIs(true); await sleep(300);
    const opened = await where(), held = await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.getState().activeCaptureRunId ?? null);
    // The picture goes on until something needs the camera.
    await press("ArrowDown"); const source = await list("source"); await press("Enter"); await sleep(200); const picked = await list("source");
    await press("ArrowDown"); const quality = await list("quality");
    await send("BrowserBack"); await windowIs(false); await selected("Change camera"); await preview();
    const after = await line(); await toStart();
    await press("Enter"); await selected("Play from here", 8000);
    const { starts } = await look();
    return { PASS: opened.inside && held !== null && source.on && picked.on && source.at !== picked.at && quality.on && quality.value.startsWith("Automatic, now 1080p at 30 fps") &&
      before !== after && after === picked.value && starts >= 1, before, after, opened, held, source, picked, quality, starts };
  });

  for (const size of [[1280, 720], [1920, 1080]]) await run(`theCameraWindowOnATv_${size[0]}`, async () => {
    await page.setViewport({ width: size[0], height: size[1] });
    await open("setup", "tv"); await selected("Start the delay"); await sleep(1100); await snap(`30-start-${size[0]}`);
    await toCamera(); await press("Enter", 2); await windowIs(true);
    await sleep(300); const guarded = await page.evaluate(() => !!document.querySelector("[data-rf-camera-window]"));
    await snap(`31-camera-window-${size[0]}`);
    const reached = [], lost = [];
    for (let i = 0; i < 7; i++) { await press("ArrowDown"); const now = await where(); reached.push(now.on); if (!now.inside || !now.ring) lost.push(now.on); }
    // The picture quality: OK goes on by one, and a person's own choice is no longer called automatic.
    while (!(await list("quality")).on) await press("ArrowUp");
    const automatic = await list("quality"); await press("Enter"); const own = await list("quality"); await press("ArrowUp");
    while ((await list("source")).value !== "Video from OBS") { await press("Enter"); await sleep(60); }
    await snap(`32-camera-window-obs-${size[0]}`);
    await press("Escape"); await windowIs(false); await selected("Change camera");
    const obs = await line(), help = await page.evaluate(() => document.querySelector("[data-rf-camera-help]")?.textContent); await snap(`33-start-obs-${size[0]}`);
    await sleep(1100); await press("Enter"); await windowIs(true); await press("ArrowDown"); await press("Enter"); await sleep(200);
    await press("Escape"); await windowIs(false); const camera = await line(); await toStart();
    const { starts } = await look();
    return { PASS: guarded && lost.length === 0 && new Set(reached).size >= 4 && automatic.at === 0 && own.at > 0 && obs === "Video from OBS" &&
      /Press Start Streaming there/.test(help) && camera === "Studio Camera A" && starts === 0, guarded, reached, lost, automatic, own, obs, help, camera, starts };
  });

  /** A held moment with `elapsed` milliseconds of video after it, and Play selected. */
  async function holding(elapsed) {
    await navigate(page, `${base}/?fixture=capture&chrome=0&clock=manual&surface=desk&history=0`);
    await waitFor(page, () => document.querySelector("[data-rf-live-host]")?.dataset.showing === "true", 8000);
    await selected("Start the delay");
    // The arrows show that the person has seen the screen, so the OK counts at once.
    await press("ArrowRight"); await press("ArrowLeft"); await selected("Start the delay"); await press("Enter"); await selected("Play from here");
    await waitFor(page, () => !!window.__RF_CAPTURE_FIXTURE__.getState().anchorSeq, 5000);
    await fixture("advance", elapsed);
    await waitFor(page, ms => document.querySelector("[data-rf-elapsed]")?.dataset.rfElapsed === ms, 5000, String(elapsed));
    await press("ArrowRight"); await press("ArrowLeft"); await selected("Play from here");
  }

  await run("okOnPlayNeverStops", async () => {
    const seen = [];
    for (const gap of [40, 150, 400, 800]) {
      await holding(7300);
      await press("Enter"); await sleep(gap); await press("Enter");
      await badge("Live Delay 7s"); const now = await look(); seen.push({ gap, stops: now.stops, starts: now.starts });
    }
    // It starts by itself at the moment of the press, and a nervous finger goes on pressing.
    await holding(44_900);
    await page.evaluate(() => { window.__RF_CAPTURE_FIXTURE__.advance(100); });
    for (let i = 0; i < 12; i++) { await press("Enter"); await sleep(60); }
    await badge("Live Delay"); const ended = await look();
    return { PASS: seen.every(s => s.stops === 0 && s.starts === 1) && ended.stops === 0 && ended.starts === 1, seen, ended: { stops: ended.stops, starts: ended.starts, badge: ended.badge } };
  });

  await run("aDelayThatBeginsAgainStaysTheSame", async () => {
    await holding(7300);
    await press("Enter"); await badge("Live Delay 7s"); await fixture("failPlayer");
    await waitFor(page, () => !document.querySelector(".lb-badge"), 6000);
    // The new picture begins a little later, so go on in small steps until the delay from before is reached again.
    const back = () => page.evaluate(() => document.querySelector(".lb-badge")?.textContent.match(/Live Delay ([\d.]+)s/)?.[1]);
    for (let i = 0; i < 100 && !await back(); i++) { await fixture("advance", 100); await sleep(110); }
    const delay = Number(await back());
    return { PASS: Math.abs(delay - 7.3) <= 0.5, delay };
  });

  await run("theSelectionThatMovesByItselfIsGuarded", async () => {
    await open("setup", "tv"); await fixture("setNoDevices", true); await fixture("setSurface", "room_tv"); await lineIs("Video from OBS");
    await selected("Start the delay"); await sleep(1100);
    await page.evaluate(() => document.querySelector("[data-rf-camera-search]").focus()); await selected("Look for cameras again");
    await fixture("setNoDevices", false); await fixture("setCameraManners", { listMs: 500 }); await press("Enter");
    // The search goes on. The same button stays selected, although pressing it again would do nothing new.
    await sleep(150); const searching = (await look()).on;
    await selected("Start the delay"); await press("Enter"); await sleep(300); const early = await look();
    await sleep(900); await press("Enter"); await selected("Play from here"); const meant = await look();
    // The picture changes under the finger: a camera is plugged in, and the press was meant for OBS.
    await open("setup", "tv"); await fixture("setNoDevices", true); await fixture("setSurface", "room_tv"); await lineIs("Video from OBS");
    await selected("Start the delay"); await sleep(1100); await fixture("setNoDevices", false);
    await lineIs("Studio Camera A"); await press("Enter"); await sleep(200); const swapped = await look();
    await sleep(1000); await press("Enter"); await selected("Play from here"); const again = await look();
    return { PASS: searching === "Look for cameras again" && early.starts === 0 && meant.starts === 1 && swapped.starts === 0 && again.starts === 1,
      searching, early: early.starts, meant: meant.starts, swapped: swapped.starts, again: again.starts };
  });

  await run("lookingAtTheCameraWindowCostsNothing", async () => {
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk`);
    await waitFor(page, () => document.querySelector("[data-rf-live-host]")?.dataset.showing === "true", 8000);
    const run1 = await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.getState());
    await selected("Start the delay"); await toCamera(); await press("Enter"); await windowIs(true); await sleep(400);
    await press("Escape"); await windowIs(false); await sleep(100);
    const run2 = await page.evaluate(() => ({ ...window.__RF_CAPTURE_FIXTURE__.getState(), ready: document.querySelector("[data-rf-start-delay]").disabled === false }));
    // A camera that closes slowly. Every press waits for it, and none is lost.
    await fixture("setCameraManners", { stopMs: 700 });
    const log = () => page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.getLog().map(e => e.category));
    await sleep(1100); await press("Enter"); await windowIs(true);
    await page.evaluate(() => { window.__RF_CAPTURE_FIXTURE__.clearLog(); document.querySelector("[data-rf-camera-window] [data-rf-camera-search]").click(); });
    await sleep(1200); const searched = (await log()).includes("capture.list");
    await page.waitForSelector("[data-rf-camera-check]");
    await sleep(500); await page.evaluate(() => document.querySelector("[data-rf-camera-check]").click());
    await waitFor(page, () => document.querySelector("[data-rf-camera-check]")?.dataset.view === "running", 5000);
    await press("Escape"); await windowIs(false); await waitFor(page, () => document.querySelector("[data-rf-live-host]")?.dataset.showing === "true", 8000);
    // Two quick presses on the list of cameras with a remote: both count, and the list stays selected.
    await sleep(1100); await press("Enter"); await windowIs(true); await press("ArrowDown");
    const first = await list("source"); await press("Enter"); await sleep(100); const during = await list("source"); await sleep(1500);
    const chosen = await list("source"); await press("Escape"); await windowIs(false);
    return { PASS: run1.activeCaptureRunId === run2.activeCaptureRunId && run2.ready && run1.captureStarts === run2.captureStarts && searched &&
      first.on && during.on && chosen.on && chosen.at !== first.at && (await line()) === chosen.value,
      runs: [run1.activeCaptureRunId, run2.activeCaptureRunId], ready: run2.ready, searched, first, during, chosen, line: await line() };
  });

  await run("quickPressesInTheCameraWindow", async () => {
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk`);
    const preview = () => waitFor(page, () => document.querySelector("[data-rf-live-host]")?.dataset.showing === "true", 8000);
    await preview(); await fixture("setCameraManners", { stopMs: 900 }); await selected("Start the delay");
    const before = await line();
    // The other camera, OBS, and the first camera again, faster than the camera can close.
    await toCamera(); await press("Enter"); await windowIs(true); await press("ArrowDown"); await press("Enter", 3); await sleep(1300);
    const again = await list("source"); await press("Escape"); await windowIs(false); await lineIs(before); await preview();
    // The test, and then the window closes at once.
    await toStart(); await toCamera(); await press("Enter"); await windowIs(true);
    await page.evaluate(() => { window.__RF_CAPTURE_FIXTURE__.clearLog(); document.querySelector("[data-rf-camera-check]").click(); });
    await press("Escape"); await windowIs(false); await sleep(1500);
    const tested = await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.getLog().some(e => e.category === "capture.probe_start"));
    await waitFor(page, () => document.querySelector("[data-rf-start-delay]").disabled === false, 3000);
    return { PASS: again.on && again.value === "Studio Camera A" && !tested && (await line()) === before, before, again, tested, line: await line() };
  });

  await run("aPressOnPlayIsNeverLost", async () => {
    // The answer takes a moment, and nothing has been promised until then.
    await holding(7300); await fixture("holdReply", "play"); await press("Enter"); await sleep(400);
    const asked = await page.evaluate(() => document.querySelector("[data-rf-hold-note]")?.textContent); await fixture("releaseReply"); await badge("Live Delay 7s");
    // Refused for a moment. The press is tried again by itself.
    await holding(7300); await fixture("refusePlay", 2); await press("Enter");
    await badge("Live Delay 7s"); const { stops } = await look();
    return { PASS: asked === "" && stops === 0, asked, stops };
  });

  await run("aCameraThatIsGoneKeepsTheRemoteOnItsName", async () => {
    await page.setViewport({ width: 1280, height: 720 });
    await open("setup", "tv"); await selected("Start the delay");
    // A person chose this camera, and now it is gone. Start is switched off until it is back.
    await toCamera(); await press("Enter"); await windowIs(true);
    await page.select("[data-rf-camera-source]", "Studio Camera A"); await press("Escape"); await windowIs(false);
    await fixture("setNoDevices", true); await lineIs("Studio Camera A is not connected"); await selected("Change camera");
    const gone = await look(); await press("ArrowUp"); const up = (await look()).on;
    return { PASS: gone.ring && /Plug it in again/.test(gone.text) && up !== null, up, text: gone.text };
  });

  await run("aTestThatCannotBeStoppedHasAWayOut", async () => {
    await open("setup", "tv"); await selected("Start the delay"); await sleep(1100);
    await toCamera(); await press("Enter"); await windowIs(true);
    await page.evaluate(() => document.querySelector("[data-rf-camera-check]").click());
    await waitFor(page, () => document.querySelector("[data-rf-camera-check]")?.dataset.view === "running", 4000);
    await fixture("setCameraManners", { testStops: false });
    await press("Escape"); await windowIs(false);
    await waitFor(page, () => !!document.querySelector('[data-rf-start] [data-rf-stop-again]'), 4000);
    const stuck = await look(), name = await line(), locked = await page.evaluate(() => document.querySelector("[data-rf-start-delay]").disabled); await snap("41-test-still-runs-1280");
    for (let i = 0; i < 4 && (await look()).on !== "Retry stop"; i++) await press("ArrowUp");
    const reached = (await look()).on; await fixture("setCameraManners", { testStops: true }); await sleep(1100); await press("Enter");
    await waitFor(page, () => document.querySelector("[data-rf-start-delay]").disabled === false, 4000);
    await selected("Start the delay");
    return { PASS: locked && /test is still running/.test(name) && reached === "Retry stop" && (await line()) === "Studio Camera A", locked, name, reached, text: stuck.text };
  });

  await run("closingTheWindowWhileCamerasAreLookedFor", async () => {
    await open("setup", "desk"); await waitFor(page, () => !!document.querySelector("[data-rf-review-clips]"), 6000); await selected("Start the delay");
    await toCamera(); await press("Enter"); await windowIs(true); await fixture("setCameraManners", { listMs: 1500 });
    await page.evaluate(() => document.querySelector("[data-rf-camera-window] [data-rf-camera-search]").click());
    await sleep(200); await press("Escape"); await windowIs(false); await sleep(100);
    const during = await look(), name = await line(); await lineIs("Studio Camera A");
    return { PASS: during.on === "Looking for cameras" && name === "Looking for cameras", text: during.text, on: during.on, name, after: (await look()).on };
  });

  for (const [width, height] of [[1000, 640], [1280, 720], [1920, 1080], [3840, 2160]]) await run(`theWindowsCanBeReadLikeTheStartScreen_${width}`, async () => {
    await page.setViewport({ width, height });
    const seen = {};
    for (const [name, trigger] of [["camera", "[data-rf-change-camera]"], ["settings", "[data-rf-start-settings-trigger]"]]) {
      await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk`); await selected("Start the delay");
      const normal = await page.evaluate(() => parseFloat(getComputedStyle(document.querySelector(".rf-start-camera")).fontSize));
      if (name === "settings") { await page.waitForSelector("[data-rf-more-trigger]"); await page.click("[data-rf-more-trigger]"); }
      await page.click(trigger); await windowIs(true); await sleep(200);
      await snap(`40-${name}-${width}`);
      const small = await page.evaluate(() => {
        const walk = document.createTreeWalker(document.querySelector("dialog[open]"), NodeFilter.SHOW_TEXT), sizes = [];
        while (walk.nextNode()) if (walk.currentNode.data.trim()) sizes.push(parseFloat(getComputedStyle(walk.currentNode.parentElement).fontSize));
        return Math.min(...sizes);
      });
      // Scrolling inside is fine, as long as the selected part is always completely in sight.
      const cut = [];
      for (let i = 0; i < 16; i++) {
        await press("ArrowDown");
        const now = await page.evaluate(() => { const a = document.activeElement.getBoundingClientRect(), d = document.querySelector("dialog[open]").getBoundingClientRect();
          return { on: document.activeElement.textContent.slice(0, 30), fits: a.top >= d.top - 1 && a.bottom <= d.bottom + 1 && d.top >= 0 && d.bottom <= innerHeight }; });
        if (!now.fits) cut.push(now.on);
      }
      const wide = await page.evaluate(() => document.querySelector("dialog[open]").getBoundingClientRect().width / innerWidth);
      seen[name] = { normal, small, ratio: small / normal, cut, wide };
    }
    return { PASS: Object.values(seen).every(w => w.ratio >= 2 / 3 && w.cut.length === 0 && w.wide < 0.62), seen };
  });

  await run("theWindowsStayAsTheyAreOnSmallScreens", async () => {
    const sizes = [];
    for (const [width, height] of [[390, 844], [844, 390], [900, 700]]) {
      await page.setViewport({ width, height });
      await open("setup", "tv"); await selected("Start the delay"); await page.click("[data-rf-change-camera]"); await windowIs(true);
      sizes.push(await page.evaluate(() => getComputedStyle(document.querySelector("dialog[open]")).fontSize));
    }
    return { PASS: sizes.every(size => size === "15px"), sizes };
  });

  await run("aCameraTestEndsWithItsWindow", async () => {
    await page.setViewport({ width: 1280, height: 720 });
    await open("setup", "tv"); await selected("Start the delay"); await sleep(1100);
    await toCamera(); await press("Enter"); await windowIs(true); await sleep(1100);
    const on = () => page.evaluate(() => document.activeElement?.matches("[data-rf-camera-check]"));
    for (let i = 0; i < 8 && !(await on()); i++) await press("ArrowDown");
    await press("Enter");
    await waitFor(page, () => document.querySelector("[data-rf-camera-check]")?.dataset.view === "running", 4000);
    const kept = await on(), text = await page.evaluate(() => document.activeElement.textContent); await snap("34-camera-test-1280");
    await press("Backspace"); await windowIs(false);
    await waitFor(page, () => document.querySelector("[data-rf-start-delay]")?.disabled === false, 4000);
    await toStart();
    return { PASS: kept && /^Testing, \d+ of 60 seconds$/.test(text), kept, text };
  });

  await run("noCameraAndALostCamera", async () => {
    await open("setup", "tv"); await fixture("setNoDevices", true); await fixture("setSurface", "room_tv"); await lineIs("Video from OBS");
    await selected("Start the delay"); const none = await look(); await snap("35-no-camera-1280");
    // It is plugged in, and pulled out again. Nobody chose anything, so the screen follows.
    await fixture("setNoDevices", false); await lineIs("Studio Camera A"); await selected("Start the delay"); const found = await look();
    await fixture("setNoDevices", true); await lineIs("Video from OBS");
    // Now a person chooses it. The words must not go on naming it as ready to use, and nothing takes its place.
    await fixture("setNoDevices", false); await lineIs("Studio Camera A");
    await page.click("[data-rf-change-camera]"); await windowIs(true); await page.select("[data-rf-camera-source]", "Studio Camera A");
    await press("Escape"); await windowIs(false);
    await fixture("setNoDevices", true); await lineIs("Studio Camera A is not connected"); await fixture("setObs", "arriving"); await sleep(1300);
    const gone = await look(), goneLine = await line(), locked = await page.evaluate(() => document.querySelector("[data-rf-start-delay]").disabled); await snap("36-camera-gone-1280");
    await fixture("setNoDevices", false); await lineIs("Studio Camera A");
    return { PASS: none.ring && /No camera was found/.test(none.text) && /Press Start Streaming there/.test(none.text) && found.starts === 0 &&
      goneLine === "Studio Camera A is not connected" && locked && gone.starts === 0, none: none.text, gone: gone.text, goneLine, locked };
  });

  await run("obsCanBeChosenWhenTheCamerasDoNotAnswer", async () => {
    await page.setViewport({ width: 1280, height: 720 }); await open("setup", "tv"); await selected("Start the delay"); await sleep(1100);
    const pick = async text => { await page.select("[data-rf-camera-source]", text); };
    await toCamera(); await press("Enter"); await windowIs(true); await pick("Studio Camera A");
    await fixture("setCameraManners", { listMs: 60_000 });
    await page.evaluate(() => document.querySelector("[data-rf-camera-window] [data-rf-camera-search]").click());
    await waitFor(page, () => document.querySelector("[data-rf-camera-window]")?.innerText.includes("The cameras have not answered yet"), 6000);
    const before = await page.evaluate(() => [...document.querySelector("[data-rf-camera-source]").options].map(o => `${o.selected ? "*" : ""}${o.textContent}`)); await snap("45-no-answer-1280");
    // With a remote: down to the list, and OK goes to the next entry.
    for (let i = 0; i < 6 && !(await list("source")).on; i++) await press("ArrowUp");
    for (let i = 0; i < 6 && !(await list("source")).on; i++) await press("ArrowDown");
    await sleep(1100); await press("Enter"); await sleep(200); await press("Escape"); await windowIs(false); const now = await line();
    const ready = await page.evaluate(() => !document.querySelector("[data-rf-start-delay]").disabled);
    return { PASS: before.join() === "*No camera is ready,Video from OBS" && now === "Video from OBS" && ready, before, now, ready };
  });

  for (const [width, height] of [[1000, 640], [1280, 720], [1920, 1080]]) await run(`obsAsksWhileACameraRuns_${width}`, async () => {
    await page.setViewport({ width, height }); await open("setup", "tv", 2); await selected("Start the delay"); await sleep(1100); await same();
    await fixture("setObs", "arriving");
    await page.waitForSelector("[data-rf-obs-waited]"); const waiting = await look(); await snap(`43-obs-asks-waiting-${width}`);
    await fixture("advance", 12_000); await badge("Live Delay 12s");
    await waitFor(page, () => !!document.querySelector("[data-rf-obs-waited]") && !!document.querySelector(".lb-badge"), 5000);
    const note = await page.evaluate(() => {
      const box = document.querySelector("[data-rf-obs-waited]").getBoundingClientRect(), badge = document.querySelector(".lb-badge").getBoundingClientRect();
      return { apart: badge.right <= box.left || badge.bottom <= box.top, inside: box.left >= 0 && box.right <= innerWidth && box.top >= 0 };
    });
    await snap(`43-obs-asks-playing-${width}`); const after = await look();
    return { PASS: /To use it, stop Live Delay/.test(waiting.text) && note.apart && note.inside && after.starts === 1 && after.stops === 0, note, text: waiting.text };
  });

  for (const [width, height] of [[1000, 640], [1280, 720], [1920, 1080]]) await run(`everySourceSaysWhatToDo_${width}`, async () => {
    await page.setViewport({ width, height });
    const cases = {
      camera: [{}, "Studio Camera A", /^$/],
      obs: [{ setNoDevices: true, setObs: "arriving" }, "Video from OBS", /^$/],
      both: [{ setObs: "arriving" }, "Video from OBS", /^$/],
      neither: [{ setNoDevices: true }, "Video from OBS", /Press Start Streaming there[\s\S]*No camera was found/],
      ffmpeg: [{ setFfmpeg: "missing" }, "Video from OBS", /Press Start Streaming there[\s\S]*install the FFmpeg program with “sudo apt install ffmpeg”/],
      port: [{ setNoDevices: true, setObs: "port_busy" }, "Video from OBS", /another program uses its connection/],
      slow: [{ setCameraManners: { listMs: 60_000 } }, "Video from OBS", /The cameras have not answered yet/],
    };
    const seen = {};
    for (const [name, [setup, wanted, words]] of Object.entries(cases)) {
      await open("setup", "tv");
      for (const [call, value] of Object.entries(setup)) await fixture(call, value);
      await fixture("setSurface", "room_tv"); await lineIs(wanted); await selected("Start the delay");
      const text = await page.evaluate(() => document.querySelector("[data-rf-camera-help]")?.innerText ?? "");
      const fits = await page.evaluate(() => [...document.querySelectorAll("main button, [data-rf-camera-help] p")].every(e => {
        const r = e.getBoundingClientRect(); return r.top >= 0 && r.left >= 0 && r.bottom <= innerHeight && r.right <= innerWidth; }));
      await snap(`42-source-${name}-${width}`);
      seen[name] = { ok: words.test(text), fits, text, starts: (await look()).starts };
    }
    return { PASS: Object.values(seen).every(c => c.ok && c.fits && c.starts === 0), seen };
  });

  await run("obsIsRememberedOnlyAfterItWasUsed", async () => {
    await page.setViewport({ width: 1280, height: 720 });
    // `stored=1` keeps the choices in this browser, and opening the page again is a new start of Replay.
    const start = async (obs = "none") => {
      await navigate(page, `${base}/?fixture=capture&chrome=0&surface=tv&state=setup&stored=1&history=2`);
      await waitFor(page, () => !!window.__RF_CAPTURE_FIXTURE__, 8000); await fixture("setObs", obs); await selected("Start the delay");
    };
    const kept = () => page.evaluate(() => localStorage.getItem("rf.delay.videoFrom"));
    const used = () => page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.getState().captureStarts);
    const play = async () => { await sleep(1100); await press("Enter"); await selected("Play from here"); await waitFor(page, () => !!window.__RF_CAPTURE_FIXTURE__.getState().anchorSeq);
      await fixture("advance", 12_000); await sleep(1100); await press("Enter"); await badge("Live Delay 1"); };
    await start(); const first = [await line(), await kept()];
    // Looking around without a start.
    await page.click("[data-rf-change-camera]"); await windowIs(true); await page.select("[data-rf-camera-source]", "Video from OBS");
    await press("Escape"); await windowIs(false); await lineIs("Video from OBS"); const looked = await kept();
    await start("arriving"); await lineIs("Video from OBS"); await play(); const obs = await kept();
    // OBS is silent now, and the camera is there.
    await start(); await sleep(1500); const next = await line(), text = (await look()).text; await snap("44-obs-remembered-1280");
    await sleep(200); await press("Enter"); await selected("Play from here"); const opened = await used();
    // A person takes the camera, and after that everything is as usual.
    await start(); await page.click("[data-rf-change-camera]"); await windowIs(true); await waitFor(page, () => document.querySelector("[data-rf-camera-source]")?.options.length === 3);
    await page.select("[data-rf-camera-source]", "Studio Camera A"); await press("Escape"); await windowIs(false); await selected("Change camera");
    await page.evaluate(() => document.querySelector("[data-rf-start-delay]").focus()); await play(); const camera = [await kept(), await used()];
    await start(); const last = await line();
    await page.evaluate(() => localStorage.clear());
    return { PASS: first[0] === "Studio Camera A" && !first[1] && !looked && obs === "obs" && next === "Video from OBS" &&
      /Press Start Streaming there/.test(text) && !/No camera was found/.test(text) && opened === 0 && camera[0] === "auto" && camera[1] === 1 &&
      last === "Studio Camera A", first, looked, obs, next, text, opened, camera, last };
  });

  await run("theTwoSwitchesOfTheLivePictureAreStored", async () => {
    const again = async () => { await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&stored=1`); await selected("Start the delay"); };
    const switches = async () => {
      await page.waitForSelector("[data-rf-more-trigger]"); await page.click("[data-rf-more-trigger]"); await page.click("[data-rf-start-settings-trigger]"); await windowIs(true);
      return page.evaluate(() => [...document.querySelectorAll('[data-rf-start-settings] [aria-label="Live picture"] [role="switch"]')].map(b => b.getAttribute("aria-checked")).join());
    };
    const flip = text => page.evaluate(t => [...document.querySelectorAll("[data-rf-start-settings] button")].find(b => b.textContent.startsWith(t)).click(), text);
    await open("setup", "desk");
    // What older versions stored for a start screen that is gone changes nothing.
    await page.evaluate(() => { for (const [k, v] of [["startView", "ring"], ["previewBeforeStart", "off"], ["startMode", "auto"]]) localStorage.setItem(`rf.delay.${k}`, v); });
    await again(); await waitFor(page, () => document.querySelector("[data-rf-live-host]")?.dataset.showing === "true", 8000);
    const usual = await switches(); await snap("37-settings-1280");
    await flip("Show the camera before the start"); await flip("Keep the live picture in the corner");
    await waitFor(page, () => !window.__RF_CAPTURE_FIXTURE__.getState().activeCaptureRunId, 3000);
    await again(); await sleep(900);
    const dark = await page.evaluate(() => !document.querySelector("[data-rf-live-host] canvas") && window.__RF_CAPTURE_FIXTURE__.getState().captureStarts === 0);
    const next = await switches();
    await page.evaluate(() => localStorage.clear());
    return { PASS: usual === "true,false" && next === "false,true" && dark, usual, next, dark };
  });

  await run("saveThenStopAlwaysSaysWhatHappened", async () => {
    const receipt = () => page.evaluate(() => document.querySelector(".rf-save-receipt")?.textContent?.trim() ?? "");
    const said = [];
    for (const wait of [0, 5, 60]) {
      await menu();
      await page.evaluate(async wait => {
        document.activeElement.dispatchEvent(new KeyboardEvent("keydown", { key: "s", code: "KeyS", bubbles: true, cancelable: true }));
        if (wait) await new Promise(done => setTimeout(done, wait));
        document.querySelector("[data-rf-menu-stop]").click();
      }, wait);
      await waitFor(page, () => /Saved clip|Nothing was saved|not saved|Could not confirm/.test(document.querySelector(".rf-save-receipt")?.textContent ?? ""), 5000).catch(() => {});
      said.push(await receipt());
    }
    await snap("24-save-then-stop-1280");
    const top = () => page.evaluate(() => {
      const el = document.querySelector(".rf-save-receipt"), over = document.querySelector("[data-rf-live-menu]");
      return !!el && !!over && Number(getComputedStyle(el).zIndex) > Number(getComputedStyle(over).zIndex);
    });
    await menu(); await press("s"); await waitFor(page, () => document.querySelector(".rf-save-receipt")?.textContent?.includes("Saved clip"), 8000);
    const readable = await top(); await snap("25-saved-over-menu-1280");
    return { PASS: said.every(Boolean) && readable, said, readable };
  });
  return finish(results);
}

// At the end, because the parts above are not all functions.
if (import.meta.main) await withBase(async base => {
  process.env.BASE = base;
  await standalone({ edges: remoteEdgesTest, windows: remoteWindowsTest, start: remoteStartScreensTest, press: remoteOnePressTest }[process.argv[2]] ?? remoteAroundLiveDelayTest);
});
