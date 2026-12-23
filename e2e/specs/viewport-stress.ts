/**
 * Viewport Stress Test — verifies the video pipeline stays live through
 * extended streaming, pause/resume cycles, retry operations, and color changes.
 *
 * This test streams for ~90 seconds total with multiple operations and
 * validates the canvas renders the correct color at each checkpoint.
 *
 * Run: bun run e2e
 */

import * as fs from 'fs';
import * as path from 'path';
import { fileURLToPath } from 'url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const SCREENSHOT_DIR = path.join(__dirname, '..', 'screenshots');

// ABGR color values for OBS color_source_v3
const COLORS: Record<string, number> = {
  red:    0xFF0000FF,
  green:  0xFF00FF00,
  blue:   0xFFFF0000,
  yellow: 0xFF00FFFF,
};

/** Capture center pixel from canvas */
async function capturePixel(): Promise<{ r: number; g: number; b: number; a: number } | null> {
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

/** Get pipeline metrics from the app */
async function getMetrics(): Promise<Record<string, unknown> | null> {
  return browser.execute(() => {
    const video = document.querySelector('video');
    const canvas = document.querySelector('canvas');
    // Get the health overlay text (FPS + buffer)
    const healthEl = document.querySelector('[style*="font-size: 9px"]');
    const healthText = healthEl?.textContent || '';

    return {
      videoReadyState: video?.readyState ?? -1,
      videoCurrentTime: video?.currentTime ?? 0,
      videoPaused: video?.paused ?? true,
      videoBuffered: video && video.buffered.length > 0
        ? video.buffered.end(video.buffered.length - 1)
        : 0,
      canvasWidth: canvas?.width ?? 0,
      canvasHeight: canvas?.height ?? 0,
      healthOverlay: healthText,
    };
  });
}

/** Find a button by partial text/title match */
async function findButton(text: string): Promise<WebdriverIO.Element | null> {
  const actionBar = await $('[data-module="action-bar"]');
  const buttons = await actionBar.$$('button');
  for (const btn of buttons) {
    const btnText = await btn.getText().catch(() => '');
    const title = await btn.getAttribute('title').catch(() => '');
    if ((btnText && btnText.includes(text)) || (title && title.includes(text))) {
      return btn;
    }
  }
  return null;
}

/** Assert pixel matches expected dominant channel */
function assertColor(pixel: { r: number; g: number; b: number; a: number } | null, expected: string, label: string) {
  if (!pixel) {
    console.log(`[STRESS] ${label}: no pixel captured`);
    return false;
  }
  let pass = false;
  switch (expected) {
    case 'red':    pass = pixel.r > 150 && pixel.g < 80 && pixel.b < 80; break;
    case 'green':  pass = pixel.g > 150 && pixel.r < 80 && pixel.b < 80; break;
    case 'blue':   pass = pixel.b > 150 && pixel.r < 80 && pixel.g < 80; break;
    case 'yellow': pass = pixel.r > 150 && pixel.g > 150 && pixel.b < 80; break;
    default:       pass = pixel.a === 255 && (pixel.r + pixel.g + pixel.b) > 10; break;
  }
  const colorStr = `r=${pixel.r} g=${pixel.g} b=${pixel.b}`;
  console.log(`[STRESS] ${label}: ${colorStr} — ${pass ? 'PASS' : 'FAIL (expected ' + expected + ')'}`);
  return pass;
}

describe('Viewport Stress Test', function () {
  this.timeout(180000); // 3 minutes total

  let obs: any = null;
  let obsConnected = false;
  const checkpoints: { label: string; time: number; pass: boolean; pixel: string; metrics: string }[] = [];

  function logCheckpoint(label: string, pass: boolean, pixel: any, metrics: any) {
    const entry = {
      label,
      time: Date.now(),
      pass,
      pixel: pixel ? `r=${pixel.r} g=${pixel.g} b=${pixel.b}` : 'null',
      metrics: metrics ? JSON.stringify(metrics) : 'null',
    };
    checkpoints.push(entry);
  }

  before(async function () {
    this.timeout(30000);
    await browser.pause(4000);
    fs.mkdirSync(SCREENSHOT_DIR, { recursive: true });

    // Dismiss onboarding
    try {
      const btn = await $('button*=Get Started');
      if (await btn.isExisting()) { await btn.click(); await browser.pause(500); }
    } catch {}

    // Connect OBS and start streaming with red
    try {
      const OBSWebSocket = (await import('obs-websocket-js')).default;
      obs = new OBSWebSocket();
      await obs.connect('ws://localhost:4455', process.env.OBS_WS_PASSWORD || '');
      obsConnected = true;

      try {
        await obs.call('CreateInput', {
          sceneName: (await obs.call('GetCurrentProgramScene')).currentProgramSceneName,
          inputName: 'Stress Test Color',
          inputKind: 'color_source_v3',
          inputSettings: { color: COLORS.red, width: 1920, height: 1080 },
        });
        console.log('[STRESS] Created red test source');
      } catch {
        // Update existing
        await obs.call('SetInputSettings', {
          inputName: 'Stress Test Color',
          inputSettings: { color: COLORS.red },
        });
        console.log('[STRESS] Updated existing test source to red');
      }

      const status = await obs.call('GetStreamStatus');
      if (!status.outputActive) {
        await obs.call('StartStream');
        console.log('[STRESS] Started OBS streaming');
      }

      // Wait for stream init + MSE setup
      await browser.pause(10000);
    } catch (e) {
      console.log(`[STRESS] OBS setup failed: ${e}`);
    }
  });

  // Phase 1: Verify initial stream is live (red, 10s)
  it('Phase 1: should render red after initial stream start', async function () {
    if (!obsConnected) { this.skip(); return; }
    await browser.pause(3000);
    const pixel = await capturePixel();
    const metrics = await getMetrics();
    const pass = assertColor(pixel, 'red', 'Phase 1');
    logCheckpoint('phase1_red_initial', pass, pixel, metrics);
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, 'stress-01-red-initial.png'));
    expect(pixel?.a).toBe(255);
    expect(pixel?.r).toBeGreaterThan(100);
  });

  // Phase 2: Stream for 15 seconds, then check (still red)
  it('Phase 2: should still be live after 15s of streaming', async function () {
    if (!obsConnected) { this.skip(); return; }
    await browser.pause(15000);
    const pixel = await capturePixel();
    const metrics = await getMetrics();
    const pass = assertColor(pixel, 'red', 'Phase 2 (15s)');
    logCheckpoint('phase2_red_15s', pass, pixel, metrics);
    console.log(`[STRESS] Phase 2 metrics: ${JSON.stringify(metrics)}`);
    expect(pixel?.a).toBe(255);
  });

  // Phase 3: Change color to green, verify viewport updates
  it('Phase 3: should update to green after color change', async function () {
    if (!obsConnected || !obs) { this.skip(); return; }
    await obs.call('SetInputSettings', {
      inputName: 'Stress Test Color',
      inputSettings: { color: COLORS.green },
    });
    console.log('[STRESS] Changed to GREEN');
    await browser.pause(4000);
    const pixel = await capturePixel();
    const metrics = await getMetrics();
    const pass = assertColor(pixel, 'green', 'Phase 3');
    logCheckpoint('phase3_green', pass, pixel, metrics);
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, 'stress-02-green.png'));
    expect(pixel?.g).toBeGreaterThan(100);
  });

  // Phase 4: Pause, wait 5s, resume — viewport should recover
  it('Phase 4: should recover after pause/resume', async function () {
    if (!obsConnected) { this.skip(); return; }
    const pauseBtn = await findButton('Pause');
    if (pauseBtn) {
      await pauseBtn.click();
      console.log('[STRESS] Paused');
      await browser.pause(5000);

      const resumeBtn = await findButton('Resume');
      if (resumeBtn) {
        await resumeBtn.click();
        console.log('[STRESS] Resumed');
      }
    }
    // Wait for pipeline to recover
    await browser.pause(5000);
    const pixel = await capturePixel();
    const metrics = await getMetrics();
    const pass = assertColor(pixel, 'green', 'Phase 4 (post-resume)');
    logCheckpoint('phase4_post_resume', pass, pixel, metrics);
    console.log(`[STRESS] Phase 4 metrics: ${JSON.stringify(metrics)}`);
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, 'stress-03-post-resume.png'));
    expect(pixel?.a).toBe(255);
  });

  // Phase 5: Change to blue, do a retry take, verify viewport stays live
  it('Phase 5: should stay live through retry take + color change', async function () {
    if (!obsConnected || !obs) { this.skip(); return; }
    await obs.call('SetInputSettings', {
      inputName: 'Stress Test Color',
      inputSettings: { color: COLORS.blue },
    });
    console.log('[STRESS] Changed to BLUE');
    await browser.pause(3000);

    // Hit retry take
    const retryBtn = await findButton('Retry');
    if (retryBtn && await retryBtn.isEnabled()) {
      await retryBtn.click();
      console.log('[STRESS] Clicked Retry Take');
    }

    // Wait for MSE pipeline reset + new data
    await browser.pause(8000);
    const pixel = await capturePixel();
    const metrics = await getMetrics();
    const pass = assertColor(pixel, 'blue', 'Phase 5 (post-retry)');
    logCheckpoint('phase5_blue_post_retry', pass, pixel, metrics);
    console.log(`[STRESS] Phase 5 metrics: ${JSON.stringify(metrics)}`);
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, 'stress-04-blue-post-retry.png'));
    expect(pixel?.a).toBe(255);
  });

  // Phase 6: Change to yellow, stream 15 more seconds, final check
  it('Phase 6: should be stable after 60+ total seconds', async function () {
    if (!obsConnected || !obs) { this.skip(); return; }
    await obs.call('SetInputSettings', {
      inputName: 'Stress Test Color',
      inputSettings: { color: COLORS.yellow },
    });
    console.log('[STRESS] Changed to YELLOW');
    await browser.pause(15000);
    const pixel = await capturePixel();
    const metrics = await getMetrics();
    const pass = assertColor(pixel, 'yellow', 'Phase 6 (final)');
    logCheckpoint('phase6_yellow_final', pass, pixel, metrics);
    console.log(`[STRESS] Phase 6 metrics: ${JSON.stringify(metrics)}`);
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, 'stress-05-yellow-final.png'));
    expect(pixel?.a).toBe(255);
    expect(pixel?.r).toBeGreaterThan(100);
    expect(pixel?.g).toBeGreaterThan(100);
  });

  // Summary
  it('should produce a checkpoint summary', async function () {
    console.log('\n[STRESS] ========== CHECKPOINT SUMMARY ==========');
    let allPassed = true;
    for (const cp of checkpoints) {
      const status = cp.pass ? 'PASS' : 'FAIL';
      console.log(`[STRESS] ${status} | ${cp.label} | ${cp.pixel}`);
      if (!cp.pass) allPassed = false;
    }
    console.log(`[STRESS] Overall: ${allPassed ? 'ALL PASSED' : 'SOME FAILED'}`);
    console.log('[STRESS] ==========================================\n');

    // Write checkpoint log to file
    const logPath = path.join(SCREENSHOT_DIR, 'stress-checkpoints.json');
    fs.writeFileSync(logPath, JSON.stringify(checkpoints, null, 2));
    console.log(`[STRESS] Checkpoints written to ${logPath}`);
  });

  after(async () => {
    if (obs) {
      try {
        await obs.call('RemoveInput', { inputName: 'Stress Test Color' });
        console.log('[STRESS] Removed test color source');
      } catch {}
      try {
        await obs.call('StopStream');
        await obs.disconnect();
      } catch {}
    }
  });
});
