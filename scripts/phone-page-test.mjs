#!/usr/bin/env bun
// The real page of the phone remote (src-tauri/src/delay/remote_ui.html) in browser windows of its own, against the
// real Replay stage with a simulated camera. PHONE_SHOTS_DIR keeps pictures of what the phone and the TV showed.
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { createSectionRunner, navigate, standalone, waitFor, withBase } from "./lib/browser.mjs";
import { servePhones } from "./lib/phone-station.mjs";
import { describePhone, pairPhone, phoneShows, readPhone, walkPhone } from "./phone-remote-live.mjs";

const shots = process.env.PHONE_SHOTS_DIR || "";
if (shots) mkdirSync(shots, { recursive: true });
const sleep = ms => new Promise(done => setTimeout(done, ms));
const saved = s => s.receipt === "Saved clip";
const controls = s => s.view === "controls" && !s.off;
const live = s => s.mode === "Live Delay" && s.time !== "Off" && !s.off && !s.saveOff;

/** Name some sections in PHONE_ONLY to run only those. */
function sections(page, title) {
  const { results, run } = createSectionRunner(page, title), only = process.env.PHONE_ONLY?.split(",");
  return { results, run: async (name, fn) => { if (!only || only.includes(name)) await run(name, fn); } };
}
async function check(value, what) { if (!value) throw new Error(what); }

/** One TV and any number of phones. Everything is closed at the end, also after an error. */
async function room(tv, base, run) {
  await tv.setViewport({ width: 1280, height: 860 });
  await navigate(tv, `${base}/?fixture=remote&chrome=0&paired=0`);
  await waitFor(tv, () => document.querySelector(".lb-badge")?.textContent?.includes("Live Delay"), 15_000);
  const station = await servePhones(tv), contexts = [];
  const world = (name, ...args) => tv.evaluate((n, a) => window.__RF_REMOTE_FIXTURE__.world[n](...a), name, args);
  const code = () => tv.evaluate(() => window.__RF_REMOTE_FIXTURE__.getState().remoteSim.manualCode);
  async function phone({ paired = true, width = 390, height = 844 } = {}) {
    const context = await tv.browser().createBrowserContext();
    contexts.push(context);
    const page = await context.newPage();
    await page.setViewport({ width, height, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
    page.on("pageerror", error => { throw error; });
    if (paired) { await pairPhone(page, station.url, await code()); await phoneShows(page, "Live Delay that can be saved", live, 8000); }
    return page;
  }
  try {
    return await run({
      tv, station, world, code, phone,
      clips: async () => (await world("getLog")).filter(e => e.category === "save.committed").map(e => e.detail),
      /** What the phone shows, at both sizes, for a person to look at. */
      async snap(page, name) {
        if (!shots) return;
        for (const [width, height] of [[390, 844], [360, 640]]) {
          await page.setViewport({ width, height, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
          await page.screenshot({ path: join(shots, `${name}-${width}x${height}.png`) });
        }
      },
      snapTv: name => shots ? tv.screenshot({ path: join(shots, `${name}-tv.png`) }) : undefined,
    });
  } finally {
    for (const context of contexts) await context.close().catch(() => {});
    await station.close();
    await tv.removeExposedFunction("__rfPhoneEvent").catch(() => {});
  }
}

/** The same walk as with the installed app, so that script cannot break unnoticed. */
export async function phoneWalkTest(page, base) {
  const { results, run } = sections(page, "phone-walk");
  await run("theWalkForTheInstalledApp", () => room(page, base, async ({ phone, station, code, clips, snap }) => {
    const lines = [], hand = await phone({ paired: false });
    const failed = await walkPhone(hand, station.url, await code(), line => lines.push(line), name => snap(hand, `walk-${name}`));
    const made = await clips();
    return { PASS: failed === 0 && made.length === 4 && new Set(made).size === 4, failed, made, lines };
  }));
  return { PASS: Object.values(results).every(r => r.PASS), results };
}

export async function phoneMomentsTest(page, base) {
  const { results, run } = sections(page, "phone-moments");
  await run("aSaveFromBeforeACameraRestartKeepsNothing", () => room(page, base, async ({ phone, world, clips, snap }) => {
    const hand = await phone();
    await hand.setOfflineMode(true); await hand.click("#btnSave");
    await phoneShows(hand, "that the Save waits", s => s.saveOff && s.receipt !== "", 6500);
    await snap(hand, "save-waits");
    await world("resetRing", 30_000); // The same camera, and its times start again.
    await sleep(500); await hand.setOfflineMode(false);
    const s = await phoneShows(hand, "why nothing was saved", s => s.receipt.startsWith("Nothing was saved."), 25_000);
    await snap(hand, "save-refused-after-restart");
    await check(s.receipt === "Nothing was saved. The video stopped or started again.", `wrong reason: ${s.receipt}`);
    await check((await clips()).length === 0, "a clip was made from other footage");
    await phoneShows(hand, "a Save that works again", live, 20_000); await hand.click("#btnSave");
    await phoneShows(hand, "Saved clip", saved, 8000);
    return { PASS: (await clips()).length === 1, said: s.receipt };
  }));
  await run("aSaveRightAfterALockKeepsWhatTheTvShowsNow", () => room(page, base, async ({ phone, clips, tv }) => {
    const hand = await phone(), chrome = await hand.createCDPSession();
    const ends = () => tv.evaluate(() => window.__RF_REMOTE_FIXTURE__.station.state().save_window.end_ms);
    await chrome.send("Page.setWebLifecycleState", { state: "frozen" });
    await sleep(10_000);
    await chrome.send("Page.setWebLifecycleState", { state: "active" });
    await hand.evaluate(() => document.getElementById("btnSave").click());
    const now = await ends();
    await phoneShows(hand, "Saved clip", saved, 10_000);
    const [clip] = await clips(), [, ms, from] = clip.match(/(\d+)ms from=(\d+)/).map(Number);
    return { PASS: Math.abs(from + ms - now) <= 2000, clip, now, all: (await clips()).length };
  }));
  await run("saveKeepsThePartThatIsMarkedOnTheTv", () => room(page, base, async ({ phone, clips, tv, snap, snapTv }) => {
    const hand = await phone();
    await hand.click("#btnRew"); await phoneShows(hand, "Look-Back", s => s.mode === "Look-Back" && !s.off);
    await hand.click("#btnPlay"); await phoneShows(hand, "a pause", s => s.buttons.includes("Play"));
    await tv.mouse.move(500, 300); await tv.mouse.move(540, 320);
    await waitFor(tv, () => document.querySelector(".lb-range-start") && document.querySelector(".lb-range")?.dataset.startMs, 6000);
    const at = await tv.evaluate(() => { const r = document.querySelector(".lb-range-start").getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; });
    await tv.mouse.move(at.x, at.y); await tv.mouse.down();
    for (let i = 1; i <= 6; i++) { await tv.mouse.move(at.x + i * 12, at.y); await sleep(40); }
    await tv.mouse.up();
    const part = await waitFor(tv, () => {
      const strip = document.querySelector(".lb-range"), save = document.querySelector("[data-range-save]");
      return strip?.dataset.state === "chosen" && !save.disabled && { start: Number(strip.dataset.startMs), end: Number(strip.dataset.endMs), save: save.textContent.trim() };
    }, 6000);
    const length = (part.end - part.start) / 1000;
    await check(length !== 6, "the test did not change the part");
    const s = await phoneShows(hand, `Save ${length}s`, s => s.save === `Save ${length}s` && !s.saveOff);
    // The part repeats, and the button must not blink meanwhile.
    for (let i = 0; i < 60; i++) { const n = await readPhone(hand); await check(n.save === s.save && !n.saveOff && !n.off, `the button changed: ${describePhone(n)}`); await sleep(40); }
    await snap(hand, "marked-part"); await snapTv("marked-part");
    await hand.click("#btnSave"); await phoneShows(hand, "Saved clip", saved, 8000);
    const [clip] = await clips();
    return { PASS: clip.includes(`${part.end - part.start}ms from=${part.start}`), part, clip, phone: s.save };
  }));
  return { PASS: Object.values(results).every(r => r.PASS), results };
}

export async function phoneStationTest(page, base) {
  const { results, run } = sections(page, "phone-station");
  await run("pairingAWrongCodeASecondPhoneAndRemoval", () => room(page, base, async ({ phone, station, code, tv, snap }) => {
    const first = await phone({ paired: false });
    await first.goto(station.url); await phoneShows(first, "the question for a code", s => s.view === "pair");
    await first.type("#codeIn", "ZZZZZZ"); await first.click("#pairBtn");
    const wrong = await phoneShows(first, "that the code is wrong", s => s.pairError.startsWith("This code is wrong"));
    await snap(first, "wrong-code");
    await first.goto(`${station.url}/#t=old`); await first.reload();
    const old = await phoneShows(first, "a page for the code after an old link", s => s.view === "pair");
    await pairPhone(first, station.url, await code());
    const second = await phone();
    await tv.evaluate(() => window.__RF_REMOTE_FIXTURE__.revokeAll());
    for (const p of [first, second]) await phoneShows(p, "that the access has ended", s => s.view === "ended", 2000);
    await snap(first, "removed");
    await first.click("#pairAgainBtn"); await first.type("#codeIn", await code()); await first.click("#pairBtn");
    await phoneShows(first, "the controls again", controls);
    return { PASS: true, wrong: wrong.pairError, old: old.view };
  }));
  await run("twoPhonesAtOnceNeverUndoEachOther", () => room(page, base, async ({ phone, clips }) => {
    const [a, b] = [await phone(), await phone()];
    const both = id => Promise.all([a.click(id), b.click(id)]);
    await both("#btnPlay");
    for (const p of [a, b]) await phoneShows(p, "a pause on both phones", s => s.mode === "Look-Back" && s.buttons.includes("Play"));
    await sleep(600);
    for (const p of [a, b]) {
      const now = await readPhone(p);
      await check(now.buttons.includes("Play"), `one press undid the other: ${describePhone(now)}`);
    }
    await Promise.all([a.click("#btnRew"), b.click('[data-spd="0.5"]')]);
    await phoneShows(b, "Look-Back that can be used", s => s.mode === "Look-Back" && !s.off);
    await both("#btnLive");
    for (const p of [a, b]) await phoneShows(p, "Live Delay", live);
    await both("#btnSave");
    for (const p of [a, b]) await phoneShows(p, "Saved clip", saved, 10_000);
    return { PASS: (await clips()).length === 2 };
  }));
  await run("aNetworkThatSwallowsAPress", () => room(page, base, async ({ phone, station, snap }) => {
    const hand = await phone();
    station.silence(true); await hand.click("#btnRew");
    await phoneShows(hand, "that the press waits, within a second", s => s.receipt === "Waiting for the TV", 1000);
    await snap(hand, "press-waits");
    await phoneShows(hand, "that no answer came", s => s.receipt.startsWith("No answer."), 6000);
    await snap(hand, "no-answer");
    await phoneShows(hand, "Connection lost", s => s.connection === "Connection lost" && s.off, 8000);
    await snap(hand, "connection-lost");
    station.silence(false);
    await phoneShows(hand, "the controls again", s => s.connection === "Connected" && controls(s), 10_000);
    return { PASS: true };
  }));
  await run("whatThePhoneSaysWhileTheTvShowsSomethingElse", () => room(page, base, async ({ phone, tv, world, snap }) => {
    const hand = await phone(), said = {}, note = async (name, s) => { said[name] = describePhone(s); await snap(hand, name); };
    const button = selector => tv.waitForSelector(selector, { timeout: 5000 }).then(el => el.evaluate(b => b.click()));
    // The menu on Back lies over the picture. The phone may still use it.
    await sleep(1200); await tv.keyboard.press("Escape");
    await tv.waitForSelector("[data-rf-live-menu]", { timeout: 5000 });
    await note("menu-open", await phoneShows(hand, "controls under the menu", controls));
    await hand.click("#btnSave"); await phoneShows(hand, "Saved clip under the menu", saved, 8000);
    await hand.click("#btnRew"); await phoneShows(hand, "Look-Back", s => s.mode === "Look-Back" && !s.off);
    await tv.waitForSelector("[data-rf-live-menu]", { hidden: true, timeout: 3000 });
    await hand.click("#btnLive"); await phoneShows(hand, "Live Delay", live);
    // Saved clips are open.
    await sleep(1200); await tv.keyboard.press("Escape"); await button("[data-rf-menu-clips]");
    await note("saved-clips-open", await phoneShows(hand, "that Live Delay is not on the TV", s => s.time === "Off" && s.off && s.saveOff, 8000));
    const words = await hand.evaluate(() => document.body.innerText);
    await check(!/clip|take/i.test(words.replace("Saved clip", "")) && await hand.$$eval("img,video,canvas,picture", all => all.length === 0), `private words: ${words}`);
    await tv.keyboard.press("Escape");
    await phoneShows(hand, "Live Delay again", live, 20_000);
    // The camera is gone and comes back.
    await world("setSignalLost", true);
    await note("camera-gone", await phoneShows(hand, "that the camera is gone", s => s.context === "Waiting for the camera signal.", 15_000));
    await world("setSignalLost", false);
    await phoneShows(hand, "Live Delay again", live, 30_000);
    // Stopped, and started again with the other delay.
    await sleep(1200); await tv.keyboard.press("Escape"); await button("[data-rf-menu-stop]");
    await note("stopped", await phoneShows(hand, "that Live Delay is off", s => s.time === "Off" && s.context === "Live Delay is not on the TV now.", 8000));
    await tv.waitForSelector("[data-rf-start-delay]:not(:disabled)", { timeout: 8000 });
    await tv.evaluate(() => [...document.querySelectorAll('[data-rf-remote-tv] button')].find(b => /^45\b/.test(b.textContent.trim())).click());
    await button("[data-rf-start-delay]:not(:disabled)");
    await note("starts-with-45", await phoneShows(hand, "45 seconds and that video is collected", s => s.time === "45s" && s.context === "Buffering delayed video" && s.off && s.saveOff, 15_000));
    return { PASS: true, said };
  }));
  await run("theComputerSleptWithASaveOnThePhone", () => room(page, base, async ({ phone, world, clips, snap }) => {
    const hand = await phone();
    await hand.setOfflineMode(true); await hand.click("#btnSave");
    await phoneShows(hand, "that the Save waits", s => s.saveOff && s.receipt !== "", 6500);
    await world("sleep", 3_600_000); await hand.setOfflineMode(false);
    const s = await phoneShows(hand, "that Live Delay starts again", s => s.connection === "Connected" && s.context === "Buffering delayed video", 20_000);
    await snap(hand, "after-sleep");
    const end = await phoneShows(hand, "what became of the Save", s => s.receipt.startsWith("Nothing was saved."), 40_000);
    return { PASS: (await clips()).length === 0, said: describePhone(s), end: describePhone(end) };
  }));
  return { PASS: Object.values(results).every(r => r.PASS), results };
}

if (import.meta.main) await withBase(async base => {
  process.env.BASE = base;
  const all = { walk: phoneWalkTest, moments: phoneMomentsTest, station: phoneStationTest };
  await standalone(all[process.argv[2]] ?? (() => { throw new Error(`Say which part: ${Object.keys(all).join(", ")}`); }));
});
