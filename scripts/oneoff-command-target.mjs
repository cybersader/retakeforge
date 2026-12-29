#!/usr/bin/env bun
// A command acts on the Take that the page names: the one a person opened, else the one that records.
import { createSectionRunner, openProject, standalone, waitFor, withBase } from "./lib/browser.mjs";

export async function commandTargetTest(page, base) {
  const { results, run } = createSectionRunner(page, "oneoff-command-target");
  page.setDefaultTimeout(8_000);
  /** Every Take row: its Segment, its state and whether it records. */
  const rows = () => page.evaluate(() => [...document.querySelectorAll('[data-rf-name="Take row"]')].map(row => ({
    segment: Number(row.closest("[data-seg-id]").getAttribute("data-seg-id")),
    state: row.querySelector("[data-take-state]")?.getAttribute("data-take-state") ?? "recording",
  })));
  const recordsIn = segment => waitFor(page, id => {
    const row = document.querySelector('[data-rf-recording="true"]');
    return row?.closest("[data-seg-id]").getAttribute("data-seg-id") === String(id) &&
      /[1-9]/.test(row.querySelector('[data-rf-name="Take duration"]').textContent);
  }, 12_000, segment);
  const viewer = () => page.evaluate(() => document.querySelector('[data-rf-name="Viewport status"]').innerText.replace(/\s+/g, " "));

  await run("discardWhileTheThirdPartRecords", async () => {
    await page.setViewport({ width: 1440, height: 900 });
    await openProject(page, base);
    await page.click('[data-rf-name="Start recording"]');
    await recordsIn(1);
    for (const part of [2, 3]) {
      await page.keyboard.press("n");
      await recordsIn(part);
    }
    const named = await viewer();
    await page.keyboard.press("x");
    await waitFor(page, () => document.querySelectorAll('[data-take-state="discarded"]').length === 1, 5_000);
    await recordsIn(3);
    const after = await rows();
    // The part so far is out, it says so in its row, and the recording goes on in a new Take.
    return { PASS: named.includes("Segment 3") && JSON.stringify(after) === JSON.stringify([
      { segment: 1, state: "active" }, { segment: 2, state: "active" },
      { segment: 3, state: "discarded" }, { segment: 3, state: "recording" }]), named, after };
  });

  await run("theKeysOfCaptureStayInCapture", async () => {
    const before = JSON.stringify(await rows());
    const tab = label => page.evaluate(text => [...document.querySelectorAll('[data-fr="studio-topbar"] nav button')].find(b => b.innerText.startsWith(text)).click(), label);
    for (const label of ["Cull", "Review", "Export"]) {
      await tab(label);
      for (const key of ["x", "g", "m", "c", "t", "r", "n"]) await page.keyboard.press(key);
    }
    await tab("Capture");
    await waitFor(page, () => document.querySelector('[data-rf-name="Viewport status"]')?.offsetParent, 5_000);
    const after = JSON.stringify(await rows());
    return { PASS: after === before && await page.evaluate(() => document.body.innerText.includes("No markers yet")), before, after };
  });

  await run("aMarkGoesIntoTheRunningTake", async () => {
    const button = () => page.evaluate(() => [...document.querySelectorAll('[data-module="action-bar"] button')]
      .find(b => b.innerText.startsWith("Marker"))?.disabled);
    const enabled = (await button()) === false;
    await page.keyboard.press("m");
    const listed = () => page.evaluate(() => document.querySelectorAll('[data-rf-name="Run marker behavior"], input[aria-label="Marker label"]').length +
      (document.body.innerText.includes("No markers yet") ? 0 : 1));
    await waitFor(page, () => !document.body.innerText.includes("No markers yet"), 5_000);
    const marks = await listed();
    // A key without anything to act on says so where the buttons are.
    await page.keyboard.press("l");
    await waitFor(page, () => document.querySelector('[data-module="action-bar"] [role="status"]')?.innerText.includes("not available yet"), 3_000);
    return { PASS: enabled && marks > 0, enabled, marks };
  });

  await run("anOpenedTakeIsTheTarget", async () => {
    // Segment 2 is only looked at in the list. That opens nothing.
    await page.click('[data-seg-id="2"] [title="Drag to reorder"]');
    const stillRecording = await viewer();
    await page.click('[data-seg-id="1"] [data-rf-name="Play take"]');
    await waitFor(page, () => document.querySelector('[data-rf-name="Viewport status"]').innerText.includes("Segment 1"), 5_000);
    await page.keyboard.press("x");
    await waitFor(page, () => document.querySelector('[data-seg-id="1"] [data-take-state="discarded"]'), 5_000);
    const opened = await rows();
    await page.keyboard.press("g");
    await waitFor(page, () => document.querySelector('[data-seg-id="1"] [data-take-state="active"]'), 5_000);
    await page.keyboard.press("Escape");
    await waitFor(page, () => document.querySelector('[data-rf-name="Viewport status"]').innerText.includes("Segment 3"), 5_000);
    return { PASS: stillRecording.includes("Segment 3") && opened[0].state === "discarded" && opened[1].state === "active", stillRecording, opened };
  });

  await run("anOpenedTakeIsOverAfterAVisitToAnotherPage", async () => {
    const tab = label => page.evaluate(text => [...document.querySelectorAll('[data-fr="studio-topbar"] nav button')].find(b => b.innerText.startsWith(text)).click(), label);
    await page.click('[data-seg-id="1"] [data-rf-name="Play take"]');
    await waitFor(page, () => document.querySelector('[data-rf-name="Viewport status"]').innerText.includes("Segment 1"), 5_000);
    await tab("Export");
    await waitFor(page, () => !document.querySelector('[data-rf-name="Viewport status"]')?.offsetParent, 5_000);
    await tab("Capture");
    await waitFor(page, () => document.querySelector('[data-rf-name="Viewport status"]')?.offsetParent, 5_000);
    const named = await viewer();
    const button = await page.evaluate(() => document.querySelector('[data-seg-id="1"] [data-rf-name="Play take"]').title);
    await page.keyboard.press("x");
    await waitFor(page, () => document.querySelectorAll('[data-seg-id="3"] [data-take-state="discarded"]').length === 2, 5_000);
    const after = await rows();
    return { PASS: named.includes("Segment 3") && button === "Play take" && after[0].state === "active", named, button, after };
  });

  await run("aNoteStaysWithItsTake", async () => {
    const field = 'textarea[aria-label="Take note"]', first = '[data-seg-id="1"] [data-rf-name="Play take"]';
    const note = () => page.evaluate(s => document.querySelector(s)?.value, field);
    await page.click(first);
    await waitFor(page, () => document.querySelector('[data-rf-name="Viewport status"]').innerText.includes("Segment 1"), 5_000);
    await page.type(field, "best opening ", { delay: 120 });
    // New data came meanwhile, and the text goes on where it was.
    await page.type(field, "of all", { delay: 120 });
    const typed = await note();
    await page.evaluate(() => document.activeElement.blur());
    await page.keyboard.press("Escape");
    await waitFor(page, () => document.querySelector('[data-rf-name="Viewport status"]').innerText.includes("Segment 3"), 5_000);
    const running = await note();
    await page.click(first);
    await waitFor(page, s => document.querySelector(s)?.value === "best opening of all", 5_000, field);
    await page.keyboard.press("Escape");
    return { PASS: typed === "best opening of all" && running === "", typed, running };
  });

  await run("theQuestionAndTheFocusStayInTheirRow", async () => {
    // The page gets new data every second here. The rows must not be made anew.
    const row = '[data-seg-id="2"] [data-rf-name="Take row"]', trash = `${row} [data-rf-name="Delete take"]`;
    await page.evaluate(s => { document.querySelector(s).dataset.mine = "1"; }, row);
    await page.hover(row);
    await page.click(trash);
    await new Promise(done => setTimeout(done, 2_000));
    const asked = await page.evaluate((r, t) => ({ text: document.querySelector(t).innerText, same: document.querySelector(r).dataset.mine === "1" }), row, trash);
    await page.click(trash);
    await waitFor(page, s => !document.querySelector(s), 3_000, row);

    // From the first Segment to the pencil of the third with Tab alone, slower than the data comes.
    await page.focus('[data-seg-id="1"] [data-rf-name="Collapse segment"]');
    const seen = [];
    for (let i = 0; i < 40 && !seen.includes("3:Rename segment"); i++) {
      await page.keyboard.press("Tab");
      await new Promise(done => setTimeout(done, 250));
      seen.push(await page.evaluate(() => {
        const at = document.activeElement;
        return `${at.closest("[data-seg-id]")?.getAttribute("data-seg-id")}:${at.getAttribute("title") ?? at.getAttribute("aria-label") ?? at.closest("[title]")?.getAttribute("title")}`;
      }));
    }
    const order = seen.map(s => Number(s.split(":")[0]));
    return { PASS: /delete\?/i.test(asked.text) && asked.same && order.includes(3) && order.every((n, i) => !i || n >= order[i - 1]), asked, seen };
  });

  return { PASS: Object.values(results).every(r => r?.PASS), results };
}

if (import.meta.main) await withBase(async base => {
  process.env.BASE = base;
  await standalone(commandTargetTest);
});
