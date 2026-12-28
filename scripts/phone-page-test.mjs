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
const saved = s => s.receipt.startsWith("Saved clip");
const controls = s => s.view === "controls" && !s.off;
const behind = s => Math.abs(parseFloat(s.time));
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
          await sleep(300); // The new size has to be painted, and the buttons fade for a moment.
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
    return { PASS: failed === 0 && made.length === 4 && new Set(made).size === 4 && station.limited() > 0, limited: station.limited(), failed, made, lines };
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
    await check(s.receipt === "Nothing was saved. The TV picture changed before the clip was ready.", `wrong reason: ${s.receipt}`);
    await check((await clips()).length === 0, "a clip was made from other footage");
    await phoneShows(hand, "a Save that works again", live, 20_000); await hand.click("#btnSave");
    await phoneShows(hand, "Saved clip", saved, 8000);
    return { PASS: (await clips()).length === 1, said: s.receipt };
  }));
  /** The phone still shows Live Delay when Save is pressed. */
  const pressUnaware = async hand => check(await hand.evaluate(() => {
    const shown = document.getElementById("modeLabel").textContent;
    document.getElementById("btnSave").click();
    return shown;
  }) === "Live Delay", "the phone already knew better, so this proves nothing");
  const lookBackPaused = async station => {
    await check(await station.press({ op: "rewind_10s" }) && await station.press({ op: "set_paused", paused: true }), "the TV did not look back");
    for (let i = 0; i < 50; i++) { const s = await station.state(); if (s.paused && s.save_window && s.can_save) return s.save_window; await sleep(100); }
    throw new Error("no paused Look-Back on the TV within 5 s");
  };
  await run("aSaveRightAfterALockKeepsWhatTheTvShowsNow", () => room(page, base, async ({ phone, clips, station }) => {
    const hand = await phone();
    const { save_window: before } = await station.state();
    station.deaf(true); await sleep(5000);
    await pressUnaware(hand);
    const { save_window: now } = await station.state();
    await check(now.end_ms - before.end_ms >= 4000, "Live Delay did not go on");
    await phoneShows(hand, "Saved clip", saved, 10_000);
    const [clip] = await clips(), [, ms, from] = clip.match(/(\d+)ms from=(\d+)/).map(Number);
    return { PASS: Math.abs(from + ms - now.end_ms) <= 1000 && (await clips()).length === 1, clip, now: now.end_ms };
  }));
  await run("aSaveAfterSomeoneElseLookedBack", () => room(page, base, async ({ phone, clips, station, snap }) => {
    const hand = await phone();
    station.deaf(true);
    const part = await lookBackPaused(station);
    await sleep(2500); await pressUnaware(hand);
    await phoneShows(hand, "Saved clip", saved, 10_000);
    const [clip] = await clips();
    await check(clip.includes(`${part.end_ms - part.start_ms}ms from=${part.start_ms}`), `not the part on the TV: ${clip}, ${JSON.stringify(part)}`);
    // The same without a connection: the phone cannot ask, and the station refuses.
    station.deaf(false); await station.press({ op: "return_live" });
    await phoneShows(hand, "Live Delay", s => live(s) && !s.receipt, 12_000);
    // Chrome keeps an open stream in its offline mode, so the station falls silent too.
    station.deaf(true); await hand.setOfflineMode(true); await lookBackPaused(station); await sleep(2500); await pressUnaware(hand);
    await phoneShows(hand, "that the Save waits", s => s.saveOff && s.receipt !== "", 1000);
    await sleep(2000); station.deaf(false); await hand.setOfflineMode(false);
    const s = await phoneShows(hand, "that nothing was saved", s => s.receipt.startsWith("Nothing was saved."), 15_000);
    await snap(hand, "tv-changed");
    return { PASS: s.receipt === "Nothing was saved. The TV picture changed before the clip was ready." && (await clips()).length === 1, clip, said: s.receipt };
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
  await run("backTenSecondsLetsGoOfThePartOnTheTv", () => room(page, base, async ({ phone, tv }) => {
    const hand = await phone(), strip = () => tv.evaluate(() => ({ state: document.querySelector(".lb-range").dataset.state, save: document.querySelector("[data-range-save]").textContent.trim(),
      where: parseInt(document.querySelector(".lb-where").textContent) }));
    await tv.mouse.move(500, 300); await tv.mouse.move(540, 320);
    await waitFor(tv, () => document.querySelector(".lb-range")?.dataset.startMs, 6000);
    await tv.focus(".lb-range-start"); await tv.keyboard.press("ArrowLeft");
    await waitFor(tv, () => document.querySelector(".lb-range").dataset.state === "chosen" && document.querySelector(".lb-where").textContent, 6000);
    await sleep(900); await tv.click("[data-range-save]");
    await waitFor(tv, () => document.querySelector("[data-range-save]").textContent.trim() === "Saved", 6000);
    const before = await strip();
    await phoneShows(hand, "Look-Back", s => s.mode === "Look-Back" && !s.off); await hand.click("#btnRew"); await sleep(1500);
    const after = await strip();
    return { PASS: before.state === "chosen" && after.state === "live" && /^Save \d/.test(after.save) && after.where >= before.where + 9, before, after };
  }));
  await run("backOnTheTvTakesAWaitingPhonePressBack", () => room(page, base, async ({ phone, tv, world }) => {
    const hand = await phone(), seen = {};
    for (const back of [true, false]) {
      await hand.click("#btnRew"); await phoneShows(hand, "Look-Back", s => s.mode === "Look-Back" && !s.off); await sleep(500);
      await world("setSeekStall", true); await hand.click("#btnLive"); await sleep(350); await hand.click("#btnRew"); await sleep(100);
      if (back) await tv.keyboard.press("Escape");
      await sleep(100); await world("setSeekStall", false); await sleep(2000);
      seen[back] = await tv.evaluate(() => document.querySelector(".lb-badge-mode")?.textContent);
    }
    return { PASS: seen.true === "Live Delay" && seen.false === "Look-Back", seen };
  }));
  /** Presses Live and writes down every change of the line and the buttons, as a person would see it. */
  const pressLiveAndWatch = hand => hand.evaluate(() => {
    const seen = window.seen = [], from = performance.now(), text = id => document.getElementById(id).textContent;
    window.watcher?.disconnect();
    const look = () => {
      const now = `${text("modeLabel")}, ${text("ctxLabel")}, ${document.getElementById("btnRew").disabled ? "off" : "on"}`;
      if (now !== seen.at(-1)?.now) seen.push({ at: Math.round(performance.now() - from), now });
    };
    window.watcher = new MutationObserver(look);
    window.watcher.observe(document.getElementById("ctrlView"), { subtree: true, childList: true, characterData: true, attributes: true });
    look();
    document.getElementById("btnLive").click();
  });
  const inLookBack = async hand => {
    await hand.click("#btnRew");
    await phoneShows(hand, "Look-Back", s => s.mode === "Look-Back" && !s.off);
    await sleep(700); // Until the picture has settled.
  };
  await run("threePressesAsSoonAsThePhoneShowsLive", () => room(page, base, async ({ phone, world }) => {
    const hand = await phone(), wrong = [];
    await world("setMediaTime", 8); // As on a real computer, the live picture needs 0.1 to 0.2 seconds to start again.
    await inLookBack(hand);
    for (let i = 0; i < 15; i++) {
      await pressLiveAndWatch(hand);
      const pressed = await hand.evaluate(async gap => {
        const until = performance.now() + 5000, rew = document.getElementById("btnRew"), play = document.getElementById("btnPlay");
        while (rew.disabled || document.getElementById("modeLabel").textContent !== "Live Delay") {
          if (performance.now() > until) return "Live Delay did not come within 5 s";
          await new Promise(done => setTimeout(done, 4));
        }
        const greyed = [];
        for (const button of [rew, rew, play]) {
          if (button.disabled) greyed.push(button.id);
          button.click();
          await new Promise(done => setTimeout(done, gap));
        }
        return greyed.length ? `greyed out: ${greyed}` : "";
      }, [0, 30, 60][i % 3]);
      if (pressed) wrong.push(pressed);
      const s = await phoneShows(hand, "Look-Back or an answer", s => s.mode === "Look-Back" && s.buttons.includes("Play") && behind(s) > 15, 4000).catch(error => ({ error: error.message }));
      const seen = await hand.evaluate(() => window.seen.filter(({ now }, i, all) => /off$|Buffering|Waiting/.test(now) || /off$/.test(all[i - 1]?.now)));
      if (s.error || seen.length) wrong.push({ i, seen, error: s.error });
      if (s.error) await inLookBack(hand);
      await sleep(300);
    }
    return { PASS: wrong.length === 0, wrong };
  }));
  await run("lostVideoRightAfterLookBackIsStillSaid", () => room(page, base, async ({ phone, world, station }) => {
    const hand = await phone(), said = {};
    for (const [name, lose, back] of [
      ["camera gone", () => world("setSignalLost", true), () => world("setSignalLost", false)],
      ["buffer empty", () => world("resetRing", 0), () => world("resetRing", 30_000)],
    ]) {
      await inLookBack(hand);
      await pressLiveAndWatch(hand);
      await lose();
      const s = await phoneShows(hand, `buttons off after: ${name}`, s => s.off && /Buffering|Waiting/.test(s.context), 1800);
      said[name] = await hand.evaluate(() => window.seen);
      await check(!(await station.state()).can_control, "the station still offers its buttons");
      await sleep(600); await check((await readPhone(hand)).off, "the buttons came back without a picture");
      said[name].push(s.context);
      // Another run of the camera holds a new moment, so this takes the whole delay and a few seconds until Save has something.
      await back(); await phoneShows(hand, "Live Delay again", live, 60_000);
    }
    const lastOff = Object.values(said).map(seen => seen.filter(e => /off$/.test(e.now)).at(0).at);
    return { PASS: lastOff.every(ms => ms <= 1400), lastOff, said };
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
    // Both play again, and none of the 10 seconds is lost.
    const from = behind(await readPhone(a));
    await Promise.all([a.click("#btnRew"), b.click('[data-spd="0.5"]')]);
    for (const p of [a, b]) await phoneShows(p, `more than ${from + 8} s behind, and playing`, s => behind(s) > from + 8 && s.buttons.includes("Pause"));
    await both("#btnLive");
    for (const p of [a, b]) await phoneShows(p, "Live Delay", live);
    await sleep(1600); // By then a press that had to wait has its answer.
    for (const p of [a, b]) await check((await readPhone(p)).receipt === "", `Live was pressed on both, and one was told: ${(await readPhone(p)).receipt}`);
    // What each phone said, from the press on. "Saved clip" goes away while the other one is still being asked.
    for (const p of [a, b]) await p.evaluate(() => {
      const receipt = document.getElementById("receipt"), save = document.getElementById("btnSave");
      window.said = [];
      save.addEventListener("click", () => window.said.push("pressed"));
      new MutationObserver(() => window.said.push(receipt.textContent)).observe(receipt, { childList: true });
    });
    await both("#btnSave");
    await Promise.all([a, b].map((p, i) => waitFor(p, () => window.said.some(text => text.startsWith("Saved clip")), 10_000)
      .catch(async () => { throw new Error(`phone ${i + 1} never said Saved clip, only ${JSON.stringify(await p.evaluate(() => window.said))}`); })));
    return { PASS: (await clips()).length === 2 };
  }));
  // Before anyone has looked back, the TV first has to learn how far it can go.
  for (const [name, first, second, check] of [
    ["quickPressesFromPlainLiveDelay", "#btnRew", "#btnRew", s => behind(s) > 15],
    ["twoPhonesFromPlainLiveDelay", "#btnRew", "#btnPlay", s => behind(s) > 7 && s.buttons.includes("Play")],
  ]) await run(name, () => room(page, base, async ({ phone }) => {
    const a = await phone(), b = name.startsWith("two") ? await phone() : a;
    if (a === b) await a.evaluate(id => { document.querySelector(id).click(); document.querySelector(id).click(); }, first);
    else { const one = a.click(first); await sleep(15); await Promise.all([one, b.click(second)]); }
    for (const p of [a, b]) await phoneShows(p, "both presses", s => s.mode === "Look-Back" && check(s));
    return { PASS: true, shown: describePhone(await readPhone(b)) };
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
    await note("camera-gone", await phoneShows(hand, "that the camera is gone", s => s.context === "Waiting for video that the TV can play.", 15_000));
    await world("setSignalLost", false);
    await phoneShows(hand, "Live Delay again", live, 30_000);
    // Stopped, and started again with a new held moment. Nobody presses Play, so it can become 45 seconds.
    await sleep(1200); await tv.keyboard.press("Escape"); await button("[data-rf-menu-stop]");
    await note("stopped", await phoneShows(hand, "that Live Delay is off", s => s.time === "Off" && s.context === "Live Delay is not on the TV now.", 8000));
    await tv.waitForSelector("[data-rf-start-delay]:not(:disabled)", { timeout: 8000 });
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
