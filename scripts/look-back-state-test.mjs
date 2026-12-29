#!/usr/bin/env bun
// At every moment the badge, the position in the bar, the arrow, the marked part, Save and the picture say the same.
// Each check takes all of them from one painted frame, and what Save really kept from the simulated library.
// LOOK_BACK_STATE_ONLY=name,name runs some. CALM_SHOTS_DIR keeps a picture of the way back to Live.
import { mkdirSync } from "node:fs";
import { createSectionRunner, navigate, standalone, waitFor, withBase } from "./lib/browser.mjs";
import { saveText } from "../src/lib/delaySave.ts";

if (process.env.CALM_SHOTS_DIR) mkdirSync(process.env.CALM_SHOTS_DIR, { recursive: true });
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));

if (import.meta.main) await withBase(async base => {
  process.env.BASE = base;
  await standalone(lookBackStateTest);
});

/** Sections about presses. They run as a scenario of their own, so that both stay within the time limit for one scenario. */
const presses = new Set(["backTakesWaitingPressesBack", "quickPressesEndWhereSlowOnesDo", "quickPressesBeforeLookBackOpensAllCount", "savedClipsWaitForLive"]);
export const lookBackScreenTest = (page, base) => lookBackStateTest(page, base, "look-back-screen", name => !presses.has(name));
export const lookBackPressesTest = (page, base) => lookBackStateTest(page, base, "look-back-presses", name => presses.has(name));

export async function lookBackStateTest(page, base, title = "look-back-state", wanted = () => true) {
  const { results, run: section } = createSectionRunner(page, title);
  const only = process.env.LOOK_BACK_STATE_ONLY?.split(",");
  const run = async (name, fn) => { if (wanted(name) && (!only || only.includes(name))) await section(name, fn); };
  const fixture = (name, ...args) => page.evaluate((n, a) => window.__RF_CAPTURE_FIXTURE__[n](...a), name, args);
  await page.evaluateOnNewDocument(() => {
    // The held picture remembers which moment was drawn into it.
    const draw = CanvasRenderingContext2D.prototype.drawImage;
    CanvasRenderingContext2D.prototype.drawImage = function (from, ...rest) {
      if (from?.dataset?.pts) this.canvas.dataset.pts = from.dataset.pts;
      return draw.call(this, from, ...rest);
    };
    const number = value => value === undefined ? undefined : Number(value);
    window.__look = () => {
      const $ = s => document.querySelector(s), strip = $(".lb-range"), save = $(".lb-save"), held = $(".lb-held");
      const start = number(strip?.dataset.startMs), end = number(strip?.dataset.endMs), view = number(strip?.dataset.viewMs);
      const left = s => parseFloat($(s)?.style.left ?? "NaN"), whole = $(".lb-range-whole");
      // Where a place on the strip lies in the video, worked out from the marked part.
      const at = percent => end + (percent - left(".lb-range-end")) / 100 * view;
      const lamp = $(".lb-badge .lb-lamp"), stage = [...document.querySelectorAll("canvas[data-rf-stage-canvas]")].filter(el => !el.closest("[data-rf-live-host]")).at(-1);
      const holding = !!held && !held.hidden;
      return {
        at: Math.round(performance.now()), badge: $(".lb-badge-mode")?.textContent, delay: $(".lb-badge")?.textContent.includes("12s"),
        green: (!!lamp && !lamp.classList.contains("replay") && !lamp.classList.contains("off")) || $(".lb-live")?.getAttribute("aria-pressed") === "true",
        where: $(".lb-where")?.textContent, arrow: Math.round(left(".lb-range-head") * 10) / 10,
        arrowMs: Math.round(at(left(".lb-range-head"))), newestMs: Math.round(at(100)),
        start, end, marked: !!whole && whole.style.opacity !== "0", save: save?.textContent.trim(),
        saveOff: !save || save.disabled || save.getAttribute("aria-disabled") === "true", pale: !!save && getComputedStyle(save).opacity < 0.99,
        handlesOff: whole?.getAttribute("aria-disabled") === "true", holding, pictureMs: number((holding ? held : stage)?.dataset.pts),
        waiting: $(".rf-capture-slate")?.innerText.trim(), hidden: $(".lb-panel")?.hasAttribute("data-hidden"),
        commits: (window.__RF_CAPTURE_FIXTURE__?.getLog() ?? []).filter(e => e.category === "save.committed").map(e => e.detail),
      };
    };
  });
  const look = () => page.evaluate(() => window.__look());
  const until = (what, test, ms = 6000) => waitFor(page, new Function(`const s = window.__look(); return (${test})(s) && s;`), ms)
    .catch(async () => { throw new Error(`${what} did not come. ${JSON.stringify(await look().catch(() => "no page"))}`); });
  const liveIs = () => until("Live Delay", 's => s.badge === "Live Delay" && s.green && !s.waiting', 15_000);
  const backIs = () => until("Look-Back", 's => s.badge === "Look-Back" && !s.holding');
  const wake = async () => { await page.mouse.move(500, 200); await page.mouse.move(520, 210); };
  const click = selector => page.evaluate(s => document.querySelector(s).click(), selector);
  const rewind = 'button[title="Jump back 10s"]';
  async function open({ width = 1440, height = 900, surface = "room_tv", query = "" } = {}) {
    await page.setViewport({ width, height });
    await navigate(page, `${base}/?fixture=capture&chrome=0&state=live&history=58&surface=${surface}&startView=ring${query}`);
    await liveIs(); await wake();
    await until("a marked part", "s => s.marked && s.end && !s.saveOff && !s.hidden");
    await sleep(500);
  }
  /** Every frame from now until `ms` later, while `act` presses. */
  async function frames(act, ms) {
    await page.evaluate(() => {
      const seen = window.__frames = [];
      const step = () => { seen.push(window.__look()); if (window.__frames === seen) requestAnimationFrame(step); };
      step();
    });
    await act(); await sleep(ms);
    return page.evaluate(() => { const seen = window.__frames; window.__frames = []; return seen; });
  }
  /** What is wrong with one frame, or nothing. */
  function disagreement(s) {
    if (s.waiting || !s.badge) return "no picture";
    if (s.green && s.holding && s.heldFor > 300) return "a held picture under the green lamp";
    if (s.delay !== (s.badge === "Live Delay")) return "the delay is not that of the badge";
    if (s.badge === "Going to Live") return s.where && s.where !== "Loading..." ? "a position on the way to Live" : !s.handlesOff ? "the handles are on" : undefined;
    if (s.saveOff) return "Save is off";
    // The answer about the buffer can come a moment after Live.
    if (!s.marked) return s.unmarkedFor > 400 ? "nothing is marked" : undefined;
    if (![s.start, s.end, s.arrow, s.arrowMs, s.newestMs, s.pictureMs].every(Number.isFinite)) return "a place is unknown";
    if (s.save !== `Save ${(s.end - s.start) / 1000}s`) return "Save does not name the marked part";
    // The buffer grows by whole seconds and is asked four times a second.
    if (Math.abs(s.arrowMs - s.pictureMs) > 1600) return "the arrow is not at the picture";
    if (Math.abs(s.end - s.pictureMs) > 1600) return "the marked part does not end at the picture";
    if (s.badge === "Live Delay") return s.where && s.where !== "Loading..." ? "a position in Live Delay" : s.arrow !== 100 ? "the arrow is not at Now" : undefined;
    const back = Number(/^(\d+) s back$/.exec(s.where)?.[1] ?? NaN);
    if (s.where !== "Loading..." && !(Math.abs(back * 1000 - (s.newestMs - s.pictureMs)) < 1800)) return "the position is not that of the picture";
  }
  function judge(seen) {
    let since, unmarked;
    const wrong = [];
    for (const s of seen) {
      since = s.holding && s.green ? since ?? s.at : undefined; s.heldFor = since === undefined ? 0 : s.at - since;
      unmarked = s.marked ? undefined : unmarked ?? s.at; s.unmarkedFor = unmarked === undefined ? 0 : s.at - unmarked;
      const why = disagreement(s);
      if (why && wrong.at(-1)?.why !== why) wrong.push({ why, s });
    }
    return wrong;
  }

  await run("everyFrameTellsOneStory", async () => {
    await open(); await fixture("setMediaTime", 60);
    const steps = {};
    const step = async (name, act, ms = 1300) => { steps[name] = await frames(act, ms); };
    await step("back", () => click(rewind));
    // Not so far back that the video rolls off, because that ends in Live by itself.
    await step("twice", async () => { for (let i = 0; i < 2; i++) { await click(rewind); await sleep(90); } });
    await step("slow", () => click(".lb-rates button:nth-child(3)"));
    await step("key", () => page.keyboard.press("ArrowRight"));
    await step("live", () => click(".lb-live"), 1800);
    await step("hold a moment", async () => { await wake(); await page.keyboard.press("Space"); });
    const wrong = Object.fromEntries(Object.entries(steps).map(([k, seen]) => [k, judge(seen)]).filter(([, w]) => w.length));
    return { PASS: !Object.keys(wrong).length && steps.key.at(-1).badge === "Look-Back" && steps.live.at(-1).badge === "Live Delay" &&
      steps.live.some(s => s.badge === "Going to Live"), wrong, last: Object.values(steps).map(s => [s.length, s.at(-1).badge, s.at(-1).where]) };
  });

  await run("aStallAfterTheReturnIsNeverHidden", async () => {
    const seen = {};
    for (const what of ["player", "obs"]) {
      if (what === "player") await open();
      else {
        await page.setViewport({ width: 1440, height: 900 });
        await navigate(page, `${base}/?fixture=capture&chrome=0&surface=tv&state=setup&history=55`);
        await waitFor(page, () => !!window.__RF_CAPTURE_FIXTURE__, 8000);
        await fixture("setLegacyDisabled", true);
        await waitFor(page, () => document.activeElement?.textContent.trim().startsWith("Start the delay"), 8000);
        await sleep(1100); await page.keyboard.press("Enter"); await sleep(500); await fixture("advance", 12_000);
        await waitFor(page, () => document.querySelector("[data-rf-play-now]")?.textContent.match(/1[2-5] seconds/), 8000); await page.keyboard.press("Enter"); await sleep(500); await fixture("advance", 18_000);
        await liveIs(); await wake(); await sleep(1000);
      }
      await click(rewind); await backIs(); await sleep(500);
      await click(".lb-live"); await liveIs(); await sleep(1000);
      seen[what] = (await frames(() => what === "player" ? fixture("failPlayer") : fixture("setSignalLost", true), 1500))
        .filter((s, i, all) => !i || s.waiting !== all[i - 1].waiting || s.green !== all[i - 1].green || s.holding !== all[i - 1].holding);
    }
    const stood = seen.player.find(s => s.waiting), lost = seen.obs.find(s => s.waiting?.includes("No video is coming from OBS yet"));
    return { PASS: !!stood && stood.at - seen.player[0].at < 400 && !!lost && lost.at - seen.obs[0].at < 1200 &&
      Object.values(seen).every(all => all.every(s => !s.holding)), seen };
  });

  await run("withoutAKnownPartNothingIsMarked", async () => {
    await open(); await click(rewind); await backIs(); await sleep(700);
    // Live comes back, but the answer about its buffer is late.
    await fixture("holdReply", "replay_bounds");
    await click(".lb-live"); await liveIs(); await sleep(350);
    const early = await look();
    await page.keyboard.press("s"); await sleep(100); await fixture("releaseReply");
    const first = await until("the first clip", "s => s.commits.length === 1");
    const known = await until("the live part", "s => s.marked && s.arrow === 100");
    const from = Number(/from=(\d+)/.exec(first.commits[0])[1]);
    return { PASS: !early.marked && early.start === undefined && early.arrow === 100 && Math.abs(from + 6000 - early.pictureMs) < 1600 && Math.abs(known.end - known.pictureMs) < 1300,
      early, from, known };
  });

  await run("backTakesWaitingPressesBack", async () => {
    const seen = {};
    for (const [name, stall] of [["the switch", false], ["the first picture", true]]) for (const how of ["Escape", "window", "closed window", "nothing"]) {
      await open({ surface: "desk" }); await click(rewind); await backIs(); await sleep(500);
      if (stall) await fixture("setSeekStall", true); else await fixture("holdReply", "return_live");
      await click(".lb-live"); await sleep(stall ? 350 : 120);
      const going = await look();
      await page.keyboard.press("j"); await sleep(50);
      if (how === "Escape") await page.keyboard.press("Escape");
      if (how.endsWith("window")) { await page.keyboard.down("Control"); await page.keyboard.down("Shift"); await page.keyboard.press("KeyI"); await page.keyboard.up("Shift"); await page.keyboard.up("Control"); }
      await sleep(100);
      if (how === "closed window") { await page.keyboard.press("Escape"); await sleep(100); seen.stillOpen ||= await page.evaluate(() => !!document.querySelector("[data-overlay], dialog[open]")); }
      await fixture("setSeekStall", false); await fixture("releaseReply");
      await sleep(1500);
      const after = await look(), menu = await page.evaluate(() => !!document.querySelector("[data-rf-live-menu]"));
      seen[`${name}, ${how}`] = { going: going.badge, after: after.badge, menu };
    }
    const { stillOpen, ...tries } = seen;
    return { PASS: !stillOpen && Object.entries(tries).every(([k, s]) => s.going === "Going to Live" && !s.menu && s.after === (k.endsWith("nothing") ? "Look-Back" : "Live Delay")), seen };
  });

  await run("aSlowWayBackToLiveNeverLocksThePage", async () => {
    // The desktop side needs more than a second for the switch, so the page starts Live Delay again by itself.
    await open(); await page.focus(".lb-range-start"); await page.keyboard.press("ArrowLeft"); await backIs(); await sleep(600);
    await fixture("holdReply", "return_live"); await click(".lb-live"); await sleep(1600);
    const began = performance.now(), alive = await page.evaluate(() => new Promise(done => setTimeout(() => done(true), 50))), ms = Math.round(performance.now() - began);
    await fixture("releaseReply"); const live = await liveIs();
    return { PASS: alive && ms < 1000 && live.badge === "Live Delay", ms };
  });

  await run("goingToLiveChangesNothingElse", async () => {
    await open();
    await page.focus(".lb-range-start"); await page.keyboard.press("ArrowLeft"); await backIs(); await sleep(900);
    await click("[data-range-save]"); const saved = await until("Saved", 's => s.save === "Saved"');
    await fixture("holdReply", "return_live");
    const steps = await frames(async () => {
      await click(".lb-live"); await sleep(150);
      await page.keyboard.press("s");
      const at = await page.$eval(".lb-range-start", el => { const r = el.getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; });
      await page.mouse.move(at.x, at.y); await page.mouse.down(); await page.mouse.move(at.x - 60, at.y); await page.mouse.move(at.x - 90, at.y); await page.mouse.up();
      if (process.env.CALM_SHOTS_DIR) await page.screenshot({ path: `${process.env.CALM_SHOTS_DIR}/going-to-live.png` });
      await fixture("releaseReply");
    }, 1500);
    const going = steps.filter(s => s.badge === "Going to Live"), live = steps.at(-1);
    const wrong = judge(steps.filter(s => s.badge !== "Look-Back"));
    return { PASS: going.length > 5 && going.every(s => s.start === saved.start && s.end === saved.end && s.save === "Saved" && s.saveOff && s.handlesOff && !s.where && !s.green) &&
      live.badge === "Live Delay" && live.save === "Save 6s" && !live.saveOff && live.commits.length === 1 && !wrong.length,
      saved, going: [going[0], going.at(-1)], live, wrong };
  });

  await run("saveOnTheWayToLiveKeepsTheMarkedPart", async () => {
    const tries = [];
    for (const chosen of [false, true]) for (const slow of ["return_live", "first picture"]) {
      await open(); await click(rewind); await backIs(); await sleep(700);
      if (chosen) { await page.focus(".lb-range-start"); await page.keyboard.press("ArrowLeft"); await sleep(900); await backIs(); }
      if (slow === "return_live") await fixture("holdReply", slow); else await fixture("setSeekStall", true);
      await click(".lb-live"); await sleep(slow === "return_live" ? 100 : 350);
      const going = await look();
      await page.keyboard.press("s"); await sleep(100);
      const pressed = await look();
      await fixture("setSeekStall", false); await fixture("releaseReply");
      const saved = await until("a clip", "s => s.commits.length > 0 || s.badge === 'Live Delay' && !s.holding");
      await sleep(1500);
      const { commits } = await look();
      tries.push({ chosen, slow, going, pressed: pressed.save, saved: saved.commits, commits, ok: going.badge === "Going to Live" && !going.saveOff && commits.length === 1 &&
        commits[0].includes(`${going.end - going.start}ms from=${going.start}`) });
    }
    return { PASS: tries.every(t => t.ok), tries };
  });

  await run("quickPressesEndWhereSlowOnesDo", async () => {
    const speed = n => () => click(`.lb-rates button:nth-child(${n})`), key = k => () => page.keyboard.press(k), cases = [];
    const sequences = { "-10s, Pause": [key("j"), key("Space")], "three arrows": [key("ArrowLeft"), key("ArrowLeft"), key("ArrowLeft")],
      // Not with OK: in the first second after a press on Live it is ignored, because it was meant for Live.
      "Pause twice": [() => click(".lb-play"), () => click(".lb-play")], "0.25x, 1x": [speed(3), speed(1)] };
    const now = async () => ({ ...await page.evaluate(() => ({ paused: document.querySelector(".lb-play").getAttribute("aria-label") === "Play",
      speed: document.querySelector('.lb-rates [aria-pressed="true"]').textContent })), badge: (await look()).badge, where: parseInt((await look()).where) });
    for (const [name, presses] of Object.entries(sequences)) {
      const ends = {};
      for (const from of ["slowly", "going to Live", "a hidden bar"]) {
        await open();
        if (from === "going to Live") {
          await click(rewind); await backIs(); await sleep(400);
          await fixture("setSeekStall", true); await click(".lb-live"); await sleep(300);
        } else { await page.mouse.move(700, 200); await until("a hidden bar", "s => s.hidden"); }
        if (from === "a hidden bar") await fixture("holdReply", "replay_bounds");
        for (const press of presses) { await press(); await sleep(from === "slowly" ? 400 : 30); } // Paused, every moment of waiting adds to the position.
        await fixture("setSeekStall", false); await fixture("releaseReply"); await sleep(1500);
        ends[from] = await now();
      }
      const { slowly, ...quick } = ends;
      cases.push({ name, ends, ok: slowly.badge === "Look-Back" && Object.values(quick).every(q => q.badge === slowly.badge && q.paused === slowly.paused && q.speed === slowly.speed &&
        Math.abs(q.where - slowly.where) <= 2) });
    }
    return { PASS: cases.every(c => c.ok), cases };
  });

  await run("aHiddenBarComesUpWithSave", async () => {
    await open(); await page.mouse.move(700, 200); await until("a hidden bar", "s => s.hidden"); await sleep(800);
    await fixture("holdReply", "replay_bounds", true);
    const seen = await frames(async () => { await page.keyboard.press("j"); await sleep(500); await fixture("releaseReply"); }, 1200);
    const shown = seen.filter(s => !s.hidden), pale = shown.filter(s => s.saveOff);
    return { PASS: shown.length > 20 && !pale.length && seen.at(-1).badge === "Look-Back", pale: [pale.length, pale[0]] };
  });

  await run("savedClipsWaitForLive", async () => {
    const seen = {};
    for (const how of ["opens", "Back"]) {
      await open({ surface: "desk" }); await click(rewind); await backIs(); await sleep(500);
      await fixture("setSeekStall", true); await click(".lb-live"); await sleep(400);
      await click("[data-rf-saved-clips]"); await sleep(50);
      if (how === "Back") await page.keyboard.press("Escape");
      await fixture("setSeekStall", false); await sleep(2500);
      seen[how] = await page.evaluate(() => !!document.querySelector("[data-rf-library]"));
    }
    return { PASS: seen.opens && !seen.Back, seen };
  });

  await run("saveWhileCoveredKeepsThePictureOnTheScreen", async () => {
    await open(); await page.mouse.move(700, 200); await until("a hidden bar", "s => s.hidden"); await sleep(1500);
    // Nobody has asked about the buffer yet, so Save only knows the picture.
    const seen = await frames(async () => {
      // Both presses come from the page. Otherwise a slow computer presses Save after the next part is marked.
      await page.evaluate(async () => {
        const press = key => {
          for (const type of ["keydown", "keyup"]) document.activeElement.dispatchEvent(new KeyboardEvent(type, { key, code: `Key${key.toUpperCase()}`, bubbles: true, cancelable: true }));
        };
        press("j");
        const until = performance.now() + 3000;
        while (!window.__look().holding) {
          if (performance.now() > until) throw new Error("The last picture was not held");
          await new Promise(requestAnimationFrame);
        }
        press("s");
      });
    }, 2500);
    const pressed = seen.find(s => s.holding), last = seen.at(-1), from = Number(/from=(\d+)/.exec(last.commits[0])?.[1]);
    return { PASS: last.commits.length === 1 && Math.abs(from + 6000 - pressed.pictureMs) < 1600 && last.badge === "Look-Back" &&
      seen.filter(s => !s.hidden).every(s => !s.saveOff || s.save === "Saving..."), from, pressed, pale: seen.find(s => !s.hidden && s.saveOff && s.save !== "Saving..."), last };
  });

  await run("quickPressesBeforeLookBackOpensAllCount", async () => {
    await open(); await page.mouse.move(700, 200); await until("a hidden bar", "s => s.hidden");
    await fixture("holdReply", "query"); await waitFor(page, () => window.__RF_CAPTURE_FIXTURE__.getState().replyHeld, 4000);
    for (let i = 0; i < 3; i++) { await page.keyboard.press("j"); await sleep(40); }
    await fixture("releaseReply"); await backIs();
    const after = await look();
    return { PASS: /^3[01] s back$/.test(after.where), after };
  });

  await run("messagesFit", async () => {
    const wrong = [];
    for (const width of [390, 901, 1000, 1064, 1065, 1280, 1440, 1920]) {
      await open({ width, height: 800 });
      wrong.push(...await page.evaluate((texts, width) => {
        const tip = document.querySelector(".lb-range-tip"), before = tip.textContent, bad = [];
        const boxes = () => [...document.querySelectorAll(".lb-dock button, .lb-range-strip")].map(el => { const r = el.getBoundingClientRect(); return [r.x, r.y, r.width].join(); }).join();
        tip.textContent = ""; const still = boxes();
        for (const text of texts) {
          tip.textContent = text;
          const range = document.createRange(); range.selectNodeContents(tip);
          const words = range.getBoundingClientRect(), box = tip.getBoundingClientRect(), panel = document.querySelector(".lb-panel").getBoundingClientRect();
          const axis = document.querySelector(".lb-range-axis").getBoundingClientRect();
          if (words.top < box.top - 1 || words.bottom > box.bottom + 1 || words.top < axis.bottom - 1 || words.bottom > panel.bottom || (width > 600 && boxes() !== still)) bad.push([width, text, words.height, box.height]);
        }
        tip.textContent = before;
        return bad;
      }, [...Object.values(saveText).map(t => t.hint), "The oldest video has rolled off, so this clip now starts later.",
        "OK pauses. Up changes the clip, down goes to Save. Back twice opens the menu."], width));
    }
    return { PASS: !wrong.length, wrong };
  });

  await run("aScreenReaderCountsLikeTheMarks", async () => {
    await open();
    await page.focus(".lb-range-start"); await page.keyboard.press("ArrowLeft"); await backIs(); await sleep(2500);
    const seen = await page.evaluate(() => {
      const start = document.querySelector(".lb-range-start"), marks = [...document.querySelectorAll(".lb-range-axis span")];
      const view = Number(document.querySelector(".lb-range").dataset.viewMs) / 1000, mark = marks.find(m => m.textContent === "10 s");
      return { said: parseFloat(start.getAttribute("aria-valuetext")), marks: 10 + (parseFloat(mark.style.left) - parseFloat(start.style.left)) / 100 * view };
    });
    return { PASS: Math.abs(seen.said - seen.marks) < 0.3, seen };
  });

  return { PASS: Object.keys(results).length > 0 && Object.values(results).every(r => r?.PASS), results };
}
