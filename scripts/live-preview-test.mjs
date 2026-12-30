#!/usr/bin/env bun
// The live preview in Capture, with a stand-in for the media part of WebKitGTK. As measured in the packaged app, a jump
// that is made before the first picture never ends: `currentTime` moves on, and nothing is decoded.
import { clickText, createSectionRunner, navigate, openProject, standalone, waitFor, withBase } from "./lib/browser.mjs";

/** Runs in the page. `broken` players take the video and show nothing. */
function standIn() {
  const setup = window.__media = { broken: 0, players: 0, jumps: 0, drawn: 0 };
  const of = new WeakMap(), sources = new Map();
  const ranges = list => ({ length: list.length, start: i => list[i][0], end: i => list[i][1] });
  class FakeBuffer extends EventTarget {
    timestampOffset = 0; updating = false; list = [];
    get buffered() { return ranges(this.list); }
    done() {
      this.updating = true;
      setTimeout(() => {
        this.updating = false; this.dispatchEvent(new Event("updateend"));
        // The first picture comes a moment later, also in a paused player.
        setTimeout(() => {
          const p = this.player, range = this.list.at(-1);
          if (!p || p.shown || p.seeking || p.broken || !range || p.time < this.list[0][0] || p.time >= range[1]) return;
          p.shown = true;
          for (const name of ["loadeddata", "canplay"]) p.video.dispatchEvent(new Event(name));
          if (!p.paused) p.video.dispatchEvent(new Event("playing"));
        }, 50);
      }, 5);
    }
    appendBuffer(data) {
      if (data.byteLength > 1) {
        const at = Number(new DataView(data).getBigUint64(16)) / 90_000 + this.timestampOffset, last = this.list.at(-1);
        if (last && Math.abs(last[1] - at) < 0.05) last[1] = at + 1; else this.list.push([at, at + 1]);
      }
      this.done();
    }
    remove(from, to) { this.list = this.list.filter(r => r[1] > to).map(r => [Math.max(r[0], to), r[1]]); this.done(); }
  }
  window.MediaSource = class extends EventTarget {
    static isTypeSupported() { return true; }
    readyState = "closed";
    addSourceBuffer() { this.buffer = new FakeBuffer(); this.buffer.player = this.player; return this.buffer; }
    endOfStream() { this.over = true; }
  };
  const url = URL.createObjectURL;
  URL.createObjectURL = thing => {
    if (!(thing instanceof window.MediaSource)) return url.call(URL, thing);
    const name = `blob:stand-in-${sources.size}`;
    sources.set(name, thing); return name;
  };
  const proto = HTMLMediaElement.prototype;
  const define = (target, name, get, set) => Object.defineProperty(target, name, { configurable: true, get, set });
  define(proto, "src", function () { return of.get(this)?.src ?? ""; }, function (src) {
    const source = sources.get(src);
    source.player = { video: this, src, source, time: 0, seeking: false, shown: false, paused: true, broken: setup.broken-- > 0 };
    of.set(this, source.player);
    setup.players++;
    setTimeout(() => { source.readyState = "open"; source.dispatchEvent(new Event("sourceopen")); }, 10);
  });
  // The clock of a video outside the visible part of the page stands still. WebKit rounds the edges of that part to
  // whole pixels, as measured with heights of 192.28 (stands) and 213.75 (plays).
  const inView = video => {
    const v = video.getBoundingClientRect();
    if (!v.width) return false;
    for (let up = video.parentElement; up; up = up.parentElement) {
      const style = getComputedStyle(up);
      if (style.position === "fixed") return true; // Nothing around it cuts it off.
      if (style.overflow === "visible") continue;
      const b = up.getBoundingClientRect();
      if (v.y >= Math.round(b.bottom) || v.bottom <= Math.round(b.y) || v.x >= Math.round(b.right) || v.right <= Math.round(b.x)) return false;
    }
    return true;
  };
  const edge = p => p?.source?.buffer?.list.at(-1);
  const play = p => {
    const range = edge(p);
    if (!p || p.paused || p.seeking || p.broken || !range) return p?.time ?? 0;
    const now = performance.now();
    p.clock ??= now;
    if (p.shown && inView(p.video)) p.time = Math.min(range[1], p.time + (now - p.clock) / 1000);
    p.clock = now;
    if (p.source.over && p.time >= range[1] && !p.ended) {
      p.ended = p.paused = true;
      // As in WebKitGTK, the clock is back at 0 before the page hears of the end.
      setTimeout(() => { p.time = 0; p.video.dispatchEvent(new Event("ended")); }, 5);
    }
    return p.time;
  };
  define(proto, "currentTime", function () { return play(of.get(this)); }, function (to) {
    const p = of.get(this); if (!p) return;
    setup.jumps++; p.time = to; p.clock = undefined; p.ended = false;
    if (!p.shown) { p.seeking = true; return; } // This is the fault.
    setTimeout(() => this.dispatchEvent(new Event("seeked")), 5);
  });
  define(proto, "seeking", function () { return !!of.get(this)?.seeking; });
  define(proto, "paused", function () { return of.get(this)?.paused ?? true; });
  define(proto, "buffered", function () { return of.get(this)?.source?.buffer?.buffered ?? ranges([]); });
  define(proto, "readyState", function () { const p = of.get(this); play(p); return p?.shown ? 3 : edge(p) ? 1 : 0; });
  define(HTMLVideoElement.prototype, "videoWidth", function () { return edge(of.get(this)) ? 640 : 0; });
  define(HTMLVideoElement.prototype, "videoHeight", function () { return edge(of.get(this)) ? 360 : 0; });
  proto.play = function () {
    const p = of.get(this);
    if (p) { p.paused = false; if (p.shown) setTimeout(() => this.dispatchEvent(new Event("playing")), 5); }
    return Promise.resolve();
  };
  proto.pause = function () { const p = of.get(this); if (p) p.paused = true; };
  proto.load = function () {};
  const drawImage = CanvasRenderingContext2D.prototype.drawImage;
  CanvasRenderingContext2D.prototype.drawImage = function (from, ...rest) {
    if (!(from instanceof HTMLVideoElement)) return drawImage.call(this, from, ...rest);
    setup.drawn++;
    if (!of.get(from)?.shown || !inView(from)) return; // A video without a picture draws nothing.
    this.fillStyle = "rgb(40, 92, 132)"; this.fillRect(...rest);
  };
  const base64 = bytes => btoa(String.fromCharCode(...new Uint8Array(bytes)));
  window.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
    transformCallback: () => 1,
    async invoke(command, args) {
      if (command === "get_fmp4_init_segment") return { data: base64([0]), codec: "avc1.64001E" };
      if (command === "get_playback_plan_evidence") return {
        items: args.seqs.map(seq => ({ seq, durationMs: 1000, hasAudio: false })), missing: [], audio: "absent", audioHeader: "missing", videoHeader: "usable",
        videoInit: { data: base64([0]), codec: "avc1.64001E" }, audioInit: null, sampleWithAudio: [], sampleWithoutAudio: args.seqs.slice(0, 1),
      };
      if (command === "get_gop_durations") return Array.from({ length: args.lastSeq - args.firstSeq + 1 }, (_, i) => [args.firstSeq + i, 1000]);
      if (command === "log_frontend" || command === "plugin:event|listen") return 1;
      if (command !== "get_fmp4_media_segment") return new Promise(() => {}); // Nothing else answers.
      const view = new DataView(new ArrayBuffer(64));
      view.setUint32(8, 0x74666474); view.setUint8(12, 1); view.setBigUint64(16, BigInt(Math.round((args.baseMs ?? args.gopIndex * 1000) * 90)));
      return base64(view.buffer);
    },
  };
}

export async function livePreviewTest(page, base) {
  const { results, run } = createSectionRunner(page, "live-preview");
  page.setDefaultTimeout(8_000);
  // The players behave like those of WebKitGTK, so the page has to believe that it runs there, on every system.
  await page.setUserAgent("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15");
  await page.setViewport({ width: 1440, height: 900 });
  await openProject(page, base);
  // From now on every page starts without video. It arrives once the stand-in is there.
  await page.evaluateOnNewDocument(() => { window.__RF_SIM_STATS__ = { gop_count: 0, gops_completed: 0 }; });
  const line = "Video is arriving. The preview cannot show it.";
  /** Opens the project again, with the stand-in, and lets the video arrive. */
  async function begin(broken) {
    await navigate(page, `${base}/?ui=forge&data=sim`);
    await page.waitForSelector('[data-rf-name="Start recording"]');
    await page.evaluate(standIn);
    await page.evaluate(count => {
      window.__media.broken = count;
      let total = 0;
      const arrive = () => { total++; window.__RF_SIM_STATS__ = { gop_count: Math.min(30, total), gops_completed: total, stream_session: 1 }; };
      arrive(); setInterval(arrive, 1000);
    }, broken);
  }
  /** The colour in the middle of the live picture. */
  const colour = () => page.evaluate(() => {
    const canvas = [...document.querySelectorAll("canvas")].find(c => c.clientWidth > 200);
    if (!canvas?.width) return [0, 0, 0];
    return [...canvas.getContext("2d").getImageData(canvas.width >> 1, canvas.height >> 1, 1, 1).data].slice(0, 3);
  });
  const said = () => page.evaluate(text => document.body.innerText.includes(text), line);
  const pause = ms => new Promise(done => setTimeout(done, ms));

  await run("theFirstPictureNeedsNoJump", async () => {
    await begin(0);
    await pause(7_000);
    const picture = await colour(), media = await page.evaluate(() => ({ ...window.__media })), text = await said();
    return { PASS: picture[2] > 100 && media.jumps === 0 && media.players === 1 && !text, picture, media, text };
  });

  await run("aStuckPreviewStartsAgain", async () => {
    await begin(1);
    await waitFor(page, () => window.__media.players === 2, 12_000);
    await pause(3_000);
    const picture = await colour(), text = await said();
    return { PASS: picture[2] > 100 && !text, picture, text };
  });

  await run("aMissingPreviewIsNamed", async () => {
    await begin(1_000);
    await waitFor(page, text => document.body.innerText.includes(text), 20_000, line);
    // Recording is as it was: the button is there and works.
    await page.click('[data-rf-name="Start recording"]');
    await waitFor(page, () => document.querySelector('[data-rf-name="Transport status"]')?.innerText.includes("REC"), 5_000);
    const named = await said();
    await page.evaluate(() => { window.__media.broken = 0; });
    await waitFor(page, text => !document.body.innerText.includes(text), 30_000, line);
    return { PASS: named && (await colour())[2] > 100, named };
  });

  const drawn = () => page.evaluate(() => window.__media.drawn);
  const tab = name => page.evaluate(text => [...document.querySelectorAll("button")].find(b => b.textContent.trim() === text).click(), name);

  await run("nobodyDrawsWhatNobodySees", async () => {
    await begin(0);
    await pause(4_000);
    await tab("Export");
    await pause(300);
    const before = await drawn();
    await pause(6_000);
    const hidden = await drawn() - before;
    await tab("Capture");
    await pause(150);
    const back = await drawn() - before, media = await page.evaluate(() => ({ ...window.__media }));
    return { PASS: before > 10 && hidden === 0 && back > 0 && media.players === 1 && (await colour())[2] > 100 && !(await said()), before, hidden, back, media };
  });

  const gone = () => waitFor(page, () => !document.querySelector('[data-rf-name="Take player"]'), 2_000);
  await run("everyNewSizeKeepsThePicture", async () => {
    await begin(0);
    await pause(3_000);
    // Looks at every frame: the middle of the picture, and how long it was dark.
    await page.evaluate(() => {
      const canvas = [...document.querySelectorAll("canvas")].find(c => c.clientWidth > 200), small = document.createElement("canvas");
      small.width = small.height = 1;
      const ctx = small.getContext("2d", { willReadFrequently: true });
      window.__dark = [];
      const look = () => {
        if (canvas.width) {
          ctx.clearRect(0, 0, 1, 1);
          ctx.drawImage(canvas, canvas.width / 2, canvas.height / 2, 1, 1, 0, 0, 1, 1);
          if (ctx.getImageData(0, 0, 1, 1).data[2] < 60) window.__dark.push(`${innerWidth}x${innerHeight} at ${devicePixelRatio}`);
        }
        requestAnimationFrame(look);
      };
      look();
    });
    const at = {};
    const check = async (name, ms = 700) => {
      const before = await drawn();
      await pause(ms);
      const { dark, size } = await page.evaluate(() => {
        const canvas = [...document.querySelectorAll("canvas")].find(c => c.clientWidth > 200), dark = [...new Set(window.__dark)];
        window.__dark = [];
        return { dark, size: `${canvas.width}x${canvas.height} in ${canvas.clientWidth}x${canvas.clientHeight}` };
      });
      at[name] = { ok: !dark.length && await drawn() - before > ms / 200, dark, size };
    };
    for (const deviceScaleFactor of [1, 1.25, 2]) {
      const size = (width, height) => page.setViewport({ width, height, deviceScaleFactor });
      await size(800, 500); await check(`small ${deviceScaleFactor}`);
      await size(1440, 900); await check(`large ${deviceScaleFactor}`);
      for (let i = 0; i < 12; i++) await size(800 + 53 * (i * 5 % 12), 500 + 33 * (i * 7 % 12)); // Quickly.
      await check(`quick ${deviceScaleFactor}`);
      for (let height = 500; height <= 530; height += 5) { await size(800, height); await pause(120); } // Slowly.
      await check(`slow ${deviceScaleFactor}`);
    }
    await page.setViewport({ width: 800, height: 500 });
    await page.click('[title="Fullscreen (F)"]');
    await check("theater");
    await page.keyboard.press("Escape");
    await check("back from theater");
    await page.click('[data-rf-name="Collapse all segments"]');
    await check("collapsed");
    const media = await page.evaluate(() => ({ ...window.__media }));
    await page.setViewport({ width: 1440, height: 900 });
    return { PASS: Object.values(at).every(a => a.ok) && media.players === 1 && media.jumps === 0 && !(await said()), at, media };
  });

  const loading = '[data-rf-name="Preview loading"]';
  /** Records a Take and plays it while the recording goes on. */
  async function playTake(broken) {
    await begin(0);
    await page.click('[data-rf-name="Start recording"]');
    await pause(4_000);
    await page.evaluate(count => { window.__media.broken = count; }, broken);
    await page.click('[data-rf-name="Play take"]');
    await page.waitForSelector('[data-rf-name="Take player"]');
  }

  await run("aTakeShowsItsPictureWithoutAnEarlyJump", async () => {
    await playTake(0);
    await waitFor(page, s => !document.querySelector(s), 5_000, loading);
    const error = await page.evaluate(() => document.querySelector('[data-rf-name="Preview error"]')?.innerText);
    return { PASS: !error, error };
  });

  await run("theNormalEndOfATakeIsNoFault", async () => {
    await playTake(0);
    await waitFor(page, () => document.querySelector('[data-rf-name="Play take"]')?.dataset.rfPlaystate === "ended" ||
      document.querySelector('[data-rf-name="Preview error"]'), 9_000);
    const error = await page.evaluate(() => document.querySelector('[data-rf-name="Preview error"]')?.innerText);
    // And it plays again.
    if (!error) {
      await page.click('[data-rf-name="Play take"]');
      await waitFor(page, () => document.querySelector('[data-rf-name="Play take"]').dataset.rfPlaystate === "playing", 3_000);
    }
    return { PASS: !error, error };
  });

  await run("aTakeWithoutAPictureEndsWithASentence", async () => {
    await playTake(2);
    // Escape works while it loads.
    await page.waitForSelector(loading);
    await page.keyboard.press("Escape");
    await gone();
    await page.click('[data-rf-name="Play take"]');
    await page.waitForSelector(loading);
    await waitFor(page, () => document.querySelector('[data-rf-name="Preview error"]')?.innerText.includes("The preview did not start."), 13_000);
    // The next player works.
    await clickText(page, /^retry$/i);
    await waitFor(page, s => !document.querySelector(s) && !document.querySelector('[data-rf-name="Preview error"]'), 5_000, loading);
    await page.keyboard.press("Escape");
    await gone();
    return { PASS: true };
  });

  /** What leads back to live, and where it stands. */
  const waysBack = () => page.evaluate(() => [...document.querySelectorAll('[data-rf-name="Back to live"], [data-rf-name="Preview loading"] button')].map(b => {
    const { x, y, width, height } = b.getBoundingClientRect();
    return { name: b.dataset.rfName ?? b.textContent.trim(), x: Math.round(x + width / 2), y: Math.round(y + height / 2) };
  }));

  await run("theWayBackStaysAtItsPlace", async () => {
    await playTake(1);
    await page.waitForSelector(loading);
    const loadingWays = await waysBack();
    await page.keyboard.press("Escape");
    await gone();
    await page.click('[data-rf-name="Play take"]');
    await waitFor(page, s => document.querySelector('[data-rf-name="Take player"]') && !document.querySelector(s), 5_000, loading);
    const playingWays = await waysBack();
    await page.keyboard.press("Escape");
    await gone();
    // A click leads back at every moment around the change.
    const closed = {};
    for (const ms of [0, 40, 60, 80, 100, 300, 600, 1000]) {
      await page.click('[data-rf-name="Play take"]');
      await pause(ms);
      await page.mouse.click(playingWays[0].x, playingWays[0].y);
      await pause(400);
      closed[ms] = await page.evaluate(() => !document.querySelector('[data-rf-name="Take player"]'));
    }
    return { PASS: loadingWays.length === 1 && JSON.stringify(loadingWays) === JSON.stringify(playingWays) && Object.values(closed).every(Boolean), loadingWays, playingWays, closed };
  });

  await run("aLatePressDoesNotCloseTheNextTake", async () => {
    await playTake(0);
    await page.keyboard.press("Escape");
    await gone();
    await page.keyboard.press("r");
    await waitFor(page, () => document.querySelectorAll('[data-rf-name="Play take"]').length === 2, 3_000);
    await pause(2_500);
    const play = index => page.evaluate(i => document.querySelectorAll('[data-rf-name="Play take"]')[i].click(), index);
    await play(0);
    await page.waitForSelector('[data-rf-name="Back to live"]');
    const [back] = (await waysBack()).filter(w => w.name === "Back to live");
    await page.mouse.move(back.x, back.y);
    await page.mouse.down();
    await play(1);
    await pause(200);
    await page.mouse.up();
    await pause(300);
    const open = await page.evaluate(() => !!document.querySelector('[data-rf-name="Take player"]'));
    await page.mouse.click(back.x, back.y);
    await gone();
    return { PASS: open, open };
  });

  await run("leavingThePageEndsATake", async () => {
    await playTake(0);
    await waitFor(page, s => !document.querySelector(s), 5_000, loading);
    await tab("Export");
    await gone();
    await tab("Capture");
    await pause(500);
    const back = await page.evaluate(() => !!document.querySelector('[data-rf-name="Take player"]'));
    return { PASS: !back, back };
  });

  await run("theAssembledPreviewClosesWhileItLoads", async () => {
    await begin(0);
    await page.click('[data-rf-name="Start recording"]');
    await pause(3_000);
    await tab("Export");
    await page.waitForSelector('[data-rf-name="Play assembled preview"]');
    await page.evaluate(() => { window.__media.broken = 1_000; });
    await page.click('[data-rf-name="Play assembled preview"]');
    await page.waitForSelector(loading);
    await page.keyboard.press("Escape");
    await gone();
    await page.click('[data-rf-name="Play assembled preview"]');
    await page.waitForSelector(loading);
    await clickText(page, /^cancel$/i);
    await gone();
    return { PASS: true };
  });

  await run("aClipInTheLibraryCanBeCancelled", async () => {
    await begin(0);
    await page.click('[data-rf-name="Start recording"]');
    await pause(3_000);
    await page.evaluate(() => { window.__media.broken = 1_000; });
    // Recorded footage plays there only in the desktop app.
    await page.evaluate(() => history.replaceState(history.state, "", "?ui=forge&data=live"));
    await page.click('[data-rf-name="Open library"]');
    await page.waitForSelector("button[data-take-id]");
    await page.click("button[data-take-id]");
    await page.waitForSelector(loading);
    await clickText(page, /^cancel$/i);
    await gone();
    await page.waitForSelector("button[data-take-id]");
    return { PASS: true };
  });

  return { PASS: Object.values(results).every(r => r?.PASS), results };
}

if (import.meta.main) await withBase(async base => {
  process.env.BASE = base;
  await standalone(livePreviewTest);
});
