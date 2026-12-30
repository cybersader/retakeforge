#!/usr/bin/env bun
// The real start of Replay with a stand-in for the desktop side: choose, close, open again. Every painted
// picture of the start screen is compared, so a choice that appears late is found.
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { NativeStartSettings, usualChoices } from "./fixtures/start-settings-native.ts";
import { createSectionRunner, navigate, standalone, waitFor, withBase } from "./lib/browser.mjs";

const shotsDir = process.env.START_SETTINGS_SHOTS_DIR || "";
if (shotsDir) mkdirSync(shotsDir, { recursive: true });

const CHOICES = [
  ["liveBeforeStart", "off", "Show the camera before the start"],
  ["liveCorner", "stay_up", "Keep the live picture in the corner"],
  ["adjustOnTv", "off", "Save always keeps the last 6 seconds"],
  ["remoteButtons", "back_replays", "Back replays"],
];

export async function startSettingsTest(page, base) {
  const { results, run } = createSectionRunner(page, "start-settings-test");
  /** Lives outside the page, as the real app does. */
  let native, host;
  const reset = (file, next = {}) => {
    native = new NativeStartSettings(file);
    host = { silent: false, screenMs: 0, shared: false, remote: false, remoteFails: false, remoteFull: false, starts: 0, obs: "none", listMs: 0, noCamera: false, ...next };
  };
  const stored = choices => JSON.stringify({ version: 1, settings: { ...usualChoices(), ...choices } });
  reset();
  await page.exposeFunction("__rfNative", async (command, args) => {
    const request = args?.request;
    if (command === "delay_step" && request?.op === "describe") return { value: { kind: "described",
      target: { station_id: "local-program", session_id: "1".repeat(32), binding_epoch: "1", reader: null, revision: "0" } } };
    if (command === "review_step" && request?.op === "describe") {
      await new Promise(done => setTimeout(done, host.screenMs));
      return { value: host.shared ? { kind: "blocked", code: "mirrored_display", message: "", only_tv: false }
        : { kind: "ready", saved_count: 0, min_trim_ms: 500, library_ready: true, only_tv: false } };
    }
    if (command === "capture_step" && request?.op === "look") return { value: { kind: "seen", obs: host.obs, cameras: "1" } };
    if (command === "capture_step" && request?.op === "list") await new Promise(done => setTimeout(done, host.listMs));
    if (command === "capture_step" && request?.op === "list") return { value: { kind: "devices", catalog_epoch: "1", ffmpeg: "ready", system: "debian", deinterlace_available: true,
      devices: host.noCamera ? [] : [{ device_id: "a", name: "Studio Camera A", subtitle: "", modes: [{ mode_id: "m", label: "1080p30", width: 1920, height: 1080,
        fps_num: 30, fps_den: 1, pixel_format: "h264", copy_eligible: true, supported: true, unsupported_reason: null }] }] } };
    if (command === "capture_step" && request?.op === "start") host.starts++;
    if (command === "tv_clips_step") return { value: { allowed: false, saved: true } };
    if (command === "pilot_window_fullscreen") return { value: false };
    if (command.startsWith("plugin:event|")) return { value: 1 };
    if (command === "physical_remote_get_global_preference") return { value: { enabled: host.remote } };
    if (command === "physical_remote_set_global_bindings") {
      if (!host.remoteFull && request.persist !== false) host.remote = request.enabled;
      return host.remoteFails ? {} : { value: { enabled: false, backend: "none", configurable: false, results: [] } };
    }
    if (command === "start_settings_step") {
      if (host.silent) return { silent: true };
      return { value: request.op === "set" ? native.set(request.name, request.value) : native.read() };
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
    // What a person can see of the start screen, once for every painted picture. Before that there is nothing at all.
    window.__pictures = [];
    window.__tooEarly = [];
    const look = () => {
      const stage = document.querySelector("main.rf-capture"), bar = stage?.querySelector("[data-rf-start]");
      if (bar) {
        const now = [bar.querySelector("[data-rf-same]")?.textContent ?? "no length", bar.querySelector("[data-rf-why]")?.textContent ?? "no reason"].join(", ");
        if (window.__pictures.at(-1) !== now) window.__pictures.push(now);
      } else if (stage && !window.__pictures.length && (stage.innerText.trim() || stage.querySelector("button"))) window.__tooEarly.push(stage.innerText);
      requestAnimationFrame(look);
    };
    requestAnimationFrame(look);
  });

  /** A new start. The private window has nothing left from before, and the desktop side only has its file. */
  async function load() {
    await navigate(page, base);
    await page.evaluate(() => { localStorage.clear(); sessionStorage.clear(); });
    native.boot(); host.starts = 0;
    await navigate(page, base);
  }
  async function start() {
    const began = performance.now();
    await load();
    await waitFor(page, () => !!document.querySelector("[data-rf-start-delay]"), 5000);
    const took = performance.now() - began;
    await new Promise(done => setTimeout(done, 700));
    return { took, ...await page.evaluate(() => ({ pictures: window.__pictures, tooEarly: window.__tooEarly })) };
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
    .map(p => p.closest("section") ? p.closest("section").getAttribute("aria-label") ?? "a switch" : "start screen"));
  /** The choice has reached the desktop side. A reload that comes earlier would only test the speed of this computer. */
  async function arrived(name, value) {
    for (let i = 0; i < 100 && native.read().chosen[name] !== value; i++) await new Promise(done => setTimeout(done, 50));
    if (native.read().chosen[name] !== value) throw new Error(`${name}=${value} never arrived`);
  }
  const snap = async name => { if (shotsDir) await page.screenshot({ path: join(shotsDir, `${name}.png`) }); };
  await page.setViewport({ width: 1280, height: 900 });

  const dark = "Others may see this screen, so the live picture stays off.", connecting = "Connecting to the camera";
  await run("everyChoiceIsSetAgainAfterClosing", async () => {
    reset();
    const first = await start(), untouched = native.read().chosen;
    await openSettings();
    const before = await chosen(); await snap("01-settings");
    for (const [, , text] of CHOICES) await press(text);
    for (const [name, value] of CHOICES) await arrived(name, value);
    const inPage = await page.evaluate(() => Object.keys(localStorage).filter(k => k.startsWith("rf.delay.")));
    const again = await start();
    await openSettings();
    const after = await chosen(); await snap("02-settings-after-closing");
    // The length of the last time, from a file of the version before and from a newer one with parts of a second.
    const lengths = {};
    for (const value of ["12", "45", "7.321"]) { reset(stored({ delaySeconds: value, liveBeforeStart: "off" })); lengths[value] = (await start()).pictures.join(";"); }
    return { PASS: JSON.stringify(untouched) === JSON.stringify(usualChoices()) && [connecting, "no reason"].some(text => first.pictures[0] === `no length, ${text}`) &&
      before.join() === "Show the camera before the start,People can choose which part to save,As now,Off, the clips stay closed" &&
      after.join() === "Keep the live picture in the corner,Save always keeps the last 6 seconds,Back replays,Off, the clips stay closed" && inPage.length === 0 &&
      again.pictures.join() === "no length, no reason" && lengths["12"] === "Same as before, 12 seconds late, no reason" &&
      lengths["45"] === "Same as before, 45 seconds late, no reason" && lengths["7.321"] === "Same as before, 7 seconds late, no reason",
      untouched, before, after, first, again, lengths, inPage };
  });

  await run("theFirstPictureIsAlreadyRight", async () => {
    const seen = {};
    // The computer needs a moment to say who sees this screen.
    reset(undefined, { screenMs: 400 }); seen.desk = await start();
    host.shared = true; seen.tv = await start();
    reset(stored({ liveBeforeStart: "off" }), { screenMs: 400 }); seen.off = await start();
    // An answer that never comes does not keep the screen empty.
    reset(undefined, { screenMs: 60_000 }); seen.slow = await start();
    const only = (name, text) => seen[name].pictures[0] === `no length, ${text}` && !seen[name].tooEarly.length;
    return { PASS: [connecting, "no reason"].some(text => only("desk", text)) && !seen.desk.pictures.join().includes(dark) && only("tv", dark) && seen.tv.pictures.length === 1 && only("off", "no reason") && seen.off.pictures.length === 1 &&
      only("slow", dark) && seen.slow.took < 3000, seen };
  });

  await run("withoutAnAnswerFromTheCamerasTheScreenStillComes", async () => {
    reset(undefined, { listMs: 60_000 }); await load();
    const began = performance.now();
    await waitFor(page, () => !!document.querySelector("[data-rf-start]"), 5000);
    const slow = { took: performance.now() - began, line: await page.evaluate(() => document.querySelector("[data-rf-camera-line]").textContent) };
    await waitFor(page, () => document.querySelector("[data-rf-start-delay]")?.disabled === false, 5000);
    const words = await page.evaluate(() => document.querySelector("[data-rf-camera-help]").innerText);
    return { PASS: slow.took < 2000 && slow.line === "Looking for cameras" && /The cameras have not answered yet/.test(words), slow, words };
  });

  await run("theEmptyScreenTakesNoKeys", async () => {
    const early = {};
    for (const key of ["Enter", "Space", "ArrowRight", "Tab"]) {
      reset(stored({ liveBeforeStart: "off" }), { screenMs: 800 });
      await load();
      await waitFor(page, () => !!document.querySelector("main.rf-capture"));
      const empty = await page.evaluate(() => !document.querySelector("[data-rf-start]"));
      await page.keyboard.press(key); await page.keyboard.press("ArrowRight"); await page.keyboard.press("Enter");
      await waitFor(page, () => !!document.querySelector("[data-rf-start-delay]:not(:disabled)"));
      await page.waitForFunction(() => document.activeElement?.matches("[data-rf-start-delay]"));
      // An OK that was meant for the screen before arrives right after the start screen appeared.
      await page.keyboard.press("Enter");
      await new Promise(done => setTimeout(done, 150));
      early[key] = { empty, starts: host.starts, writes: [...native.writes], still: await page.evaluate(() => !!document.querySelector("[data-rf-start]")) };
    }
    await new Promise(done => setTimeout(done, 1000));
    await page.keyboard.press("Enter");
    await new Promise(done => setTimeout(done, 300));
    return { PASS: Object.values(early).every(e => e.empty && e.still && e.starts === 0 && !e.writes.length) && host.starts === 1, early, starts: host.starts };
  });

  await run("aDamagedFileKeepsTheLimitOnTheTv", async () => {
    // What is left of it even says that people can choose.
    reset(stored({ adjustOnTv: "on" }).slice(0, -1));
    await start(); await openSettings();
    const note = () => page.evaluate(() => document.querySelector("[data-rf-settings-unreadable]")?.textContent ?? "");
    const said = await note(), limited = await chosen(); await snap("05-damaged-file");
    native.full = true;
    await press("People can choose which part to save");
    await waitFor(page, () => !document.querySelector("[data-rf-settings-unreadable]") && !!document.querySelector("[data-rf-not-stored]"));
    // Without any answer, Replay starts all the same, and the limit stays.
    reset(stored({ adjustOnTv: "on" }), { silent: true });
    const silent = await start(); await openSettings();
    const unsure = await chosen();
    return { PASS: said.includes("could not read") && limited.includes("Save always keeps the last 6 seconds") && limited.includes("Show the camera before the start") &&
      unsure.includes("Save always keeps the last 6 seconds") && silent.took < 4500, said, limited, unsure, silent };
  });

  await run("aFailedHintWriteDoesNotWarnAboutSettings", async () => {
    reset(stored({ learnedHints: "1111111111111" })); native.full = true;
    await start();
    await page.click("[data-rf-more-trigger]"); await page.click("[data-rf-hints-again]");
    await arrived("learnedHints", "0000000000000");
    await openSettings();
    const said = await complaints();
    return { PASS: !said.length && native.read().stored.learnedHints === "1111111111111", said };
  });

  await run("aChoiceThatCannotBeStoredSaysSoRightThere", async () => {
    reset(); native.full = true;
    await start();
    await openSettings();
    const said = {};
    for (const [name, , text] of CHOICES) {
      const count = (await complaints()).length;
      await press(text);
      await waitFor(page, n => document.querySelectorAll("[data-rf-not-stored]").length === n + 1, 3000, count);
      said[name] = await complaints();
    }
    await snap("07-not-stored-settings");
    // Space is free again. One more choice stores everything.
    native.full = false;
    await press("People can choose which part to save");
    await waitFor(page, () => !document.querySelector("[data-rf-not-stored]"));
    // What could not be saved really is gone after closing.
    native.full = true;
    await press("Keep the live picture in the corner");
    await waitFor(page, () => !!document.querySelector("[data-rf-not-stored]"));
    await start(); await openSettings();
    const next = await chosen();
    return { PASS: said.liveBeforeStart.includes("Live picture") && said.liveCorner.length === 2 &&
      said.adjustOnTv.includes("Saving a clip on the TV") && said.remoteButtons.includes("Remote buttons (experimental)") &&
      next.includes("Keep the live picture in the corner"), said, next };
  });

  await run("theRemoteSaysExactlyWhatTheNextStartWouldUse", async () => {
    const shown = () => page.evaluate(() => ({ on: document.querySelector('[aria-label="Remote"] [role="switch"]').getAttribute("aria-checked"),
      said: !!document.querySelector('[aria-label="Remote"] [data-rf-not-stored]') }));
    const flip = async () => { await press("Use the remote while another window is in front"); await new Promise(done => setTimeout(done, 200)); return shown(); };
    // Stored, but the computer refuses the buttons in the next step.
    reset(undefined, { remoteFails: true });
    await start(); await openSettings();
    const refused = await flip();
    Object.assign(host, { remoteFails: false, remoteFull: true });
    const offNotSaved = await flip(), backOn = await flip();
    host.remoteFull = false;
    const offSaved = await flip();
    const is = (state, on, said) => state.on === String(on) && state.said === said;
    return { PASS: is(refused, true, false) && is(offNotSaved, false, true) && is(backOn, true, false) && is(offSaved, false, false) && !host.remote,
      refused, offNotSaved, backOn, offSaved };
  });

  await page.removeScriptToEvaluateOnNewDocument(script.identifier);
  return { PASS: Object.values(results).every(r => r.PASS), results };
}

if (import.meta.main) await withBase(async base => {
  process.env.BASE = base;
  await standalone(startSettingsTest);
});
