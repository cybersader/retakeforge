#!/usr/bin/env bun
// Tests the three Replay remote layouts ("As now", "Back replays", "Left replays") in a real browser
// over the real playback state machine, settings persistence, Stop confirmation guard, Undo, and full-screen clips.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createSectionRunner, navigate, standalone, waitFor, withBase } from "./lib/browser.mjs";

const clipB64 = readFileSync(new URL("./fixtures/saved-clip.mp4", import.meta.url)).toString("base64");
const sleep = ms => new Promise(done => setTimeout(done, ms));

if (import.meta.main) await withBase(async base => { process.env.BASE = base; await standalone(remoteWaysBrowserTest); });

export async function remoteWaysBrowserTest(page, base) {
  const { results, run } = createSectionRunner(page, "remote-ways");
  const press = async (...keys) => {
    for (const key of keys) {
      await page.keyboard.press(key);
      await sleep(90);
    }
  };
  const focusMatches = (sel, ms = 5000) => waitFor(page, s => !!document.activeElement?.matches(s), ms, sel);
  const modeIs = (want, ms = 8000) => waitFor(page, w => document.querySelector(".lb-badge")?.dataset.mode === w, ms, want);
  const panelHidden = (want, ms = 5000) => waitFor(page, w => !!document.querySelector(".lb-panel")?.hasAttribute("data-hidden") === w, ms, want);
  const savesCount = () => page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.getLog().filter(e => e.category === "save.committed").length);
  const badgeText = () => page.$eval(".lb-badge", el => el.textContent?.replace(/\s+/g, " ").trim() ?? "");

  async function openStage(way, { surface = "room_tv", undo = 6000, stored = false, state = "live", adjust = "on" } = {}) {
    await page.setViewport({ width: 1280, height: 720 });
    const adjustQ = adjust === "off" ? "&adjust=off" : "";
    const query = `fixture=capture&chrome=0&surface=${surface}&state=${state}&undo=${undo}&history=55${adjustQ}${stored ? "&stored=1" : `&remoteButtons=${way}`}`;
    await navigate(page, `${base}/?${query}`);
    if (state === "live") {
      await modeIs("live", 15_000);
      await sleep(1150);
    } else {
      await focusMatches("[data-rf-start-delay]:not(:disabled)", 10_000);
      await sleep(1150);
    }
  }

  await run("settingsSwitchTakesEffectImmediatelyAndPersists", async () => {
    await openStage("as_now", { surface: "desk", state: "setup", stored: true });
    // Open More -> Settings using remote keys or click.
    await page.click("[data-rf-more-trigger]");
    await waitFor(page, () => [...document.querySelectorAll(".rf-cap-more-popover button")].some(b => b.textContent?.includes("Settings")), 4000);
    await page.evaluate(() => [...document.querySelectorAll(".rf-cap-more-popover button")].find(b => b.textContent?.includes("Settings")).click());
    await waitFor(page, () => document.body.innerText.includes("Remote buttons (experimental)"), 4000);
    // Default is "As now".
    const defaultPressed = await page.evaluate(() =>
      [...document.querySelectorAll("button[aria-pressed='true']")].some(b => b.textContent?.trim() === "As now"));
    assert.equal(defaultPressed, true);

    // Switch to "Left replays" and close Settings.
    await page.evaluate(() => [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Left replays").click());
    await waitFor(page, () => [...document.querySelectorAll("button[aria-pressed='true']")].some(b => b.textContent?.trim() === "Left replays"), 4000);
    await press("Escape");
    await waitFor(page, () => !document.querySelector("dialog[open], [data-overlay]"), 4000);

    // Start delay and confirm Left immediately rewinds 10 s on bare picture.
    await page.click("[data-rf-start-delay]");
    await waitFor(page, () => !!document.querySelector("[data-rf-play-now]"), 8000);
    await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.advance(6000));
    await sleep(1100);
    await page.click("[data-rf-play-now]");
    await modeIs("live", 15_000);
    await sleep(1150);
    await press("ArrowLeft");
    await modeIs("lookback", 8000);
    await panelHidden(true);

    // Reload with stored=1 and confirm "Left replays" stayed selected.
    await openStage("as_now", { surface: "desk", state: "setup", stored: true });
    await page.click("[data-rf-more-trigger]");
    await waitFor(page, () => [...document.querySelectorAll(".rf-cap-more-popover button")].some(b => b.textContent?.includes("Settings")), 4000);
    await page.evaluate(() => [...document.querySelectorAll(".rf-cap-more-popover button")].find(b => b.textContent?.includes("Settings")).click());
    await waitFor(page, () => [...document.querySelectorAll("button[aria-pressed='true']")].some(b => b.textContent?.trim() === "Left replays"), 4000);
    return { PASS: true };
  });

  await run("backReplaysCorePlaybackSlowSaveUndoAndStopGuard", async () => {
    await openStage("back_replays", { surface: "room_tv", undo: 6000 });
    await panelHidden(true);

    // 1. Back rewinds 10 s on bare picture, shows distance readout without opening dock.
    await press("Escape");
    await modeIs("lookback");
    await panelHidden(true);
    const firstBadge = await badgeText();
    assert.match(firstBadge, /Look-Back.*s back/);

    // 2. Left cycles speed to 0.5x; Back again rewinds while keeping 0.5x speed!
    await press("ArrowLeft");
    await waitFor(page, () => document.querySelector(".lb-badge")?.textContent?.includes("0.5x"), 5000);
    await press("Escape");
    await sleep(300);
    assert.match(await badgeText(), /0\.5x/);

    // 3. Compact button row: Down focuses Save, Left goes to Choose part, Right goes to Live.
    await press("ArrowDown");
    await panelHidden(false);
    await focusMatches("[data-range-save]");
    const dockLabels = await page.$$eval(".lb-dock button", els => els.map(e => e.textContent?.replace(/\s+/g, " ").trim()));
    assert.equal(dockLabels.length, 3);
    assert.equal(dockLabels[0], "Choose part");
    assert.match(dockLabels[1], /^Save/);
    assert.equal(dockLabels[2], "Live");

    // Choose part (D L O) opens Start edge; Back rewinds and leaves Choose part.
    await press("ArrowLeft");
    await focusMatches("[data-range-choose]");
    await press("Enter");
    await focusMatches(".lb-range-start");
    await press("Escape");
    await panelHidden(true);
    await modeIs("lookback");

    // Save (D O) commits a clip and moves focus to Live.
    const beforeSaves = await savesCount();
    await press("ArrowDown");
    await focusMatches("[data-range-save]");
    await press("Enter");
    await waitFor(page, n => window.__RF_CAPTURE_FIXTURE__.getLog().filter(e => e.category === "save.committed").length > n, 6000, beforeSaves);
    await focusMatches(".lb-live");

    // 4. Return to Live via Right from bare picture (first leave dock with Back -> lookback, then Right -> Live).
    await press("Escape");
    await panelHidden(true);
    await press("ArrowRight");
    await modeIs("live", 10_000);
    await panelHidden(true);

    // 5. Playback Undo is in Up menu (U U O), NOT on Back!
    await waitFor(page, () => document.querySelector('[data-rf-undo][data-on="true"]')?.textContent?.includes("Up, Up, OK"), 4000);
    await press("ArrowUp");
    await waitFor(page, () => !!document.querySelector("[data-rf-live-menu]"), 4000);
    await focusMatches("[data-rf-menu-keep]");
    await press("ArrowUp");
    await focusMatches("[data-rf-menu-undo]");
    await press("Enter");
    await modeIs("lookback", 8000);

    // 6. Stop confirmation & 1 s OK guard from Look-Back via Up menu (U -> Stop -> confirm).
    await press("ArrowUp");
    await waitFor(page, () => !!document.querySelector("[data-rf-live-menu]"), 4000);
    await focusMatches("[data-rf-menu-keep]");
    await press("ArrowDown");
    await focusMatches("[data-rf-menu-stop]");
    await press("Enter");
    await waitFor(page, () => !!document.querySelector("[data-rf-confirm-stop-open='true']"), 4000);
    await focusMatches("[data-rf-confirm-keep]");

    // Fast double OK within 1 s does nothing, and moving to Stop + fast OK within 1 s also does nothing!
    await page.keyboard.press("Enter");
    await sleep(80);
    assert.ok(await page.$("[data-rf-confirm-stop-open='true']"), "fast OK must not dismiss or stop");
    await page.keyboard.press("ArrowRight");
    await focusMatches("[data-rf-confirm-stop]");
    await page.keyboard.press("Enter");
    await sleep(100);
    assert.ok(await page.$("[data-rf-confirm-stop-open='true']"), "fast R+OK within 1 s guard must not stop");

    // After 1 s guard clears, OK stops Live Delay -> Start screen.
    await sleep(1050);
    await press("Enter");
    await waitFor(page, () => !!document.querySelector("[data-rf-start-delay]"), 6000);

    // 7. Start screen Back Undo still works identically in Back replays!
    await waitFor(page, () => !!document.querySelector('[data-rf-undo][data-on="true"]'), 4000);
    await sleep(700); // outside 600 ms burst window
    await press("Escape");
    await modeIs("live", 15_000);
    return { PASS: true };
  });

  await run("leftReplaysCorePlaybackLayeringUndoAndDedicatedKeys", async () => {
    await openStage("left_replays", { surface: "room_tv", undo: 6000 });
    await panelHidden(true);

    // 1. Back on bare Live clear does NOTHING (no menu!).
    await press("Escape");
    await sleep(200);
    assert.equal(await page.$("[data-rf-live-menu]"), null);
    await modeIs("live");

    // 2. Left rewinds 10 s on bare picture, Right cycles speed to 0.5x, Left preserves 0.5x.
    await press("ArrowLeft");
    await modeIs("lookback");
    await panelHidden(true);
    await press("ArrowRight");
    await waitFor(page, () => document.querySelector(".lb-badge")?.textContent?.includes("0.5x"), 5000);
    await press("ArrowLeft");
    await sleep(300);
    assert.match(await badgeText(), /0\.5x/);

    // 3. Choose part -> Back exits range to bare Look-Back picture (stays in Look-Back!), second Back returns to Live!
    await press("ArrowDown");
    await focusMatches("[data-range-save]");
    await press("ArrowLeft");
    await focusMatches("[data-range-choose]");
    await press("Enter");
    await focusMatches(".lb-range-start");
    await press("Escape");
    await panelHidden(true);
    await modeIs("lookback"); // Still in Look-Back!
    await sleep(700);
    await press("Escape");
    await modeIs("live", 10_000);

    // 4. Playback Undo: Back stays Live (does NOT undo), Up -> Up -> OK restores Look-Back!
    await waitFor(page, () => !!document.querySelector('[data-rf-undo][data-on="true"]'), 4000);
    await sleep(700);
    await press("Escape");
    await sleep(200);
    await modeIs("live");
    await press("ArrowUp");
    await waitFor(page, () => !!document.querySelector("[data-rf-live-menu]"), 4000);
    await focusMatches("[data-rf-menu-keep]");
    await press("ArrowUp");
    await focusMatches("[data-rf-menu-undo]");
    await press("Enter");
    await modeIs("lookback", 8000);

    // 5. Dedicated keys (End -> Live, J -> Rewind, S -> Save) still work unchanged!
    await press("End");
    await modeIs("live", 10_000);
    await press("KeyJ");
    await modeIs("lookback", 8000);
    const beforeSaves = await savesCount();
    await press("KeyS");
    await waitFor(page, n => window.__RF_CAPTURE_FIXTURE__.getLog().filter(e => e.category === "save.committed").length > n, 6000, beforeSaves);
    return { PASS: true };
  });

  await run("fullScreenClipDiffersOnlyInBackReplays", async () => {
    await page.evaluateOnNewDocument(data => { window.__RF_LIBRARY_CLIP__ = data; }, clipB64);

    async function openFullScreenClip(way) {
      await page.setViewport({ width: 1280, height: 720 });
      await navigate(page, `${base}/?fixture=library&media=real&remoteButtons=${way}`);
      await waitFor(page, () => !!document.querySelector("header button"), 8000);
      await page.evaluate(() => [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Back to camera").click());
      await waitFor(page, () => [...document.querySelectorAll("button")].some(b => b.textContent?.trim() === "Reopen Library"), 5000);
      await page.evaluate(() => document.querySelector("button").focus());
      await press("Enter");
      await waitFor(page, () => !!document.querySelector("[data-couch] button[data-take-id]"), 5000);
      await sleep(1100);
      await press("Enter");
      await waitFor(page, () => !!document.querySelector("[data-rf-full-screen]"), 5000);
      await waitFor(page, () => { const v = document.querySelector("video"); return v && !v.paused && v.currentTime > 0.1; }, 8000);
    }

    // Back replays: Back rewinds inside clip (stays in full screen!), Up opens Clip menu, Back closes Clip menu, Up + guard + OK leaves to list.
    await openFullScreenClip("back_replays");
    await page.evaluate(() => { document.querySelector("video").currentTime = 4; });
    await sleep(150);
    await press("Escape");
    await sleep(250);
    const afterRewind = await page.evaluate(() => ({
      full: !!document.querySelector("[data-rf-full-screen]"),
      time: document.querySelector("video")?.currentTime ?? 99,
      paused: document.querySelector("video")?.paused ?? true,
    }));
    assert.equal(afterRewind.full, true, "Back in Back replays must stay in full-screen clip");
    assert.ok(afterRewind.time < 2, `Expected rewind to start, got ${afterRewind.time}`);
    assert.equal(afterRewind.paused, false, "Clip should keep playing after rewind");

    await press("ArrowUp");
    await waitFor(page, () => !!document.querySelector("[data-rf-clip-menu]"), 4000);
    await focusMatches("[data-rf-clip-menu-list]");
    // Back closes Clip menu without leaving full screen.
    await press("Escape");
    await waitFor(page, () => !document.querySelector("[data-rf-clip-menu]"), 4000);
    assert.ok(await page.$("[data-rf-full-screen]"));

    // Up -> clip finishes while Clip menu is open -> Clip menu stays open -> Back closes Clip menu -> ended screen with working play-again (OK) and next-clip (Right)!
    await press("ArrowUp");
    await waitFor(page, () => !!document.querySelector("[data-rf-clip-menu]"), 4000);
    await page.evaluate(() => { const v = document.querySelector("video"); if (v) v.currentTime = Math.max(0, v.duration - 0.15); });
    await sleep(600);
    assert.ok(await page.$("[data-rf-clip-menu]"), "Clip menu must stay open when the clip ends behind it");
    await press("Escape");
    await waitFor(page, () => !document.querySelector("[data-rf-clip-menu]"), 4000);
    await waitFor(page, () => {
      const msg = document.querySelector(".rf-full-message")?.textContent ?? "";
      return document.querySelector("[data-rf-full-screen]")?.getAttribute("data-controls") === "shown" && /ended|clip/i.test(msg);
    }, 4000);
    // OK immediately plays the ended clip again from the start.
    await press("Enter");
    await waitFor(page, () => { const v = document.querySelector("video"); return v && !v.paused && v.currentTime < 2; }, 5000);

    // Repeat with clip ending behind Clip menu -> Back closes Clip menu -> Right moves to the next clip!
    const titleBeforeNext = await page.evaluate(() => document.querySelector(".rf-full-words strong")?.textContent ?? "");
    await press("ArrowUp");
    await waitFor(page, () => !!document.querySelector("[data-rf-clip-menu]"), 4000);
    await page.evaluate(() => { const v = document.querySelector("video"); if (v) v.currentTime = Math.max(0, v.duration - 0.15); });
    await sleep(600);
    assert.ok(await page.$("[data-rf-clip-menu]"), "Clip menu must stay open on second end-of-clip check");
    await press("Escape");
    await waitFor(page, () => !document.querySelector("[data-rf-clip-menu]"), 4000);
    await press("ArrowRight");
    await waitFor(page, prev => (document.querySelector(".rf-full-words strong")?.textContent ?? "") !== prev, 5000, titleBeforeNext);
    await waitFor(page, () => { const v = document.querySelector("video"); return v && !v.paused && v.currentTime > 0.1; }, 8000);

    // Repeat with clip ending behind Clip menu -> Keep watching (Down + guard + OK) closes Clip menu -> ended screen with OK playing again!
    await press("ArrowUp");
    await waitFor(page, () => !!document.querySelector("[data-rf-clip-menu]"), 4000);
    await page.evaluate(() => { const v = document.querySelector("video"); if (v) v.currentTime = Math.max(0, v.duration - 0.15); });
    await sleep(1100);
    assert.ok(await page.$("[data-rf-clip-menu]"), "Clip menu must stay open through the 1 s OK guard when clip ends");
    await press("ArrowDown");
    await focusMatches("[data-rf-clip-menu-keep]");
    await press("Enter");
    await waitFor(page, () => !document.querySelector("[data-rf-clip-menu]"), 4000);
    await waitFor(page, () => {
      const msg = document.querySelector(".rf-full-message")?.textContent ?? "";
      return document.querySelector("[data-rf-full-screen]")?.getAttribute("data-controls") === "shown" && /ended|clip/i.test(msg);
    }, 4000);
    await press("Enter");
    await waitFor(page, () => { const v = document.querySelector("video"); return v && !v.paused && v.currentTime < 2; }, 5000);

    // Up -> clip finishes while Clip menu is open -> wait 1 s OK guard -> OK on All clips returns to All clips!
    await press("ArrowUp");
    await waitFor(page, () => !!document.querySelector("[data-rf-clip-menu]"), 4000);
    await page.evaluate(() => { const v = document.querySelector("video"); if (v) v.currentTime = Math.max(0, v.duration - 0.15); });
    await sleep(1100);
    assert.ok(await page.$("[data-rf-clip-menu]"), "Clip menu must stay open through the 1 s OK guard before choosing All clips");
    await press("Enter");
    await waitFor(page, () => !document.querySelector("[data-rf-full-screen]"), 5000);

    // As now: clip ending naturally auto-advances to the next clip and Back exits straight to All clips (exact same behavior as before).
    await openFullScreenClip("as_now");
    const asNowTitle = await page.evaluate(() => document.querySelector(".rf-full-words strong")?.textContent ?? "");
    await page.evaluate(() => { const v = document.querySelector("video"); if (v) v.currentTime = Math.max(0, v.duration - 0.15); });
    await waitFor(page, prev => (document.querySelector(".rf-full-words strong")?.textContent ?? "") !== prev, 5000, asNowTitle);
    await press("Escape");
    await waitFor(page, () => !document.querySelector("[data-rf-full-screen]"), 5000);

    // Left replays: Back exits straight to All clips (unchanged from Today).
    await openFullScreenClip("left_replays");
    await press("Escape");
    await waitFor(page, () => !document.querySelector("[data-rf-full-screen]"), 5000);
    return { PASS: true };
  });

  await run("adjustOffDownOkSavesExactlyOneClipInNewWays", async () => {
    for (const way of ["back_replays", "left_replays"]) {
      await openStage(way, { surface: "room_tv", adjust: "off", undo: 6000 });
      assert.equal(await page.$(".lb-range"), null, `${way}: adjust=off must hide range strip`);
      const before = await savesCount();
      await press("ArrowDown");
      await focusMatches(".lb-save");
      await press("Enter");
      await waitFor(page, n => window.__RF_CAPTURE_FIXTURE__.getLog().filter(e => e.category === "save.committed").length === n + 1, 6000, before);
      await focusMatches(".lb-live");
      // Immediate second OK (and Select) right after Save must not make a second clip.
      await page.keyboard.press("Enter");
      await page.evaluate(() => window.dispatchEvent(new KeyboardEvent("keydown", { key: "Select", bubbles: true, cancelable: true })));
      await sleep(300);
      assert.equal(await savesCount(), before + 1, `${way}: second OK after adjust=off Save must not make a second clip`);
    }
    return { PASS: true };
  });

  await run("tabToOutsideButtonsAndEnterActivatesThemInAllThreeWays", async () => {
    async function tabTo(selector) {
      for (let i = 0; i < 40; i++) {
        if (await page.evaluate(sel => !!document.activeElement?.matches(sel), selector)) return;
        await page.keyboard.press("Tab");
        await sleep(35);
      }
      const active = await page.evaluate(() => document.activeElement?.outerHTML?.slice(0, 120) ?? "none");
      throw new Error(`Could not Tab to ${selector}; active=${active}`);
    }

    for (const way of ["as_now", "back_replays", "left_replays"]) {
      await openStage(way, { surface: "desk", undo: 6000 });
      // Enter Look-Back then return to Live so Undo is offered on stage.
      await press("KeyJ");
      await modeIs("lookback");
      await press("End");
      await modeIs("live", 10_000);
      await waitFor(page, () => !!document.querySelector('[data-rf-undo][data-on="true"]'), 5000);

      await tabTo('[data-rf-undo][data-on="true"]');
      await press("Enter");
      // Undo must run (consuming Undo and returning to Look-Back playing), NOT pause Live Delay!
      await waitFor(page, () =>
        document.querySelector(".lb-badge")?.dataset.mode === "lookback"
        && !document.querySelector('[data-rf-undo][data-on="true"]')
        && !document.querySelector(".lb-badge")?.textContent?.includes("Paused"),
      6000);

      await press("End");
      await modeIs("live", 10_000);
      // Reveal stage actions (`Saved clips` is inert while chrome is hidden).
      await press("ArrowDown");
      await panelHidden(false);
      await tabTo("[data-rf-saved-clips]");
      await press("Enter");
      await waitFor(page, () => !!document.querySelector("header button") && !document.querySelector(".lb-badge"), 8000);
    }
    return { PASS: true };
  });

  await run("loopingPartClearedByUpMenuAndSpeedChange", async () => {
    for (const way of ["back_replays", "left_replays"]) {
      await openStage(way, { surface: "room_tv", undo: 6000 });
      const rw = way === "back_replays" ? "Escape" : "ArrowLeft";
      const spd = way === "back_replays" ? "ArrowLeft" : "ArrowRight";

      // Rewind 30 s so there is plenty of footage ahead of the 6 s part.
      await press(rw, rw, rw);
      await modeIs("lookback");
      await press("ArrowDown");
      await focusMatches("[data-range-save]");
      await press("ArrowLeft");
      await focusMatches("[data-range-choose]");
      await press("Enter");
      await focusMatches(".lb-range-start");
      // Nudging + waiting past SETTLE_MS (700 ms) starts the looping chosen part!
      await press("ArrowLeft");
      await waitFor(page, () => document.querySelector(".lb-range")?.dataset.state === "chosen", 4000);
      const endMs = await page.evaluate(() => Number(document.querySelector(".lb-range")?.dataset.endMs ?? NaN));
      assert.ok(Number.isFinite(endMs), `${way}: expected finite endMs on chosen part`);
      await sleep(1000); // Let saveChooser's 700 ms settle timer call playPart(s)!
      // Move to dock and open Live menu with Up, then close with Back.
      await press("ArrowDown");
      await focusMatches("[data-range-save]");
      await press("ArrowUp");
      await waitFor(page, () => !!document.querySelector("[data-rf-live-menu]"), 4000);
      await press("Escape");
      await waitFor(page, () => !document.querySelector("[data-rf-live-menu]"), 4000);
      // Playback must continue past the old chosen end (no ghost loop jumping back!).
      await waitFor(page, target => {
        const mode = document.querySelector(".lb-badge")?.dataset.mode;
        const cur = Number(document.querySelector("#delay-frames")?.getAttribute("aria-valuenow") ?? NaN);
        return mode === "live" || (Number.isFinite(cur) && cur > target);
      }, 10_000, endMs + 1500);

      // Repeat for speed change clearing a looping part.
      await press("End");
      await modeIs("live", 10_000);
      await press(rw, rw, rw);
      await modeIs("lookback");
      await press("ArrowDown");
      await focusMatches("[data-range-save]");
      await press("ArrowLeft");
      await focusMatches("[data-range-choose]");
      await press("Enter");
      await focusMatches(".lb-range-start");
      await press("ArrowLeft");
      await waitFor(page, () => document.querySelector(".lb-range")?.dataset.state === "chosen", 4000);
      const endMs2 = await page.evaluate(() => Number(document.querySelector(".lb-range")?.dataset.endMs ?? NaN));
      await sleep(1000); // Let playPart(s) start looping!
      await page.evaluate(() => (document.activeElement)?.blur?.());
      await press(spd);
      await waitFor(page, () => document.querySelector(".lb-badge")?.textContent?.includes("0.5x"), 5000);
      // Cycle speed back to 1x so it advances promptly past endMs2.
      await press(spd, spd);
      await waitFor(page, target => {
        const mode = document.querySelector(".lb-badge")?.dataset.mode;
        const cur = Number(document.querySelector("#delay-frames")?.getAttribute("aria-valuenow") ?? NaN);
        return mode === "live" || (Number.isFinite(cur) && cur > target);
      }, 10_000, endMs2 + 1500);
    }
    return { PASS: true };
  });

  await run("point4FromPageClipHintNamesClipMenu", async () => {
    await page.evaluateOnNewDocument(data => { window.__RF_LIBRARY_CLIP__ = data; }, clipB64);
    await page.setViewport({ width: 1280, height: 720 });
    await navigate(page, `${base}/?fixture=library&media=real&remoteButtons=back_replays&mode=watch`);
    await waitFor(page, () => [...document.querySelectorAll("button")].some(b => b.textContent?.trim() === "Full screen"), 8000);
    await page.evaluate(() => [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === "Full screen").click());
    await waitFor(page, () => !!document.querySelector("[data-rf-full-screen]"), 5000);
    const clipHint = await page.$eval(".rf-full-words span", el => el.textContent?.trim() ?? "");
    assert.match(clipHint, /Up, then OK, returns to the page\./, `Expected clip exit hint for fromPage, got: ${clipHint}`);
    assert.doesNotMatch(clipHint, /Up returns to the page\./, `Stale fromPage hint found: ${clipHint}`);
    return { PASS: true };
  });

  await run("point5JustSavedHintFollowsOutline", async () => {
    for (const way of ["back_replays", "left_replays"]) {
      await openStage(way, { surface: "room_tv", undo: 6000 });
      const rw = way === "back_replays" ? "Escape" : "ArrowLeft";
      await press(rw);
      await modeIs("lookback");
      await press("ArrowDown");
      await focusMatches("[data-range-save]");
      await press("ArrowLeft");
      await focusMatches("[data-range-choose]");
      await press("Enter");
      await focusMatches(".lb-range-start");
      await press("ArrowLeft");
      await press("ArrowDown");
      await focusMatches("[data-range-save]");
      const before = await savesCount();
      await press("Enter");
      await waitFor(page, n => window.__RF_CAPTURE_FIXTURE__.getLog().filter(e => e.category === "save.committed").length > n, 6000, before);
      await focusMatches(".lb-live");
      const liveHint = await page.$eval(".lb-range-tip", el => el.textContent?.trim() ?? "");
      assert.match(liveHint, /OK goes back to Live/, `${way}: expected Live hint on Live button, got: ${liveHint}`);
      await press("ArrowLeft");
      await focusMatches("[data-range-choose]");
      const chooseHint = await page.$eval(".lb-range-tip", el => el.textContent?.trim() ?? "");
      assert.doesNotMatch(chooseHint, /OK goes back to Live/, `${way}: stale Live hint stayed on Choose part: ${chooseHint}`);
      assert.match(chooseHint, /OK chooses a part/i, `${way}: expected Choose part hint, got: ${chooseHint}`);
    }
    return { PASS: true };
  });

  return { PASS: Object.values(results).every(r => r.PASS), results };
}
