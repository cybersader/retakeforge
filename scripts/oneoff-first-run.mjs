#!/usr/bin/env bun
// #82: the browser picker never auto-opens the guide. Creating a project adds a card.
import { clickText, openPicker, standalone, waitFor } from "./lib/browser.mjs";

if (import.meta.main) await standalone(firstRun);

export async function firstRun(page, base) {
  await openPicker(page, base);
  const overlay = '[data-rf-name="First-run welcome"]';
  const noAutoShow = !(await page.$(overlay));
  await clickText(page, /setup guide/i);
  await page.waitForSelector(overlay);
  const content = await page.$eval(overlay, el => ({
    focused: el.contains(document.activeElement) && document.activeElement.textContent.trim() === "Create my first project",
    rtmp: el.textContent.includes("rtmp://localhost:1935/live"),
    key: el.textContent.includes("retake"),
    encoder: /Keyframe interval/.test(el.textContent) && /B-frames/.test(el.textContent),
    copyButtons: el.querySelectorAll('[aria-label^="Copy"]').length,
  }));
  await clickText(page, /skip for now/i);
  const dismissed = await waitFor(page, selector => !document.querySelector(selector), 10_000, overlay);
  await clickText(page, /setup guide/i);
  await page.waitForSelector(overlay);
  await page.keyboard.press("Enter");
  const after = await waitFor(page, selector => {
    const overlayGone = !document.querySelector(selector);
    const hasCard = /Open\s*→/i.test(document.body.textContent);
    return overlayGone && hasCard && { overlayGone, hasCard };
  }, 10_000, overlay);
  const PASS = noAutoShow && content.focused && content.rtmp && content.key && content.encoder && content.copyButtons >= 4 && dismissed && after.hasCard;
  return { noAutoShow, content, dismissed, after, PASS };
}
