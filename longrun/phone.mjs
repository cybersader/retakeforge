// The phone remote against the installed app in the containers rep-app and rep-tools. Runs in their network.
import { spawnSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { withBrowser } from "../scripts/lib/browser.mjs";
import { describePhone, pairPhone, phoneShows, readPhone, walkPhone } from "../scripts/phone-remote-live.mjs";
const OUT = "out/pictures"; mkdirSync(OUT, { recursive: true });
const sleep = ms => new Promise(r => setTimeout(r, ms));
const run = (cmd, args, opts = {}) => spawnSync(cmd, args, { maxBuffer: 1 << 26, ...opts });
const tools = (...c) => run("docker", ["exec", "--user", "1000:1000", "-e", "DISPLAY=:99", "-e", "HOME=/rf", "rep-tools", ...c.map(String)]);
const app = cmd => run("docker", ["exec", "rep-app", "bash", "-c", cmd]).stdout.toString();
let n = 0, bad = 0;
const say = (what, ok, more = "") => { if (!ok) bad++; console.log(`${ok ? "ok   " : "WRONG"} ${what}${more ? `: ${more}` : ""}`); };
function screen() { return tools("ffmpeg", "-nostdin", "-v", "error", "-f", "x11grab", "-draw_mouse", "0", "-video_size", "1440x900", "-i", ":99", "-frames:v", "1", "-c:v", "png", "-f", "image2pipe", "-").stdout; }
function shot(name) { const file = `${OUT}/tv-${String(++n).padStart(2, "0")}-${name}.png`; writeFileSync(file, screen()); return file; }
const phoneShot = (page, name) => page.screenshot({ path: `${OUT}/phone-${String(++n).padStart(2, "0")}-${name}.png` });
function words(file) {
  run("convert", [file, "-colorspace", "Gray", "-resize", "300%", "/tmp/ocr.png"]);
  return run("tesseract", ["/tmp/ocr.png", "-", "--psm", "11", "tsv"]).stdout.toString().split("\n").slice(1).map(l => l.split("\t")).filter(c => c.length > 11 && c[11].trim())
    .map(c => ({ line: c.slice(1, 5).join("."), x: +c[6] / 3, y: +c[7] / 3, w: +c[8] / 3, h: +c[9] / 3, text: c[11].trim() }));
}
/** The address in the QR code on the screen, or nothing. The window for the phone always stands in the same place. */
const qrCode = file => run("zbarimg", ["-q", "--raw", file]).stdout.toString().trim();
const CODE_Y = 533;
/** Click a text that is on the screen, like a person who reads it. */
async function clickText(text, name) {
  for (let i = 0; i < 5; i++) {
    const all = words(shot(name)), parts = text.split(" ");
    const at = all.findIndex((_, k) => parts.every((p, j) => all[k + j]?.text.replace(/[^\w]/g, "") === p));
    if (at >= 0) { const a = all[at], b = all[at + parts.length - 1]; click((a.x + b.x + b.w) / 2, a.y + a.h / 2); await sleep(1200); return a; }
    await sleep(1000);
  }
  throw new Error(`"${text}" is not on the screen. It shows: ${words(shot(`missing-${name}`)).map(w => w.text).join(" ")}`);
}
const click = (x, y) => tools("xdotool", "mousemove", Math.round(x), Math.round(y), "click", 1);
const key = async (k, wait = 900) => { tools("xdotool", "key", k); await sleep(wait); };
const clips = () => +app("find /rf/.local/share -path '*dvr-library/ops/*.json' | wc -l");
const running = () => app('for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null; [[ $c == retakeforge ]] && echo yes; done').includes("yes");
async function start() {
  app('for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null; [[ $c == retakeforge ]] && kill ${p#/proc/}; done; sleep 4');
  const env = { HOME: "/rf", XDG_RUNTIME_DIR: "/rf/run", DISPLAY: ":99", GDK_BACKEND: "x11", DBUS_SESSION_BUS_ADDRESS: "unix:path=/tmp/.X11-unix/bus", PULSE_SERVER: "unix:/tmp/.X11-unix/pulse", RETAKEFORGE_REMOTE_BIND: "127.0.0.1:38471" };
  run("docker", ["exec", "-d", "--user", "1000:1000", "-w", "/rf", ...Object.entries(env).flatMap(([k, v]) => ["-e", `${k}=${v}`]), "rep-app", "bash", "-c", "retakeforge --launcher replay >> /rf/app2.log 2>&1"]);
  await sleep(10000);
}
const camera = () => run("docker", ["exec", "-d", "--user", "1000:1000", "-e", "HOME=/rf", "rep-tools", "bash", "/source.sh"]);
const unplug = () => run("docker", ["exec", "rep-tools", "bash", "-c", "for p in /proc/[0-9]*; do a=$(tr '\\0' ' ' < $p/cmdline 2>/dev/null); [[ $a == *rtmp://* || $a == *source.sh* ]] && [[ ${p#/proc/} != $$ ]] && kill -9 ${p#/proc/}; done; true"]);
const ADDRESS = "http://127.0.0.1:38471";
const live = s => s.view === "controls" && s.connection === "Connected" && s.mode === "Live Delay" && !s.off && !s.saveOff;
const body = page => page.evaluate(() => document.body.innerText.replace(/\s+/g, " ").trim());
/** Start and end of the newest clip on the disk. */
const newest = () => { const t = app("f=$(ls -t $(find /rf/.local/share -path '*dvr-library/ops/*.json') | head -1); cat $f"); const g = k => +(t.match(new RegExp(`"${k}"\\s*:\\s*"?(\\d+)`)) ?? [])[1]; if (!Number.isFinite(g("start_ms"))) console.log("       record:", t.slice(0, 600)); return [g("start_ms"), g("end_ms")]; };
const cdp = new Map();
const lock = async (page, on) => { if (!cdp.has(page)) cdp.set(page, await page.createCDPSession()); await cdp.get(page).send("Page.setWebLifecycleState", { state: on ? "frozen" : "active" }); };
const saveNow = async (page, name) => { const had = clips(); await page.click("#btnSave"); const s = await phoneShows(page, "the end of the Save", x => /^(Nothing was saved|Saved clip)/m.test(x.receipt), 25000); await sleep(1200); return { text: s.receipt, made: clips() - had, range: clips() > had ? newest() : null }; };
/** Back first ends what is on top of Live Delay, so press it until the menu is there. For ten seconds after a press it is Undo. */
async function openMenu() {
  await sleep(11000);
  for (let i = 0; i < 3; i++) { await key("Escape", 1500); const seen = words(shot("menu-open")); if (seen.some(w => w.text === "Keep") || seen.some(w => w.text === "Stop")) return true; }
  throw new Error("the menu did not open");
}
async function part(name, fn) { try { await fn(); } catch (e) { say(name, false, e.message); shot(`failed-${name.replace(/\W+/g, "-")}`); } }

await withBrowser(async browser => {
  const phone = async () => { const p = await (await browser.createBrowserContext()).newPage(); await p.setViewport({ width: 390, height: 844, deviceScaleFactor: 2, isMobile: true, hasTouch: true }); return p; };
  await start(); camera(); await sleep(3000); shot("start");
  // The three dots at the top right have no text.
  for (const x of (process.env.DOTS ?? "1394").split(",")) { click(+x, 46); await sleep(900); if (words(shot("dots")).some(w => w.text === "phone")) break; }
  await clickText("Use a phone", "menu");
  const label = await clickText("Phone remote on", "sheet"); // finds the line; the switch is at its right end
  for (const dx of [330, 360, 390, 420, 300, 270]) { if (qrCode(shot("switch"))) break; click(label.x + dx, label.y + 14); await sleep(1500); }
  const read = () => {
    const file = shot("code");
    if (!qrCode(file)) throw new Error("no code on the screen");
    const one = scale => { run("convert", [file, "-crop", `106x30+800+${CODE_Y}`, "+repage", "-colorspace", "Gray", "-resize", `${scale}%`, "-negate", "/tmp/code.png"]);
      return run("tesseract", ["/tmp/code.png", "-", "--psm", "7", "-c", "tessedit_char_whitelist=23456789ABCDEFGHJKMNPQRSTUVWXYZ-"]).stdout.toString().trim(); };
    return { file, a: one(300), b: one(500) };
  };
  const qr = qrCode(read().file);
  say("the QR code on the screen can be read", qr.startsWith(ADDRESS));
  const wrong = await phone(); await wrong.goto(ADDRESS); await phoneShows(wrong, "the question for a code", s => s.view === "pair");
  await wrong.type("#codeIn", "222222"); await wrong.click("#pairBtn");
  say("a wrong code is refused", true, (await phoneShows(wrong, "a refusal", s => s.view === "pair" && !!s.pairError)).pairError);
  const second = await phone(); await second.goto(qr);
  say("a phone that scans the QR code is connected", true, describePhone(await phoneShows(second, "the controls", s => s.view === "controls" && s.connection === "Connected", 10000)));
  await phoneShot(second, "paired-by-qr");
  let c;
  for (let i = 0; i < 40; i++) { c = read(); if (i < 4) console.log("       code read as", c.a, c.b); if (c.a === c.b && /^[2-9A-Z]{3}-?[2-9A-Z]{3}$/.test(c.a) && !/[S5Z2B8QG]/.test(c.a)) break; await clickText("New code", "new-code"); c = undefined; }
  if (!c) throw new Error("no code that is clear to read");
  await key("Escape"); shot("sheet-closed"); await clickText("Start the delay", "start-again"); tools("xdotool", "mousemove", 1439, 899); await sleep(11000); shot("held"); await key("Return", 1000); shot("plays");
  await phoneShows(second, "Live Delay", live, 90000); shot("live");
  await sleep(25000); // The walk goes back 20 seconds, and that much video has to have played.
  const one = await phone(); let before = clips();
  const failed = await walkPhone(one, ADDRESS, c.a, line => console.log(line), name => phoneShot(one, name));
  say("the whole walk", failed === 0, `${failed} failed`); await sleep(2000);
  say("four presses of Save are four clips on the disk", clips() - before === 4, `${clips() - before}`); shot("after-walk");
  if (failed) await pairPhone(one, ADDRESS, c.a).catch(() => {});

  await part("two phones press Pause together", async () => {
    let good = 0; const all = 15;
    for (let i = 0; i < all; i++) {
      for (const p of [one, second]) await phoneShows(p, "a Pause button", s => s.view === "controls" && !s.off && s.buttons.some(b => b.startsWith("Pause")), 15000);
      await Promise.all([one.click("#btnPlay"), second.click("#btnPlay")]); await sleep(1800);
      const [a, b] = [await readPhone(one), await readPhone(second)];
      if (a.buttons.some(x => x.startsWith("Play")) && b.buttons.some(x => x.startsWith("Play"))) good++; else console.log("      ", describePhone(a), "|", describePhone(b));
      await one.click("#btnLive"); await phoneShows(one, "Live Delay", live, 15000); await sleep(700);
    }
    say("two phones press Pause together, the TV stays paused", good === all, `${good} of ${all}`);
  });
  await part("menu", async () => {
    await phoneShows(one, "Live Delay", live, 60000); await openMenu(); await phoneShot(one, "menu-open"); say("the menu on Back is open", true, describePhone(await readPhone(one)));
    await one.click("#btnRew"); await phoneShows(one, "Look-Back", s => s.mode === "Look-Back" && !s.off); await sleep(800);
    const file = shot("look-back-from-phone"); say("looking back on the phone closes the menu", !words(file).some(w => w.text === "Stop"));
    await one.click("#btnLive"); await phoneShows(one, "Live Delay", live, 15000);
  });
  for (let round = 1; round <= 3; round++) await part(`camera restart ${round}`, async () => {
    await phoneShows(one, "Live Delay", live, 90000); before = clips();
    await one.setOfflineMode(true); await one.click("#btnSave"); await sleep(1500); await phoneShot(one, "offline-save");
    say(`round ${round}: the Save waits`, clips() === before, describePhone(await readPhone(one)));
    unplug(); await sleep(round * 2000); camera();
    // The other phone sees when the TV plays again, with enough video for the same times.
    await sleep(3000); console.log("       other phone:", describePhone(await readPhone(second)));
    await phoneShows(second, "Live Delay after the restart", live, 120000); await sleep(round === 3 ? 25000 : 4000); shot("after-restart");
    await one.setOfflineMode(false);
    const end = await phoneShows(one, "the end of the Save", s => s.connection === "Connected" && /^(Nothing was saved|Saved clip)/.test(s.receipt || s.lastSave), 40000);
    await phoneShot(one, "after-restart"); await sleep(1500);
    say(`round ${round}: nothing was saved from the new video`, clips() === before && /Nothing was saved\. The TV picture changed/.test(end.receipt || end.lastSave), `${end.receipt || end.lastSave}, ${clips() - before} new clips`);
    await phoneShows(one, "Live Delay", live, 30000); await one.click("#btnSave"); await phoneShows(one, "Saved clip", s => s.receipt === "Saved clip", 20000); await sleep(800);
    say(`round ${round}: the next Save works`, clips() === before + 1);
  });
  await part("no connection for a minute", async () => {
    await phoneShows(one, "Live Delay", live, 60000); await one.setOfflineMode(true); await sleep(60000); const t = Date.now(); await one.setOfflineMode(false);
    const s = await phoneShows(one, "Live Delay", live, 30000); say("a minute without a connection", true, `back after ${((Date.now() - t) / 1000).toFixed(1)} s, ${describePhone(s)}`);
  });
  await part("saved clips", async () => {
    await openMenu(); await key("Down", 700); await key("Return", 4000); shot("clips");
    await phoneShot(one, "clips-open"); const text = await body(one);
    say("saved clips are open: the phone names no clip", !/clip\s*\d|\d+ clips|Take|\d\d:\d\d/i.test(text) && (await readPhone(one)).off, text);
    await key("Escape", 3000); await phoneShows(one, "Live Delay", live, 90000); say("back to the camera", true);
  });
  await part("unplugged", async () => {
    unplug(); setTimeout(camera, 35000); const s = await phoneShows(one, "that the camera is gone", x => /Waiting for video/.test(x.context), 30000);
    await phoneShot(one, "camera-gone"); shot("camera-gone"); say("camera unplugged", true, describePhone(s)); await phoneShows(one, "Live Delay", live, 120000); say("camera back", true);
  });
  await part("Stop", async () => {
    await phoneShows(one, "Live Delay", live, 60000); await openMenu(); await key("Down", 700); await key("Down", 700); await key("Return", 3000); shot("stopped"); await phoneShot(one, "stopped");
    const s = await readPhone(one); say("Live Delay stopped", s.off && s.saveOff, describePhone(s));
    await key("Return", 20000); await key("Return", 4000); shot("held-20"); 
    await phoneShows(second, "Live Delay with a longer delay", x => live(x) && x.time.startsWith("2"), 120000); await sleep(3000);
  });
  await part("restart", async () => {
    say("Replay still runs before its restart", running()); await start(); await sleep(15000); shot("replay-again"); await phoneShot(one, "replay-restarted");
    say("Replay restarted", !live(await readPhone(one)), await body(one));
  });
  console.log(bad ? `${bad} WRONG` : "Everything went as it should.");
}).catch(e => { bad++; console.log("WRONG the test stopped:", e.stack); });
process.exit(bad ? 1 : 0);
