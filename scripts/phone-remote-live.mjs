#!/usr/bin/env node
// Use the phone remote of a running RetakeForge Replay like a coach with a phone, and print what the phone showed.
//   node scripts/phone-remote-live.mjs http://192.168.1.20:41234 ABC123 [folder for pictures]
// The address and the code are in Replay under "Use a phone as the remote". Live Delay must be playing. This saves up to four clips
// in the library of that Replay. It opens no window. Exit code 1 means that a step did not go as it should.
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const sleep = ms => new Promise(done => setTimeout(done, ms));
/** All that a person can read on the phone. */
export const readPhone = page => page.evaluate(() => {
  const text = id => document.getElementById(id).textContent.trim(), seen = id => !document.getElementById(id).classList.contains("hide");
  const button = b => `${b.textContent.trim()}${b.disabled ? " (off)" : b.getAttribute("aria-pressed") === "true" ? " (on)" : ""}`;
  return {
    view: seen("pairView") ? "pair" : seen("revokedView") ? "ended" : seen("ctrlView") ? "controls" : "connecting",
    connection: text("connText"), mode: text("modeLabel"), time: text("timeLabel"), context: text("ctxLabel"),
    receipt: text("receipt"), pairError: text("pairErr"), lastSave: text("lastSave"),
    buttons: [...document.querySelectorAll("#ctrlView button")].map(button),
    save: text("btnSave"), saveOff: document.getElementById("btnSave").disabled, off: document.getElementById("btnRew").disabled,
  };
});
export function describePhone(s) {
  if (s.view !== "controls") return `${s.view}, ${s.connection}${s.pairError ? `, "${s.pairError}"` : ""}${s.lastSave ? `, "${s.lastSave}"` : ""}`;
  return `${s.connection}, ${s.mode} ${s.time}, "${s.context}", ${s.buttons.join(", ")}${s.receipt ? `, message "${s.receipt}"` : ""}`;
}
/** Wait until the phone shows something. The error says what was missing and what was there instead. */
export async function phoneShows(page, what, check, ms = 5000) {
  const until = Date.now() + ms;
  for (;;) {
    const now = await readPhone(page);
    if (check(now)) return now;
    if (Date.now() > until) throw new Error(`not within ${ms / 1000} s: ${what}. The phone shows: ${describePhone(now)}`);
    await sleep(40);
  }
}
export async function pairPhone(page, address, code) {
  await page.goto(address, { waitUntil: "domcontentloaded", timeout: 10_000 });
  await phoneShows(page, "the question for a code", s => s.view === "pair");
  await page.type("#codeIn", code);
  await page.click("#pairBtn");
  return phoneShows(page, "the controls", s => s.view === "controls" && s.connection === "Connected");
}

const saved = s => s.receipt.startsWith("Saved clip");
const seconds = s => Number(s.time.replace(/[^\d.]/g, ""));

/** The whole walk. `report` gets one line per step. Returns the number of steps that failed. */
export async function walkPhone(page, address, code, report, picture = async () => {}) {
  let failed = 0, number = 0;
  const lookBack = s => s.mode === "Look-Back" && !s.off;
  async function step(name, run) {
    const from = Date.now();
    let line, ok = true;
    try { line = describePhone(await run()); }
    catch (error) { ok = false; failed++; line = error.message; }
    report(`${ok ? "ok  " : "FAIL"} ${String(++number).padStart(2)}. ${name} (${((Date.now() - from) / 1000).toFixed(1)} s): ${line}`);
    await picture(`${String(number).padStart(2, "0")}-${name.toLowerCase().replace(/[^a-z0-9]+/g, "-")}`);
    return ok;
  }
  const press = async (id, what, check, ms) => { await page.click(id); return phoneShows(page, what, check, ms); };
  const save = async () => {
    await phoneShows(page, "a Save button that can be pressed", s => !s.saveOff, 8000);
    await page.click("#btnSave");
    await phoneShows(page, "an answer to the press within a second", s => s.receipt !== "" && s.saveOff || saved(s), 1000);
    return phoneShows(page, "Saved clip", saved, 20_000);
  };

  if (!await step("Pair with the code", () => pairPhone(page, address, code))) return failed;
  if (!await step("Live Delay plays", () => phoneShows(page, "Live Delay with buttons that work", s => s.mode === "Live Delay" && !s.off && !s.saveOff, 8000))) return failed;
  await step("Save", save);
  await sleep(800); // Closer together, two taps are one press.
  await step("Save again", save);
  await step("Back 10 seconds", () => press("#btnRew", "Look-Back", lookBack));
  await step("Pause", () => press("#btnPlay", "a Play button", s => s.buttons.includes("Play")));
  await sleep(600); // The button keeps its old meaning for half a second.
  await step("Play", () => press("#btnPlay", "a Pause button", s => s.buttons.includes("Pause")));
  await step("Half speed", () => press('[data-spd="0.5"]', "0.5x on", s => s.buttons.includes("0.5x (on)")));
  await step("Quarter speed", () => press('[data-spd="0.25"]', "0.25x on", s => s.buttons.includes("0.25x (on)")));
  await step("Normal speed", () => press('[data-spd="1"]', "1x on", s => s.buttons.includes("1x (on)")));
  await step("Save in Look-Back", save);
  await step("Back to Live", () => press("#btnLive", "Live Delay", s => s.mode === "Live Delay" && !s.off));
  await step("Three quick presses: back, back, Pause", async () => {
    await page.click("#btnRew"); await page.click("#btnRew"); await page.click("#btnPlay");
    return phoneShows(page, "Look-Back, paused, more than 15 seconds behind Live Delay", s => lookBack(s) && s.buttons.includes("Play") && seconds(s) > 15);
  });
  await step("Back to Live", () => press("#btnLive", "Live Delay", s => s.mode === "Live Delay" && !s.off));
  await step("Save without a connection", async () => {
    await phoneShows(page, "a Save button that can be pressed", s => !s.saveOff, 8000);
    await page.setOfflineMode(true);
    await page.click("#btnSave");
    return phoneShows(page, "that the Save waits", s => ["Queued on phone", "Checking if the clip was saved"].includes(s.receipt) && s.saveOff, 6500);
  });
  await step("The phone sees that it is offline", () => phoneShows(page, "Connection lost, and buttons that are off", s => s.connection === "Connection lost" && s.off, 20_000));
  await step("Connected again, and the waiting Save is made", async () => {
    await page.setOfflineMode(false);
    return phoneShows(page, "Connected and Saved clip", s => s.connection === "Connected" && saved(s), 20_000);
  });
  await step("The buttons work again", async () => {
    await press("#btnRew", "Look-Back", lookBack, 8000);
    return press("#btnLive", "Live Delay", s => s.mode === "Live Delay" && !s.off);
  });
  return failed;
}

async function main() {
  const [address, code, folder] = process.argv.slice(2);
  if (!/^http:\/\/[\w.:[\]-]+\/?$/.test(address ?? "") || !/^[\w-]{6,7}$/.test(code ?? "")) {
    console.error("Usage: node scripts/phone-remote-live.mjs http://ADDRESS:PORT CODE [folder for pictures]");
    process.exit(2);
  }
  if (folder) mkdirSync(folder, { recursive: true });
  const { withBrowser } = await import("./lib/browser.mjs");
  process.exitCode = await withBrowser(async browser => {
    const page = await browser.newPage();
    await page.setViewport({ width: 390, height: 844, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
    let failed = await walkPhone(page, address.replace(/\/$/, ""), code, line => console.log(line),
      folder ? name => page.screenshot({ path: join(folder, `${name}.png`) }) : undefined);
    console.log(failed ? `${failed} steps failed.` : "Every step went as it should.");
    return failed ? 1 : 0;
  });
}
if (process.argv[1] === fileURLToPath(import.meta.url)) await main();
