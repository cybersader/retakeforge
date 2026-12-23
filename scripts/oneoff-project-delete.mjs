#!/usr/bin/env bun
// #133: the picker explains archival, respects cancel, and removes only the confirmed card.
import { clickText, openPicker, standalone, waitFor } from "./lib/browser.mjs";

if (import.meta.main) await standalone(projectDelete);

export async function projectDelete(page, base) {
  await openPicker(page, base);
  const trash = 'button[aria-label="Delete project"]';
  const count = () => document.querySelectorAll('button[aria-label="Delete project"]').length;
  for (const expected of [1, 2]) {
    await clickText(page, /^New project$/i);
    await waitFor(page, (selector, n) => document.querySelectorAll(selector).length === n, 10_000, trash, expected);
  }
  const before = await page.evaluate(count);
  // The trash button is revealed on hover; target it directly on each fresh card.
  await page.$eval(trash, button => button.click());
  const confirm = await waitFor(page, () => {
    const text = document.body.textContent;
    const labels = [...document.querySelectorAll("button")].map(e => e.textContent.trim());
    return labels.includes("Cancel") && {
      asks: /Delete\s*[“"]/.test(text),
      reassures: /archive folder|not erased from disk|recoverable/i.test(text),
      hasCancel: true,
      hasDelete: labels.includes("Delete"),
    };
  });
  await clickText(page, /^Cancel$/);
  await waitFor(page, () => ![...document.querySelectorAll("button")].some(e => e.textContent.trim() === "Cancel"));
  const afterCancel = await page.evaluate(count);
  await page.$eval(trash, button => button.click());
  await clickText(page, /^Delete$/);
  await waitFor(page, (selector, n) => document.querySelectorAll(selector).length === n - 1, 10_000, trash, before);
  const afterDelete = await page.evaluate(count);
  const PASS = before === 2 && confirm.asks && confirm.reassures && confirm.hasCancel && confirm.hasDelete
    && afterCancel === before && afterDelete === before - 1;
  return { before, confirm, afterCancel, afterDelete, PASS };
}
