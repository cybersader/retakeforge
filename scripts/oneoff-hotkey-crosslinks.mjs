#!/usr/bin/env bun
// #121: hotkey face chips jump to their configuration page.
import { clickText, openProject, standalone, waitFor } from "./lib/browser.mjs";

if (import.meta.main) await standalone(hotkeyCrosslinks);

export async function hotkeyCrosslinks(page, base) {
  await openProject(page, base);
  await clickText(page, /^Settings/i, "button", "title");
  await clickText(page, /^Hotkeys$/);
  const chips = await waitFor(page, () => {
    const labels = [...document.querySelectorAll("button")].map(e => e.textContent.trim());
    return labels.includes("bar →") && {
      bar: labels.filter(t => t === "bar →").length,
      marker: labels.filter(t => t === "marker →").length,
      state: labels.filter(t => t === "state →").length,
    };
  });
  await clickText(page, /^bar →$/);
  const jumped = await waitFor(page, () => /Show, hide, and reorder/i.test(document.body.textContent));
  const PASS = chips.bar >= 5 && chips.marker >= 1 && chips.state >= 2 && jumped;
  return { chips, jumped, PASS };
}
