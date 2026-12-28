#!/usr/bin/env bun
// Look-Back stays calm: after every press the last picture stays until the next one is there, no control moves, and
// the bar says how far back the picture is. Every painted frame is looked at, and the place of every control.
// Set CALM_SHOTS_DIR to keep pictures.
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { createSectionRunner, navigate, standalone, waitFor, withBase } from "./lib/browser.mjs";

const shotsDir = process.env.CALM_SHOTS_DIR || "";
if (shotsDir) mkdirSync(shotsDir, { recursive: true });
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));

if (import.meta.main) await withBase(async base => {
  process.env.BASE = base;
  await standalone(calmLookBackTest);
});

export async function calmLookBackTest(page, base) {
  const { results, run } = createSectionRunner(page, "calm-look-back");
  const cdp = await page.createCDPSession();
  const snap = async name => { if (shotsDir) await page.screenshot({ path: join(shotsDir, `${name}.png`) }); };
  const fixture = (name, ...args) => page.evaluate((n, a) => window.__RF_CAPTURE_FIXTURE__[n](...a), name, args);
  const commits = () => page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.getLog().filter(e => e.category === "save.committed").map(e => e.detail));
  const mode = want => waitFor(page, w => document.querySelector(".lb-badge")?.dataset.mode === w && !document.querySelector(".lb-badge .off"), 8000, want);
  const where = () => page.evaluate(() => document.querySelector(".lb-where")?.textContent);
  const secondsBack = text => Number(/^(\d+) s back$/.exec(text ?? "")?.[1] ?? NaN);
  /** Always inside the picture, so a small screen notices it too. */
  const wake = async width => { await page.mouse.move(width / 3, 200); await page.mouse.move(width / 3 + 20, 210); };
  async function open(width, height, query = "") {
    await page.setViewport({ width, height });
    await navigate(page, `${base}/?fixture=capture&chrome=0&state=live&history=58&surface=room_tv&startView=ring${query}`);
    await waitFor(page, () => document.querySelector(".lb-badge")?.textContent.includes("Live Delay"), 15_000);
    await wake(width);
    await waitFor(page, () => /\d/.test(document.querySelector(".lb-save")?.textContent ?? "") && !document.querySelector(".lb-panel").hasAttribute("data-hidden"), 8000);
    await sleep(500);
  }
  /** Do something, and look at the screen until `ms` later. */
  async function watch(act, ms = 1500) {
    const shots = [];
    const onFrame = ({ data, metadata, sessionId }) => { shots.push([metadata.timestamp, data]); void cdp.send("Page.screencastFrameAck", { sessionId }).catch(() => {}); };
    await page.evaluate(() => {
      const names = [".lb-panel", ".lb-dock", ".lb-range", ".lb-range-strip", ".lb-play", ".lb-live", ".lb-save", ".lb-rates", ".lb-where", ".lb-range-axis"];
      const seen = window.__calm = { on: true, moved: {}, texts: [], gone: 0, pale: 0 };
      let first;
      const look = () => {
        const boxes = {};
        for (const name of names) { const el = document.querySelector(name); if (el) { const r = el.getBoundingClientRect(); boxes[name] = [r.x, r.y, r.width, r.height].join(); } }
        document.querySelectorAll(".lb-dock button").forEach((el, i) => { const r = el.getBoundingClientRect(); boxes[`button ${i}`] = [r.x, r.y, r.width, r.height].join(); });
        first ??= boxes;
        for (const name of new Set([...Object.keys(first), ...Object.keys(boxes)])) if (first[name] !== boxes[name]) seen.moved[name] ??= [first[name], boxes[name] ?? "gone"];
        const panel = document.querySelector(".lb-panel"), save = document.querySelector(".lb-save");
        if (!panel || panel.hasAttribute("data-hidden") || document.querySelector(".rf-capture-slate")) seen.gone++;
        // Save is off on the way to Live, and only then.
        if (document.querySelector('.lb-badge[data-mode="going"]')) seen.going = performance.now();
        if (save && getComputedStyle(save).opacity < 0.99 && !(performance.now() - seen.going < 250)) seen.pale++;
        const text = `${document.querySelector(".lb-badge")?.textContent.trim() ?? "no badge"} | ${document.querySelector(".lb-where")?.textContent ?? "no place"}`;
        if (seen.texts.at(-1) !== text) seen.texts.push(text);
        if (seen.on) requestAnimationFrame(look);
      };
      look();
    });
    cdp.on("Page.screencastFrame", onFrame);
    await cdp.send("Page.startScreencast", { format: "jpeg", quality: 60, maxWidth: 480, maxHeight: 270 });
    await sleep(150); await act(); await sleep(ms);
    await cdp.send("Page.stopScreencast"); cdp.off("Page.screencastFrame", onFrame);
    const looked = await page.evaluate(async frames => {
      window.__calm.on = false;
      const canvas = new OffscreenCanvas(160, 90), ctx = canvas.getContext("2d", { willReadFrequently: true });
      const measured = [];
      for (const [at, data] of frames) {
        ctx.drawImage(await createImageBitmap(await (await fetch(`data:image/jpeg;base64,${data}`)).blob()), 0, 0, 160, 90);
        // Without the badge above and the bar below.
        const { data: px } = ctx.getImageData(30, 14, 100, 40);
        let light = 0, detail = 0;
        for (let i = 0; i < px.length; i += 4) { light += px[i + 1]; if (i % 400 < 396) detail += Math.abs(px[i + 1] - px[i + 5]); }
        measured.push({ at, light: light / 4000, detail: detail / 4000 });
      }
      return { ...window.__calm, measured };
    }, shots);
    const [ref] = looked.measured, bad = looked.measured.filter(m => m.light < ref.light * 0.5 || m.detail < ref.detail * 0.5);
    return { frames: looked.measured.length, noPicture: bad.length, moved: looked.moved, gone: looked.gone, pale: looked.pale, texts: looked.texts };
  }
  const calm = w => w.frames > 5 && w.noPicture === 0 && w.gone === 0 && w.pale === 0 && Object.keys(w.moved).length === 0;
  const rewind = 'button[title="Jump back 10s"]', rate = n => `.lb-rates button:nth-child(${n})`;

  for (const [name, width, height, query] of [["withTheStrip", 1440, 900, ""], ["withThePlainBar", 1280, 720, "&adjust=off"], ["onASmallScreen", 390, 844, ""]]) {
    await run(`everyPressChangesThePictureOnce_${name}`, async () => {
      await open(width, height, query);
      // A busy computer needs a while for each piece of video.
      await fixture("setMediaTime", 60);
      await snap(`live-${name}`);
      const seen = {};
      const step = async (key, act, ms) => { seen[key] = await watch(act, ms); seen[key].where = await where(); };
      await step("back", () => page.click(rewind)); await snap(`back-${name}`);
      await step("pause", () => page.click(".lb-play")); await snap(`paused-${name}`);
      await step("play", () => page.click(".lb-play"));
      await step("slow", () => page.click(rate(3)));
      await step("normal", () => page.click(rate(1)));
      await step("arrow", () => page.keyboard.press("ArrowLeft"));
      await step("live", () => page.click(".lb-live"), 2000);
      await wake(width); await sleep(300);
      await step("three", async () => { for (let i = 0; i < 3; i++) { await page.click(rewind); await sleep(90); } }); await snap(`back-31-${name}`);
      await step("liveAgain", () => page.click(".lb-live"), 2000);
      const at = Object.fromEntries(Object.entries(seen).map(([k, v]) => [k, secondsBack(v.where)]));
      const right = at.back >= 10 && at.back <= 12 && at.pause >= at.back + 1 && at.slow > at.play && at.three >= 30 && at.three <= 32 &&
        seen.live.where === "" && seen.liveAgain.where === "";
      return { PASS: Object.values(seen).every(calm) && right, right, notCalm: Object.entries(seen).filter(([, v]) => !calm(v)), at, texts: Object.fromEntries(Object.entries(seen).map(([k, v]) => [k, v.texts])) };
    });
  }

  await run("theStripSaysWhereLiveIsAndKeepsItsScale", async () => {
    await open(1440, 900);
    const read = () => page.evaluate(() => ({ view: Number(document.querySelector(".lb-range").dataset.viewMs), head: parseFloat(document.querySelector(".lb-range-head").style.left),
      marks: [...document.querySelectorAll(".lb-range-axis span")].map(el => [el.textContent, Math.round(parseFloat(el.style.left))]) }));
    const live = await read();
    for (let i = 0; i < 3; i++) { await page.click(rewind); await sleep(90); }
    await sleep(1200);
    const back = await read(), text = await where(), expected = 100 - secondsBack(text) * 1000 / back.view * 100;
    return { PASS: live.head === 100 && live.marks[0].join() === "Now,100" && live.marks.slice(1, 4).map(m => m[0]).join() === "10 s,20 s,30 s" &&
      Math.abs(back.view - live.view) <= 5000 && back.marks[0].join() === "Now,100" && Math.abs(back.head - expected) < 3, live, back, text, expected };
  });

  await run("aLatePictureIsSaidInTheBar", async () => {
    await open(1440, 900);
    await page.click(rewind); await mode("lookback"); await sleep(500);
    await fixture("setSeekStall", true);
    const seen = await watch(() => page.click(rewind), 1080);
    await fixture("setSeekStall", false);
    return { PASS: seen.noPicture === 0 && seen.texts.some(t => t.endsWith("| Loading...")) && !Object.keys(seen.moved).length, seen };
  });

  await run("saveWhileThePictureLoadsKeepsTheMarkedPart", async () => {
    const tries = [];
    for (const from of ["live", "lookback"]) {
      await open(1440, 900);
      if (from === "lookback") { await page.click(rewind); await mode("lookback"); await sleep(700); }
      const pressed = await page.evaluate(selector => {
        document.querySelector(selector).click();
        const { startMs, endMs } = document.querySelector(".lb-range").dataset, held = !document.querySelector(".lb-held").hidden;
        document.querySelector(".lb-save").click();
        return { start: Number(startMs), end: Number(endMs), held };
      }, rewind);
      // From Live, the switch itself waits a moment for its turn, and Live Delay is still running then.
      await waitFor(page, () => window.__RF_CAPTURE_FIXTURE__.getLog().some(e => e.category === "save.committed"), 5000);
      tries.push({ from, pressed, commits: await commits() });
    }
    return { PASS: tries[1].pressed.held && tries.every(t => t.commits.length === 1 && t.commits[0].includes(`${t.pressed.end - t.pressed.start}ms from=${t.pressed.start}`)), tries };
  });

  await run("theDragHintGoesForGood", async () => {
    const tip = () => page.evaluate(() => document.querySelector(".lb-range-tip").textContent);
    const hint = "Drag an edge to change the clip.", away = async () => { await page.mouse.move(700, 300); await sleep(3200); };
    const wake = async () => { await page.mouse.move(600, 300); await page.mouse.move(640, 320); await sleep(300); };
    await open(1440, 900); await sleep(3000); await wake();
    const first = await tip(); await snap("hint");
    const edge = await page.$eval(".lb-range-start", el => { const r = el.getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; });
    const drag = await watch(async () => {
      await page.mouse.move(edge.x, edge.y); await page.mouse.down();
      for (let i = 1; i < 5; i++) { await page.mouse.move(edge.x - i * 15, edge.y); await sleep(40); }
      await page.mouse.up();
    }, 1500);
    await snap("marked");
    const chosen = await tip();
    await page.click(".lb-live"); await mode("live"); await sleep(3300); await wake();
    const learned = await tip();
    // Someone who never drags does not see it for ever either.
    await open(1440, 900);
    let shown = 0;
    for (let i = 0; i < 60; i++) { await page.mouse.move(600 + i % 2 * 9, 300); if (await tip() === hint) shown++; await sleep(250); }
    const later = await tip(); await away(); await wake();
    return { PASS: first === hint && chosen === "" && learned === "" && !Object.keys(drag.moved).length && drag.noPicture === 0 && shown > 10 && shown < 40 && later === "" && await tip() === "",
      first, chosen, learned, shown, later, drag };
  });

  await run("theBadgeSaysHowFarOnlyWhileTheBarIsAway", async () => {
    await open(1440, 900);
    await page.click(rewind); await mode("lookback"); await sleep(400);
    const text = () => page.evaluate(() => document.querySelector(".lb-badge").textContent.trim());
    const withBar = await text();
    await page.mouse.click(700, 300); await sleep(500);
    const alone = await text();
    return { PASS: withBar === "Look-Back" && /^Look-Back \d+ s back$/.test(alone), withBar, alone };
  });

  return { PASS: Object.values(results).every(r => r?.PASS), results };
}
