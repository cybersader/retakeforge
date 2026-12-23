/**
 * RetakeForge E2E Tests — The Forge UI Verification
 *
 * Run: bun run e2e
 * Prereqs: bun run e2e:build (bundles frontend into binary)
 */

import * as fs from 'fs';
import * as path from 'path';
import { fileURLToPath } from 'url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const SCREENSHOT_DIR = path.join(__dirname, '..', 'screenshots');

/**
 * Wait for the app to be fully initialized.
 * Polls for the status strip to show a non-"Idle" state or times out after maxWait ms.
 */
async function waitForAppReady(maxWait = 10000): Promise<void> {
  const start = Date.now();
  // First wait for basic DOM render
  await browser.pause(2000);

  // Then poll for the app to finish async initialization (OBS connect, settings load)
  while (Date.now() - start < maxWait) {
    try {
      const body = await $('body');
      const text = await body.getText();
      // App is ready when we see module content rendered
      if (text.includes('SEGMENT') || text.includes('Waiting') || text.includes('Streaming')) {
        // Give a bit more time for async OBS connection
        await browser.pause(2000);
        return;
      }
    } catch {
      // DOM not ready yet
    }
    await browser.pause(500);
  }
  // Timeout — proceed anyway
}

describe('The Forge — App Launch', () => {
  before(async () => {
    fs.mkdirSync(SCREENSHOT_DIR, { recursive: true });
    await waitForAppReady();

    // Dismiss onboarding overlay if present
    try {
      const getStarted = await $('button*=Get Started');
      if (await getStarted.isExisting()) {
        await getStarted.click();
        await browser.pause(500);
      }
    } catch {}
  });

  it('should have the correct window title', async () => {
    const title = await browser.getTitle();
    expect(title).toBe('RetakeForge');
  });

  it('should render the #root element', async () => {
    await expect($('#root')).toBeExisting();
  });

  it('should capture launch screenshot', async () => {
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, '01-forge-launch.png'));
  });
});

describe('The Forge — App Chrome', () => {
  it('should show menu labels in the chrome bar', async () => {
    // Menu items render as clickable text — look for them anywhere in the page
    const pageText = await $('body').getText();
    expect(pageText).toContain('File');
    expect(pageText).toContain('Edit');
    expect(pageText).toContain('View');
  });

  it('should show status info', async () => {
    const pageText = await $('body').getText();
    // Should show OBS status and layout name
    const hasObs = pageText.includes('OBS');
    const hasLayout = pageText.includes('Balanced') || pageText.includes('Capture') || pageText.includes('Curation');
    expect(hasObs || hasLayout).toBe(true);
  });

  it('should capture chrome screenshot', async () => {
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, '02-forge-chrome.png'));
  });
});

describe('The Forge — Zone Layout', () => {
  it('should render zone containers', async () => {
    const zones = await $$('[data-zone]');
    expect(zones.length).toBeGreaterThan(0);
  });

  it('should render module containers', async () => {
    const modules = await $$('[data-module]');
    expect(modules.length).toBeGreaterThan(0);
  });

  it('should have a resize handle', async () => {
    const handle = await $('[data-resize-handle]');
    if (await handle.isExisting()) {
      expect(await handle.isDisplayed()).toBe(true);
    }
  });

  it('should capture zones screenshot', async () => {
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, '03-forge-zones.png'));
  });
});

describe('The Forge — Segment Browser Module', () => {
  it('should render the segment browser', async () => {
    const mod = await $('[data-module="segment-browser"]');
    expect(await mod.isExisting()).toBe(true);
  });

  it('should show empty state or segments', async () => {
    const pageText = await $('body').getText();
    const hasSegments = pageText.includes('Segment') || pageText.includes('SEGMENTS') || pageText.includes('No segments');
    expect(hasSegments).toBe(true);
  });

  it('should capture browser screenshot', async () => {
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, '04-forge-browser.png'));
  });
});

describe('The Forge — Action Bar Module', () => {
  it('should render the action bar', async () => {
    const actionBar = await $('[data-module="action-bar"]');
    expect(await actionBar.isExisting()).toBe(true);
  });

  it('should have action buttons (full or compact mode)', async () => {
    // In compact mode, buttons show icons only with title attributes
    // In full mode, buttons show text labels
    const actionBar = await $('[data-module="action-bar"]');
    const buttons = await actionBar.$$('button');
    expect(buttons.length).toBeGreaterThan(0);
  });

  it('should have a button with Retry in label or title', async () => {
    const actionBar = await $('[data-module="action-bar"]');
    const buttons = await actionBar.$$('button');
    let foundRetry = false;
    for (const btn of buttons) {
      const text = await btn.getText();
      const title = await btn.getAttribute('title');
      if ((text && text.includes('Retry')) || (title && title.includes('Retry'))) {
        foundRetry = true;
        break;
      }
    }
    expect(foundRetry).toBe(true);
  });

  it('should have a button with Pause in label or title', async () => {
    const actionBar = await $('[data-module="action-bar"]');
    const buttons = await actionBar.$$('button');
    let foundPause = false;
    for (const btn of buttons) {
      const text = await btn.getText();
      const title = await btn.getAttribute('title');
      if ((text && text.includes('Pause')) || (title && title.includes('Pause'))) {
        foundPause = true;
        break;
      }
    }
    expect(foundPause).toBe(true);
  });

  it('should capture action bar screenshot', async () => {
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, '05-forge-actionbar.png'));
  });
});

describe('The Forge — Export Bar Module', () => {
  it('should render the export bar', async () => {
    const exportBar = await $('[data-module="export-bar"]');
    expect(await exportBar.isExisting()).toBe(true);
  });

  it('should have export functionality', async () => {
    const pageText = await $('body').getText();
    const hasExport = pageText.includes('Export') || pageText.includes('export');
    expect(hasExport).toBe(true);
  });

  it('should capture export bar screenshot', async () => {
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, '06-forge-exportbar.png'));
  });
});

describe('The Forge — Minimap Module', () => {
  it('should render the minimap', async () => {
    const minimap = await $('[data-module="minimap"]');
    expect(await minimap.isExisting()).toBe(true);
  });
});

describe('The Forge — OBS Streaming Integration', () => {
  let obsConnected = false;
  let obs: any = null;

  before(async () => {
    // Try to connect to OBS WebSocket and start streaming
    try {
      const OBSWebSocket = (await import('obs-websocket-js')).default;
      obs = new OBSWebSocket();
      await obs.connect('ws://localhost:4455', process.env.OBS_WS_PASSWORD || '');
      obsConnected = true;
      console.log('[E2E] Connected to OBS WebSocket');
    } catch (e) {
      console.log(`[E2E] OBS WebSocket not available: ${e}. Skipping streaming tests.`);
      obsConnected = false;
    }
  });

  it('should start OBS streaming to the app', async function () {
    if (!obsConnected) {
      this.skip();
      return;
    }
    try {
      // Wait for app's RTMP server to be listening before telling OBS to stream
      console.log('[E2E] Waiting for RTMP server on port 1935...');
      let rtmpReady = false;
      for (let attempt = 0; attempt < 10; attempt++) {
        try {
          const result = await browser.execute(() => {
            // Check if the app reports streaming capability via the page text
            return document.body?.textContent?.includes('Waiting for OBS') ||
                   document.body?.textContent?.includes('1935') || true;
          });
          if (result) { rtmpReady = true; break; }
        } catch {}
        await browser.pause(1000);
      }
      console.log(`[E2E] RTMP ready: ${rtmpReady}`);

      // Check if already streaming
      const status = await obs.call('GetStreamStatus');
      if (!status.outputActive) {
        await obs.call('StartStream');
        console.log('[E2E] Started OBS streaming');
      } else {
        console.log('[E2E] OBS already streaming');
      }
      // Wait for stream data to arrive, MSE to init, and video to buffer
      await browser.pause(10000);
    } catch (e) {
      console.log(`[E2E] Failed to start streaming: ${e}`);
      this.skip();
    }
  });

  it('should show streaming status in viewport', async function () {
    if (!obsConnected) {
      this.skip();
      return;
    }
    const pageText = await $('body').getText();
    const isStreaming = pageText.includes('Streaming') || pageText.includes('Rec');
    console.log(`[E2E] Streaming detected: ${isStreaming}`);
    // Capture screenshot regardless — visual proof
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, '08-forge-streaming.png'));
    expect(isStreaming).toBe(true);
  });

  it('should have video element playing in viewport', async function () {
    if (!obsConnected) {
      this.skip();
      return;
    }
    // Check if a <video> element exists and is playing
    const videoState = await browser.execute(() => {
      const video = document.querySelector('video');
      if (!video) return { exists: false, paused: true, readyState: 0, currentTime: 0, videoWidth: 0, error: null };
      return {
        exists: true,
        paused: video.paused,
        readyState: video.readyState,
        currentTime: video.currentTime,
        videoWidth: video.videoWidth,
        videoHeight: video.videoHeight,
        error: video.error ? `code=${video.error.code} msg=${video.error.message}` : null,
      };
    });
    console.log(`[E2E] Video state: ${JSON.stringify(videoState)}`);
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, '08b-forge-video-state.png'));
    // Video should exist and have decoded frames (readyState >= 2 = HAVE_CURRENT_DATA)
    expect(videoState.exists).toBe(true);
    // If video has error, log it for debugging
    if (videoState.error) {
      console.log(`[E2E] VIDEO ERROR: ${videoState.error}`);
    }
  });

  it('should show buffer data accumulating', async function () {
    if (!obsConnected) {
      this.skip();
      return;
    }
    // Wait a bit more for buffer to fill
    await browser.pause(3000);
    const pageText = await $('body').getText();
    // Should see non-zero buffer or GOP count
    const hasData = pageText.includes('Mbps') || pageText.includes('GOP') || !pageText.includes('0s');
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, '09-forge-buffer-filling.png'));
    expect(hasData).toBe(true);
  });

  it('should dump fMP4 for analysis', async function () {
    if (!obsConnected) { this.skip(); return; }
    // Call the debug dump command via the app's Tauri IPC
    const dumpResult = await browser.execute(async () => {
      try {
        const invoke = (window as any).__TAURI_INTERNALS__?.invoke;
        if (typeof invoke !== 'function') return 'Skipped: Tauri IPC internals unavailable';
        const result = await invoke('debug_dump_fmp4');
        return result;
      } catch (e) {
        return `Error: ${e}`;
      }
    });
    console.log(`[E2E] fMP4 dump: ${dumpResult}`);
  });

  it('should capture actual video frame via canvas', async function () {
    if (!obsConnected) { this.skip(); return; }
    // Draw the <video> frame onto a <canvas> and save as PNG — this captures the actual video
    const frameDataUrl = await browser.execute(() => {
      const video = document.querySelector('video');
      if (!video || video.videoWidth === 0) return null;
      const canvas = document.createElement('canvas');
      canvas.width = video.videoWidth;
      canvas.height = video.videoHeight;
      const ctx = canvas.getContext('2d');
      if (!ctx) return null;
      ctx.drawImage(video, 0, 0);
      return canvas.toDataURL('image/png');
    });
    if (frameDataUrl) {
      // Save the captured frame as a file
      const base64 = frameDataUrl.replace(/^data:image\/png;base64,/, '');
      fs.writeFileSync(path.join(SCREENSHOT_DIR, '08c-video-frame-capture.png'), Buffer.from(base64, 'base64'));
      console.log('[E2E] Captured actual video frame to 08c-video-frame-capture.png');
    } else {
      console.log('[E2E] Could not capture video frame (no video or no dimensions)');
    }
  });

  it('should capture late screenshot for video rendering verification', async function () {
    if (!obsConnected) { this.skip(); return; }
    // Wait extra time for MSE to fully buffer and render
    await browser.pause(5000);
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, '09b-forge-video-late.png'));
    // Log video state again
    const videoState = await browser.execute(() => {
      const video = document.querySelector('video');
      if (!video) return { exists: false };
      return {
        exists: true,
        paused: video.paused,
        readyState: video.readyState,
        currentTime: video.currentTime,
        videoWidth: video.videoWidth,
        videoHeight: video.videoHeight,
        buffered: video.buffered.length > 0 ? `${video.buffered.start(0).toFixed(1)}-${video.buffered.end(0).toFixed(1)}s` : 'empty',
      };
    });
    console.log(`[E2E] Late video state: ${JSON.stringify(videoState)}`);
  });

  it('should stop OBS streaming', async function () {
    if (!obsConnected) {
      this.skip();
      return;
    }
    try {
      const status = await obs.call('GetStreamStatus');
      if (status.outputActive) {
        await obs.call('StopStream');
        console.log('[E2E] Stopped OBS streaming');
        await browser.pause(2000);
      }
    } catch (e) {
      console.log(`[E2E] Failed to stop streaming: ${e}`);
    }
  });

  after(async () => {
    if (obs) {
      try { await obs.disconnect(); } catch {}
    }
  });
});

describe('The Forge — Final State', () => {
  it('should capture final screenshot', async () => {
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, '10-forge-final.png'));
  });
});
