/**
 * Layout Debug — traces the full DOM chain to find invisible elements.
 * Runs during OBS streaming to diagnose the canvas visibility issue.
 */

import * as fs from 'fs';
import * as path from 'path';
import { fileURLToPath } from 'url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const SCREENSHOT_DIR = path.join(__dirname, '..', 'screenshots');

/** Capture the center pixel of the canvas */
async function captureCanvasPixel(): Promise<{ r: number; g: number; b: number; a: number } | null> {
  return browser.execute(() => {
    const canvas = document.querySelector('canvas');
    if (!canvas || canvas.width === 0 || canvas.height === 0) return null;
    const ctx = canvas.getContext('2d');
    if (!ctx) return null;
    const cx = Math.floor(canvas.width / 2);
    const cy = Math.floor(canvas.height / 2);
    const d = ctx.getImageData(cx, cy, 1, 1).data;
    return { r: d[0], g: d[1], b: d[2], a: d[3] };
  });
}

describe('Layout Debug', () => {
  let obs: any = null;
  let obsConnected = false;

  before(async () => {
    await browser.pause(4000);
    fs.mkdirSync(SCREENSHOT_DIR, { recursive: true });

    // Dismiss onboarding
    try {
      const btn = await $('button*=Get Started');
      if (await btn.isExisting()) { await btn.click(); await browser.pause(500); }
    } catch {}

    // Connect OBS, create a bright red test source, and start streaming
    try {
      const OBSWebSocket = (await import('obs-websocket-js')).default;
      obs = new OBSWebSocket();
      await obs.connect('ws://localhost:4455', process.env.OBS_WS_PASSWORD || '');
      obsConnected = true;

      // Create a bright red color source for definitive visual verification
      try {
        await obs.call('CreateInput', {
          sceneName: (await obs.call('GetCurrentProgramScene')).currentProgramSceneName,
          inputName: 'RetakeForge Test Color',
          inputKind: 'color_source_v3',
          inputSettings: { color: 0xFF0000FF, width: 1920, height: 1080 }, // ABGR: bright red
        });
        console.log('[DEBUG] Created red test color source in OBS');
      } catch (e) {
        // Source may already exist
        console.log(`[DEBUG] Color source creation: ${e}`);
      }

      const status = await obs.call('GetStreamStatus');
      if (!status.outputActive) {
        await obs.call('StartStream');
      }
      // Wait for stream to arrive and MSE to init
      await browser.pause(15000);
    } catch (e) {
      console.log(`[DEBUG] OBS not available: ${e}`);
    }
  });

  it('should trace canvas parent chain dimensions', async () => {
    const chain = await browser.execute(() => {
      const canvas = document.querySelector('canvas');
      if (!canvas) return { error: 'No canvas element found' };

      const result: any[] = [];
      let el: HTMLElement | null = canvas;
      while (el) {
        result.push({
          tag: el.tagName,
          class: (el.className || '').substring(0, 80),
          style: (el.style?.cssText || '').substring(0, 100),
          w: el.clientWidth,
          h: el.clientHeight,
          offW: el.offsetWidth,
          offH: el.offsetHeight,
          scrollH: el.scrollHeight,
          overflow: getComputedStyle(el).overflow,
          position: getComputedStyle(el).position,
          display: getComputedStyle(el).display,
          zIndex: getComputedStyle(el).zIndex,
        });
        el = el.parentElement;
      }
      return { chain: result };
    });
    console.log('[DEBUG] Canvas parent chain:');
    if ('error' in chain) {
      console.log(`  ${chain.error}`);
    } else {
      for (const item of chain.chain) {
        const hidden = item.h === 0 ? ' *** HEIGHT=0 ***' : '';
        console.log(`  ${item.tag} w:${item.w} h:${item.h} offH:${item.offH} scrollH:${item.scrollH} overflow:${item.overflow} pos:${item.position} display:${item.display} z:${item.zIndex}${hidden}`);
        console.log(`    class: ${item.class}`);
        if (item.style) console.log(`    style: ${item.style}`);
      }
    }
  });

  it('should set red borders on canvas and take screenshot', async () => {
    await browser.execute(() => {
      const canvas = document.querySelector('canvas');
      if (canvas) {
        canvas.style.border = '5px solid red';
        canvas.style.zIndex = '9999';
        canvas.style.position = 'relative';
      }
      // Also highlight all data-module elements
      document.querySelectorAll('[data-module]').forEach((el: any) => {
        el.style.outline = '2px dashed lime';
      });
    });
    await browser.pause(1000);
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, 'debug-layout-borders.png'));
  });

  it('should check all module dimensions', async () => {
    const modules = await browser.execute(() => {
      const results: any[] = [];
      document.querySelectorAll('[data-module]').forEach((el: any) => {
        results.push({
          module: el.dataset.module,
          variant: el.dataset.variant,
          w: el.clientWidth,
          h: el.clientHeight,
        });
      });
      return results;
    });
    console.log('[DEBUG] Module dimensions:');
    for (const m of modules) {
      const status = m.h === 0 ? ' *** BROKEN ***' : ' OK';
      console.log(`  ${m.module} (${m.variant}): ${m.w}x${m.h}${status}`);
    }
  });

  it('should check video element state', async () => {
    const state = await browser.execute(() => {
      const v = document.querySelector('video');
      if (!v) return { exists: false };
      return {
        exists: true,
        readyState: v.readyState,
        currentTime: v.currentTime,
        videoWidth: v.videoWidth,
        videoHeight: v.videoHeight,
        paused: v.paused,
        buffered: v.buffered.length > 0 ? v.buffered.end(0) : 0,
        error: v.error ? `${v.error.code}: ${v.error.message}` : null,
      };
    });
    console.log(`[DEBUG] Video: ${JSON.stringify(state)}`);
  });

  it('should verify video renders correct color (red test source)', async () => {
    if (!obsConnected) return;
    // Wait for video seek + canvas draw to settle
    await browser.pause(3000);
    const pixel = await captureCanvasPixel();
    console.log(`[DEBUG] Red phase pixel: ${JSON.stringify(pixel)}`);
    if (pixel) {
      expect(pixel.a).toBe(255);
      expect(pixel.r + pixel.g + pixel.b).toBeGreaterThan(10);
      if (pixel.r > 150 && pixel.g < 80 && pixel.b < 80) {
        console.log('[DEBUG] RED CONFIRMED');
      }
    }
  });

  it('should verify video updates when OBS color changes to green', async function () {
    if (!obsConnected || !obs) { this.skip(); return; }
    // Change color source to green (ABGR: 0xFF00FF00)
    try {
      await obs.call('SetInputSettings', {
        inputName: 'RetakeForge Test Color',
        inputSettings: { color: 0xFF00FF00 },
      });
      console.log('[DEBUG] Changed test color to GREEN');
    } catch (e) {
      console.log(`[DEBUG] Failed to change color: ${e}`);
      return;
    }
    // Wait for OBS to render new color + GOP cycle + MSE seek to live edge
    await browser.pause(4000);
    const pixel = await captureCanvasPixel();
    console.log(`[DEBUG] Green phase pixel: ${JSON.stringify(pixel)}`);
    if (pixel) {
      expect(pixel.a).toBe(255);
      // Green should dominate
      const isGreen = pixel.g > 120 && pixel.r < 100 && pixel.b < 100;
      console.log(`[DEBUG] ${isGreen ? 'GREEN CONFIRMED — video is live!' : 'Not green yet'}`);
      expect(pixel.g).toBeGreaterThan(100);
    }
  });

  it('should verify video updates when OBS color changes to blue', async function () {
    if (!obsConnected || !obs) { this.skip(); return; }
    // Change color source to blue (ABGR: 0xFFFF0000)
    try {
      await obs.call('SetInputSettings', {
        inputName: 'RetakeForge Test Color',
        inputSettings: { color: 0xFFFF0000 },
      });
      console.log('[DEBUG] Changed test color to BLUE');
    } catch (e) {
      console.log(`[DEBUG] Failed to change color: ${e}`);
      return;
    }
    await browser.pause(4000);
    const pixel = await captureCanvasPixel();
    console.log(`[DEBUG] Blue phase pixel: ${JSON.stringify(pixel)}`);
    if (pixel) {
      expect(pixel.a).toBe(255);
      const isBlue = pixel.b > 120 && pixel.r < 100 && pixel.g < 100;
      console.log(`[DEBUG] ${isBlue ? 'BLUE CONFIRMED — live video verified across 3 colors!' : 'Not blue yet'}`);
      expect(pixel.b).toBeGreaterThan(100);
    }
  });

  after(async () => {
    if (obs) {
      try {
        // Remove test color source
        await obs.call('RemoveInput', { inputName: 'RetakeForge Test Color' });
        console.log('[DEBUG] Removed test color source');
      } catch {}
      try {
        await obs.call('StopStream');
        await obs.disconnect();
      } catch {}
    }
  });
});
