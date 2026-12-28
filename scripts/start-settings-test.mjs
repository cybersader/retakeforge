#!/usr/bin/env bun
// The real start of Replay with a stand-in for the desktop side: choose, close, open again. Every painted
// picture of the start screen is compared, so a choice that appears late is found.
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { createSectionRunner, navigate, standalone, waitFor, withBase } from "./lib/browser.mjs";

const shotsDir = process.env.START_SETTINGS_SHOTS_DIR || "";
if (shotsDir) mkdirSync(shotsDir, { recursive: true });

const CHOICES = [
  ["startView", "held_frame", "Show the camera picture"],
  ["startMode", "manual", "When I press Start now"],
  ["liveCorner", "stay_up", "Until I hide it"],
  ["previewBeforeStart", "desk", "Show the live camera before the start"],
  ["adjustOnTv", "off", "Save always keeps the last 6 seconds"],
];

export async function startSettingsTest(page, base) {
  const { results, run } = createSectionRunner(page, "start-settings-test");
  /** Lives outside the page, as the file of the real app does. */
  const native = { settings: {}, ok: true, full: false, silent: false, screenMs: 0, shared: false, remote: false };
  const reset = (next = {}) => Object.assign(native, { settings: {}, ok: true, full: false, silent: false, screenMs: 0, shared: false, remote: false }, next);
  await page.exposeFunction("__rfNative", async (command, args) => {
    const request = args?.request;
    if (command === "delay_step" && request?.op === "describe") return { value: { kind: "described",
      target: { station_id: "local-program", session_id: "1".repeat(32), binding_epoch: "1", reader: null, revision: "0" } } };
    if (command === "review_step" && request?.op === "describe") {
      await new Promise(done => setTimeout(done, native.screenMs));
      return { value: native.shared ? { kind: "blocked", code: "mirrored_display", message: "", only_tv: false }
        : { kind: "ready", saved_count: 0, min_trim_ms: 500, library_ready: true, only_tv: false } };
    }
    if (command === "capture_step" && request?.op === "list") return { value: { kind: "devices", catalog_epoch: "1", obs_backup_available: true,
      devices: [{ device_id: "a", name: "Studio Camera A", subtitle: "", modes: [{ mode_id: "m", label: "1080p30", width: 1920, height: 1080,
        fps_num: 30, fps_den: 1, pixel_format: "h264", copy_eligible: true, supported: true, unsupported_reason: null }] }] } };
    if (command === "tv_clips_step") return { value: { allowed: false, saved: true } };
    if (command === "pilot_window_fullscreen") return { value: false };
    if (command === "plugin:event|listen") return { value: 1 };
    if (command === "physical_remote_get_global_preference") return { value: { enabled: native.remote } };
    if (command === "physical_remote_set_global_bindings") {
      if (!native.full && request.persist !== false) native.remote = request.enabled;
      return { value: { enabled: false, backend: "none", configurable: false, results: [], saved: !native.full } };
    }
    if (command === "start_settings_step") {
      if (native.silent) return { silent: true };
      if (request.op === "set") {
        native.settings[request.name] = request.value;
        if (!native.full) native.ok = true;
        return { value: { settings: native.settings, ok: !native.full } };
      }
      return { value: { settings: native.settings, ok: native.ok } };
    }
    return {};
  });
  const script = await page.evaluateOnNewDocument(() => {
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
    let id = 0;
    window.__TAURI_INTERNALS__ = {
      metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
      transformCallback: () => ++id,
      async invoke(command, args) {
        const reply = await window.__rfNative(command, args && JSON.parse(JSON.stringify(args)));
        if (reply.silent) return new Promise(() => {});
        if (!("value" in reply)) throw new Error(`No stand-in for ${command}`);
        return reply.value;
      },
    };
    // What a person can see of the start screen, once for every painted picture.
    window.__pictures = [];
    const look = () => {
      const setup = document.querySelector(".rf-cap-setup"), title = setup?.querySelector("h1");
      if (title && getComputedStyle(setup).opacity !== "0") {
        const now = [title.textContent, setup.querySelector('[data-rf-duration] [aria-pressed="true"]')?.textContent ?? "no choice",
          setup.querySelector("[data-rf-preview-frame]") ? "picture" : "no picture"].join(", ");
        if (window.__pictures.at(-1) !== now) window.__pictures.push(now);
      }
      requestAnimationFrame(look);
    };
    requestAnimationFrame(look);
  });

  const settled = (ms = 5000) => waitFor(page, () => {
    const start = document.querySelector("[data-rf-start-delay]");
    return !!start && getComputedStyle(start.closest(".rf-cap-setup")).opacity !== "0";
  }, ms);
  /** A new start. The private window has nothing left from before. */
  async function start() {
    await navigate(page, base);
    await page.evaluate(() => { localStorage.clear(); sessionStorage.clear(); });
    const began = performance.now();
    await navigate(page, base);
    await settled();
    const took = performance.now() - began;
    await new Promise(done => setTimeout(done, 700));
    return { took, pictures: await page.evaluate(() => window.__pictures) };
  }
  async function openSettings() {
    await waitFor(page, () => !!document.querySelector("[data-rf-more-trigger]"));
    await page.click("[data-rf-more-trigger]"); await page.click("[data-rf-start-settings-trigger]");
    await waitFor(page, () => !!document.querySelector("[data-rf-start-settings]"));
  }
  const press = text => page.evaluate(t => {
    const button = [...document.querySelectorAll("[data-rf-start-settings] button")].find(b => b.textContent.startsWith(t));
    if (!button) throw new Error(`No button "${t}"`);
    button.click();
  }, text);
  const chosen = () => page.evaluate(() => [...document.querySelectorAll('[data-rf-start-settings] :is([aria-pressed="true"], [aria-checked="true"])')]
    .map(b => b.querySelector("span").firstChild.textContent));
  /** Where the words about a choice that was not stored stand. */
  const complaints = () => page.evaluate(() => [...document.querySelectorAll("[data-rf-not-stored]")]
    .map(p => p.closest("section")?.getAttribute("aria-label") ?? "start screen"));
  const snap = async name => { if (shotsDir) await page.screenshot({ path: join(shotsDir, `${name}.png`) }); };
  await page.setViewport({ width: 1280, height: 900 });

  await run("everyChoiceIsSetAgainAfterClosing", async () => {
    reset();
    const first = await start();
    await page.click('[data-rf-delay-ms="45000"]');
    await openSettings();
    const before = await chosen(); await snap("01-first-start");
    for (const [, , text] of CHOICES) await press(text);
    await waitFor(page, () => document.querySelector('[aria-label="Saving a clip on the TV"] [aria-pressed="true"]')?.textContent.startsWith("Save always"));
    await new Promise(done => setTimeout(done, 200));
    const inPage = await page.evaluate(() => Object.keys(localStorage).filter(k => k.startsWith("rf.delay.")));
    const again = await start(); await snap("02-second-start");
    await openSettings();
    const after = await chosen(); await snap("03-second-start-settings");
    const kept = CHOICES.every(([name, value, text]) => native.settings[name] === value && after.includes(text) && !before.includes(text));
    return { PASS: kept && native.settings.delaySeconds === "45" && inPage.length === 0 && first.pictures.length === 1 &&
      again.pictures.length === 1 && again.pictures[0] === "This screen shows the camera with a delay, no choice, picture",
      before, after, first, again, native: native.settings, inPage };
  });

  await run("theFirstPictureIsAlreadyRight", async () => {
    const seen = {};
    reset({ settings: { delaySeconds: "45" }, screenMs: 400 });
    seen.countdown = await start(); await snap("04-forty-five");
    // The computer needs a moment to say who sees this screen.
    reset({ settings: { startView: "held_frame", startMode: "manual", previewBeforeStart: "desk" }, screenMs: 400 });
    seen.picture = await start();
    // Everybody sees a mirrored TV, so the countdown is right there.
    native.shared = true;
    seen.tv = await start();
    // An answer that never comes does not keep the screen empty.
    Object.assign(native, { shared: false, screenMs: 60_000 });
    seen.slow = await start();
    const only = (name, picture) => seen[name].pictures.length === 1 && seen[name].pictures[0] === picture;
    return { PASS: only("countdown", "This screen shows the camera 45 seconds late, 45 seconds late, no picture") &&
      only("picture", "This screen shows the camera with a delay, no choice, picture") &&
      only("tv", "This screen shows the camera 12 seconds late, 12 seconds late, no picture") && seen.slow.took < 3000, seen };
  });

  await run("aDamagedFileKeepsTheLimitOnTheTv", async () => {
    reset({ settings: { adjustOnTv: "off" }, ok: false });
    await start(); await openSettings();
    const note = () => page.evaluate(() => document.querySelector("[data-rf-settings-unreadable]")?.textContent ?? "");
    const said = await note(), limited = await chosen(); await snap("05-damaged-file");
    await press("People can choose which part to save");
    await waitFor(page, () => !document.querySelector("[data-rf-settings-unreadable]"));
    // Without any answer, Replay starts all the same, and the limit stays.
    reset({ settings: { adjustOnTv: "on" }, silent: true });
    const silent = await start(); await openSettings();
    const unsure = await chosen();
    return { PASS: said.includes("could not read") && limited.includes("Save always keeps the last 6 seconds") && limited.includes("Show a countdown") &&
      unsure.includes("Save always keeps the last 6 seconds") && silent.took < 4500, said, limited, unsure, silent };
  });

  await run("aChoiceThatCannotBeStoredSaysSoRightThere", async () => {
    reset({ full: true });
    await start();
    await page.click('[data-rf-delay-ms="45000"]');
    await waitFor(page, () => !!document.querySelector(".rf-cap-setup [data-rf-not-stored]"));
    const onStart = await complaints(); await snap("06-not-stored-start-screen");
    const late = await page.evaluate(() => document.querySelector("h1").textContent);
    await openSettings();
    const said = {};
    for (const [name, , text] of CHOICES) {
      const count = (await complaints()).length;
      await press(text);
      await waitFor(page, n => document.querySelectorAll("[data-rf-not-stored]").length > n, 3000, count);
      said[name] = await complaints();
    }
    await snap("07-not-stored-settings");
    await press("Use the remote while another window is in front");
    await waitFor(page, () => !!document.querySelector('[aria-label="Remote"] [data-rf-not-stored]'));
    const used = await chosen();
    // Space is free again. One more choice stores everything.
    native.full = false;
    await press("10 seconds longer");
    await waitFor(page, () => !document.querySelector(".rf-cap-setup [data-rf-not-stored], [data-rf-start-settings] section:not([aria-label='Remote']) [data-rf-not-stored]"));
    return { PASS: onStart.join() === "start screen" && late.includes("45 seconds late") && used.includes("Show the camera picture") &&
      said.startView.includes("While the delayed video gets ready") && said.adjustOnTv.includes("Saving a clip on the TV"), onStart, late, said, used };
  });

  await page.removeScriptToEvaluateOnNewDocument(script.identifier);
  return { PASS: Object.values(results).every(r => r.PASS), results };
}

if (import.meta.main) await withBase(async base => {
  process.env.BASE = base;
  await standalone(startSettingsTest);
});
