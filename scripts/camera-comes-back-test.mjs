#!/usr/bin/env bun
// Real key presses in the page after a camera stops while Live Delay runs.
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { createSectionRunner, navigate, standalone, waitFor, withBase } from "./lib/browser.mjs";

const shotsDir = process.env.CAMERA_BACK_SHOTS_DIR || "";
if (shotsDir) mkdirSync(shotsDir, { recursive: true });

const sleep = ms => new Promise(done => setTimeout(done, ms));

export async function cameraComesBackTest(page, base) {
  const { results, run } = createSectionRunner(page, "camera-comes-back-test");
  const fix = (name, ...args) => page.evaluate((n, a) => window.__RF_CAPTURE_FIXTURE__[n](...a), name, args);
  const state = () => fix("getState");
  const until = (what, fn, ms = 10_000, ...args) => waitFor(page, fn, ms, ...args)
    .catch(() => { throw new Error(`Did not happen within ${ms} ms: ${what}`); });
  const snap = async name => {
    if (!shotsDir) return;
    await page.screenshot({ path: join(shotsDir, `${name}.png`) });
  };
  const liveAt = secs => until(`Live Delay ${secs}s`, s =>
    Boolean(document.querySelector(".lb-badge")?.textContent?.includes(`Live Delay ${s}s`)), 10_000, secs);
  const press = async key => { await page.keyboard.press(key); };
  const activeText = () => page.evaluate(() => document.activeElement?.textContent?.trim() ?? "");

  /** Starts Live Delay on the start screen with Same as before at `secs` seconds. */
  async function startAt(secs, surface = "desk", extra = "") {
    await page.setViewport({ width: 1440, height: 900 });
    await navigate(page, `${base}/?fixture=capture&chrome=0&clock=manual&surface=${surface}&last=${secs}${extra}`);
    await until("Same as before ready", () => document.querySelector('[data-rf-same="true"]')?.disabled === false);
    await sleep(1_100);
    await press("ArrowRight");
    await until("Same as before focused", () => document.activeElement?.hasAttribute("data-rf-same"));
    await press("Enter");
    await until("held anchor", () => Boolean(window.__RF_CAPTURE_FIXTURE__.getState().anchorSeq));
    await fix("advance", secs * 1000);
    await liveAt(secs);
  }

  /** Drops the camera and waits for the stopped screen past the 1 s OK guard. */
  async function loseCamera(unplug = true) {
    if (unplug) await fix("setNoDevices", true);
    await fix("dropCamera");
    await until("stopped screen", () => Boolean(document.querySelector('[data-rf-start-again="true"]')));
    await sleep(1_100);
  }

  await run("cameraLostAndBackOneOkRunsAtOldDelay", async () => {
    await startAt(9, "desk");
    await fix("setAwakeRefused", true);
    await sleep(5_200); // Let the keep-awake refusal arrive while running.
    await loseCamera(true);
    await snap("01-stopped-camera-lost");

    const screen = await page.evaluate(() => {
      const root = document.querySelector('[data-rf-stopped="true"]');
      const btn = document.querySelector('[data-rf-start-again="true"]');
      const title = document.querySelector('[data-rf-stopped-title="true"]');
      const rect = root?.querySelector(".rf-start-foot")?.getBoundingClientRect();
      return {
        hasStoppedLayout: Boolean(root?.classList.contains("rf-start")),
        title: title?.textContent?.trim() ?? "",
        awakeNote: Boolean(document.querySelector('[data-rf-awake-refused="true"]')),
        text: document.body.innerText,
        active: document.activeElement?.textContent?.trim() ?? "",
        bottomAligned: Boolean(rect && rect.bottom > innerHeight * 0.7),
        leftAligned: Boolean(btn && btn.getBoundingClientRect().left < innerWidth * 0.25),
      };
    });

    // Back must not end practice or leave this screen.
    await press("Escape");
    await sleep(300);
    const stillHereAfterBack = await page.evaluate(() => Boolean(document.querySelector('[data-rf-start-again="true"]')));

    // Camera returns, and Replay does NOT start by itself.
    await fix("setNoDevices", false);
    await sleep(1_200);
    const stayedWaiting = await page.evaluate(() => Boolean(document.querySelector('[data-rf-start-again="true"]')));

    // One OK press restarts the exact same camera at the old 9 s delay.
    await press("Enter");
    await until("filling with Same as before", () => document.querySelector('[data-rf-hold-note="true"]')?.textContent?.includes("9 seconds"));
    await snap("02-filling-after-one-ok");
    await fix("advance", 9_000);
    await liveAt(9);
    await snap("03-running-after-one-ok");
    const after = await state();

    return {
      PASS: screen.hasStoppedLayout
        && screen.title === "The camera stopped sending video."
        && !screen.awakeNote
        && !screen.text.includes("You can check the screen again")
        && !screen.text.includes("Video stopped. Check the connection")
        && screen.active === "Start again"
        && screen.bottomAligned
        && screen.leftAligned
        && stillHereAfterBack
        && stayedWaiting
        && after.configuredDelayMs === 9000,
      screen,
      stillHereAfterBack,
      stayedWaiting,
      delayMs: after.configuredDelayMs,
    };
  });

  await run("cameraLostNotBackOkClearStepThenBackOkRuns", async () => {
    await startAt(9, "desk");
    await loseCamera(true);

    // Camera is still unplugged when OK is pressed.
    await press("Enter");
    await until("plug-in guidance", () => /plug/i.test(document.body.innerText));
    await snap("04-not-back-yet");
    const waiting = await page.evaluate(() => ({
      stillStopped: Boolean(document.querySelector('[data-rf-start-again="true"]')),
      text: document.body.innerText,
      active: document.activeElement?.textContent?.trim() ?? "",
      hasErrorCode: /\b(ERR|0x|stale_|device_unavailable|unavailable)\b/i.test(document.body.innerText),
    }));

    // Person can move to Choose another camera and back with arrows.
    await press("ArrowRight");
    const secondBtn = await activeText();
    await press("ArrowLeft");
    const backToStartAgain = await activeText();

    // Camera comes back; one OK now runs Live Delay at 9 s.
    await fix("setNoDevices", false);
    await press("Enter");
    await until("filling after camera returned", () => document.querySelector('[data-rf-hold-note="true"]')?.textContent?.includes("9 seconds"));
    await fix("advance", 9_000);
    await liveAt(9);
    const after = await state();

    return {
      PASS: waiting.stillStopped
        && /plug/i.test(waiting.text)
        && !waiting.hasErrorCode
        && waiting.active === "Start again"
        && secondBtn === "Choose another camera"
        && backToStartAgain === "Start again"
        && after.configuredDelayMs === 9000,
      waiting,
      secondBtn,
      backToStartAgain,
      delayMs: after.configuredDelayMs,
    };
  });

  await run("twoQuickOkPressesStartOnceAtOldDelay", async () => {
    await startAt(9, "desk");
    await loseCamera(true);
    await fix("setNoDevices", false);
    const beforeStarts = (await state()).captureStarts;

    await press("Enter");
    await sleep(60);
    await press("Enter");

    await until("filling at 9 s", () => document.querySelector('[data-rf-hold-note="true"]')?.textContent?.includes("9 seconds"));
    // Advance 5 s: if the second OK had pressed "Play from here", it would play early at ~4-5 s instead of waiting to 9 s.
    await fix("advance", 5_000);
    await sleep(300);
    const mid = await page.evaluate(() => ({
      stillHolding: Boolean(document.querySelector('[data-rf-holding="true"]')),
      playing: Boolean(document.querySelector(".lb-badge")),
    }));
    await fix("advance", 4_000);
    await liveAt(9);
    const after = await state();

    return {
      PASS: after.captureStarts === beforeStarts + 1
        && mid.stillHolding
        && !mid.playing
        && after.configuredDelayMs === 9000,
      startsDelta: after.captureStarts - beforeStarts,
      mid,
      delayMs: after.configuredDelayMs,
    };
  });

  await run("differentCameraWithSameNameIsNotStarted", async () => {
    await startAt(9, "desk");
    await loseCamera(false);
    // Replace cam-studio-a with a different camera carrying the exact same name.
    await fix("replaceCamera", { device_id: "cam-studio-impostor", name: "Studio Camera A" });
    const beforeStarts = (await state()).captureStarts;

    await press("Enter");
    await until("refusal guidance", () => /plug/i.test(document.body.innerText));
    await sleep(300);
    const afterRefuse = await state();
    const stayedStopped = await page.evaluate(() => Boolean(document.querySelector('[data-rf-start-again="true"]')));

    // Coach can still reach the start screen to pick the new camera explicitly.
    await press("ArrowRight");
    await press("Enter");
    await until("start screen opened", () => document.querySelector('[data-rf-start-delay="true"]')?.disabled === false);

    return {
      PASS: stayedStopped && afterRefuse.captureStarts === beforeStarts,
      stayedStopped,
      startsDelta: afterRefuse.captureStarts - beforeStarts,
    };
  });

  await run("displayBecameSharedWhileCameraWasAway", async () => {
    await startAt(9, "desk");
    await loseCamera(true);
    // Display becomes shared (mirrored Room TV) while the camera is away.
    await fix("setSurface", "room_tv", { remount: false });
    await fix("setNoDevices", false);
    await sleep(600);
    const beforeLive = (await state()).liveStillRequests;

    await press("Enter");
    await until("filling on shared screen", () => document.querySelector('[data-rf-hold-note="true"]')?.textContent?.includes("9 seconds"));
    const duringFill = await page.evaluate(() => ({
      why: document.querySelector('[data-rf-why="true"]')?.textContent?.trim() ?? "",
      liveElements: document.querySelectorAll('[data-rf-live-host] video, [data-rf-live-host] canvas').length,
      heldFrames: document.querySelectorAll('[data-rf-held-frame]').length,
      moreBtn: Boolean(document.querySelector('[data-rf-more-trigger]')),
      clipsBtn: Boolean(document.querySelector('[data-rf-review-clips], [data-rf-saved-clips]')),
    }));
    await fix("advance", 9_000);
    await liveAt(9);
    const after = await state();

    return {
      PASS: duringFill.why === "Others may see this screen, so the live picture stays off."
        && duringFill.liveElements === 0
        && duringFill.heldFrames === 0
        && !duringFill.moreBtn
        && !duringFill.clipsBtn
        && after.liveStillRequests === beforeLive
        && after.configuredDelayMs === 9000,
      duringFill,
      liveStillDelta: after.liveStillRequests - beforeLive,
      delayMs: after.configuredDelayMs,
    };
  });

  await run("windowsAndMacosLeadToStartScreenAndSaySo", async () => {
    const outcomes = {};
    for (const system of ["windows", "macos"]) {
      await page.setViewport({ width: 1440, height: 900 });
      await navigate(page, `${base}/?fixture=capture&chrome=0&clock=manual&surface=desk&last=9`);
      await until("fixture ready", () => Boolean(window.__RF_CAPTURE_FIXTURE__));
      await fix("setSystem", system);
      await page.evaluate(() => window.__RF_CAPTURE_FIXTURE__.applyPreset("setup"));
      await until("Same as before ready", () => document.querySelector('[data-rf-same="true"]')?.disabled === false);
      await sleep(1_100);
      await press("ArrowRight");
      await press("Enter");
      await until("held anchor", () => Boolean(window.__RF_CAPTURE_FIXTURE__.getState().anchorSeq));
      await fix("advance", 9_000);
      await liveAt(9);
      await loseCamera(false);
      const text = await page.evaluate(() => document.body.innerText);
      const hasChooseBtn = await page.evaluate(() => Boolean(document.querySelector('[data-rf-choose-camera="true"]')));
      await press("Enter");
      await until("start screen opened", () => document.querySelector('[data-rf-start-delay="true"]')?.disabled === false);
      outcomes[system] = {
        saysStartScreen: /start screen/i.test(text),
        hasChooseBtn,
      };
    }
    return {
      PASS: Object.values(outcomes).every(o => o.saysStartScreen && !o.hasChooseBtn),
      outcomes,
    };
  });

  return { PASS: Object.values(results).every(r => r.PASS), results };
}

if (import.meta.main) await withBase(async base => {
  process.env.BASE = base;
  await standalone(cameraComesBackTest);
});
