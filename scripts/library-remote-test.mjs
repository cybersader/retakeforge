#!/usr/bin/env bun
// The saved clips with only the arrows, OK and Back of a TV remote, and a clip on the whole screen.
// `bun scripts/library-remote-test.mjs [grid|watch|safety|layers]`, with RF_SHOTS for pictures.
import { mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { createSectionRunner, navigate, standalone, waitFor } from "./lib/browser.mjs";

const clip = readFileSync(new URL("./fixtures/saved-clip.mp4", import.meta.url)).toString("base64");
const shots = process.env.RF_SHOTS;
const pause = ms => new Promise(done => setTimeout(done, ms));
/** An OK that follows a change of the screen is held back for one second. */
const HOLD = 1050;

function tools(page, base) {
  const press = key => page.keyboard.press(key);
  const state = () => page.evaluate(() => {
    const now = document.activeElement;
    const box = now?.getBoundingClientRect();
    const full = document.querySelector("[data-rf-full-screen]");
    const video = document.querySelector("video");
    const scroller = document.querySelector(".rf-clip-scroll")?.getBoundingClientRect();
    return {
      on: now?.dataset?.takeId ? now.querySelector("strong").textContent.trim() : now === document.body ? "nothing" : now?.classList.contains("rf-full-stage") ? "picture" : now?.textContent.trim(),
      id: now?.dataset?.takeId,
      ring: now ? parseFloat(getComputedStyle(now).outlineWidth) * (getComputedStyle(now).outlineStyle === "none" ? 0 : 1) : 0,
      visible: !scroller || !now?.dataset?.takeId || (box.top >= scroller.top - 1 && box.bottom <= scroller.bottom + 1),
      behind: !!now?.closest("[inert]"),
      full: !!full,
      controls: full?.dataset.controls,
      words: full?.innerText.replace(/\s+/g, " ") ?? "",
      message: document.querySelector(".rf-full-message")?.textContent ?? "",
      clip: full?.querySelector("strong")?.textContent.replace(/\s+/g, " ").trim() ?? "",
      video: video && { paused: video.paused, rate: video.playbackRate, at: video.currentTime, width: video.getBoundingClientRect().width, height: video.getBoundingClientRect().height },
      dialog: document.querySelector("dialog")?.innerText ?? "",
      text: document.body.innerText,
    };
  });
  const until = (what, check, arg, ms = 5000) => waitFor(page, check, ms, arg).catch(async () => {
    const { text, ...now } = await state();
    throw new Error(`Never happened: ${what}. ${JSON.stringify(now)} ${text.slice(0, 300)}`);
  });
  const focusOn = name => until(`focus on ${name}`, n => {
    const now = document.activeElement;
    return (now?.dataset?.takeId ? now.querySelector("strong").textContent : now?.textContent)?.trim() === n;
  }, name);
  const fullScreen = (open = true) => until(`full screen ${open ? "opens" : "closes"}`, o => !!document.querySelector("[data-rf-full-screen]") === o, open);
  const showing = name => until(`${name} on the whole screen`, n => document.querySelector("[data-rf-full-screen] strong")?.textContent.startsWith(n), name);
  const snap = async name => {
    if (!shots) return;
    mkdirSync(shots, { recursive: true });
    for (const [width, height] of [[1920, 1080], [1280, 720]]) {
      await page.setViewport({ width, height });
      await pause(250);
      await page.screenshot({ path: join(shots, `${name}-${width}.png`) });
    }
  };
  /** Opens the page the way a remote does, with OK on the screen before it. */
  const open = async (params = "") => {
    await page.setViewport({ width: 1280, height: 720 });
    await page.mouse.move(1, 1);
    await navigate(page, `${base}/?fixture=library${params}`);
    await until("the library is ready", () => document.querySelector("header button"));
    await page.evaluate(() => [...document.querySelectorAll("button")].find(b => b.textContent.trim() === "Back to camera").click());
    await until("the way back in", () => [...document.querySelectorAll("button")].some(b => b.textContent.trim() === "Reopen Library"));
    await page.evaluate(() => document.querySelector("button").focus());
    await press("Enter");
    await until("the page for the remote", () => document.querySelector("[data-couch] .rf-couch-top"));
  };
  const openClip = async (params = "") => {
    await open(params);
    await focusOn("Clip 4");
    await pause(HOLD);
    await press("Enter");
    await fullScreen();
    await showing("Clip 4");
  };
  const realClip = () => page.evaluateOnNewDocument(data => { window.__RF_LIBRARY_CLIP__ = data; }, clip);
  const plays = () => until("the video plays", () => { const v = document.querySelector("video"); return v && !v.paused && v.currentTime > 0.05 && v.videoWidth > 0; });
  const returned = () => until("the camera", () => document.body.innerText.includes("Returned from Library"));
  const click = label => page.evaluate(l => [...document.querySelectorAll("button")].find(b => !b.disabled && b.textContent.trim() === l).click(), label);
  return { press, state, until, focusOn, fullScreen, showing, snap, open, openClip, realClip, plays, returned, click };
}
const done = results => ({ PASS: Object.values(results).every(r => r.PASS), results });

export async function libraryRemoteGridTest(page, base) {
  const { results, run } = createSectionRunner(page, "library-remote-grid");
  const { press, state, until, focusOn, fullScreen, snap, open, returned, click } = tools(page, base);

  await run("theNewestClipIsChosenAndArrowsCrossTheDays", async () => {
    await open();
    await focusOn("Clip 4");
    const first = await state();
    await pause(550); await snap("1-grid");
    await page.setViewport({ width: 1280, height: 720 });
    const path = [];
    for (const key of ["ArrowRight", "ArrowRight", "ArrowRight", "ArrowLeft", "ArrowDown", "ArrowDown", "ArrowUp"]) {
      await press(key);
      const now = await state();
      path.push(`${now.on}${now.visible && now.ring >= 3 ? "" : " (not visible)"}`);
    }
    // Clips 4, 3 and 2 are from today and clip 1 alone is from yesterday. The third column stays the third column.
    const expected = ["Clip 3", "Clip 2", "Clip 1", "Clip 2", "Clip 1", "Clip 1", "Clip 2"];
    return { PASS: path.join() === expected.join() && first.ring >= 3 && first.text.includes("The arrows choose") &&
      !(await state()).text.includes("The arrows choose"), path };
  });

  await run("theTopButtonsAndTheWayBack", async () => {
    await open();
    await focusOn("Clip 4");
    await press("ArrowRight");
    await press("ArrowUp");
    await focusOn("Play all");
    await snap("2-top");
    await press("ArrowRight");
    await focusOn("Back to camera");
    await press("ArrowDown");
    await focusOn("Clip 3");
    await press("ArrowUp");
    await press("ArrowRight");
    await pause(HOLD);
    await press("Enter");
    await returned();
    return { PASS: true };
  });

  for (const key of ["Escape", "Backspace", "BrowserBack"]) await run(`backGoesToTheCamera_${key}`, async () => {
    await open();
    await focusOn("Clip 4");
    if (key === "BrowserBack") await page.evaluate(() => document.activeElement.dispatchEvent(new KeyboardEvent("keydown", { key: "BrowserBack", bubbles: true, cancelable: true })));
    else await press(key);
    await returned();
    return { PASS: true };
  });

  await run("shortRowsKeepTheColumnAndAHeldKeyStops", async () => {
    await open("&clips=200");
    await focusOn("Clip 200");
    await press("ArrowRight");
    await press("ArrowRight");
    await press("ArrowDown"); // One clip in this row.
    const short = (await state()).on;
    await press("ArrowDown");
    const wide = (await state()).on; // The third clip of the next day.
    // Held down, as a remote repeats it.
    const timing = await page.evaluate(async () => {
      let slowest = 0;
      const start = performance.now();
      for (let i = 0; i < 90; i++) {
        const before = performance.now();
        document.activeElement.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", repeat: i > 0, bubbles: true, cancelable: true }));
        document.activeElement.getBoundingClientRect();
        slowest = Math.max(slowest, performance.now() - before);
        await new Promise(requestAnimationFrame);
      }
      return { slowest, average: (performance.now() - start) / 90 };
    });
    const last = await state();
    // More clips than the memory for pictures holds. Loading must come to an end.
    const loads = () => page.evaluate(() => window.__RF_LIBRARY_FIXTURE__.pictures());
    let before = -1, quiet = false;
    for (let i = 0; i < 10 && !quiet; i++) { await pause(400); const now = await loads(); quiet = now === before; before = now; }
    await snap("3-many");
    await page.setViewport({ width: 1280, height: 720 });
    await page.evaluate(() => {
      for (let i = 0; i < 90; i++) document.activeElement.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", repeat: true, bubbles: true, cancelable: true }));
    });
    const top = await state();
    return { PASS: short === "Clip 197" && wide === "Clip 194" && /^Clip [123]$/.test(last.on) && last.visible && top.id && top.visible && timing.slowest < 100 && quiet,
      short, wide, last: last.on, top: top.on, timing, quiet, loads: before };
  });

  await run("oneClipAndNoClips", async () => {
    await open("&clips=1");
    await focusOn("Clip 1");
    for (const key of ["ArrowRight", "ArrowDown", "ArrowLeft"]) await press(key);
    const one = await state();
    await pause(HOLD);
    await press("Enter");
    await fullScreen();
    await press("ArrowRight");
    const only = (await state()).message;
    await open("&clips=0");
    await until("the empty page", () => document.body.innerText.includes("No saved clips yet."));
    await focusOn("Back to camera");
    await snap("4-empty");
    await pause(HOLD);
    await press("Enter");
    await returned();
    return { PASS: one.on === "Clip 1" && only === "This is the only clip.", one: one.on, only };
  });

  await run("anEmptyListCannotTeachHowToChooseAClip", async () => {
    const empty = "OK or Back goes to the camera.", choose = "The arrows choose a clip", all = "OK shows all clips.";
    for (const key of ["Enter", "Escape"]) {
      await open("&stored=1&clips=0"); await focusOn("Back to camera"); await pause(HOLD);
      if (!(await state()).text.includes(empty)) throw Error("The empty list lost its way back");
      await press(key); await returned();
    }
    await open("&stored=1"); await focusOn("Clip 4");
    const first = (await state()).text.includes(choose);
    async function filterToNothing() {
      await page.mouse.move(300, 300); await page.mouse.move(320, 320);
      const search = 'input[role="searchbox"]';
      await page.type(search, "missing clip");
      await until("no matches", () => !document.querySelector("button[data-take-id]"));
      await page.$eval(search, el => el.blur()); await press("ArrowDown");
      await focusOn("Show all clips"); await pause(HOLD);
      if (!(await state()).text.includes(all)) throw Error("The filter lost its way back");
      await press("Enter"); await focusOn("Clip 4");
    }
    await filterToNothing();
    const restored = (await state()).text.includes(choose);
    await pause(600); await press("ArrowRight"); await focusOn("Clip 3");
    await open("&stored=1"); await focusOn("Clip 4");
    const remembered = !(await state()).text.includes(choose);
    await filterToNothing();
    await open("&stored=1&clips=0"); await focusOn("Back to camera");
    return { PASS: first && restored && remembered && (await state()).text.includes(empty), first, restored, remembered };
  });

  await run("theMouseBringsItsPageBack", async () => {
    await open();
    await focusOn("Clip 4");
    await page.mouse.move(300, 300);
    await page.mouse.move(320, 320);
    await until("the page for the mouse", () => !document.querySelector("[data-couch]") && document.querySelector('input[role="searchbox"]').offsetParent);
    const none = await state();
    await page.click('input[role="searchbox"]');
    await page.keyboard.type("Clip 33");
    await press("ArrowLeft");
    await press("Backspace"); // Deletes the first 3.
    const typed = await page.$eval('input[role="searchbox"]', el => el.value);
    await press("Enter");
    const stayed = await state();
    await until("one clip", () => document.querySelectorAll("button[data-take-id]").length === 1);
    await page.click("button[data-take-id]");
    await until("the page of the clip", () => document.body.innerText.includes("Forge"));
    const clicked = await state();
    await click("Library");
    await until("the grid again", () => document.querySelector("button[data-take-id]"));
    await press("ArrowDown"); // Only shows where you are.
    await focusOn("Clip 3");
    await press("ArrowUp");
    await focusOn("Show all clips");
    await pause(HOLD);
    await press("Enter");
    await until("all clips", () => document.querySelectorAll("button[data-take-id]").length === 4);
    await focusOn("Clip 3");
    return { PASS: none.on === "nothing" && typed === "Clip 3" && !stayed.full && !clicked.full && clicked.ring === 0, typed, none: none.on };
  });

  await run("theDivingPackIsOn", async () => {
    await open();
    await page.mouse.move(300, 300);
    await page.mouse.move(330, 330);
    await until("the page for the mouse", () => !document.querySelector("[data-couch]"));
    await click("Packs");
    await page.click('input[role="switch"]');
    await until("the pack", () => document.body.innerText.includes("By dive"));
    await click("Packs");
    await click("By dive");
    await press("ArrowDown");
    const order = await page.$$eval("button[data-take-id] strong", all => all.map(el => el.textContent.trim()));
    const path = [(await state()).on];
    for (let i = 1; i < order.length; i++) { await press("ArrowRight"); path.push((await state()).on); }
    await snap("5-diving");
    await pause(HOLD);
    await press("Enter");
    await fullScreen();
    return { PASS: path.length === 4 && path[3] === order[3] && !/Dive note|Export/.test((await state()).words), order, path };
  });

  await run("playAllFillsTheScreen", async () => {
    await open();
    await focusOn("Clip 4");
    await press("ArrowRight");
    await press("ArrowUp");
    await focusOn("Play all");
    await pause(HOLD);
    await press("Enter");
    await fullScreen();
    const now = await state();
    return { PASS: now.clip === "Clip 4, 1 of 4" && now.on === "picture", clip: now.clip };
  });
  return done(results);
}

export async function libraryRemoteWatchTest(page, base) {
  const { results, run } = createSectionRunner(page, "library-remote-watch");
  const { press, state, until, focusOn, fullScreen, showing, snap, openClip, realClip, plays, returned, click } = tools(page, base);
  await realClip();

  await run("watchWithOnlyTheRemote", async () => {
    await openClip("&media=real");
    await plays();
    const picture = await state();
    await snap("6-playing");
    await until("the controls go away", () => document.querySelector("[data-rf-full-screen]").dataset.controls === "hidden", undefined, 7000);
    const clean = await state();
    await snap("7-clean");
    await press("Enter");
    await until("pause", () => document.querySelector("video").paused && document.querySelector(".rf-full-message")?.textContent === "Paused");
    const paused = await state();
    await snap("8-paused");
    await press("Enter");
    await plays();
    await press("ArrowDown");
    await focusOn("1x");
    const buttons = await state();
    await pause(550); await press("ArrowRight");
    await focusOn("0.5x");
    await press("Enter");
    await until("half speed", () => document.querySelector("video").playbackRate === 0.5);
    await snap("9-speed");
    await press("ArrowRight");
    await press("Enter");
    await until("quarter speed", () => document.querySelector("video").playbackRate === 0.25);
    const slow = await state();
    await press("ArrowUp");
    await press("ArrowLeft");
    const newest = (await state()).message;
    await press("ArrowRight");
    await showing("Clip 3, 2 of 4");
    await plays();
    const next = await state();
    await press("Escape");
    await fullScreen(false);
    await focusOn("Clip 3");
    const grid = await state();
    await press("Escape");
    await returned();
    return { PASS: clean.video.width === 1280 && clean.video.height === 720 && clean.on === "picture" && !clean.video.paused &&
      picture.words.includes("Down goes to the buttons") && paused.words.includes("Down goes to the buttons") && !next.words.includes("Down goes to the buttons") &&
      buttons.words.includes("OK chooses") && !slow.words.includes("OK chooses") &&
      paused.message === "Paused" && paused.controls === "shown" && newest === "This is the newest clip." && !slow.video.paused && next.video.rate === 0.25 && grid.ring >= 3,
      clean: clean.video, paused: paused.message, newest, slow: slow.video, next: next.video };
  });

  await run("aHeldArrowChangesOneClip", async () => {
    await openClip("&media=real");
    await page.evaluate(() => {
      for (let i = 0; i < 30; i++) document.activeElement.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", repeat: i > 0, bubbles: true, cancelable: true }));
    });
    await showing("Clip 3");
    await pause(300);
    const held = (await state()).clip;
    await press("ArrowRight"); await press("ArrowRight"); await press("ArrowRight");
    await showing("Clip 1");
    const end = await state();
    return { PASS: held === "Clip 3, 2 of 4" && end.clip === "Clip 1, 4 of 4" && end.message === "This is the oldest clip.", held, end: end.clip, message: end.message };
  });

  await run("clipsGoOnAndTheLastOneSaysSo", async () => {
    await openClip("&media=real");
    await press("ArrowRight"); await press("ArrowRight");
    await showing("Clip 2");
    await plays();
    await page.evaluate(() => { document.querySelector("video").currentTime = 6.9; });
    await showing("Clip 1");
    await plays();
    await page.evaluate(() => { document.querySelector("video").currentTime = 7.2; });
    await until("the end", () => document.querySelector(".rf-full-message")?.textContent === "That was the oldest clip.");
    await snap("10-end");
    await press("Enter");
    await plays();
    await until("the message goes", () => !document.querySelector(".rf-full-message"));
    const again = await state();
    return { PASS: again.video.at < 3 && !again.message, again: again.video };
  });

  await run("theSameVideoOnThePageAndInFullScreen", async () => {
    await openClip("&media=real");
    await plays();
    await page.evaluate(() => {
      window.__video = document.querySelector("video");
      window.__lost = [];
      for (const type of ["emptied", "loadstart", "abort"]) window.__video.addEventListener(type, () => window.__lost.push(type));
    });
    await click("Show the page");
    await fullScreen(false);
    await focusOn("Full screen");
    await snap("11-page");
    const page1 = await state();
    await pause(HOLD);
    await press("Enter");
    await fullScreen();
    const same = await page.evaluate(() => window.__video === document.querySelector("video") && !window.__video.paused && window.__lost.length === 0);
    await press("Escape"); // Back to where it came from.
    await fullScreen(false);
    await focusOn("Full screen");
    await press("Escape");
    await focusOn("Clip 4");
    return { PASS: same && page1.video.width < 1280, same };
  });
  return done(results);
}

/** These sections run as a scenario of their own, so that both stay within the time limit. */
const layers = new Set(["aVeryShortClipPlaysAgainAtOnce", "tabAndEnterKeepThePageOfToday", "anOpenQuestionStaysAndTakesBackFirst",
  "anOpenMenuTakesBackFirstAndNeverStaysBehind", "escapeStopsAnExportThatIsBeingPrepared", "aClosedScreenCanAlwaysBeLeft_mouse",
  "aClosedScreenCanAlwaysBeLeft_remote", "aRightClickWithoutAMenuDoesNotEatEscape", "selectIsOkToo",
  "aBackKeyAfterTheMouseChoosesTheClip", "trimHandlesKeepThePage", "aRestingMouseLeavesTheBarHidden", "theEndIsOnlyShownAtTheEnd", "tabAndTwoEntersKeepThePage"]);
export const libraryRemoteSafetyTest = (page, base) => safety(page, base, "library-remote-safety", name => !layers.has(name));
export const libraryRemoteLayersTest = (page, base) => safety(page, base, "library-remote-layers", name => layers.has(name));

async function safety(page, base, name, wanted) {
  const { results, run: section } = createSectionRunner(page, name);
  const run = async (part, fn) => { if (wanted(part)) await section(part, fn); };
  const { press, state, until, focusOn, fullScreen, showing, snap, open, openClip, realClip, plays, returned, click } = tools(page, base);
  await realClip();

  await run("aDoubleOkDoesNotPause", async () => {
    await open("&media=real");
    await focusOn("Clip 4");
    await press("Enter"); // The page has only just opened.
    const early = (await state()).full;
    await pause(HOLD);
    await press("Enter");
    await press("Enter");
    await page.evaluate(() => { for (let i = 0; i < 20; i++) document.activeElement.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", repeat: true, bubbles: true, cancelable: true })); });
    await fullScreen();
    await plays();
    await pause(300);
    const now = await state();
    await press("Escape");
    await focusOn("Clip 4");
    await press("Enter");
    const after = (await state()).full;
    return { PASS: !early && !now.video.paused && !after, early, after };
  });

  await run("aClipThatCannotBePlayedLetsYouGoOn", async () => {
    await open("&media=real");
    await focusOn("Clip 4");
    await page.evaluate(() => { window.__good = window.__RF_LIBRARY_CLIP__; window.__RF_LIBRARY_CLIP__ = btoa("broken"); });
    await pause(HOLD);
    await press("Enter");
    await until("the message", () => document.querySelector(".rf-full-message")?.textContent === "This clip cannot be played.");
    const broken = await state();
    await snap("12-broken");
    await page.evaluate(() => { window.__RF_LIBRARY_CLIP__ = window.__good; });
    await pause(HOLD);
    await press("Enter");
    await plays();
    await page.evaluate(() => { window.__RF_LIBRARY_FIXTURE__.intercept = r => r.op === "open_media" ? { kind: "rejected", code: "not_found", message: "This Take was not found." } : undefined; });
    await press("ArrowRight");
    await until("the refusal", () => document.querySelector(".rf-full-message")?.textContent === "This Take was not found.");
    await page.evaluate(() => { window.__RF_LIBRARY_FIXTURE__.intercept = undefined; });
    await press("ArrowRight");
    await showing("Clip 2");
    await plays();
    await press("Escape");
    await focusOn("Clip 2");
    return { PASS: broken.controls === "shown" && /OK tries again/.test(broken.words), words: broken.words };
  });

  await run("theFullScreenClosesWithTheRightToSeeIt", async () => {
    await openClip("&media=real");
    await plays();
    await page.evaluate(() => {
      const fixture = window.__RF_LIBRARY_FIXTURE__;
      fixture.intercept = r => r.op === "describe" ? { kind: "blocked", code: "mirrored_display", message: "Shared screen." } : undefined;
      fixture.recheck();
    });
    await until("the closed page", () => document.body.innerText.includes("Shared screen."));
    const left = await page.evaluate(() => document.querySelectorAll("video, img, canvas, [data-rf-full-screen], .rf-full-behind").length);
    await focusOn("Back to camera");
    await snap("13-closed");
    await press("Escape");
    await returned();
    return { PASS: left === 0, left };
  });

  const newest = "44444444444444444444444444444444";
  const toMouse = async () => {
    await page.mouse.move(300, 300);
    await page.mouse.move(330, 330);
    await until("the page for the mouse", () => !document.querySelector("[data-couch]"));
  };
  const title = 'input[aria-label="Clip title"]';
  const edit = async () => {
    await open();
    await page.mouse.move(300, 300);
    await page.mouse.move(330, 330);
    await until("the page for the mouse", () => !document.querySelector("[data-couch]"));
    await page.click("button[data-take-id]");
    await until("the page of the clip", () => document.body.innerText.includes("Forge"));
  };
  await run("unsavedTextIsAskedAboutFirst", async () => {
    await edit();
    await click("Forge"); await click("Details");
    await page.waitForSelector(title);
    await page.type(title, "Mine");
    await click("Full screen");
    await until("the question", () => document.querySelector("dialog")?.open);
    const asked = await state();
    await press("Escape");
    await until("the question closes", () => !document.querySelector("dialog"));
    const kept = await page.$eval(title, el => el.value);
    await page.evaluate(() => document.activeElement.blur());
    await press("Backspace");
    await until("the question for Back", () => document.querySelector("dialog")?.open);
    await focusOn("Stay");
    await snap("14-question");
    await press("ArrowLeft"); await press("ArrowLeft");
    await focusOn("Save and leave");
    await press("Enter"); // Too early.
    const held = !!(await state()).dialog;
    await pause(HOLD);
    await press("Enter");
    await focusOn("Mine");
    return { PASS: asked.dialog.includes("the details") && !asked.full && kept === "Mine" && held, kept, held };
  });

  await run("aVeryShortClipPlaysAgainAtOnce", async () => {
    await open("&media=real&clips=1");
    await focusOn("Clip 1");
    await page.evaluate(id => window.__RF_LIBRARY_FIXTURE__.library.reviewPort.step({ op: "set_trim", take_id: id, expected_revision: "0", trim_start_ms: 0, trim_end_ms: 500 }), newest);
    await press("Escape");
    await returned();
    await page.focus("button");
    await press("Enter");
    await focusOn("Clip 1");
    await pause(HOLD);
    await page.evaluate(() => {
      window.__plays = 0;
      document.addEventListener("play", () => { window.__plays++; }, true);
    });
    await press("Enter");
    await until("the end", () => /OK plays it again/.test(document.querySelector("[data-rf-full-screen]")?.innerText));
    await press("Enter");
    await until("the clip plays again", () => window.__plays === 2, undefined, 1500);
    return { PASS: true };
  });

  await run("tabAndEnterKeepThePageOfToday", async () => {
    await page.setViewport({ width: 1280, height: 720 });
    await navigate(page, `${base}/?fixture=library`);
    await until("the clips", () => document.querySelector("button[data-take-id]"));
    for (let i = 0; i < 30 && !(await state()).id; i++) await press("Tab");
    const card = (await state()).on;
    await press("Enter");
    await until("the page of the clip", () => document.body.innerText.includes("Forge"));
    const opened = await page.evaluate(() => !!document.querySelector("[data-couch], [data-rf-full-screen]"));
    await click("Back to camera");
    await returned();
    await press("Tab");
    await press("Enter");
    await until("the clips again", () => document.querySelector("button[data-take-id]"));
    const again = await page.evaluate(() => !!document.querySelector("[data-couch]"));
    return { PASS: !!card && !opened && !again, card, opened, again };
  });

  const withPack = async () => {
    await open();
    await toMouse();
    await click("Packs");
    await page.click('input[role="switch"]');
    await until("the pack", () => document.body.innerText.includes("By dive"));
    await click("Packs");
  };
  await run("anOpenQuestionStaysAndTakesBackFirst", async () => {
    await withPack();
    await click("Export notes");
    await until("the question about the notes", () => document.querySelector("fieldset input[type=checkbox]"));
    await page.evaluate(() => document.activeElement.blur());
    await press("ArrowDown");
    const seen = await page.evaluate(() => !!document.querySelector("fieldset input[type=checkbox]")?.offsetParent);
    await press("Backspace");
    await until("the question closes", () => !document.querySelector("fieldset input[type=checkbox]"));
    const stayed = await page.evaluate(() => !document.body.innerText.includes("Returned from Library"));
    await press("ArrowDown");
    await until("the page for the remote", () => document.querySelector("[data-couch]") && document.activeElement.dataset.takeId);
    return { PASS: seen && stayed, seen, stayed };
  });

  await run("anOpenMenuTakesBackFirstAndNeverStaysBehind", async () => {
    await open();
    await toMouse();
    const more = '[data-rf-library-more-trigger]', items = "[data-rf-library-report-issue]";
    await page.click(more);
    await page.evaluate(() => document.activeElement.blur());
    await press("ArrowDown");
    const seen = await page.evaluate(sel => !!document.querySelector(sel)?.offsetParent, items);
    await press("Backspace");
    await until("the menu closes", sel => !document.querySelector(sel), items);
    const stayed = await page.evaluate(() => !!document.querySelector("button[data-take-id]"));
    await toMouse();
    await page.click("button[data-take-id]");
    await until("the page of the clip", () => document.body.innerText.includes("Forge"));
    await page.click(more);
    await click("Full screen");
    await fullScreen();
    await press("Escape");
    await fullScreen(false);
    return { PASS: seen && stayed, seen, stayed };
  });

  await run("escapeStopsAnExportThatIsBeingPrepared", async () => {
    await edit();
    await page.evaluate(() => { window.__RF_LIBRARY_FIXTURE__.intercept = r => r.op === "prepare_export" ? new Promise(done => { window.__late = () => done(undefined); }) : undefined; });
    await click("Export");
    await until("preparing", () => window.__late);
    await press("Escape");
    await until("the page is free again", () => [...document.querySelectorAll("button")].some(b => b.textContent.trim() === "Library" && !b.disabled), undefined, 2000);
    const here = await page.evaluate(() => document.body.innerText.includes("Forge"));
    await page.evaluate(() => { window.__RF_LIBRARY_FIXTURE__.intercept = undefined; window.__late(); });
    return { PASS: here };
  });

  const code = 'input[placeholder^="e.g. 105B"]';
  for (const way of ["the mouse", "the remote"]) await run(`aClosedScreenCanAlwaysBeLeft_${way.slice(4)}`, async () => {
    const lose = async () => {
      await page.evaluate(() => {
        const fixture = window.__RF_LIBRARY_FIXTURE__;
        fixture.intercept = r => r.op === "describe" ? { kind: "blocked", code: "mirrored_display", message: "Shared screen." } : undefined;
        fixture.recheck();
      });
      await until("the closed page", () => document.body.innerText.includes("Shared screen."));
    };
    const leave = async () => {
      if (way === "the mouse") await click("Back to camera");
      else await press("Escape");
      await returned();
    };
    await withPack();
    await page.click("button[data-take-id]");
    await until("the page of the clip", () => document.body.innerText.includes("Forge"));
    await click("Dive note");
    await page.waitForSelector(code);
    await page.type(code, "X");
    await lose();
    await leave();
    await page.evaluate(() => { window.__RF_LIBRARY_FIXTURE__.intercept = r => r.op === "list_annotations" ? new Promise(() => {}) : undefined; });
    await click("Reopen Library");
    await until("the offer", () => document.querySelector("dialog")?.innerText.includes("Continue"));
    await click("Continue");
    await until("the offer closes", () => !document.querySelector("dialog"));
    await lose(); // Before the pack has loaded.
    await leave();
    await page.evaluate(() => { window.__RF_LIBRARY_FIXTURE__.intercept = undefined; });
    await click("Reopen Library");
    await until("the offer again", () => document.querySelector("dialog")?.innerText.includes("Continue"));
    await click("Continue");
    await until("the note", sel => document.querySelector(sel)?.value === "105BX", code);
    // An open note would hold the page, and the next section could not load.
    await click("Back to camera");
    await until("the question", () => document.querySelector("dialog")?.open);
    await click("Leave without saving");
    await returned();
    return { PASS: true };
  });

  await run("aRightClickWithoutAMenuDoesNotEatEscape", async () => {
    await open();
    await toMouse();
    await page.click("button[data-take-id]", { button: "right" });
    await press("Escape");
    await returned();
    return { PASS: true };
  });

  await run("aBackKeyAfterTheMouseChoosesTheClip", async () => {
    const back = () => page.evaluate(() => { for (const type of ["keydown", "keyup"]) document.activeElement.dispatchEvent(new KeyboardEvent(type, { key: "GoBack", bubbles: true, cancelable: true })); });
    await edit();
    await click("Next");
    await until("the second clip", () => document.body.innerText.includes("2 of 4"));
    await back();
    await until("the page for the remote", () => document.querySelector("[data-couch]"));
    await focusOn("Clip 3");
    await press("Enter"); // Too early.
    const early = (await state()).full;
    return { PASS: !early, early };
  });

  await run("trimHandlesKeepThePage", async () => {
    await edit();
    await click("Forge");
    await page.focus('[aria-label="Trim In handle"]');
    await press("ArrowRight");
    await until("the trim", () => [...document.querySelectorAll("button")].some(b => b.textContent.trim() === "Save trim"));
    const couch = await page.evaluate(() => !!document.querySelector("[data-couch]"));
    await click("Back to camera");
    await until("the question", () => document.querySelector("dialog")?.open);
    await click("Leave without saving");
    await returned();
    return { PASS: !couch, couch };
  });

  await run("aRestingMouseLeavesTheBarHidden", async () => {
    await openClip("&media=real");
    await page.evaluate(() => window.addEventListener("pointermove", event => { window.__mouse = { screenX: event.screenX, screenY: event.screenY }; }));
    await page.mouse.move(400, 300);
    await page.mouse.move(440, 340);
    await until("the bar hides", () => document.querySelector("[data-rf-full-screen]").dataset.controls === "hidden", undefined, 7000);
    // Browsers report a move without any movement when something below the mouse changes.
    const bar = await page.evaluate(() => {
      window.dispatchEvent(new PointerEvent("pointermove", { ...window.__mouse, pointerType: "mouse", bubbles: true }));
      return new Promise(done => setTimeout(() => done(document.querySelector("[data-rf-full-screen]").dataset.controls), 100));
    });
    await page.mouse.move(520, 400);
    await until("the bar returns", () => document.querySelector("[data-rf-full-screen]").dataset.controls === "shown");
    return { PASS: bar === "hidden", bar };
  });

  await run("theEndIsOnlyShownAtTheEnd", async () => {
    await open("&media=real&clips=1");
    await focusOn("Clip 1");
    await pause(HOLD);
    await press("Enter");
    await fullScreen();
    const ended = () => until("the end", () => document.querySelector(".rf-full-message")?.textContent === "That was the last clip.");
    await plays();
    await page.evaluate(() => { document.querySelector("video").currentTime = 8.2; });
    await ended();
    await click("Show the page");
    await fullScreen(false);
    await page.evaluate(() => { document.querySelector("video").currentTime = 3; });
    await pause(300);
    await click("Full screen");
    await fullScreen();
    const middle = (await state()).message;
    await press("Escape");
    await fullScreen(false);
    await press("Escape");
    await focusOn("Clip 1");
    await page.evaluate(() => { window.__RF_LIBRARY_FIXTURE__.intercept = r => r.op === "open_media" ? new Promise(() => {}) : undefined; });
    await pause(HOLD);
    await press("Enter");
    await fullScreen();
    const reopened = (await state()).message;
    return { PASS: !middle && !reopened, middle, reopened };
  });

  await run("tabAndTwoEntersKeepThePage", async () => {
    await open();
    await toMouse();
    await click("Back to camera");
    await returned();
    await press("Tab");
    await press("Enter");
    await until("the clips", () => document.querySelector("button[data-take-id]"));
    await press("Enter");
    const couch = await page.evaluate(() => !!document.querySelector("[data-couch]"));
    return { PASS: !couch, couch };
  });

  await run("selectIsOkToo", async () => {
    const select = () => page.evaluate(() => { document.activeElement.dispatchEvent(new KeyboardEvent("keydown", { key: "Select", bubbles: true, cancelable: true })); });
    await open();
    await focusOn("Clip 4");
    await page.keyboard.down("Control"); await page.keyboard.down("Shift");
    await press("KeyI");
    await page.keyboard.up("Shift"); await page.keyboard.up("Control");
    await page.waitForSelector("[data-overlay]");
    await press("Escape");
    await until("the report closes", () => !document.querySelector("[data-overlay]"));
    await focusOn("Clip 4");
    await pause(HOLD);
    await select();
    await fullScreen();
    await press("ArrowDown"); await press("ArrowRight");
    await focusOn("0.5x");
    await pause(HOLD);
    await select();
    await until("half speed", () => document.querySelector('[data-speed="0.5"]').getAttribute("aria-pressed") === "true");
    return { PASS: true };
  });

  await run("backWorksAfterEditDetailsInForge", async () => {
    await edit();
    await click("Clip Info");
    await until("the details", () => [...document.querySelectorAll("button")].some(b => /Edit details in Forge/.test(b.textContent)));
    await page.evaluate(() => [...document.querySelectorAll("button")].find(b => /Edit details in Forge/.test(b.textContent)).click());
    await page.waitForSelector(title);
    await page.evaluate(() => history.back());
    await until("the grid after one press", () => document.querySelector("button[data-take-id]"), undefined, 2000);
    return { PASS: true };
  });

  await run("nothingInFullScreenChangesAClip", async () => {
    await openClip();
    await page.evaluate(() => {
      window.__asked = [];
      window.__RF_LIBRARY_FIXTURE__.intercept = r => { window.__asked.push(r.op); };
    });
    for (const key of ["m", "i", "o", "Delete", "Space", "Space"]) await press(key);
    await press("ArrowDown");
    const labels = await page.$$eval(".rf-full-buttons button", all => all.map(el => el.textContent.trim()));
    for (const _ of labels) await press("ArrowRight");
    const last = (await state()).on;
    await pause(300);
    const asked = await page.evaluate(() => window.__asked);
    const writes = asked.filter(op => !["index", "tile", "describe", "list", "open_media", "close_media", "list_meta", "get_meta"].includes(op));
    const behind = (await state()).behind;
    return { PASS: !writes.length && !behind && last === "Show the page" && labels.length === 6, writes, labels, last };
  });
  return done(results);
}

if (import.meta.main) await standalone({ watch: libraryRemoteWatchTest, safety: libraryRemoteSafetyTest, layers: libraryRemoteLayersTest }[process.argv[2]] ?? libraryRemoteGridTest);
