#!/usr/bin/env bun
// A coach with only a TV remote: arrows, OK (Enter) and Back (Escape, BrowserBack, Backspace), over the real
// playback state machine and a simulated camera. No scenario here clicks anything unless it is about a mouse.
// Set REMOTE_SHOTS_DIR to keep pictures. Run one part with `bun scripts/remote-only-test.mjs edges`, `windows` or `press`,
// or some sections with REMOTE_ONLY=name,name.
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { createSectionRunner, navigate, standalone, waitFor, withBase } from "./lib/browser.mjs";

const shotsDir = process.env.REMOTE_SHOTS_DIR || "";
if (shotsDir) mkdirSync(shotsDir, { recursive: true });
const sleep = ms => new Promise(done => setTimeout(done, ms));

if (import.meta.main) await withBase(async base => {
  process.env.BASE = base;
  await standalone({ edges: remoteEdgesTest, windows: remoteWindowsTest, press: remoteOnePressTest }[process.argv[2]] ?? remoteAroundLiveDelayTest);
});

function sections(page, title) {
  const { results, run: section } = createSectionRunner(page, title), only = process.env.REMOTE_ONLY?.split(",");
  return { results, run: async (name, fn) => { if (!only || only.some(part => name.startsWith(part))) await section(name, fn); } };
}

function helpers(page, base) {
  const press = async (key, times = 1) => {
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
      delay: document.querySelector('[data-rf-delay-ms][aria-pressed="true"]')?.getAttribute("data-rf-delay-ms"),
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
      await waitFor(page, t => document.activeElement !== document.body && document.activeElement?.textContent?.trim().startsWith(t), ms, text);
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
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=${surface}&state=${state}&startView=ring&history=${history}`);
    await waitFor(page, () => !!window.__RF_CAPTURE_FIXTURE__, 8000);
  }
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
  return { openMenu, press, fixture, look, selected, badge, menuIs, controlsHidden, snap, open, live, menu };
}

function finish(results) { return { PASS: Object.values(results).every(r => r?.PASS), results }; }

/** A whole practice, and every place a remote can reach around Live Delay. */
export async function remoteAroundLiveDelayTest(page, base) {
  const { results, run } = sections(page, "remote-only-practice");
  const { press, fixture, look, selected, badge, menuIs, controlsHidden, snap, open, openMenu, menu } = helpers(page, base);

  for (const [width, height] of [[1920, 1080], [1280, 720]]) {
    await run(`aWholePractice_${width}`, async () => {
      const shot = name => snap(`${name}-${width}`);
      await page.setViewport({ width, height });
      await open("setup");
      await selected("Start Live Delay"); await sleep(1100);
      const start = await look(); await shot("10-start");
      await press("ArrowRight"); const right = await look();
      await press("ArrowLeft"); const left = await look();
      await press("Enter");
      await selected("Stop"); const waiting = await look(); await shot("11-waiting");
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
      await selected("Start Live Delay"); await sleep(1100); await shot("15-after-stop");
      const stopped = await look();

      await press("ArrowRight"); await press("Enter");
      await selected("Stop"); await fixture("advance", 60_000); await badge("Live Delay 45s");
      const again = await look();
      const checks = {
        startSelected: start.ring && start.inside, picks: start.delay === "12000" && right.delay === "45000" && left.delay === "12000",
        stopSelected: waiting.ring && !waiting.badge, backToLiveFirst: returned.badge.includes("Live Delay") && !returned.menu,
        savedOnce: returned.saves === 1 && again.saves === 1,
        menuOverVideo: opened.ring && opened.badge.includes("Live Delay"), noNumberOfClips: !/\(\d+\)/.test(opened.text),
        keepsWatching: !watching.menu && watching.mode === "live" && watching.stops === opened.stops,
        startScreenAfterStop: stopped.ring && stopped.text.includes("Live Delay is stopped"),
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
    await selected("Start Live Delay"); await sleep(1100);
    await waitFor(page, () => !!document.querySelector("[data-rf-review-clips]"), 6000);
    await press("ArrowDown"); await selected("Review saved clips"); await snap("16-review-1280");
    await press("ArrowUp"); await selected("Start Live Delay");
    await press("ArrowUp"); await selected("Check camera");
    await press("ArrowUp"); const list = await page.evaluate(() => document.activeElement.getAttribute("aria-label"));
    const camera = () => page.evaluate(() => document.querySelector('select[aria-label="Camera"]').selectedIndex);
    await press("ArrowLeft"); await press("ArrowLeft");
    // Left and right change a list, up and down leave it, so a remote is never stuck in one.
    await page.focus("[data-rf-start-delay]"); await press("ArrowUp"); await press("ArrowUp");
    const before = await page.evaluate(() => document.activeElement.selectedIndex);
    await press("ArrowRight");
    const after = await page.evaluate(() => document.activeElement?.selectedIndex);
    const seen = [];
    for (let i = 0; i < 5; i++) { await press("ArrowUp"); seen.push((await look()).on); }
    await press("ArrowRight", 2);
    const more = await page.evaluate(() => document.activeElement.getAttribute("aria-label"));
    await press("Enter"); await selected("Start delay settings"); await snap("17-more-1280");
    await press("ArrowDown"); await selected("Pair phone");
    await press("Escape");
    const closed = await page.evaluate(() => document.activeElement.getAttribute("aria-label"));
    await sleep(1100); await press("Enter"); await selected("Start delay settings"); await sleep(1100); await press("Enter");
    await waitFor(page, () => !!document.querySelector("dialog[open]")?.contains(document.activeElement), 3000);
    await press("ArrowDown", 3);
    const inWindow = await page.evaluate(() => !!document.activeElement?.closest("dialog"));
    await press("Backspace"); await waitFor(page, () => !document.querySelector("dialog[open]"), 3000);
    await sleep(100); const last = await look();
    return { PASS: !!list && more === "More options" && closed === "More options" && inWindow && !!last.on && last.starts === 0,
      list, before, after, camera: await camera(), seen, more, closed, inWindow, last };
  });

  await run("obsStopsToTheStartScreen", async () => {
    await open("setup");
    await fixture("setLegacyDisabled", true);
    await selected("Start Live Delay"); await sleep(1100);
    await press("Enter"); await selected("Stop"); await fixture("advance", 30_000); await badge("Live Delay 12s");
    await sleep(1100); await openMenu(); await press("ArrowDown"); await selected("Stop Live Delay"); await sleep(1100);
    const asked = await page.evaluate(() => { window.__RF_CAPTURE_FIXTURE__.clearLog(); return true; });
    await press("Enter"); await selected("Start Live Delay");
    const after = await look(); await snap("18-obs-stopped-1280");
    return { PASS: asked && after.text.includes("Live Delay is stopped") && !after.text.includes("Start again"), after };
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
    await menu(); await sleep(15_000); await press("ArrowDown"); await sleep(8000);
    const kept = await look();
    await waitFor(page, () => !document.querySelector("[data-rf-live-menu]"), 15_000);
    const after = await look();
    return { PASS: kept.menu && after.badge.includes("Live Delay 12s") && after.stops === kept.stops && !after.on, kept, after };
  });
  return finish(results);
}

/** Impatient fingers, and everything that can happen while the menu is open. */
export async function remoteEdgesTest(page, base) {
  const { results, run } = sections(page, "remote-only-edges");
  const { press, fixture, look, selected, badge, menuIs, controlsHidden, snap, open, live, openMenu, menu } = helpers(page, base);
  await page.setViewport({ width: 1280, height: 720 });
  const hold = async (key, ms) => {
    const until = performance.now() + ms;
    // Repeats without letting go, as a held button sends them.
    while (performance.now() < until) { await page.keyboard.down(key); await sleep(40); }
    await page.keyboard.up(key);
  };

  await run("aDoubleOkNeverPressesTheNextScreen", async () => {
    await open("setup"); await selected("Start Live Delay"); await sleep(1100);
    await press("Enter", 2); await selected("Stop"); await sleep(300); await press("Enter");
    const waiting = await look();
    await badge("Live Delay 12s"); await press("Enter"); await sleep(300);
    const playing = await look();
    await menu(); await press("Enter"); const tooEarly = await look();
    await sleep(1000); await press("Enter", 2); await sleep(500);
    const kept = await look();
    await sleep(600); await press("Escape"); await menuIs(true); await press("ArrowDown"); await sleep(1000);
    await press("Enter", 2); await selected("Start Live Delay"); await press("Enter"); await sleep(400);
    const stopped = await look();
    return { PASS: waiting.stops === 0 && !waiting.text.includes("stopped") && playing.mode === "live" && tooEarly.menu && !kept.menu && kept.mode === "live" &&
      stopped.on === "Start Live Delay" && stopped.starts === kept.starts, waiting, playing, tooEarly, kept, stopped };
  });

  await run("aHeldOkStartsOnlyOnce", async () => {
    await open("setup"); await selected("Start Live Delay"); await sleep(1100);
    await hold("Enter", 2500);
    const held = await look();
    await badge("Live Delay 12s"); await sleep(300);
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
    await press("Escape"); await press("Escape"); await sleep(60); await press("Escape");
    await badge("Live Delay 12s");
    const twice = await look();
    return { PASS: seen.every(s => !s.menuAtOnce && !s.menu && s.mode === "live") && !twice.menu, seen, twice };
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
    await open("setup", "tv", 3); await selected("Start Live Delay");
    await page.mouse.move(200, 600); await page.mouse.move(260, 620);
    const ring = await look();
    await page.click("[data-rf-delay-ms='45000']"); await page.click("[data-rf-start-delay]");
    await waitFor(page, () => !!document.querySelector("[data-rf-stop]"), 6000); await sleep(200);
    const waiting = await look();
    await page.click("[data-rf-stop]"); await waitFor(page, () => !!document.querySelector("[data-rf-start-again]"), 4000).catch(async () => { throw new Error(`Stop did not stop. On screen: ${(await look()).text}`); }); await sleep(200);
    const stopped = await look(); await page.keyboard.press("ArrowDown"); await sleep(100);
    const keys = await look(); await snap("22-stopped-1280");
    // The side button of a mouse opens the same menu, and a click beside the list closes it.
    await live(); await page.mouse.move(300, 300); await page.mouse.move(320, 320);
    await page.mouse.click(640, 200, { button: "back" }); await sleep(100);
    if (!(await look()).menu) await page.mouse.click(640, 200, { button: "back" });
    await menuIs(true); const menuRing = await look();
    await page.mouse.click(30, 400); await menuIs(false);
    return { PASS: !ring.ring && !waiting.ring && !stopped.ring && keys.ring && keys.on === "Start again" && !menuRing.ring && menuRing.badge.includes("Live Delay"),
      ring, waiting, stopped, keys, menuRing };
  });
  return finish(results);
}

/** Remotes that send Back in other ways, a mouse and a remote in turns, and the windows over the stage. */
export const remoteWindowsTest = (page, base) => windowsAndForms(page, base, "remote-only-windows", name => !name.startsWith("onePress"));
/** A scenario of its own, so that both stay within the time limit for one scenario. */
export const remoteOnePressTest = (page, base) => windowsAndForms(page, base, "remote-only-one-press", name => name.startsWith("onePress"));
async function windowsAndForms(page, base, title, wanted) {
  const { results, run: section } = sections(page, title);
  const run = async (name, fn) => { if (wanted(name)) await section(name, fn); };
  const { press, fixture, look, selected, badge, menuIs, controlsHidden, snap, open, live, menu } = helpers(page, base);
  await page.setViewport({ width: 1280, height: 720 });
  /** One physical press can arrive in several forms, a few milliseconds apart. */
  const send = (...forms) => page.evaluate(async forms => {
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
  }, forms);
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
    await selected("Start Live Delay");
    if (only) await fixture("setTvClips", true);
    // The stage starts anew, and a person presses Start before the screen has been checked.
    await fixture("setScreenCheckDelay", 900); await fixture("setSurface", "desk");
    await waitFor(page, () => document.querySelector("[data-rf-start-delay]")?.disabled === false, 5000);
    await page.evaluate(() => document.querySelector("[data-rf-start-delay]").click());
    await badge("Live Delay 12s"); await fixture("setScreenCheckDelay", 0); await sleep(3500);
    for (let i = 0; i < 6 && !(await look()).menu; i++) { await press("Escape"); await sleep(500); }
    const now = await look(), offered = await page.evaluate(() => !!document.querySelector("[data-rf-menu-clips]"));
    return { PASS: now.menu && offered && !now.text.includes("You can allow them"), offered, text: now.text };
  });

  await run("updatesKeepTheSelectionNearTheResult", async () => {
    await open("setup", "desk&updates=1"); await selected("Start Live Delay"); await sleep(1100);
    await page.focus("[data-rf-more-trigger]"); await press("Enter"); await selected("Start delay settings"); await sleep(1100);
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
    await open("setup", "desk"); await selected("Start Live Delay"); await sleep(1100);
    await page.focus("[data-rf-more-trigger]"); await press("Enter"); await selected("Start delay settings"); await sleep(1100);
    await press("Enter"); await windowIs(true); await sleep(200);
    await page.keyboard.down("Control"); await page.keyboard.down("Shift"); await page.keyboard.press("KeyI"); await page.keyboard.up("Shift"); await page.keyboard.up("Control");
    await sleep(400); const opened = await where(), settings = await page.evaluate(() => !!document.querySelector("dialog[open]"));
    await press("ArrowDown"); const moved = await where(); await press("Escape"); await windowIs(false); await sleep(100);
    const after = await look();
    return { PASS: !settings && opened.inside && moved.inside && moved.on !== opened.on && after.on !== null, opened, moved, settings, after };
  });

  await run("backFromTheClipsShowsTheSelection", async () => {
    await open("setup", "desk"); await selected("Start Live Delay");
    await waitFor(page, () => !!document.querySelector("[data-rf-review-clips]"), 6000);
    await mouseMoves(); await page.click("[data-rf-review-clips]"); await page.waitForSelector("button[data-take-id]"); await sleep(300);
    await send("BrowserBack"); await selected("Start Live Delay"); await sleep(100);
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

  const where = () => page.evaluate(() => {
    const windows = [...document.querySelectorAll("[data-overlay], dialog[open]")], active = document.activeElement;
    return { open: windows.length > 0, inside: windows.some(w => w.contains(active)), ring: !!active && getComputedStyle(active).outlineStyle !== "none" && parseFloat(getComputedStyle(active).outlineWidth) >= 3,
      on: active?.getAttribute("aria-label") || active?.textContent?.trim().slice(0, 40), all: windows.map(w => w.querySelectorAll("button:not(:disabled), input, select, summary").length).join() };
  });
  const windowIs = want => waitFor(page, w => !!document.querySelector("[data-overlay], dialog[open]") === w, 5000, want);
  for (const [name, item] of [["settings", "Start delay settings"], ["pair", "Pair phone"], ["report", "Report last 60s issue"], ["share", "Remote sharing"], ["updates", "Updates"]]) {
    await run(`aWindowKeepsTheRemote_${name}`, async () => {
      await page.setViewport({ width: 1280, height: 720 });
      await open("setup", "desk&phone=1"); await selected("Start Live Delay");
      await waitFor(page, () => !!document.querySelector("[data-rf-more-trigger]"), 5000);
      const openWindow = async () => {
        await page.focus("[data-rf-more-trigger]"); await press("ArrowLeft"); await press("ArrowRight"); await press("Enter");
        await selected("Start delay settings");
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
      return { PASS: first.inside && first.ring && lost.length === 0 && reached.size >= Math.min(2, Number(first.all)) && back.on === "More options" && again.on === "More options" && starts === 0,
        first, lost: lost.slice(0, 5), reached: [...reached].slice(0, 12), back, again, starts };
    });
  }

  await run("bothCameraListsWithTheLivePreview", async () => {
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=setup`);
    const preview = () => waitFor(page, () => document.querySelector("[data-rf-live-preview]")?.naturalWidth > 0, 8000);
    await preview(); await selected("Start Live Delay");
    const on = () => page.evaluate(() => document.activeElement?.getAttribute("aria-label") ?? document.activeElement?.textContent?.trim());
    const path = [];
    for (const key of ["ArrowUp", "ArrowUp", "ArrowLeft"]) { await press(key); path.push(await on()); }
    const camera = () => page.evaluate(() => document.querySelector('select[aria-label="Camera"]').selectedIndex);
    const before = await camera(); await press("Enter"); await sleep(300); await preview(); await sleep(1000);
    const after = await camera(), kept = await on();
    await press("ArrowRight"); const setting = await on(); await press("ArrowDown"); await press("ArrowDown"); const down = await on();
    return { PASS: path[2] === "Camera" && before !== after && kept === "Camera" && setting === "Video setting" && down === "Start Live Delay",
      path, before, after, kept, setting, down };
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
