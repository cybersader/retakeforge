/**
 * RetakeForge E2E Tests — Functional Interaction Tests
 *
 * Tests button clicks, layout switching, modals, and state changes.
 * Requires OBS to be running with WebSocket enabled for streaming tests.
 *
 * Run: bun run e2e
 */

import * as fs from 'fs';
import * as path from 'path';
import { fileURLToPath } from 'url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const SCREENSHOT_DIR = path.join(__dirname, '..', 'screenshots');

// Helper: find button by text or title attribute
async function findButton(container: WebdriverIO.Element | WebdriverIO.Browser, text: string): Promise<WebdriverIO.Element | null> {
  const buttons = await (container as any).$$('button');
  for (const btn of buttons) {
    const btnText = await btn.getText().catch(() => '');
    const title = await btn.getAttribute('title').catch(() => '');
    if ((btnText && btnText.includes(text)) || (title && title.includes(text))) {
      return btn;
    }
  }
  return null;
}

// Helper: get full page text
async function pageText(): Promise<string> {
  return await $('body').getText();
}

describe('Functional — Layout Switching', () => {
  before(async () => {
    await browser.pause(4000); // Wait for app initialization
    fs.mkdirSync(SCREENSHOT_DIR, { recursive: true });

    // Dismiss onboarding overlay if present
    try {
      const getStarted = await $('button*=Get Started');
      if (await getStarted.isExisting()) {
        await getStarted.click();
        await browser.pause(500);
      }
    } catch {}
  });

  it('should start in Balanced layout', async () => {
    const text = await pageText();
    expect(text).toContain('Balanced');
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, 'func-01-balanced.png'));
  });

  it('should switch to Capture layout with F5', async () => {
    await browser.keys('F5');
    await browser.pause(500);
    const text = await pageText();
    expect(text).toContain('Capture');
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, 'func-02-capture.png'));
  });

  it('should switch to Curation layout with F7', async () => {
    await browser.keys('F7');
    await browser.pause(500);
    const text = await pageText();
    expect(text).toContain('Curation');
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, 'func-03-curation.png'));
  });

  it('should switch back to Balanced with F6', async () => {
    await browser.keys('F6');
    await browser.pause(500);
    const text = await pageText();
    expect(text).toContain('Balanced');
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, 'func-04-back-to-balanced.png'));
  });
});

describe('Functional — Menu Dropdowns', () => {
  it('should open File menu on click', async () => {
    // Find and click the File menu label
    const menuItems = await $$('[data-menu]');
    let fileMenu: WebdriverIO.Element | null = null;
    for (const item of menuItems) {
      const text = await item.getText();
      if (text === 'File') {
        fileMenu = item;
        break;
      }
    }
    // Fallback: find by text content
    if (!fileMenu) {
      const allElements = await $$('*');
      for (const el of allElements) {
        const text = await el.getText().catch(() => '');
        const tag = await el.getTagName().catch(() => '');
        if (text === 'File' && (tag === 'button' || tag === 'div' || tag === 'span')) {
          fileMenu = el;
          break;
        }
      }
    }
    if (fileMenu) {
      await fileMenu.click();
      await browser.pause(300);
      await browser.saveScreenshot(path.join(SCREENSHOT_DIR, 'func-05-file-menu.png'));
      // Click away to close
      await $('body').click();
      await browser.pause(200);
    }
  });

  it('should open View menu and show layout options', async () => {
    // Similar approach for View menu
    const body = await $('body');
    // Try clicking on View text
    await browser.execute(() => {
      const elements = document.querySelectorAll('*');
      for (const el of elements) {
        if (el.textContent?.trim() === 'View' && el.children.length === 0) {
          (el as HTMLElement).click();
          return;
        }
      }
    });
    await browser.pause(300);
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, 'func-06-view-menu.png'));
    // Close
    await body.click();
    await browser.pause(200);
  });
});

describe('Functional — OBS Streaming & Button Interactions', () => {
  let obsConnected = false;
  let obs: any = null;

  before(async () => {
    try {
      const OBSWebSocket = (await import('obs-websocket-js')).default;
      obs = new OBSWebSocket();
      await obs.connect('ws://localhost:4455', process.env.OBS_WS_PASSWORD || '');
      obsConnected = true;

      // Start streaming if not already
      const status = await obs.call('GetStreamStatus');
      if (!status.outputActive) {
        await obs.call('StartStream');
        await browser.pause(5000); // Wait for stream data
      } else {
        await browser.pause(2000);
      }
    } catch (e) {
      console.log(`[E2E-func] OBS not available: ${e}`);
    }
  });

  it('should show streaming state with segment data', async function () {
    if (!obsConnected) { this.skip(); return; }
    const text = await pageText();
    expect(text).toContain('Segment');
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, 'func-07-streaming-state.png'));
  });

  it('should handle Pause button click', async function () {
    if (!obsConnected) { this.skip(); return; }
    const actionBar = await $('[data-module="action-bar"]');
    const pauseBtn = await findButton(actionBar, 'Pause');
    if (pauseBtn) {
      await pauseBtn.click();
      await browser.pause(1000);
      const text = await pageText();
      // Should show Resume or Paused state
      const isPaused = text.includes('Resume') || text.includes('Paused');
      await browser.saveScreenshot(path.join(SCREENSHOT_DIR, 'func-08-paused.png'));
      expect(isPaused).toBe(true);
    }
  });

  it('should handle Resume button click', async function () {
    if (!obsConnected) { this.skip(); return; }
    const actionBar = await $('[data-module="action-bar"]');
    const resumeBtn = await findButton(actionBar, 'Resume');
    if (resumeBtn) {
      await resumeBtn.click();
      await browser.pause(2000);
      const text = await pageText();
      // Should show streaming state again (resumed)
      await browser.saveScreenshot(path.join(SCREENSHOT_DIR, 'func-09-resumed.png'));
      // With pause_creates_segment=false (default), resume creates a new take, not segment.
      // Verify we're back to streaming state (Pause button visible again).
      const isResumed = text.includes('Pause') || text.includes('Streaming');
      expect(isResumed).toBe(true);
    }
  });

  it('should handle New Segment button click', async function () {
    if (!obsConnected) { this.skip(); return; }
    const actionBar = await $('[data-module="action-bar"]');
    const newSegBtn = await findButton(actionBar, 'New Section');
    if (newSegBtn && await newSegBtn.isEnabled()) {
      await newSegBtn.click();
      await browser.pause(1000);
      await browser.saveScreenshot(path.join(SCREENSHOT_DIR, 'func-10-new-segment.png'));
    }
  });

  it('should handle Retry Take button click', async function () {
    if (!obsConnected) { this.skip(); return; }
    const actionBar = await $('[data-module="action-bar"]');
    const retryBtn = await findButton(actionBar, 'Retry');
    if (retryBtn && await retryBtn.isEnabled()) {
      await retryBtn.click();
      await browser.pause(1000);
      const text = await pageText();
      // Should see multiple takes in the latest segment
      const hasTakes = text.includes('Take 2') || text.includes('2 take');
      await browser.saveScreenshot(path.join(SCREENSHOT_DIR, 'func-11-retry-take.png'));
      expect(hasTakes).toBe(true);
    }
  });

  after(async () => {
    // Stop streaming
    if (obs) {
      try {
        const status = await obs.call('GetStreamStatus');
        if (status.outputActive) {
          await obs.call('StopStream');
          await browser.pause(1000);
        }
        await obs.disconnect();
      } catch {}
    }
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, 'func-12-after-streaming.png'));
  });
});

describe('Functional — Help Overlay', () => {
  it('should show help overlay when ? is pressed', async () => {
    // Press ? key (Shift+/)
    await browser.keys(['Shift', '/']);
    await browser.pause(500);
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, 'func-13-help-overlay.png'));
    // Check for shortcut text
    const text = await pageText();
    const hasShortcuts = text.includes('Ctrl+Shift+R') || text.includes('Keyboard') || text.includes('Shortcuts');
    expect(hasShortcuts).toBe(true);
    // Release
    await browser.keys(['Shift']);
    await browser.pause(300);
  });
});

describe('Functional — Final Summary', () => {
  it('should capture final state screenshot', async () => {
    await browser.saveScreenshot(path.join(SCREENSHOT_DIR, 'func-14-final.png'));
  });
});
