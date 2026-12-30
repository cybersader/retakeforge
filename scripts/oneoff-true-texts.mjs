#!/usr/bin/env bun
// Texts that state a fact have to be true: the address for OBS, the figures on the export page, the button and
// the system that a banner names, and who can receive a shared clip.
import { clickText, createSectionRunner, navigate, openPicker, openProject, standalone, waitFor, withBase } from "./lib/browser.mjs";
import { obsLocalTargetCopy } from "../src/lib/obsPresentation.ts";

const GETTING_READY = "RetakeForge is getting ready for OBS.";
const NO_PORT = "Close such a program, and RetakeForge connects by itself.";

export async function trueTextsTest(page, base) {
  const { results, run } = createSectionRunner(page, "oneoff-true-texts");
  page.setDefaultTimeout(8_000);
  const stats = values => page.evaluate(v => { window.__RF_SIM_STATS__ = v; }, values);
  const guide = '[data-rf-name="First-run welcome"]';
  const read = selector => page.evaluate(s => ({
    text: [...document.querySelectorAll(s)].map(el => el.innerText).join(" ").replace(/\s+/g, " "),
    copies: [...document.querySelectorAll(`${s} [aria-label^="Copy rtmp"]`)].map(b => b.getAttribute("aria-label")),
  }), selector);
  const until = (selector, text) => waitFor(page, (s, t) => [...document.querySelectorAll(s)].some(el => el.innerText.includes(t)), 5_000, selector, text);

  await run("theWelcomeWindowShowsTheRealPort", async () => {
    await page.setViewport({ width: 1280, height: 800 });
    await openPicker(page, base);
    await clickText(page, /setup guide/i);
    await until(guide, "rtmp://localhost:1935/live");
    // Nobody has reported a port yet, so there is nothing to show or to copy.
    await stats({ rtmp_port: 0 });
    await until(guide, GETTING_READY);
    const early = await read(guide);
    // The port changes while the window is open.
    await stats({ rtmp_port: 1937 });
    await until(guide, "rtmp://localhost:1937/live");
    const moved = await read(guide);
    await stats({ rtmp_port: 1935, rtmp_bind_failed: true });
    await until(guide, NO_PORT);
    const failed = await read(guide);
    await stats({ rtmp_port: 1936, rtmp_bind_failed: false });
    await until(guide, "rtmp://localhost:1936/live");
    return { PASS: !moved.text.includes(":1935") && moved.copies.join() === "Copy rtmp://localhost:1937/live" &&
      [early, failed].every(w => !/rtmp:|1935\/live/.test(w.text) && w.copies.length === 0), early, moved, failed };
  });

  await run("theObsMenuNamesNoAddressWithoutAPort", async () => {
    await openProject(page, base);
    await stats({ is_streaming: false, rtmp_port: 1937 });
    await page.click('[title="OBS control"]');
    // The note about the other port sends people to this row, so it is open.
    await until('[role="menu"]', "rtmp://localhost:1937/live");
    await stats({ is_streaming: false, rtmp_port: 0 });
    await until('[role="menu"]', GETTING_READY);
    const early = await read('[role="menu"]');
    await stats({ is_streaming: false, rtmp_bind_failed: true });
    await until('[role="menu"]', NO_PORT);
    const menu = await read('[role="menu"]');
    return { PASS: [early, menu].every(m => !m.text.includes("rtmp://")) && !early.text.includes("1935"), early, menu };
  });

  // The project of the section before stays open, so a reload leads back into it, with nothing recorded.
  const again = async () => {
    await navigate(page, `${base}/?ui=forge&data=sim`);
    await page.waitForSelector('[data-rf-name="Start recording"]');
  };
  const label = () => read('[data-rf-name="Viewport status"]').then(w => w.text.split(" ·")[0].trim());
  const transport = '[data-rf-name="Transport status"]', stopped = '[data-rf-name="Recording stopped"]';
  const shown = selector => page.evaluate(s => !!document.querySelector(s), selector);
  const DISK_FULL = { recording_armed: false, recording_stop: { cause: "disk_full", saved_ms: 9_000 } };

  await run("aFailedSaveIsSaidAtOnce", async () => {
    await again();
    await stats({});
    await page.waitForSelector('[data-rf-name="Start recording"]');
    await page.click('[data-rf-name="Start recording"]');
    await until(transport, "REC");
    const before = { label: await label(), saved: await shown('[data-rf-name="Autosave indicator"]'), note: await shown(stopped) };
    await stats(DISK_FULL);
    await until(stopped, "Recording stopped because the disk is full. Saved up to 0:09. Make room, then press Start Recording.");
    await waitFor(page, () => !document.querySelector('[data-rf-name="Transport status"]') &&
      !document.querySelector('[data-rf-name="Autosave indicator"]') && document.querySelector('[data-rf-name="Start recording"]'), 5_000);
    const after = { label: await label(), text: await page.evaluate(() => document.body.innerText) };
    // It is there in the other modes as well, and only a press takes it away.
    await page.evaluate(() => [...document.querySelectorAll("button")].find(b => b.textContent.trim() === "Export").click());
    await until(stopped, "the disk is full");
    await page.click(`${stopped} [aria-label="Dismiss"]`);
    await waitFor(page, s => !document.querySelector(s), 5_000, stopped);
    // The project of this page still says that it is recording. Without the message, REC must not return.
    await page.evaluate(() => [...document.querySelectorAll("button")].find(b => b.textContent.trim() === "Capture").click());
    await stats({ recording_armed: false });
    await new Promise(done => setTimeout(done, 1_500));
    const dismissed = { label: await label(), rec: await shown(transport), row: await shown('[data-rf-recording="true"]') };
    await stats({});
    return { PASS: before.label === "REC" && before.saved && !before.note && after.label === "LIVE" && !/· recording/.test(after.text) &&
      dismissed.label === "LIVE" && !dismissed.rec && !dismissed.row, before, label: after.label, dismissed };
  });

  await run("aVideoThatDropsOutIsNotAPause", async () => {
    await again();
    const row = () => page.evaluate(() => document.querySelector('[data-rf-name="Take row"]')?.innerText ?? "");
    const undoOff = () => page.evaluate(() => document.querySelector('[data-rf-name="Undo"]').getAttribute("aria-disabled") === "true");
    await page.click('[data-rf-name="Start recording"]');
    await until('[data-rf-name="Take row"]', "REC");
    await stats({ recording_armed: true, is_streaming: false });
    await until('[data-rf-name="No video"]', "Nothing is being recorded.");
    const dropped = await row();
    await stats({ recording_armed: true, is_paused: false });
    const during = await undoOff();
    await stats({ recording_armed: true, is_paused: true });
    await until('[data-rf-name="Take row"]', "PAUSE");
    await waitFor(page, () => document.querySelector('[data-rf-name="Undo"]').getAttribute("aria-disabled") !== "true", 5_000);
    // The project of this page still says "recording". Undo follows the backend.
    await stats({ recording_armed: false });
    await waitFor(page, () => document.querySelector('[data-rf-name="Undo"]').getAttribute("aria-disabled") !== "true", 5_000);
    return { PASS: !/PAUSE|REC/.test(dropped) && during, dropped, during };
  });

  await run("everyRefusedStartIsAnswered", async () => {
    await again();
    const refused = id => ({ recording_armed: false, recording_stop: { id, cause: "disk_full", refused: true } });
    const words = "Recording did not start because the disk is full. Make room, then press Start Recording.";
    for (const id of [1, 2]) {
      await stats(refused(id));
      await until(stopped, words);
      await page.click(`${stopped} [aria-label="Dismiss"]`);
      await waitFor(page, s => !document.querySelector(s), 5_000, stopped);
    }
    await stats(refused(3));
    await until(stopped, words);
    await page.evaluate(s => { document.querySelector(s).dataset.old = "1"; }, stopped);
    await stats(refused(4));
    await waitFor(page, s => document.querySelector(s) && !document.querySelector(s).dataset.old, 5_000, stopped);
    return { PASS: true };
  });

  await run("aLowDiskIsSaidOnce", async () => {
    await again();
    await stats({ recording_space_left_s: 599 });
    await until('[data-rf-name="Low disk space"]', "The disk has room for about 9 more minutes of recording.");
    await waitFor(page, () => !document.querySelector('[data-rf-name="Low disk space"]'), 20_000);
    await stats({ recording_space_left_s: 300 });
    await new Promise(done => setTimeout(done, 2_500));
    return { PASS: !(await shown('[data-rf-name="Low disk space"]')) };
  });

  await run("missingFootageIsSaid", async () => {
    await again();
    const note = '[data-rf-name="Missing footage"]';
    await stats({ takes_missing_footage: 2 });
    await until(note, "Footage of 2 Takes in this project is missing or damaged on the disk.");
    await page.click(`${note} [aria-label="Dismiss"]`);
    await waitFor(page, s => !document.querySelector(s), 5_000, note);
    return { PASS: true };
  });

  await run("nothingIsLiveWithoutVideo", async () => {
    await again();
    await stats({});
    await waitFor(page, () => document.querySelector('[data-rf-name="Viewport status"]')?.innerText.includes("LIVE"), 5_000);
    const ended = { recording_stop: { cause: "stream_ended", saved_ms: 9_000 } };
    await stats({ is_streaming: false, ...ended });
    await until('[data-rf-name="No video"]', "The stream stopped. Start streaming in OBS.");
    const stop = { label: await label(), text: await page.evaluate(() => document.body.innerText), note: await shown(stopped) };
    await stats(ended);
    await until("body", "Video is back. Press Start Recording to go on.");
    const back = { label: await label(), overlay: await shown('[data-rf-name="No video"]'), start: await shown('[data-rf-name="Start recording"]') };
    await stats({});
    return { PASS: stop.label === "NO VIDEO" && !/\bLIVE\b|Resume|Capture paused/.test(stop.text) && !stop.note &&
      back.label === "LIVE" && !back.overlay && back.start, stop: stop.label, back };
  });

  await run("theBannersNameWhatExists", async () => {
    const all = () => page.evaluate(() => document.body.innerText.replace(/\s+/g, " "));
    await stats({ is_streaming: false, rtmp_port: 0 });
    await new Promise(done => setTimeout(done, 2_600));
    const early = await all();
    await stats({ is_streaming: false, rtmp_port: 1937 });
    await until("body", "(1935 was busy)");
    const port = await all(), button = obsLocalTargetCopy(1937).label;
    await stats({ is_streaming: false, rtmp_bind_failed: true });
    await until("body", NO_PORT);
    const busy = await all();
    return { PASS: port.includes(`"${button}"`) && !port.includes('"Point OBS here"') && !/restart|RetakeForge window|quit/i.test(busy) && !/was busy|are all busy/.test(early),
      button, port: port.slice(0, 600), busy: busy.slice(0, 600) };
  });

  const line = '[data-rf-name="Left out"]', spoken = '[data-rf-name="Left out status"]';
  await run("theLeftOutLineMovesNothing", async () => {
    const seen = [];
    for (const [width, height, room] of [[1440, 900, true], [800, 500, false]]) {
      await page.setViewport({ width, height });
      await again();
      const quiet = { is_streaming: true, recording_armed: true, left_out: null };
      await stats(quiet);
      await page.click('[data-rf-name="Start recording"]');
      await until(transport, "REC");
      // Every picture of the page is looked at: where the buttons are, and what stands there.
      await page.evaluate((lineAt, spokenAt) => {
        const log = window.__leftOut = { places: new Set(), texts: [], spoken: [], over: 0, on: true };
        const add = (list, text) => { if (list.at(-1) !== text) list.push(text); };
        const look = () => {
          if (!log.on) return;
          const bar = document.querySelector('[data-module="action-bar"]');
          const buttons = [...bar.querySelectorAll("button")].map(b => b.getBoundingClientRect());
          log.places.add(buttons.map(r => [r.left, r.top, r.width].map(Math.round).join()).join(" "));
          const el = document.querySelector(lineAt);
          const visible = el && getComputedStyle(el).visibility === "visible";
          add(log.texts, visible ? el.textContent : "");
          add(log.spoken, document.querySelector(spokenAt).textContent);
          const at = visible && el.getBoundingClientRect();
          if (at && buttons.some(r => r.left < at.right && r.right > at.left && r.top < at.bottom && r.bottom > at.top)) log.over++;
          requestAnimationFrame(look);
        };
        look();
      }, line, spoken);
      const press = (press, ms, settled) => stats({ ...quiet, left_out: { press, ms, settled } });
      await press(1, 10_000, false);
      await new Promise(done => setTimeout(done, 1_200));
      await press(1, 11_000, true);
      await until(spoken, "Left out: 11 seconds");
      if (room) await page.waitForFunction(s => getComputedStyle(document.querySelector(s)).visibility === "visible", {}, line);
      await press(2, 21_000, false);
      await new Promise(done => setTimeout(done, 1_200));
      await press(2, 22_000, true);
      await until(spoken, "Left out: 22 seconds");
      await waitFor(page, s => !document.querySelector(s).textContent, 8_000, spoken);
      const log = await page.evaluate(() => { const l = window.__leftOut; l.on = false; return { ...l, places: l.places.size }; });
      seen.push({ width, room, ...log });
    }
    const said = ["", "Left out: 11 seconds", "Left out: 22 seconds", ""].join("|");
    return { PASS: seen.every(s => s.places === 1 && s.over === 0 && s.spoken.join("|") === said && s.texts.join("|") === (s.room ? said : "")), seen };
  });

  await run("theReasonForARefusedKeyComesFirst", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await again();
    await stats({ recording_armed: false, left_out: null });
    await new Promise(done => setTimeout(done, 1_200));
    await stats({ recording_armed: false, left_out: { press: 1, ms: 11_000, settled: true } });
    await page.waitForFunction(s => { const el = document.querySelector(s); return el && getComputedStyle(el).visibility === "visible"; }, {}, line);
    await page.keyboard.press("t");
    await until('[data-module="action-bar"]', "Start capture before using this action");
    const hidden = await page.evaluate(s => { const el = document.querySelector(s); return !el || getComputedStyle(el).visibility === "hidden"; }, line);
    return { PASS: hidden };
  });

  await run("rewindWorksAsSoonAsRecordingBegins", async () => {
    await again();
    const rewind = () => page.evaluate(() => {
      const button = [...document.querySelectorAll('[data-module="action-bar"] button')].find(b => b.textContent.includes("Rewind"));
      return !button.disabled;
    });
    // The backend reports once a second. This report is from before the press.
    await stats({ recording_armed: false });
    await new Promise(done => setTimeout(done, 1_200));
    const before = await rewind();
    await page.click('[data-rf-name="Start recording"]');
    const after = await rewind();
    // Later reports count more than the project.
    await new Promise(done => setTimeout(done, 2_600));
    return { PASS: !before && after && !(await rewind()), before, after };
  });

  await run("helpSaysHowItCloses", async () => {
    await again();
    const help = '[data-overlay]';
    await clickText(page, /^Help$/);
    await clickText(page, /Keyboard shortcuts/);
    await until(help, "Esc or click outside to close");
    const menu = await read(help);
    await page.keyboard.press("Escape");
    await waitFor(page, s => !document.querySelector(s), 5_000, help);
    await page.keyboard.down("F1");
    await until(help, "Release ? or F1 to close");
    await page.keyboard.up("F1");
    await waitFor(page, s => !document.querySelector(s), 5_000, help);
    return { PASS: !menu.text.includes("Release") && !menu.text.includes("Label moment") && menu.text.includes("Drop marker") };
  });

  await run("theExportPageInventsNoFigures", async () => {
    await stats({});
    await page.evaluate(() => [...document.querySelectorAll("button")].find(b => b.textContent.trim() === "Export").click());
    await until("body", "MP4");
    const text = await page.evaluate(() => document.body.innerText);
    return { PASS: !/272|\bMB\b|1080p|30\s?fps/i.test(text), found: text.match(/.*(?:272|\bMB\b|1080p|30\s?fps).*/gi) };
  });

  await run("onlyAComputerCanReceive", async () => {
    await navigate(page, `${base}/?fixture=capture&chrome=0&startView=ring`);
    await page.waitForSelector("[data-rf-more-trigger]");
    await page.click("[data-rf-more-trigger]");
    await page.click("[data-rf-remote-share-trigger]");
    const key = '[data-rf-remote-share-panel] input[placeholder*="public key"]';
    await page.waitForSelector(key);
    await page.type(key, "b".repeat(43) + "=");
    await clickText(page, /^start pairing$/i);
    await page.waitForSelector('[data-rf-remote-share-panel] input[placeholder^="Device label"]');
    const examples = await page.evaluate(() => [...document.querySelectorAll("[data-rf-remote-share-panel] [placeholder]")].map(i => i.placeholder));
    return { PASS: examples.length > 3 && !examples.some(text => /phone|tablet/i.test(text)), examples };
  });

  return { PASS: Object.values(results).every(r => r?.PASS), results };
}

if (import.meta.main) await withBase(async base => {
  process.env.BASE = base;
  await standalone(trueTextsTest);
});
