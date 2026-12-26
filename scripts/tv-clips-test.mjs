#!/usr/bin/env bun
// Saved clips on a computer whose only screen is a TV: closed, allowed, turned off while open, and a second screen.
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { createSectionRunner, navigate, standalone, waitFor, withBase } from "./lib/browser.mjs";

const shotsDir = process.env.TV_CLIPS_SHOTS_DIR || "";
if (shotsDir) mkdirSync(shotsDir, { recursive: true });

export async function tvClipsTest(page, base) {
  const { results, run } = createSectionRunner(page, "tv-clips-test");
  const NOTE = "[data-rf-tv-clips-note]", OPEN = "[data-rf-tv-clips-open]", LIBRARY = "button[data-take-id]";
  const act = (name, ...args) => page.evaluate((n, a) => window.__RF_CAPTURE_FIXTURE__[n](...a), name, args);
  const snap = async name => {
    if (!shotsDir) return;
    for (const [width, height] of [[1280, 720], [1920, 1080]]) {
      await page.setViewport({ width, height });
      await new Promise(done => setTimeout(done, 250));
      await page.screenshot({ path: join(shotsDir, `${name}-${height}.png`) });
    }
    await page.setViewport({ width: 1280, height: 720 });
  };
  /** A limit that says what is missing. */
  const until = (what, check, ms = 5_000, ...args) => waitFor(page, check, ms, ...args)
    .catch(() => { throw new Error(`Did not happen within ${ms} ms: ${what}`); });
  const shown = (selector, ms) => until(`${selector} is shown`, s => !!document.querySelector(s), ms, selector);
  const gone = (selector, ms) => until(`${selector} is gone`, s => !document.querySelector(s), ms, selector);
  const reviewShown = () => until("Review saved clips is offered", () =>
    [...document.querySelectorAll("button")].some(b => !b.disabled && /^Review saved clips/.test(b.textContent.trim())));
  const openReview = async () => {
    await reviewShown();
    await page.evaluate(() => [...document.querySelectorAll("button")].find(b => /^Review saved clips/.test(b.textContent.trim())).click());
    await shown(LIBRARY);
  };
  /** Anything that belongs to a clip, or counts them. */
  const leaks = () => page.evaluate(library => {
    const text = document.body.innerText;
    return { clips: document.querySelectorAll(library).length, review: text.includes("Review saved clips"), count: /\(\d+\)|\d+ clips?/.test(text),
      images: document.querySelectorAll("img").length };
  }, LIBRARY);
  const clean = l => l.clips === 0 && !l.review && !l.count && l.images === 0;
  const focused = () => page.evaluate(() => document.activeElement?.getAttribute("data-rf-tv-clips-choice") ??
    (document.activeElement?.hasAttribute("data-rf-tv-clips-open") ? "note" : document.activeElement?.tagName));
  /** A person sees a new screen before pressing OK. Within the first second OK does nothing. */
  const pressOk = async () => { await new Promise(done => setTimeout(done, 1_100)); await page.keyboard.press("Enter"); };
  const start = async (query = "&onlyScreen=tv") => {
    await page.setViewport({ width: 1280, height: 720 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&startView=ring&preview=off${query}`);
    await until("the simulator", () => Boolean(window.__RF_CAPTURE_FIXTURE__));
  };
  const allow = async () => { await act("setTvClips", true); await openReview(); };

  await run("closedUntilAllowedWithKeysOnly", async () => {
    await start();
    await shown(NOTE);
    const before = await leaks();
    const fits = await page.evaluate(s => { const r = document.querySelector(s).getBoundingClientRect(); return r.top >= 0 && r.bottom <= innerHeight; }, NOTE);
    await snap("01-closed");
    // Enter on the focused button is all a remote needs. A second press must not turn the setting on.
    await page.focus(OPEN);
    await pressOk();
    await until("the settings open on the choice that is set", () => document.activeElement?.getAttribute("data-rf-tv-clips-choice") === "off");
    await page.keyboard.press("Enter");
    await new Promise(done => setTimeout(done, 300));
    const stillOff = await page.evaluate(() => document.querySelector('[data-rf-tv-clips-choice="off"]').getAttribute("aria-pressed") === "true");
    await snap("02-setting-off");
    await page.keyboard.press("Escape");
    await gone("dialog[open]");
    const back = await focused();
    await pressOk();
    await shown("dialog[open]");
    await page.focus('[data-rf-tv-clips-choice="on"]');
    await pressOk();
    await until("the setting is on", () => document.querySelector('[data-rf-tv-clips-choice="on"]')?.getAttribute("aria-pressed") === "true");
    const dialogStays = await page.evaluate(() => !!document.querySelector("dialog[open]"));
    await snap("03-setting-on");
    await page.keyboard.press("Escape");
    await gone(NOTE);
    await reviewShown();
    await snap("04-allowed");
    await openReview();
    await snap("05-clips-open");
    return { PASS: clean(before) && fits && stillOff && back === "note" && dialogStays, before, fits, stillOff, back, dialogStays };
  });

  await run("turnedOffWhileOpen", async () => {
    await start();
    await shown(NOTE);
    await allow();
    await act("setTvClips", false);
    await gone(LIBRARY, 2_000);
    await shown(NOTE);
    const after = await leaks();
    const alerts = await page.evaluate(() => document.body.innerText.includes("Review closed."));
    // It stays closed.
    await new Promise(done => setTimeout(done, 1_500));
    const later = await leaks();
    return { PASS: clean(after) && clean(later) && !alerts, after, later, alerts };
  });

  await run("aSecondScreenClosesTheClips", async () => {
    await start();
    await shown(NOTE);
    await allow();
    await act("setOnlyTv", false);
    await gone(LIBRARY, 2_000);
    const text = await page.evaluate(() => document.body.innerText);
    await snap("06-second-screen");
    // Now it is an ordinary computer with two screens, and nobody has to press anything to go on.
    await reviewShown();
    return { PASS: text.includes("Review closed.") && !text.includes("a TV is the only screen") };
  });

  await run("aMirroredTvIgnoresTheSetting", async () => {
    await start();
    await shown(NOTE);
    await allow();
    await act("setSurface", "room_tv", { remount: false });
    await gone(LIBRARY, 2_000);
    await new Promise(done => setTimeout(done, 1_500));
    const after = await leaks();
    const settings = await page.evaluate(() => !!document.querySelector("[data-rf-tv-clips-note], [data-rf-more-trigger]"));
    return { PASS: clean(after) && !settings, after, settings };
  });

  await run("aSettingThatCannotBeStoredSaysSo", async () => {
    await start();
    await shown(NOTE);
    await page.click(OPEN);
    await shown("dialog[open]");
    await act("failTvClips");
    await page.click('[data-rf-tv-clips-choice="on"]');
    await shown('[data-rf-tv-clips] [role="alert"]');
    const seen = await page.evaluate(() => { const r = document.querySelector('[data-rf-tv-clips] [role="alert"]').getBoundingClientRect(); return r.bottom <= innerHeight; });
    await snap("07-not-stored");
    const on = await page.evaluate(() => document.querySelector('[data-rf-tv-clips-choice="on"]').getAttribute("aria-pressed"));
    return { PASS: on === "false" && seen && clean(await leaks()), on };
  });

  await run("aSlowComputerKeepsTheSettingsOpen", async () => {
    await start();
    await shown(NOTE);
    await act("setScreenCheckDelay", 300);
    await page.focus(OPEN);
    await pressOk();
    await shown("dialog[open]");
    await page.evaluate(() => {
      window.__closed = 0;
      new MutationObserver(() => { if (!document.querySelector("dialog[open]")) window.__closed++; }).observe(document.body, { childList: true, subtree: true });
    });
    await page.focus('[data-rf-tv-clips-choice="on"]');
    await pressOk();
    await new Promise(done => setTimeout(done, 4_000));
    const closed = await page.evaluate(() => window.__closed);
    if (!closed) await page.keyboard.press("Escape");
    await reviewShown();
    // The button stays while the screen is asked again and again, so a remote does not lose its place.
    await page.evaluate(() => {
      const button = [...document.querySelectorAll("button")].find(b => /^Review saved clips/.test(b.textContent.trim()));
      button.focus();
      window.__button = button;
    });
    await new Promise(done => setTimeout(done, 2_500));
    const kept = await page.evaluate(() => document.activeElement === window.__button);
    return { PASS: closed === 0 && kept, closed, kept };
  });

  for (const [name, change] of [["aSecondScreen", ["setOnlyTv", false]], ["turningItOff", ["setTvClips", false]]]) {
    await run(`${name}ClosesRemoteSharing`, async () => {
      await start();
      await shown(NOTE);
      await act("setTvClips", true);
      await reviewShown();
      await page.click("[data-rf-more-trigger]");
      await shown("[data-rf-remote-share-trigger]");
      await page.click("[data-rf-remote-share-trigger]");
      await shown("[data-rf-remote-share-sheet]");
      await new Promise(done => setTimeout(done, 700));
      const open = await page.evaluate(() => !!document.querySelector("[data-rf-remote-share-sheet]"));
      await act(...change);
      await gone("[data-rf-remote-share-sheet]", 2_000);
      return { PASS: open, open };
    });
  }

  await run("aSecondScreenWhileIdleLocksNothing", async () => {
    await start();
    await shown(NOTE);
    await allow();
    await page.evaluate(() => [...document.querySelectorAll("button")].find(b => b.textContent.includes("Back to camera")).click());
    await reviewShown();
    await page.evaluate(() => {
      window.__gone = 0;
      new MutationObserver(() => { if (!document.querySelector("[data-rf-more-trigger]")) window.__gone++; }).observe(document.body, { childList: true, subtree: true });
    });
    await act("setOnlyTv", false);
    await new Promise(done => setTimeout(done, 2_500));
    const gone = await page.evaluate(() => window.__gone);
    return { PASS: gone === 0, gone };
  });

  await run("closingTheLidLeavesOnlyTheTv", async () => {
    await start("&state=setup");
    await page.evaluate(() => localStorage.setItem("rf.delay.adjustOnTv", "off"));
    await start("&state=live");
    const controls = async (what, wanted) => {
      for (let i = 0; i < 20; i++) {
        await page.mouse.move(400 + i * 7, 300);
        if (await page.evaluate(w => [...document.querySelectorAll(".lb button")].some(b => b.textContent.trim() === "Frames") === w, wanted)) return;
        await new Promise(done => setTimeout(done, 150));
      }
      throw new Error(`Did not happen: ${what}`);
    };
    await until("Live Delay", () => document.querySelector(".lb-badge")?.textContent.includes("Live Delay 12s"), 15_000);
    await controls("the strip on a private screen", false);
    await act("setOnlyTv", true);
    await controls("Frames instead of the strip on the TV", true);
    await page.evaluate(() => localStorage.removeItem("rf.delay.adjustOnTv"));
    return { PASS: true };
  });

  await run("theOtherToolsStayOnATv", async () => {
    await start();
    await shown(NOTE);
    await page.click("[data-rf-more-trigger]");
    await shown("[data-rf-pair-phone-trigger]");
    const items = await page.evaluate(() => [...document.querySelectorAll(".rf-cap-more-item")].map(b => b.innerText.split("\n")[0].trim()));
    await snap("08-more-menu");
    const wanted = ["Start delay settings", "Pair phone", "Report last 60s issue", "Remote sharing", "Updates"];
    return { PASS: wanted.every(w => items.includes(w)), items };
  });

  await run("savingWorksWhileTheClipsAreClosed", async () => {
    await start("&onlyScreen=tv&state=save");
    await until("Saved clip after the write", () => document.querySelector(".rf-save-receipt")?.textContent?.includes("Saved clip"), 20_000);
    const saved = (await act("getLog")).filter(e => e.category === "save.committed").length;
    const button = await page.evaluate(() => !!document.querySelector("[data-rf-saved-clips]"));
    await snap("09-saved");
    return { PASS: saved === 1 && !button, saved, button };
  });

  await run("anOrdinaryComputerSeesNothingNew", async () => {
    await start("");
    await reviewShown();
    const note = await page.evaluate(s => !!document.querySelector(s), NOTE);
    return { PASS: !note, note };
  });

  return { PASS: Object.values(results).every(r => r.PASS), results };
}

if (import.meta.main) await withBase(async base => {
  process.env.BASE = base;
  await standalone(tvClipsTest);
});
