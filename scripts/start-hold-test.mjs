#!/usr/bin/env bun
// The start of Live Delay: the camera live, a held moment, and playing from it. Every state on a private and on a mirrored screen.
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { createSectionRunner, navigate, standalone, waitFor, withBase } from "./lib/browser.mjs";

const shotsDir = process.env.START_HOLD_SHOTS_DIR || "";
if (shotsDir) mkdirSync(shotsDir, { recursive: true });

/** Sections about the live picture and the bar. They run as a scenario of their own, so that both stay within the time limit. */
const details = new Set(["theCornerGoesAwayByItselfUnlessItShallStay", "theCornerComesBackAfterTheDelayedVideoWasLost", "theLivePictureComesBackAfterTheTvIsUnplugged",
  "theKeptCornerCanBePutAway", "withoutAMomentPlayIsNotOffered", "theArrowsWalkThroughTheBarAlsoWhereItWraps", "theDrawingBehindTheCoverEndsOnASlowComputer"]);
export const startDetailsTest = (page, base) => startHoldTest(page, base, "start-details", name => details.has(name));
export const startPracticeTest = (page, base) => startHoldTest(page, base, "start-practice", name => !details.has(name));

export async function startHoldTest(page, base, title = "start-hold-test", wanted = () => true) {
  const { results, run: section } = createSectionRunner(page, title);
  const run = async (name, fn) => { if (wanted(name)) await section(name, fn); };
  const snap = async name => { if (shotsDir) await page.screenshot({ path: join(shotsDir, `${name}.png`) }); };
  const fixture = (name, ...args) => page.evaluate((n, a) => window.__RF_CAPTURE_FIXTURE__[n](...a), name, args);
  const state = () => fixture("getState");
  const advance = ms => fixture("advance", ms);
  const sleep = ms => new Promise(done => setTimeout(done, ms));
  /** Everything of the start that a person can see. */
  const look = () => page.evaluate(() => {
    const text = selector => { const el = document.querySelector(selector); return el && el.getClientRects().length ? el.textContent.trim() : null; };
    const live = document.querySelector("[data-rf-live-host]"), box = live?.getBoundingClientRect(), held = document.querySelector("[data-rf-held-frame]");
    const bar = document.querySelector("[data-rf-start]");
    return {
      phase: bar?.dataset.rfStart ?? null, start: text("[data-rf-start-delay]"), same: text("[data-rf-same]"), play: text("[data-rf-play-now]"),
      note: text("[data-rf-hold-note]"), camera: text("[data-rf-camera-line]"), why: text("[data-rf-why]"), stop: text("[data-rf-hold-stop]"),
      live: live?.dataset.showing === "true" ? { place: live.dataset.place, wide: Math.round(box.width / innerWidth * 100), pictures: live.querySelectorAll("canvas, video").length } : null,
      players: live?.querySelectorAll("canvas, video").length ?? 0,
      held: held ? Math.round(held.getBoundingClientRect().width / innerWidth * 100) : null,
      headline: document.querySelectorAll("main.rf-capture h1").length, words: bar?.innerText.trim().split(/\s+/).length ?? 0,
      playing: text(".lb-badge"),
    };
  });
  const until = (what, ms = 8000) => waitFor(page, what, ms);
  const liveIs = place => waitFor(page, p => { const l = document.querySelector("[data-rf-live-host]"); return l?.dataset.showing === "true" && l.dataset.place === p; }, 8000, place);
  const playing = () => until(() => !!document.querySelector(".lb-badge"));
  async function open(query = "", surface = "desk") {
    await page.setViewport({ width: 1440, height: 810 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&clock=manual&surface=${surface}&${query.includes("last=") ? "" : "last=none&"}${query}`);
    await until(() => !!document.querySelector("[data-rf-start-delay]:not(:disabled)"));
  }
  const press = selector => page.click(selector);
  async function hold(selector = "[data-rf-start-delay]") {
    await press(selector);
    await until(() => !!document.querySelector("[data-rf-holding]") && !!window.__RF_CAPTURE_FIXTURE__.getState().anchorSeq);
  }
  const waited = ms => waitFor(page, value => document.querySelector("[data-rf-elapsed]")?.dataset.rfElapsed === value, 5000, String(ms));

  await run("theCameraIsLargeAndOneButtonStarts", async () => {
    await open(); await liveIs("full"); await sleep(600);
    const seen = await look(); await snap("01-live-before-the-start");
    return { PASS: seen.live.wide === 100 && seen.live.pictures === 1 && seen.start === "Start the delay" && seen.same === null && seen.camera === "Studio Camera A" &&
      seen.why === null && seen.headline === 0 && seen.words <= 8 && (await state()).captureStarts === 1, seen };
  });

  await run("theHeldMomentWaitsAndTheDelayIsTheTimeWaited", async () => {
    await open(); await liveIs("full");
    const run1 = (await state()).activeCaptureRunId;
    await hold(); await liveIs("corner"); await sleep(700);
    const first = await look(); await snap("02-held-moment");
    await advance(7300); await waited(7300);
    const seven = await look(); await snap("03-seven-seconds");
    await press("[data-rf-play-now]"); await playing(); await sleep(400);
    const after = await look(), now = await state(); await snap("04-playing-with-the-corner");
    return { PASS: first.phase === "held" && first.held === 100 && first.live.wide === 24 && first.play === "Play from here, 4 seconds late" &&
      first.note === "Press when you are ready to watch" && first.stop === "Stop" && seven.play === "Play from here, 7 seconds late" &&
      after.playing && after.held === null && after.live?.place === "corner" && now.configuredDelayMs === 7300 &&
      now.captureStarts === 1 && now.activeCaptureRunId === run1, first, seven, after, delay: now.configuredDelayMs };
  });

  await run("theCornerGoesAwayByItselfUnlessItShallStay", async () => {
    await open(); await liveIs("full"); await hold(); await advance(6000); await waited(6000); await press("[data-rf-play-now]"); await playing();
    await fixture("freezeClock", false); await sleep(8500); const still = await look();
    await until(() => !document.querySelector("[data-rf-live-host]").querySelector("canvas, video"), 4000);
    const gone = await look(), asked = (await state()).liveStillRequests; await sleep(700);
    const quiet = (await state()).liveStillRequests === asked;
    await open("corner=stay"); await liveIs("full"); await hold(); await advance(6000); await waited(6000); await press("[data-rf-play-now]"); await playing();
    await fixture("freezeClock", false); await sleep(11_500); const stays = await look();
    return { PASS: still.live?.place === "corner" && gone.live === null && !!gone.playing && quiet && stays.live?.place === "corner", still, gone, quiet, stays };
  });

  await run("theCornerComesBackAfterTheDelayedVideoWasLost", async () => {
    const inCorner = () => page.evaluate(() => { const live = document.querySelector("[data-rf-live-host]"); return live.dataset.showing === "true" && live.dataset.place === "corner"; });
    const lose = async () => { await fixture("failPlayer"); await until(() => !document.querySelector("[data-rf-live-host]").querySelector("canvas, video"), 4000); await playing(); };
    await open("corner=stay"); await liveIs("full"); await hold(); await advance(6000); await waited(6000); await press("[data-rf-play-now]"); await playing();
    await fixture("freezeClock", false); await sleep(2500); const before = await inCorner();
    await lose(); const began = performance.now(); await sleep(2000); const alone = !(await inCorner());
    await liveIs("corner"); const back = Math.round(performance.now() - began);
    // Lost again right after that: the live picture may be the reason, so it stays away.
    await sleep(1500); await lose(); await sleep(7500); const away = !(await inCorner());
    return { PASS: before && alone && back >= 4000 && back < 8000 && away, before, alone, back, away };
  });

  await run("theLivePictureComesBackAfterTheTvIsUnplugged", async () => {
    const live = () => page.evaluate(() => document.querySelectorAll("[data-rf-live-host] video, [data-rf-live-host] canvas").length);
    const seen = {};
    for (const when of ["start", "playing"]) {
      await open("corner=stay"); await liveIs("full");
      if (when === "playing") { await hold(); await advance(6000); await waited(6000); await press("[data-rf-play-now]"); await playing(); await fixture("freezeClock", false); await sleep(1500); }
      const where = when === "start" ? "full" : "corner"; await liveIs(where);
      await fixture("setSurface", "room_tv", { remount: false }); await fixture("changeScreens"); const plugged = await live(); await sleep(4000); const later = await live();
      await fixture("setSurface", "desk", { remount: false }); await fixture("changeScreens"); await liveIs(where);
      seen[when] = { plugged, later, back: await live(), playing: when === "start" || !!(await look()).playing };
    }
    return { PASS: Object.values(seen).every(s => s.plugged === 0 && s.later === 0 && s.back === 1 && s.playing), seen };
  });

  await run("theControlsAreDrawnOnceBehindTheHeldMoment", async () => {
    const seen = {};
    for (const surface of ["desk", "tv"]) {
      await open("", surface); await hold();
      const during = await page.evaluate(() => {
        const at = document.querySelector("[data-rf-rehearsal]"), shapes = at?.querySelector(".rf-rehearsal-shapes")?.shadowRoot, cover = at?.querySelector(".rf-rehearsal-cover");
        const box = cover?.getBoundingClientRect(), color = cover && getComputedStyle(cover).backgroundColor, blur = shapes?.querySelector(".lb-badge");
        return { drawn: !!blur && getComputedStyle(blur).position === "absolute" && blur.getBoundingClientRect().width > 50, inert: at?.inert, whole: box?.width >= innerWidth && box?.height >= innerHeight,
          opaque: !!color && !/rgba|\/|transparent/.test(color), last: cover === at?.lastElementChild, second: document.querySelectorAll(".lb-badge, .lb-save").length };
      });
      await until(() => document.querySelector("[data-rf-rehearsal]")?.dataset.rfRehearsal === "done", 6000);
      const left = await page.evaluate(() => document.querySelector(".rf-rehearsal-shapes").shadowRoot.childElementCount);
      await advance(6000); await waited(6000); await press("[data-rf-play-now]"); await playing();
      seen[surface] = { during, left, after: await page.evaluate(() => document.querySelectorAll("[data-rf-rehearsal]").length) };
    }
    return { PASS: Object.values(seen).every(({ during: d, left, after }) => d.drawn && d.inert && d.whole && d.opaque && d.last && d.second === 0 && left === 0 && after === 0), seen };
  });

  await run("theStripIsRightFromTheFirstSecondOn", async () => {
    const seen = {};
    for (const ms of [4000, 7300, 44_000]) {
      await open(); await liveIs("full"); await hold(); await advance(ms); await waited(ms); await press("[data-rf-play-now]"); await playing();
      await page.mouse.move(700, 300); await page.mouse.move(712, 306);
      await until(() => !!document.querySelector(".lb-range-end") && !document.querySelector(".lb-panel[data-hidden]"), 6000);
      const at = () => page.evaluate(() => {
        const strip = document.querySelector(".lb-range"), n = name => Number(strip.dataset[name]), left = s => parseFloat(document.querySelector(s)?.style.left ?? "NaN");
        return { start: n("startMs"), end: n("endMs"), view: n("viewMs"), endAt: left(".lb-range-end"), arrow: left(".lb-range-head"), whole: parseFloat(document.querySelector(".lb-range-whole")?.style.width),
          save: document.querySelector(".lb-save")?.textContent.trim(), saveOff: !!document.querySelector('.lb-save:is(:disabled, [aria-disabled="true"])'), now: [...document.querySelectorAll(".lb-range-axis span")].some(e => e.textContent === "Now" && e.style.left === "100%") };
      });
      const first = await at(); await snap(`12-first-second-${ms}`);
      await fixture("freezeClock", false); await sleep(7000); await playing(); await page.mouse.move(700, 300); await page.mouse.move(690, 312); await until(() => !!document.querySelector(".lb-range-end"), 8000);
      seen[ms] = { first, later: await at() }; await snap(`13-after-seconds-${ms}`);
    }
    // One scale from the start, the arrow at the end, and the button names exactly the part that is marked.
    const fits = (s, ms) => s.view >= 57_000 - ms - 50 && s.view <= 60_000 - ms + 1500 && s.arrow === 100 && s.now && (s.saveOff || (s.endAt <= 100.01 && Math.abs(s.whole - (s.end - s.start) / s.view * 100) < 0.2 && s.save === `Save ${String(Math.round((s.end - s.start) / 100) / 10)}s`));
    return { PASS: Object.entries(seen).every(([ms, { first, later }]) => fits(first, +ms) && fits(later, +ms) && Math.abs(first.view - later.view) < 1500 && !later.saveOff && later.end - later.start >= 6000 && later.end - later.start <= 7000), seen };
  });

  await run("withoutAMomentPlayIsNotOffered", async () => {
    const bar = () => page.evaluate(() => { const b = document.querySelector("[data-rf-play-now]"); return { text: b?.textContent, off: b?.getAttribute("aria-disabled") === "true", note: document.querySelector("[data-rf-hold-note]")?.textContent, on: document.activeElement === b }; });
    const seen = {};
    for (const surface of ["desk", "tv"]) {
      // Video from OBS, which does not send yet.
      await open("", surface); await fixture("setLegacyDisabled", true); await fixture("setSignalLost", true); await until(() => !!document.querySelector("[data-rf-start-delay]:not(:disabled)")); await sleep(300);
      await press("[data-rf-start-delay]"); await until(() => !!document.querySelector("[data-rf-no-moment]"), 4000); const waits = await bar();
      await press("[data-rf-play-now]"); await sleep(300); const pressed = await bar(); // It changes nothing.
      await press("[data-rf-hold-stop]"); await until(() => !!document.querySelector("[data-rf-start-delay]:not(:disabled)"), 8000);
      const old = await page.evaluate(() => /stopped/i.test(document.querySelector(".rf-capture-slate")?.innerText ?? ""));
      await fixture("setSignalLost", false); await sleep(600); await hold(); await advance(6000); await waited(6000); const now = await bar();
      seen[surface] = { waits, pressed, old, now };
    }
    return { PASS: Object.values(seen).every(s => s.waits.text === "Play from here" && s.waits.off && /^(Waiting for the camera|No video is coming from OBS)/.test(s.waits.note) &&
      s.pressed.text === "Play from here" && s.pressed.off && !s.old && s.now.text === "Play from here, 6 seconds late" && !s.now.off), seen };
  });

  await run("sameAsBeforeSaysWhenItStartsAlsoAtTheLongestTime", async () => {
    await open("last=45"); await hold("[data-rf-same]"); await advance(1000); await sleep(300);
    const same = await page.evaluate(() => document.querySelector("[data-rf-hold-note]").textContent);
    await press("[data-rf-hold-stop]"); await until(() => !!document.querySelector("[data-rf-start-delay]:not(:disabled)"), 8000);
    await hold(); await sleep(300); const fresh = await page.evaluate(() => document.querySelector("[data-rf-hold-note]").textContent);
    return { PASS: same === "Starts by itself at 45 seconds" && !/Starts by itself/.test(fresh), same, fresh };
  });

  await run("theKeptCornerCanBePutAway", async () => {
    const pictures = () => page.evaluate(() => document.querySelectorAll("[data-rf-live-host] video, [data-rf-live-host] canvas").length);
    const begin = async query => { await open(query); await liveIs("full"); await hold(); await advance(6000); await waited(6000); await press("[data-rf-play-now]"); await playing(); await fixture("freezeClock", false); await liveIs("corner"); };
    await begin("corner=stay&undo=0"); await page.mouse.move(700, 300); await page.mouse.move(712, 306); await sleep(300);
    const text = () => page.evaluate(() => document.querySelector("[data-rf-live-toggle]")?.textContent), first = await text();
    await press("[data-rf-live-toggle]"); await sleep(600); const away = await pictures(), second = await text(); await snap("14-the-corner-is-away");
    await press("[data-rf-live-toggle]"); await liveIs("corner");
    // The same with only a remote.
    await sleep(3500); for (let i = 0; i < 4 && !await page.$("[data-rf-menu-live]"); i++) { await page.keyboard.press("Escape"); await sleep(600); }
    const menu = await page.evaluate(() => document.querySelector("[data-rf-menu-live]")?.textContent); await sleep(1000);
    await page.keyboard.press("ArrowDown"); await page.keyboard.press("ArrowDown"); await page.keyboard.press("Enter"); await sleep(700); const remote = await pictures();
    await begin("undo=0"); await page.mouse.move(700, 300); await page.mouse.move(712, 306); await sleep(300); const usual = await text();
    return { PASS: first === "Hide live" && away === 0 && second === "Show live" && menu === "Hide the live picture" && remote === 0 && usual === undefined, first, away, second, menu, remote, usual };
  });

  await run("theArrowsWalkThroughTheBarAlsoWhereItWraps", async () => {
    const on = () => page.evaluate(() => { const a = document.activeElement; return a?.matches("[data-rf-start-delay]") ? "start" : a?.matches("[data-rf-same]") ? "same" : a?.matches("[data-rf-change-camera]") ? "camera" : a?.matches("[data-rf-play-now]") ? "play" : a?.matches("[data-rf-hold-stop]") ? "stop" : a?.textContent; });
    const seen = {};
    for (const width of [390, 1440]) {
      await open("last=12"); await page.setViewport({ width, height: 844 }); await sleep(400); await page.focus("[data-rf-start-delay]"); await sleep(1100);
      const walk = [await on()]; for (const key of ["ArrowRight", "ArrowRight", "ArrowLeft", "ArrowLeft"]) { await page.keyboard.press(key); await sleep(80); walk.push(await on()); }
      await page.keyboard.press("Enter"); await until(() => !!document.querySelector("[data-rf-holding]")); await sleep(1100);
      const held = [await on()]; for (const key of ["ArrowRight", "ArrowLeft"]) { await page.keyboard.press(key); await sleep(80); held.push(await on()); }
      const rows = await page.evaluate(() => new Set([...document.querySelectorAll(".rf-start-bar button")].map(b => Math.round(b.getBoundingClientRect().top))).size);
      seen[width] = { walk: walk.join(), held: held.join(), rows };
    }
    return { PASS: Object.values(seen).every(s => s.walk === "start,same,camera,same,start" && s.held === "play,stop,play"), seen };
  });

  await run("theDrawingBehindTheCoverEndsOnASlowComputer", async () => {
    await open(); await fixture("setLegacyDisabled", true); await fixture("setSignalLost", true); await until(() => !!document.querySelector("[data-rf-start-delay]:not(:disabled)")); await sleep(300);
    await page.evaluate(() => { const raf = window.requestAnimationFrame.bind(window); window.requestAnimationFrame = fire => setTimeout(() => raf(fire), 90); });
    await press("[data-rf-start-delay]"); await until(() => !!document.querySelector("[data-rf-rehearsal]"), 4000); const began = performance.now();
    await until(() => document.querySelector("[data-rf-rehearsal]")?.dataset.rfRehearsal === "done", 9000); const ms = Math.round(performance.now() - began);
    return { PASS: ms > 1000 && ms < 6500, ms };
  });

  await run("theHintGoesOnceSomebodyKnowsIt", async () => {
    const note = () => page.evaluate(() => document.querySelector("[data-rf-hold-note]")?.textContent), words = "Press when you are ready to watch";
    await open(); await hold(); await advance(500); await sleep(300); const first = await note();
    await sleep(6500); const over = await note(); // Long enough on the screen.
    const box = await page.evaluate(() => { const s = getComputedStyle(document.querySelector("[data-rf-start-end]")); return [s.backgroundColor, s.paddingLeft].join(); }); // And no empty box stays behind.
    await advance(42_000 - 500); await until(() => document.querySelector("[data-rf-hold-note]").textContent.startsWith("Starts by itself in")); const last = await note();
    await open(); await hold(); await advance(6000); await waited(6000); const again = await note(); await press("[data-rf-play-now]"); await playing();
    return { PASS: first === words && over === "" && box === "rgba(0, 0, 0, 0),0px" && again === words && /^Starts by itself in [1-5] seconds?$/.test(last), first, over, last, again, box };
  });

  await run("aPressThatComesTooEarlyWaitsForItsTime", async () => {
    await open(); await liveIs("full"); await hold(); await advance(1000); await waited(1000);
    await press("[data-rf-play-now]"); await sleep(400);
    const soon = await look(); await snap("05-pressed-too-early");
    await press("[data-rf-play-now]"); await advance(2900); await sleep(600); const before = await look();
    await advance(200); await playing();
    const now = await state();
    return { PASS: soon.phase === "held" && soon.note === "Starts in a moment" && soon.play === "Play from here, 4 seconds late" && before.playing === null &&
      now.configuredDelayMs >= 4000 && now.configuredDelayMs <= 4100, soon, before, delay: now.configuredDelayMs };
  });

  await run("withoutAPressItStartsAtFortyFiveSecondsAndSaysSoOnlyAtTheEnd", async () => {
    await open(); await liveIs("full"); await hold(); await advance(39_000); await waited(39_000);
    const calm = await look(); await advance(3000); await waited(42_000);
    const last = await look(); await snap("06-last-seconds");
    await advance(3000); await playing();
    return { PASS: calm.note === "Press when you are ready to watch" && last.note === "Starts by itself in 3 seconds" && (await state()).configuredDelayMs === 45_000, calm, last };
  });

  await run("sameAsBeforeStartsByItselfAfterTheSameTime", async () => {
    await open("last=7.321"); await liveIs("full"); await sleep(600);
    const offer = await look(); await snap("07-same-as-before");
    await hold("[data-rf-same]"); await advance(3000); await waited(3000);
    const wait = await look(); await snap("08-same-is-waiting");
    await advance(4321); await playing();
    const same = (await state()).configuredDelayMs;
    // A shorter press still counts, and the next start offers that length.
    await open("last=20"); await liveIs("full"); await hold("[data-rf-same]"); await advance(9000); await waited(9000); await press("[data-rf-play-now]"); await playing();
    const earlier = (await state()).configuredDelayMs; await fixture("freezeClock", false);
    await until(() => !document.querySelector("[data-rf-undo][data-on]"), 12_000);
    await page.keyboard.press("Escape"); await until(() => !!document.querySelector("[data-rf-menu-stop]")).catch(() => page.keyboard.press("Escape"));
    await until(() => !!document.querySelector("[data-rf-menu-stop]")); await press("[data-rf-menu-stop]");
    await until(() => !!document.querySelector("[data-rf-same]:not(:disabled)"));
    const next = await look();
    return { PASS: offer.same === "Same as before, 7 seconds late" && offer.start === "Start the delay" && wait.note === "Starts by itself at 7 seconds" && same === 7321 &&
      earlier === 9000 && next.same === "Same as before, 9 seconds late", offer, wait, same, earlier, next };
  });

  await run("aMirroredScreenHasTheSameButtonsAndNoPicture", async () => {
    await open("last=7", "tv"); await sleep(900);
    const before = await look(); await snap("10-mirrored-before-the-start");
    const opened = (await state()).activeCaptureRunId;
    await hold(); await advance(7300); await waited(7300);
    const held = await look(); await snap("11-mirrored-held");
    await press("[data-rf-play-now]"); await playing(); await sleep(400);
    const after = await look(), now = await state(); await snap("12-mirrored-playing");
    const why = "Others may see this screen, so the live picture stays off.";
    return { PASS: before.start === "Start the delay" && before.same === "Same as before, 7 seconds late" && before.why === why && before.players === 0 && !opened &&
      held.held === null && held.players === 0 && held.why === why && held.play === "Play from here, 7 seconds late" &&
      after.players === 0 && now.configuredDelayMs === 7300 && now.liveStillRequests === 0, before, held, after, asked: now.liveStillRequests };
  });

  await run("theLivePictureEndsWhenTheScreenIsNoLongerPrivate", async () => {
    const seen = {};
    for (const when of ["live", "held", "playing"]) {
      await open("corner=stay"); await liveIs("full");
      if (when !== "live") await hold();
      if (when === "playing") { await advance(6000); await waited(6000); await press("[data-rf-play-now]"); await playing(); }
      await fixture("setSurface", "room_tv", { remount: false });
      const began = performance.now();
      await until(() => !document.querySelector("[data-rf-held-frame]") && !document.querySelector("[data-rf-live-host]").querySelector("canvas, video"), 3000);
      const ms = Math.round(performance.now() - began), asked = (await state()).liveStillRequests;
      await sleep(900);
      const now = await state();
      seen[when] = { ms, more: now.liveStillRequests - asked, camera: !!now.activeCaptureRunId };
    }
    return { PASS: Object.values(seen).every(s => s.ms < 1500 && s.more <= 1) && !seen.live.camera && seen.playing.camera, seen };
  });

  await run("theCameraIsReleasedAtOnceWhenNobodyNeedsIt", async () => {
    await open(); await liveIs("full");
    const hide = on => page.evaluate(value => {
      Object.defineProperty(document, "hidden", { configurable: true, get: () => value });
      document.dispatchEvent(new Event("visibilitychange"));
    }, on);
    await hide(true); await until(() => !window.__RF_CAPTURE_FIXTURE__.getState().activeCaptureRunId, 1500); const hidden = await look();
    await hide(false); await liveIs("full");
    // Another source.
    await press("[data-rf-change-camera]"); await until(() => !!document.querySelector("[data-rf-camera-window]"));
    await page.select("[data-rf-camera-source]", "Video from OBS");
    await until(() => !window.__RF_CAPTURE_FIXTURE__.getState().activeCaptureRunId, 1500);
    await fixture("setObs", "arriving"); await page.keyboard.press("Escape"); await liveIs("full"); await sleep(1300);
    const obs = await look(), camera = !!(await state()).activeCaptureRunId; await snap("09-video-from-obs");
    await open("preview=off"); await sleep(900);
    const off = await look(), closed = !(await state()).captureStarts; await snap("13-no-picture-before-the-start");
    await hold(); await until(() => !!document.querySelector("[data-rf-held-frame]")); await sleep(600);
    const later = await look();
    return { PASS: hidden.players === 0 && obs.live?.place === "full" && obs.camera === "Video from OBS" && !camera && off.players === 0 && closed && off.start === "Start the delay" &&
      later.held === 100 && later.live?.place === "corner", hidden, obs, off, later };
  });

  await run("aRemoteReachesEverything", async () => {
    await open("last=7"); await liveIs("full"); await sleep(1200);
    const at = () => page.evaluate(() => { const a = document.activeElement; return a?.matches("[data-rf-same]") ? "same" : a?.matches("[data-rf-start-delay]") ? "start" :
      a?.matches("[data-rf-change-camera]") ? "camera" : a?.matches("[data-rf-review-clips]") ? "clips" : a?.matches("[data-rf-more-trigger]") ? "more" :
      a?.matches("[data-rf-play-now]") ? "play" : a?.matches("[data-rf-hold-stop]") ? "stop" : a?.textContent?.trim() ?? ""; });
    const way = [await at()];
    for (const key of ["ArrowRight", "ArrowRight"]) { await page.keyboard.press(key); way.push(await at()); }
    const top = new Set();
    await page.keyboard.press("ArrowUp"); top.add(await at());
    for (const key of ["ArrowLeft", "ArrowLeft", "ArrowRight", "ArrowRight", "ArrowRight"]) { await page.keyboard.press(key); top.add(await at()); }
    for (let i = 0; i < 4; i++) await page.keyboard.press("ArrowDown");
    for (let i = 0; i < 4; i++) await page.keyboard.press("ArrowLeft");
    const back = await at(); await snap("14-remote-selection");
    await page.keyboard.press("Enter"); await until(() => !!document.querySelector("[data-rf-holding]")); await sleep(200);
    // The same press must not go on to the next button.
    await page.keyboard.press("Enter"); await sleep(1100);
    const held = [await at()]; await page.keyboard.press("ArrowRight"); held.push(await at()); await page.keyboard.press("ArrowLeft"); held.push(await at());
    await advance(6000); await waited(6000); await page.keyboard.press("Enter"); await playing();
    return { PASS: way.join() === "start,same,camera" && top.has("clips") && top.has("more") && back === "start" && held.join() === "play,stop,play" &&
      (await state()).configuredDelayMs === 6000, way, top: [...top], back, held };
  });

  return { PASS: Object.values(results).every(r => r.PASS), results };
}

if (import.meta.main) await withBase(async base => {
  process.env.BASE = base;
  await standalone({ details: startDetailsTest, practice: startPracticeTest }[process.argv[2]] ?? startHoldTest);
});
