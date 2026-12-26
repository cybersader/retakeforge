#!/usr/bin/env bun
// What a coach does without thinking: a double click on Save, quick arrow presses, a mouse that stays where it was,
// and a trim that is trusted as it is shown. Over the real playback state machine and a simulated camera.
// Run one part with `bun scripts/coach-habits-test.mjs save|keys|panel|trim`. COACH_SHOTS_DIR keeps pictures.
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { createSectionRunner, navigate, standalone, waitFor, withBase } from "./lib/browser.mjs";

const shotsDir = process.env.COACH_SHOTS_DIR || "";
if (shotsDir) mkdirSync(shotsDir, { recursive: true });
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));

/** Like `waitFor`, but the error names what never came and shows what was on the screen. */
async function until(page, what, predicate, timeout = 8000, ...args) {
  try { return await waitFor(page, predicate, timeout, ...args); }
  catch {
    const seen = await page.evaluate(() => document.querySelector("main")?.innerText.slice(0, 400)).catch(() => "");
    throw new Error(`Waited ${timeout} ms for ${what}. On screen: ${seen}`);
  }
}

function stage(page, base) {
  const snap = async name => { if (shotsDir) await page.screenshot({ path: join(shotsDir, `${name}.png`) }); };
  const live = () => until(page, "Live Delay", () => document.querySelector(".lb-badge")?.textContent?.includes("Live Delay"), 15_000);
  const saveReady = () => until(page, "a Save button that works", () => {
    const save = document.querySelector("[data-range-save], .lb-save");
    return /\d/.test(save?.textContent ?? "") && !save.disabled && save.getAttribute("aria-disabled") !== "true";
  });
  const fixture = (name, ...args) => page.evaluate((n, a) => window.__RF_CAPTURE_FIXTURE__[n](...a), name, args);
  const clips = () => page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.getLog().filter(e => e.category === "save.committed").map(e => e.detail));
  const hidden = () => page.evaluate(() => document.querySelector(".lb-panel")?.hasAttribute("data-hidden"));
  const hiddenIs = (want, timeout = 8000) => until(page, want ? "a hidden panel" : "a panel on screen",
    w => document.querySelector(".lb-panel")?.hasAttribute("data-hidden") === w, timeout, want);
  const center = async selector => {
    const at = await page.evaluate(s => { const r = document.querySelector(s)?.getBoundingClientRect(); return r && { x: Math.round(r.left + r.width / 2), y: Math.round(r.top + r.height / 2) }; }, selector);
    if (!at) throw new Error(`${selector} is not on screen`);
    return at;
  };
  const range = () => page.evaluate(() => {
    const strip = document.querySelector(".lb-range");
    return { state: strip?.dataset.state, ms: Number(strip?.dataset.endMs) - Number(strip?.dataset.startMs), start: Number(strip?.dataset.startMs), end: Number(strip?.dataset.endMs),
      badge: document.querySelector(".lb-badge")?.textContent ?? document.querySelector(".rf-capture-slate")?.innerText, save: document.querySelector(".lb-save")?.textContent };
  });
  async function open(width = 1920, height = 1080, query = "") {
    await page.setViewport({ width, height });
    await navigate(page, `${base}/?fixture=capture&chrome=0&state=live&history=55&surface=room_tv&startView=ring${query}`);
    await live();
    await page.mouse.move(400, 200); await page.mouse.move(420, 210);
    await hiddenIs(false); await saveReady();
  }
  return { snap, live, saveReady, fixture, clips, hidden, hiddenIs, center, range, open };
}

export async function coachSaveTest(page, base) {
  const { results, run } = createSectionRunner(page, "coach-save");
  const s = stage(page, base);
  const settled = () => sleep(900);

  for (const [name, query] of [["withTheStrip", ""], ["withThePlainBar", "&adjust=off"]]) {
    await run(`aDoubleClickMakesOneClip_${name}`, async () => {
      await s.open(1920, 1080, query);
      await s.fixture("setSaveDelay", 20); // As fast as the real library, so the first clip is done before the second click.
      const at = await s.center(".lb-save"), seen = [];
      const presses = async (...gaps) => {
        const before = (await s.clips()).length;
        await page.mouse.move(at.x, at.y);
        for (const gap of gaps) { await page.mouse.down(); await page.mouse.up(); await sleep(gap); }
        await settled(); seen.push((await s.clips()).length - before);
      };
      await presses(100, 0); await presses(200, 0); await presses(400, 0);
      await presses(60, 60, 60, 60, 60, 60, 60, 60, 60, 60, 60, 60, 60, 0); // Longer than one double click in total.
      const receipt = await page.evaluate(() => document.querySelector(".rf-save-receipt")?.textContent);
      await presses(1000, 0);
      return { PASS: seen.join() === "1,1,1,1,2" && !!receipt?.startsWith("Saved clip"), seen, receipt };
    });
  }

  await run("theSaveKeyAndOkCountTheSame", async () => {
    await s.open(1280, 720);
    await s.fixture("setSaveDelay", 20);
    const seen = [];
    const count = async press => { const before = (await s.clips()).length; await press(); await settled(); seen.push((await s.clips()).length - before); };
    await count(async () => { await page.keyboard.press("s"); await sleep(120); await page.keyboard.press("s"); });
    // A remote that sends a held key as separate presses.
    await count(async () => { for (let i = 0; i < 30; i++) { await page.keyboard.press("s"); await sleep(33); } });
    await page.keyboard.press("ArrowDown"); await s.saveReady();
    await count(async () => { await page.keyboard.press("Enter"); await sleep(120); await page.keyboard.press("Enter"); });
    await s.live();
    await count(async () => { await page.keyboard.press("s"); await sleep(1000); await page.keyboard.press("s"); });
    return { PASS: seen.join() === "1,1,1,2", seen };
  });

  await run("aSaveDuringAnotherSaveIsNotLost", async () => {
    await s.open();
    await s.fixture("setSaveDelay", 1500);
    // Everything the message in the corner says, together with how many clips are really on the disk.
    await page.evaluate(() => {
      window.__seen = [];
      window.__news = setInterval(() => {
        const text = document.querySelector(".rf-save-receipt")?.textContent;
        const clips = window.__RF_CAPTURE_FIXTURE__.getLog().filter(e => e.category === "save.committed").length;
        if (window.__seen.at(-1)?.text !== text) window.__seen.push({ text, clips });
      }, 5);
    });
    await page.keyboard.press("s"); await sleep(250);
    await page.keyboard.press("j"); // Ten seconds back, while the first clip is still being written.
    await until(page, "Look-Back", () => document.querySelector(".lb-badge")?.textContent.includes("Look-Back"));
    await sleep(300); await page.keyboard.press("s");
    await until(page, "the second clip", () => window.__RF_CAPTURE_FIXTURE__.getLog().filter(e => e.category === "save.committed").length === 2, 7000);
    const from = (await s.clips()).map(c => Number(c.match(/from=(\d+)/)[1]));
    await sleep(100); const news = await page.evaluate(() => { clearInterval(window.__news); return window.__seen; });
    const early = news.filter(n => n.clips < 2 && n.text?.startsWith("Saved clip"));
    return { PASS: from[0] - from[1] >= 7000 && !early.length && news.some(n => n.text === "One clip is saved. The next one is still being saved.") &&
      news.at(-1).text?.startsWith("Saved clip"), from, news };
  });

  await run("aSaveFromAHiddenPanelSurvivesLookBack", async () => {
    const seen = [];
    await s.open(1280, 720);
    await s.fixture("setSaveDelay", 100);
    for (const last of [0, 60, 120, 200]) {
      await page.mouse.move(640, 300); await s.hiddenIs(true, 14_000); await sleep(1000);
      const before = (await s.clips()).length;
      // With the panel hidden, Replay has to ask about the buffer first. This answer comes when Look-Back is open.
      await s.fixture("holdReply", "replay_bounds");
      await page.keyboard.press("s"); await sleep(50); await page.keyboard.press("ArrowUp"); await sleep(250);
      await page.keyboard.press("ArrowLeft"); await sleep(last); await page.keyboard.press("s");
      await sleep(700); await s.fixture("releaseReply"); await sleep(1800);
      seen.push({ last, clips: (await s.clips()).slice(before), news: await page.evaluate(() => document.querySelector(".rf-save-receipt")?.textContent) });
      await page.keyboard.press("Escape"); await s.live(); await sleep(300); await page.keyboard.press("Escape");
    }
    return { PASS: seen.every(x => x.clips.length === 2 && !x.news?.includes("not saved")), seen };
  });

  await run("aRefusedSaveCanBePressedAgainAtOnce", async () => {
    await s.open();
    await s.fixture("setSaveMode", "rolled_off");
    const at = await s.center(".lb-save");
    await page.mouse.click(at.x, at.y);
    await until(page, "the refusal", () => document.querySelector(".rf-save-receipt")?.textContent.includes("Nothing was saved"));
    await s.fixture("setSaveMode", "ok"); await page.mouse.click(at.x, at.y);
    await until(page, "the clip", () => window.__RF_CAPTURE_FIXTURE__.getLog().some(e => e.category === "save.committed"), 3000);
    return { PASS: true };
  });

  await run("aDoubleOkInLookBackStaysThere", async () => {
    await s.open(1280, 720);
    await s.fixture("setSaveDelay", 20);
    for (const key of ["ArrowUp", "ArrowLeft"]) { await page.keyboard.press(key); await sleep(400); }
    await page.keyboard.press("ArrowDown"); await s.saveReady();
    await page.keyboard.press("Enter"); await sleep(200); await page.keyboard.press("Enter"); await sleep(900);
    const after = await s.range(), clips = (await s.clips()).length;
    await page.keyboard.press("Enter"); await s.live();
    return { PASS: after.badge.includes("Look-Back") && clips === 1, after, clips };
  });

  await run("holdingOkOnSaveStaysInLookBack", async () => {
    const seen = [];
    for (const flagged of [true, false]) {
      await s.open(1280, 720);
      await s.fixture("setSaveDelay", 20);
      for (const key of ["ArrowUp", "ArrowLeft"]) { await page.keyboard.press(key); await sleep(400); }
      await page.keyboard.press("ArrowDown"); await s.saveReady();
      // Desktops wait 660 ms before a held key repeats. Some remotes send every repeat as a press of its own.
      const pulse = () => flagged ? page.keyboard.down("Enter") : page.keyboard.press("Enter");
      await pulse(); await sleep(660);
      for (let i = 0; i < 30; i++) { await pulse(); await sleep(30); }
      if (flagged) await page.keyboard.up("Enter");
      await sleep(400);
      const now = await s.range(), clips = (await s.clips()).length;
      await sleep(400); await page.keyboard.press("Enter"); await s.live();
      seen.push({ flagged, badge: now.badge, clips });
    }
    return { PASS: seen.every(x => x.badge.includes("Look-Back") && x.clips === 1), seen };
  });

  await run("thePlainBarTakesASecondSaveWhileItSaves", async () => {
    await s.open(1280, 720, "&adjust=off");
    await s.fixture("setSaveDelay", 3500);
    await sleep(1000); // An OK in the first second of a screen is ignored.
    await page.focus(".lb-save"); await page.keyboard.press("Enter"); await sleep(1800); // Another second of video by then.
    const focused = await page.evaluate(() => document.activeElement?.matches(".lb-save") && document.activeElement.textContent.trim() === "Saving...");
    await page.keyboard.press("Enter");
    await until(page, "the second clip", () => window.__RF_CAPTURE_FIXTURE__.getLog().filter(e => e.category === "save.committed").length === 2, 7000);
    return { PASS: focused, focused };
  });

  await run("anotherPartIsAlwaysAnotherSave", async () => {
    await s.open();
    await s.fixture("setSaveDelay", 20);
    // Everything after the first Save runs in the page, so that all of it fits into the time of one double click.
    const took = await page.evaluate(async () => {
      const key = k => (document.activeElement ?? document.body).dispatchEvent(new KeyboardEvent("keydown", { key: k, code: k === "s" ? "KeyS" : k, bubbles: true, cancelable: true }));
      const committed = () => window.__RF_CAPTURE_FIXTURE__.getLog().filter(e => e.category === "save.committed").length;
      const from = performance.now();
      const wait = async (what, done) => {
        while (!done()) { if (performance.now() - from > 5000) throw new Error(`Waited for ${what}`); await new Promise(r => setTimeout(r, 5)); }
      };
      key("s"); await wait("the first clip", () => committed() === 1 && document.querySelector(".rf-save-receipt")?.textContent.startsWith("Saved"));
      key("ArrowUp"); key("ArrowLeft");
      await wait("Look-Back", () => document.querySelector(".lb-badge")?.textContent.includes("Look-Back"));
      key("s"); const pressed = performance.now() - from;
      await wait("the second clip", () => committed() === 2);
      return pressed;
    });
    const clips = await s.clips(), chosen = await s.range();
    return { PASS: took < 700 && clips.length === 2 && clips[1].includes(`${chosen.ms}ms from=${chosen.start}`), took, clips, chosen };
  });

  return { PASS: Object.values(results).every(r => r.PASS), results };
}

export async function coachKeysTest(page, base) {
  const { results, run } = createSectionRunner(page, "coach-keys");
  const s = stage(page, base);

  await run("quickArrowsEndInLookBackWithThePart", async () => {
    await s.open();
    const seen = [];
    // A busy computer needs a while for each piece of video, also for one that the next key press no longer needs.
    for (const [mediaMs, gap] of [[0, 60], [90, 0], [90, 60], [120, 60], [90, 120], [120, 120], [90, 250], [120, 250]]) {
      await s.fixture("setMediaTime", mediaMs);
      await page.keyboard.press("ArrowUp"); await s.saveReady();
      const before = await s.range(); await sleep(gap);
      for (let i = 0; i < 2; i++) { await page.keyboard.press("ArrowLeft"); await sleep(gap); }
      const watched = await page.evaluate(async () => {
        const badges = new Set(), from = performance.now();
        while (performance.now() - from < 1800) {
          badges.add(document.querySelector(".lb-badge-mode")?.textContent ?? document.querySelector(".rf-capture-slate")?.innerText ?? "nothing");
          await new Promise(resolve => setTimeout(resolve, 15));
        }
        return [...badges];
      });
      const after = await s.range();
      seen.push({ mediaMs, gap, longer: after.ms - before.ms, state: after.state, watched });
      if (seen.length === 3) await s.snap("quick-arrows-1920x1080");
      if (after.badge.includes("Look-Back")) await page.keyboard.press("Escape");
      await s.live();
      await sleep(600); await page.keyboard.press("Escape"); await s.hiddenIs(true); await sleep(400);
    }
    const good = seen.filter(x => x.longer === 2000 && x.state === "chosen" && x.watched.at(-1) === "Look-Back" && x.watched.every(b => b === "Live Delay" || b === "Look-Back"));
    return { PASS: good.length === seen.length, good: good.length, of: seen.length, seen };
  });
  return { PASS: Object.values(results).every(r => r.PASS), results };
}

export async function coachPanelTest(page, base) {
  const { results, run } = createSectionRunner(page, "coach-panel");
  const s = stage(page, base);
  const back = async () => { await page.mouse.move(500, 250); await page.mouse.move(520, 260); await s.hiddenIs(false); await s.saveReady(); };

  await run("aRestingMouseDoesNotKeepThePanel", async () => {
    const seen = [];
    for (const [width, height] of [[1920, 1080], [1280, 720]]) for (const part of [".lb-range-tip", ".lb-range-strip", "[data-range-save]", ".lb-play"]) {
      if (!seen.length || seen.at(-1).width !== width) await s.open(width, height); else await back();
      const at = await s.center(part), from = Date.now();
      await page.mouse.move(at.x, at.y);
      if (part === "[data-range-save]") await s.snap(`panel-under-the-mouse-${width}x${height}`);
      await s.hiddenIs(true, 5000);
      const ms = Date.now() - from;
      await sleep(700); // The browser reports a movement when the page changes under a mouse. That is not a person.
      const stays = await s.hidden();
      if (part === "[data-range-save]") await s.snap(`panel-gone-${width}x${height}`);
      await page.mouse.move(at.x + 3, at.y);
      await s.hiddenIs(false, 1000);
      seen.push({ width, part, ms, stays });
    }
    return { PASS: seen.every(x => x.stays && x.ms > 2000 && x.ms < 4000), seen };
  });

  await run("theNextClickDoesWhatTheMouseLiesOn", async () => {
    await s.open();
    const save = await s.center("[data-range-save]");
    await page.mouse.move(save.x, save.y); await s.hiddenIs(true);
    await page.mouse.down(); await page.mouse.up(); await sleep(900);
    const saved = { clips: (await s.clips()).length, hidden: await s.hidden() };
    // Not on a button: the click only brings the panel back.
    const tip = await s.center(".lb-range-tip");
    await page.mouse.move(tip.x, tip.y); await s.hiddenIs(true);
    await page.mouse.down(); await page.mouse.up(); await s.hiddenIs(false, 1000);
    const plain = { ...await s.range(), clips: (await s.clips()).length };
    return { PASS: saved.clips === 1 && !saved.hidden && plain.clips === 1 && plain.badge.includes("Live Delay"), saved, plain };
  });

  for (const [name, query] of [["withTheStrip", ""], ["withThePlainBar", "&adjust=off"]]) {
    await run(`aClickUnderAHiddenPanelFollowsTheUsualRules_${name}`, async () => {
      await s.open(1280, 720, query);
      await s.fixture("setSaveDelay", 20);
      const seen = {}, save = await s.center(".lb-save");
      const rest = async () => { await page.mouse.move(save.x, save.y); await s.hiddenIs(true); };
      const count = async (what, act) => {
        const before = (await s.clips()).length; await act(); await sleep(800); seen[what] = (await s.clips()).length - before;
      };
      await rest(); await count("still", async () => { await page.mouse.down(); await sleep(60); await page.mouse.up(); });
      await rest(); await count("tremor", async () => { await page.mouse.down(); await page.mouse.move(save.x + 3, save.y + 2); await page.mouse.up(); });
      await page.mouse.move(save.x - 1, save.y);
      await rest(); await count("draggedAway", async () => { await page.mouse.down(); await page.mouse.move(640, 300, { steps: 4 }); await page.mouse.up(); });
      await rest(); await count("rightButton", () => page.mouse.click(save.x, save.y, { button: "right" }));
      // Onto empty video, a click that hides the panel, and another one.
      await rest(); await count("movedAway", async () => {
        await page.mouse.move(640, 300); await page.mouse.move(650, 310); await sleep(100);
        await page.mouse.click(650, 310); await s.hiddenIs(true, 1000); await sleep(500); await page.mouse.click(650, 310);
      });
      return { PASS: JSON.stringify(seen) === '{"still":1,"tremor":1,"draggedAway":0,"rightButton":0,"movedAway":0}', seen };
    });
  }

  await run("aPanelHiddenUnderTheMouseIsHiddenForEveryoneElse", async () => {
    await s.open(1280, 720);
    const save = await s.center("[data-range-save]");
    const rest = async () => { await page.mouse.move(save.x - 2, save.y); await page.mouse.move(save.x, save.y); await s.hiddenIs(true); };
    const inPanel = () => page.evaluate(() => !!document.activeElement?.closest(".lb-panel"));
    await rest();
    const spoken = await page.evaluate(() => {
      const panel = document.querySelector(".lb-panel"), style = getComputedStyle(panel);
      return panel.getAttribute("aria-hidden") !== "true" && style.visibility !== "hidden";
    });
    await page.keyboard.press("Tab"); const tab = await inPanel();
    await rest(); await page.keyboard.press("Escape"); await sleep(200);
    const menu = await page.evaluate(() => !!document.querySelector("[data-rf-live-menu]"));
    await page.keyboard.press("Escape"); await sleep(200);
    await rest(); await page.keyboard.press("ArrowUp"); await sleep(200);
    const up = await page.evaluate(() => document.activeElement?.getAttribute("aria-label"));
    return { PASS: !spoken && !tab && menu && up === "Start of the clip", spoken, tab, menu, up };
  });

  await run("aFingerNeverPressesAButtonThatIsGone", async () => {
    await s.open(1280, 720);
    const save = await s.center("[data-range-save]"), rate = await s.center(".lb-rates button");
    await page.touchscreen.tap(rate.x, rate.y); await s.hiddenIs(true);
    await page.touchscreen.tap(save.x, save.y); await sleep(700);
    const first = (await s.clips()).length, hidden = await s.hidden();
    await page.touchscreen.tap(save.x, save.y); await sleep(700);
    return { PASS: first === 0 && !hidden && (await s.clips()).length === 1, first, hidden };
  });

  await run("theMouseMayLeaveDuringASlowSave", async () => {
    await s.open();
    await s.fixture("setSaveDelay", 4500);
    const save = await s.center("[data-range-save]");
    await page.mouse.click(save.x, save.y); await page.mouse.move(700, 400); await sleep(3600);
    const during = await s.hidden();
    await until(page, "the clip", () => document.querySelector(".rf-save-receipt")?.textContent.startsWith("Saved"));
    await s.hiddenIs(true, 5000);
    return { PASS: !during, during };
  });

  await run("aClickOnThePlainBarDoesNotKeepItOpen", async () => {
    await s.open(1280, 720, "&adjust=off");
    for (const button of [".lb-live", ".lb-rates button"]) {
      const at = await s.center(button);
      await page.mouse.click(at.x, at.y); await s.hiddenIs(true, 5000);
      await page.mouse.move(300, 200); await page.mouse.move(320, 210); await s.hiddenIs(false);
    }
    return { PASS: true };
  });

  await run("itStaysWhileThereIsSomethingToDo", async () => {
    await s.open(1280, 720);
    // While a Save is being settled, and a moment longer to read how it ended.
    await s.fixture("setSaveDelay", 4500);
    const save = await s.center("[data-range-save]");
    await page.mouse.click(save.x, save.y); await sleep(4000);
    const saving = await s.hidden();
    await until(page, "the clip", () => document.querySelector(".rf-save-receipt")?.textContent.startsWith("Saved"));
    const saved = await s.hidden();
    await s.hiddenIs(true, 5000);
    // While an edge is held, and while a part is chosen but not saved.
    await back();
    const edge = await s.center(".lb-range-start");
    await page.mouse.move(edge.x, edge.y); await page.mouse.down(); await page.mouse.move(edge.x - 60, edge.y, { steps: 4 });
    await sleep(3800); const held = { hidden: await s.hidden(), ...await s.range() };
    await page.mouse.up(); await sleep(3800);
    const chosen = { hidden: await s.hidden(), ...await s.range() };
    return { PASS: !saving && !saved && !held.hidden && held.state === "dragging" && !chosen.hidden && chosen.state === "chosen", saving, saved, held, chosen };
  });

  return { PASS: Object.values(results).every(r => r.PASS), results };
}

export async function coachTrimTest(page, base) {
  const { results, run } = createSectionRunner(page, "coach-trim");
  const snap = async name => { if (shotsDir) await page.screenshot({ path: join(shotsDir, `${name}.png`) }); };
  /** Everything a person can read or see about the trim. */
  const shown = () => page.evaluate(() => {
    const handle = name => document.querySelector(`button[aria-label="Trim ${name} handle"]`);
    const bar = handle("In").closest(".space-y-2"), numbers = bar.querySelector(".rf-num.flex");
    return { length: numbers.children[0].textContent.trim(), times: numbers.querySelector(".text-trim")?.textContent.trim() ?? "", in: handle("In").style.left, out: handle("Out").style.left,
      steps: [...bar.querySelectorAll('button[aria-label^="Move "]')].map(b => b.getAttribute("aria-label")), text: bar.innerText };
  });
  const press = async label => {
    if (!await page.evaluate(l => { const b = [...document.querySelectorAll("button")].find(b => !b.disabled && (b.textContent.trim() === l || b.getAttribute("aria-label")?.startsWith(l))); b?.click(); return !!b; }, label)) throw new Error(`No button ${label}`);
  };
  async function open(take, gop, width = 1920, height = 1080) {
    await page.setViewport({ width, height });
    await navigate(page, `${base}/?fixture=library&gop=${gop}`);
    await until(page, "the saved clips", id => !!document.querySelector(`button[data-take-id="${id}"]`), 10_000, take);
    if (!await page.evaluate(() => !!document.querySelector('button[aria-label="Trim In handle"]'))) {
      await page.click(`button[data-take-id="${take}"]`);
      await until(page, "the Forge button", () => [...document.querySelectorAll("button")].some(b => b.textContent.trim() === "Forge"));
      await press("Forge");
    }
    await until(page, "the film strip", () => document.querySelectorAll("[data-strip-gop]").length > 3 && !!document.querySelector('button[aria-label="Trim In handle"]'), 10_000);
  }
  const saveKeepsIt = async () => {
    const before = await shown();
    // With long steps an edge can have nowhere else to go. Then nothing has changed and there is nothing to save.
    if (!await page.evaluate(() => [...document.querySelectorAll("button")].some(b => b.textContent.trim() === "Save trim"))) return { same: true, unchanged: true, before, after: before };
    await press("Save trim");
    await until(page, "Trim saved", () => document.body.innerText.includes("Trim saved."));
    const after = await shown();
    return { same: before.length === after.length && before.times === after.times && before.in === after.in && before.out === after.out, before, after };
  };
  const CLIP = "66666666666666666666666666666666"; // 7.2 seconds, not trimmed.

  await run("whatIsShownIsWhatIsSaved", async () => {
    const cases = [];
    for (const gop of [1000, 2000, 500]) {
      await open(CLIP, gop);
      await press("Move In later"); if (gop === 1000) await snap("trim-before-saving-1920x1080");
      cases.push({ gop, edge: "in", ...await saveKeepsIt() });
      if (gop === 1000) await snap("trim-after-saving-1920x1080");
      await press("Move Out earlier"); cases.push({ gop, edge: "out", ...await saveKeepsIt() });
      // Drag both handles to places between two possible positions.
      for (const [name, by] of [["In", 0.23], ["Out", -0.19]]) {
        const box = await page.evaluate(n => { const h = document.querySelector(`button[aria-label="Trim ${n} handle"]`), r = h.getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2, width: h.parentElement.clientWidth }; }, name);
        await page.mouse.move(box.x, box.y); await page.mouse.down(); await page.mouse.move(box.x + by * box.width, box.y, { steps: 5 }); await page.mouse.up();
        cases.push({ gop, edge: `drag ${name}`, ...await saveKeepsIt() });
      }
    }
    return { PASS: cases.filter(c => !c.unchanged).length >= 10 && cases.every(c => c.same && !/keyframe|GOP|snap/i.test(c.before.text)), cases: cases.map(c => c.same ? { gop: c.gop, edge: c.edge, times: c.after.times, length: c.after.length } : c) };
  });

  await run("theStepButtonsSayHowFarTheyGo", async () => {
    const seen = [];
    for (const gop of [1000, 500]) {
      await open(CLIP, gop, 1280, 720);
      const before = await shown();
      await press("Move In later");
      seen.push({ gop, label: before.steps[1], times: (await shown()).times });
      if (gop === 1000) await snap("trim-steps-1280x720");
      await press("Move In earlier");
      const whole = await shown(), unsaved = await page.evaluate(() => [...document.querySelectorAll("button")].some(b => b.textContent.trim() === "Save trim"));
      seen.push({ whole: whole.length, unsaved });
    }
    return { PASS: seen[0].label === "Move In later by 1 second" && seen[0].times.startsWith("0:01.0") && seen[2].label === "Move In later by 0.5 seconds" && seen[2].times.startsWith("0:00.5") &&
      seen.every(s => !s.whole || (s.whole === "Full clip, 7.2 s" && !s.unsaved)), seen };
  });

  return { PASS: Object.values(results).every(r => r.PASS), results };
}

const parts = { save: coachSaveTest, keys: coachKeysTest, panel: coachPanelTest, trim: coachTrimTest };
if (import.meta.main) await withBase(async base => {
  process.env.BASE = base;
  await standalone(parts[process.argv[2]] ?? coachSaveTest);
});
