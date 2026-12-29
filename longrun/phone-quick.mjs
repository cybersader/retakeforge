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
const newest = () => { const t = app("cat $(ls -t $(find /rf/.local/share -path '*dvr-library/takes/*.json') | head -1)"); const g = k => +(t.match(new RegExp(`"${k}"\\s*:\\s*"?(\\d+)`)) ?? [])[1]; if (!Number.isFinite(g("actual_start_ms"))) console.log("       record:", t.slice(0, 300)); return [g("actual_start_ms"), g("actual_end_ms")]; };
/** A locked phone hears nothing and cannot ask. It wakes up in the same moment as the press. */
const lock = page => page.evaluate(() => { window.__locked = true; });
const wakeAndSave = page => page.evaluate(() => { const was = `${document.getElementById("modeLabel").textContent} ${document.getElementById("timeLabel").textContent}`; window.__locked = false; document.getElementById("btnSave").click(); return was; });
const ending = async (page, had, press) => { const was = await press(); const s = await phoneShows(page, "the end of the Save", x => /^(Nothing was saved|Saved clip)/m.test(x.receipt), 30000); await sleep(1200); return { was, text: s.receipt.replace(/\n/g, " / "), made: clips() - had, range: clips() > had ? newest() : null }; };
/** Back first ends what is on top of Live Delay, so press it until the menu is there. For ten seconds after a press it is Undo. */
async function openMenu() {
  await sleep(11000);
  for (let i = 0; i < 3; i++) { await key("Escape", 1500); const seen = words(shot("menu-open")); if (seen.some(w => w.text === "Keep") || seen.some(w => w.text === "Stop")) return true; }
  throw new Error("the menu did not open");
}
async function part(name, fn) { try { await fn(); } catch (e) { say(name, false, e.message); shot(`failed-${name.replace(/\W+/g, "-")}`); } }

await withBrowser(async browser => {
  const phone = async () => { const p = await (await browser.createBrowserContext()).newPage(); await p.setViewport({ width: 390, height: 844, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
    await p.evaluateOnNewDocument(() => {
      const E = EventSource, F = fetch;
      window.EventSource = class extends E { addEventListener(n, f) { super.addEventListener(n, e => { if (!window.__locked) f(e); }); } };
      window.fetch = (...a) => window.__locked ? new Promise((_, no) => a[1]?.signal?.addEventListener("abort", () => no(new Error("locked")))) : F(...a);
    }); return p; };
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
  const one = await phone(); await pairPhone(one, ADDRESS, c.a);
  const lookBack = async () => { await second.click("#btnRew"); await phoneShows(second, "Look-Back", s => s.mode === "Look-Back" && !s.off, 8000); await sleep(1200); await second.click("#btnPlay"); await phoneShows(second, "paused", s => s.buttons.includes("Play"), 8000); };
  const live2 = async () => { await second.click("#btnLive"); for (const p of [one, second]) await phoneShows(p, "Live Delay", x => live(x) && !x.receipt, 30000); await sleep(1500); };
  const both = async (name, a, most) => {
    await sleep(2500); const b = await ending(second, clips(), () => second.click("#btnSave"));
    const far = a.range && b.range ? Math.abs(a.range[1] - b.range[1]) : NaN;
    say(name, a.made === 1 && far <= most, `the phone still showed "${a.was}", then "${a.text}" ${JSON.stringify(a.range)}; the other phone after it: "${b.text}" ${JSON.stringify(b.range)}`);
  };
  // Three quick presses from plain Live Delay, with every answer of the station and a line of what the phone showed.
  let log = [], t0 = 0; const at = () => ((Date.now() - t0) / 1000).toFixed(2);
  one.on("request", r => { if (r.url().endsWith("/action")) log.push(`${at()} > ${r.postData()?.slice(0, 40)}`); });
  one.on("response", async r => { if (r.url().endsWith("/action")) log.push(`${at()} < ${r.status()} ${(await r.text().catch(() => "?")).slice(0, 120)}`); });
  let lost = 0; const all = 50;
  for (let i = 1; i <= all; i++) {
    // The steps of the walk before it. Kind 0: all of them, 1: without Save, 2: without slow motion, 3: Save only in Live Delay.
    const kind = i % 4, is = async (id, check, ms = 8000) => { await one.click(id); await phoneShows(one, id, check, ms).catch(e => console.log("      before:", e.message.slice(0, 200))); };
    let last = "", was;
    await part("live", live2);
    if (kind === 3) { await is("#btnSave", s => s.receipt === "Saved clip"); await sleep(800); }
    await is("#btnRew", s => s.mode === "Look-Back" && !s.off);
    await is("#btnPlay", s => s.buttons.includes("Play")); await sleep(600); await is("#btnPlay", s => s.buttons.includes("Pause"));
    if (kind !== 2) for (const v of ["0.5", "0.25", "1"]) await is(`[data-spd="${v}"]`, s => s.buttons.includes(`${v}x (on)`));
    if (kind === 0 || kind === 2) await is("#btnSave", s => s.receipt === "Saved clip", 20000);
    log = []; t0 = Date.now(); await is("#btnLive", s => s.mode === "Live Delay" && !s.off); log.push(`${at()} live again, kind ${kind}`); if (i % 8 < 4) await one.screenshot({ path: "/tmp/x.png" }); t0 = Date.now();
    await one.click("#btnRew"); await one.click("#btnRew"); await one.click("#btnPlay");
    while (Date.now() - t0 < 6000) { was = await readPhone(one); const now = `${was.mode} ${was.time.slice(0, 4)} ${was.off ? "off" : ""} ${was.context} ${was.buttons[1]} ${was.receipt}`; if (now.replace(/\d+/g, "") !== last) { log.push(`${at()} = ${now}`); last = now.replace(/\d+/g, ""); } if (was.mode === "Live Delay" && Date.now() - t0 > 1500 && !log.done) { log.done = 1; shot(`lost-${i}`); } await sleep(60); }
    if (was.mode !== "Look-Back") { lost++; console.log(`   lost ${i} kind ${kind}:\n      ${log.join("\n      ")}`); }
  }
  console.log(`RESULT quick presses on the phone: Look-Back ended by itself ${lost} of ${all}`);
  console.log(bad ? `${bad} WRONG` : "Everything went as it should.");
}).catch(e => { bad++; console.log("WRONG the test stopped:", e.stack); });
process.exit(bad ? 1 : 0);
