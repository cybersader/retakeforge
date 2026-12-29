#!/usr/bin/env bun
// #123: showing Good from the hidden tray announces the change and offers Undo.
import { clickText, openProject, standalone, waitFor } from "./lib/browser.mjs";

if (import.meta.main) await standalone(unhideFeedback);

export async function unhideFeedback(page, base) {
  await openProject(page, base);
  await clickText(page, /^Settings/i, "button", "title");
  await clickText(page, /^Actions$/);
  const hiddenGood = () => [...document.querySelectorAll("button")]
    .filter(e => /Good/.test(e.textContent) && e.title === "Add this button to the Action bar").length;
  const hiddenBefore = await waitFor(page, hiddenGood);
  // Show, capture the transient confirmation and undo it in one browser turn.
  const afterShow = await page.evaluate(() => {
    const buttons = () => [...document.querySelectorAll("button")];
    buttons().find(e => /Good/.test(e.textContent) && e.title === "Add this button to the Action bar").click();
    const undo = buttons().find(e => e.textContent.trim() === "Undo");
    const confirm = /added to the action bar/.test(document.body.textContent);
    undo?.click();
    return { confirm, undo: !!undo };
  });
  const afterUndo = {
    hiddenAgain: await waitFor(page, hiddenGood),
    confirmGone: await waitFor(page, () => !/added to the action bar/.test(document.body.textContent)),
  };
  const PASS = hiddenBefore >= 1 && afterShow.confirm && afterShow.undo && afterUndo.confirmGone && afterUndo.hiddenAgain >= 1;
  return { hiddenBefore, afterShow, afterUndo, PASS };
}
