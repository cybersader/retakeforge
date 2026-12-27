#!/usr/bin/env bun
// Deterministic Puppeteer UI regression and overlap oracle suite for Desk Library
// Remote Clip Sharing handoff, two-step consent, unsaved trim guards, direct peer
// listener states and retries, privacy/scope fences, and multi-viewport layout checks.
import { createSectionRunner, navigate, standalone, waitFor, withBase } from "./lib/browser.mjs";
import {
  assertDisjointRects,
  assertNoBrowserErrors,
  assertNoInteractiveOverlaps,
  assertRoomTvPrivacyIsolation,
  assertViewportMatrix,
  waitForSettledLayout,
} from "./lib/uiOracles.mjs";

const SHEET_VIEWPORTS = [
  { name: "desktop", width: 1280, height: 800 },
  { name: "mobile", width: 390, height: 844 },
];

if (import.meta.main) {
  if (process.env.BASE) {
    await standalone(remoteShareUiTest);
  } else {
    await withBase(async base => {
      process.env.BASE = base;
      await standalone(remoteShareUiTest);
    });
  }
}

async function clickButtonByText(page, label, selector = "button") {
  const clicked = await page.evaluate(
    (text, sel) => {
      const buttons = [...document.querySelectorAll(sel)];
      const match = buttons.find(
        b => !b.disabled && !b.closest("[inert]") && b.textContent?.trim() === text,
      );
      if (!match) return false;
      match.click();
      return true;
    },
    label,
    selector,
  );
  if (!clicked) throw new Error(`Button not found or disabled: ${label} (${selector})`);
}

async function openLibraryClipExportTab(page, takeId) {
  const cardSelector = takeId ? `button[data-take-id="${takeId}"]` : "button[data-take-id]";
  await page.waitForSelector(cardSelector, { timeout: 10_000 });
  await page.click(cardSelector);
  await waitFor(page, () => Boolean(document.querySelector('[data-fr="library-header"]')), 10_000);
  await clickButtonByText(page, "Forge");
  await waitFor(
    page,
    () => Boolean(document.querySelector('[role="tablist"][aria-label="Inspector sections"]')),
    10_000,
  );
  await clickButtonByText(page, "Export", '[role="tab"]');
  await waitFor(
    page,
    () => {
      const tab = [...document.querySelectorAll('[role="tab"]')].find(
        el => el.textContent?.trim() === "Export",
      );
      return tab?.getAttribute("aria-selected") === "true";
    },
    6_000,
  );
}

async function selectRecipientDevice(page, labelFragment) {
  const checked = await page.evaluate(fragment => {
    const compose = document.querySelector('[data-rf-remote-share-compose="true"]');
    if (!compose) return false;
    const labels = [...compose.querySelectorAll("label")];
    const match = labels.find(l => l.textContent?.includes(fragment));
    const box = match?.querySelector('input[type="checkbox"]');
    if (!box || box.disabled) return false;
    if (!box.checked) box.click();
    return box.checked;
  }, labelFragment);
  if (!checked) throw new Error(`Could not select recipient device matching: ${labelFragment}`);
}

/** "Allow download" of the first person in the list. Nothing is stored for them, so it is off at first. */
const downloadBox = '[data-rf-remote-share-compose="true"] label:last-child > input[type="checkbox"]';
const downloadIsOn = page => page.$eval(downloadBox, box => box.checked);
async function allowDownload(page) {
  if (await downloadIsOn(page)) throw new Error("Allow download was already on");
  await page.click(downloadBox);
  if (!await downloadIsOn(page)) throw new Error("Allow download did not turn on");
}

async function selectTransportRadio(page, labelText) {
  const selected = await page.evaluate(text => {
    const section = document.querySelector('[data-rf-remote-share-transport="true"]');
    if (!section) return false;
    const labels = [...section.querySelectorAll("fieldset label")];
    const match = labels.find(l => l.textContent?.includes(text));
    const radio = match?.querySelector('input[type="radio"]');
    if (!radio || radio.disabled) return false;
    if (!radio.checked) radio.click();
    return radio.checked;
  }, labelText);
  if (!selected) throw new Error(`Could not select transport mode: ${labelText}`);
}

async function selectReceiveSourceRadio(page, labelText) {
  const selected = await page.evaluate(text => {
    const section = document.querySelector('[data-rf-remote-share-receive="true"]');
    if (!section) return false;
    const labels = [...section.querySelectorAll("fieldset label")];
    const match = labels.find(l => l.textContent?.includes(text));
    const radio = match?.querySelector('input[type="radio"]');
    if (!radio || radio.disabled) return false;
    if (!radio.checked) radio.click();
    return radio.checked;
  }, labelText);
  if (!selected) throw new Error(`Could not select receive source: ${labelText}`);
}

async function setInputValue(page, selector, value) {
  await page.waitForSelector(selector, { timeout: 6_000 });
  await page.evaluate(sel => {
    const el = document.querySelector(sel);
    if (!el) throw new Error(`Input not found: ${sel}`);
    el.scrollIntoView({ block: "center" });
    el.focus();
    el.select();
  }, selector);
  await page.keyboard.press("Backspace");
  if (value.length > 0) {
    await page.type(selector, value);
  }
}

async function assertNoTextCollisionsInSheet(page) {
  const report = await page.evaluate(() => {
    const sheet = document.querySelector('[data-rf-remote-share-sheet="true"] section[role="dialog"]');
    if (!sheet) return { missing: true, collisions: [], clipped: [] };
    const sheetRect = sheet.getBoundingClientRect();
    const candidates = [
      ...sheet.querySelectorAll("h2, h4, p, button, label, dt, dd"),
    ];
    const visible = [];
    for (const el of candidates) {
      if (el.closest("[inert]") || el.closest('[aria-hidden="true"]')) continue;
      const cs = getComputedStyle(el);
      if (cs.display === "none" || cs.visibility === "hidden" || parseFloat(cs.opacity) === 0) continue;
      const text = (el.textContent ?? "").replace(/\s+/g, " ").trim();
      if (!text) continue;
      const rect = el.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) continue;
      visible.push({ el, text: text.slice(0, 48), rect });
    }

    const collisions = [];
    const clipped = [];
    for (let i = 0; i < visible.length; i++) {
      const a = visible[i];
      if (a.rect.left < sheetRect.left - 1.5 || a.rect.right > sheetRect.right + 1.5) {
        clipped.push({
          text: a.text,
          rect: { left: a.rect.left, right: a.rect.right },
          sheet: { left: sheetRect.left, right: sheetRect.right },
        });
      }
      for (let j = i + 1; j < visible.length; j++) {
        const b = visible[j];
        if (a.el.contains(b.el) || b.el.contains(a.el)) continue;
        const overlapX = Math.min(a.rect.right, b.rect.right) - Math.max(a.rect.left, b.rect.left);
        const overlapY = Math.min(a.rect.bottom, b.rect.bottom) - Math.max(a.rect.top, b.rect.top);
        if (overlapX > 1.5 && overlapY > 1.5) {
          collisions.push({
            a: a.text,
            b: b.text,
            overlapX: Number(overlapX.toFixed(1)),
            overlapY: Number(overlapY.toFixed(1)),
          });
        }
      }
    }
    return { missing: false, checked: visible.length, collisions, clipped };
  });

  if (report.missing) {
    throw new Error("RemoteShareSheet dialog not found for text collision check");
  }
  if (report.collisions.length > 0 || report.clipped.length > 0) {
    throw new Error(
      `RemoteShareSheet text collision/clipping detected: ${JSON.stringify({
        collisions: report.collisions.slice(0, 6),
        clipped: report.clipped.slice(0, 6),
      })}`,
    );
  }
  return { PASS: true, checkedTextBlocks: report.checked };
}

export async function remoteShareUiTest(page, base) {
  const { results, run } = createSectionRunner(page, "remote-share-ui-test");

  await run("deskLibraryHandoffAndTwoStepConsent", async () => {
    const trimmedTakeId = "55555555555555555555555555555555";
    await page.setViewport({ width: 1280, height: 800 });
    await navigate(page, `${base}/?fixture=library`);
    await openLibraryClipExportTab(page, trimmedTakeId);

    const shareButtonState = await page.evaluate(() => {
      const btn = document.querySelector('[data-rf-library-share-remote="true"]');
      return {
        exists: Boolean(btn),
        disabled: Boolean(btn?.disabled),
        label: btn?.textContent?.trim() ?? "",
      };
    });

    await page.click('[data-rf-library-share-remote="true"]');
    await waitFor(
      page,
      () =>
        Boolean(document.querySelector('[data-rf-remote-share-sheet="true"]')) &&
        Boolean(document.querySelector('[data-rf-remote-share-panel="true"]')) &&
        Boolean(document.querySelector("#rf-remote-share-take-id")),
      10_000,
    );

    const seededTakeId = await page.evaluate(
      () => document.querySelector("#rf-remote-share-take-id")?.value ?? "",
    );

    await selectRecipientDevice(page, "Coach Jordan Phone");
    await page.select("#rf-remote-share-consent-basis", "guardian");
    await clickButtonByText(page, "Review release details", '[data-rf-remote-share-sheet="true"] button');
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-remote-share-preview="true"]')),
      10_000,
    );

    const beforeConfirm = await page.evaluate(() => {
      const preview = document.querySelector('[data-rf-remote-share-preview="true"]');
      const checkbox = preview?.querySelector('input[type="checkbox"]');
      const confirmBtn = [...(preview?.querySelectorAll("button") ?? [])].find(
        b => b.textContent?.trim() === "Confirm and share clip",
      );
      return {
        checkboxStartsUnchecked: Boolean(checkbox) && checkbox.checked === false,
        confirmStartsDisabled: Boolean(confirmBtn?.disabled),
      };
    });

    await page.click('[data-rf-remote-share-preview="true"] input[type="checkbox"]');
    await waitFor(
      page,
      () => {
        const preview = document.querySelector('[data-rf-remote-share-preview="true"]');
        const confirmBtn = [...(preview?.querySelectorAll("button") ?? [])].find(
          b => b.textContent?.trim() === "Confirm and share clip",
        );
        return Boolean(confirmBtn && !confirmBtn.disabled);
      },
      4_000,
    );

    await clickButtonByText(page, "Confirm and share clip", '[data-rf-remote-share-preview="true"] button');
    await waitFor(
      page,
      takeId => {
        const panel = document.querySelector('[data-rf-remote-share-panel="true"]');
        const text = panel?.textContent ?? "";
        return (
          !document.querySelector('[data-rf-remote-share-preview="true"]') &&
          text.includes("Remote Releases (1)") &&
          text.includes(`Take ${takeId} (Available)`)
        );
      },
      10_000,
      trimmedTakeId,
    );

    const fixtureAudit = await page.evaluate(() => {
      const state = window.__RF_REMOTE_SHARE_FIXTURE__?.getState();
      return {
        prepareTakeId: state?.lastPrepareInput?.takeId ?? null,
        prepareTrimRevision: state?.lastPrepareInput?.expectedTrimRevision ?? null,
        confirmTakeId: state?.lastConfirmInput?.takeId ?? null,
        confirmTrimRevision: state?.lastConfirmInput?.expectedTrimRevision ?? null,
        releaseCount: state?.status?.releases?.length ?? 0,
        releaseTrimRevision: state?.status?.releases?.[0]?.trimRevision ?? null,
      };
    });

    const browserErrors = assertNoBrowserErrors(page);

    return {
      PASS:
        shareButtonState.exists &&
        !shareButtonState.disabled &&
        shareButtonState.label === "Share remotely" &&
        seededTakeId === trimmedTakeId &&
        beforeConfirm.checkboxStartsUnchecked &&
        beforeConfirm.confirmStartsDisabled &&
        fixtureAudit.prepareTakeId === trimmedTakeId &&
        fixtureAudit.prepareTrimRevision === 1 &&
        fixtureAudit.confirmTakeId === trimmedTakeId &&
        fixtureAudit.confirmTrimRevision === 1 &&
        fixtureAudit.releaseCount === 1 &&
        fixtureAudit.releaseTrimRevision === 1 &&
        browserErrors.PASS,
      shareButtonState,
      seededTakeId,
      beforeConfirm,
      fixtureAudit,
    };
  });

  await run("theReasonIsChosenForEveryShare", async () => {
    const [first, second] = ["55555555555555555555555555555555", "44444444444444444444444444444444"];
    const state = () => page.evaluate(() => {
      const select = document.querySelector("#rf-remote-share-consent-basis");
      return { value: select?.value, shown: select?.selectedOptions[0]?.textContent, choices: [...(select?.options ?? [])].map(o => o.textContent),
        label: document.querySelector('label[for="rf-remote-share-consent-basis"]')?.textContent?.trim(),
        preview: !!document.querySelector('[data-rf-remote-share-preview="true"]'), focused: document.activeElement === select,
        said: document.querySelector('[data-rf-remote-share-feedback="true"]')?.textContent ?? "",
        oldWords: /consent basis/i.test(document.querySelector('[data-rf-remote-share-compose="true"]')?.textContent ?? ""),
        help: document.querySelector('[data-rf-remote-share-copy-help="true"]')?.textContent?.trim(),
        asked: window.__RF_REMOTE_SHARE_FIXTURE__?.getState().lastPrepareInput?.consentBasis ?? null };
    });
    const review = () => clickButtonByText(page, "Review release details", '[data-rf-remote-share-sheet="true"] button');
    const shown = () => waitFor(page, () => !!document.querySelector('[data-rf-remote-share-preview="true"]'), 6_000);
    await page.setViewport({ width: 1280, height: 800 });
    await navigate(page, `${base}/?fixture=library`);
    await openLibraryClipExportTab(page, first);
    await page.click('[data-rf-library-share-remote="true"]');
    await page.waitForSelector("#rf-remote-share-consent-basis");
    const opened = await state();
    await selectRecipientDevice(page, "Coach Jordan Phone");
    await allowDownload(page);
    await review();
    await waitFor(page, () => document.body.innerText.includes("Choose who agreed that you share this clip."), 4_000);
    const refused = await state();
    // Going back from the summary is still the same share.
    await page.select("#rf-remote-share-consent-basis", "adult_subject"); await review(); await shown();
    const asked = await state();
    await clickButtonByText(page, "Cancel", '[data-rf-remote-share-preview="true"] button');
    const cancelled = await state(), kept = await downloadIsOn(page);
    // Another clip, and the next share of the same clip, ask again.
    await setInputValue(page, "#rf-remote-share-take-id", second);
    const otherClip = await state(), otherDownload = await downloadIsOn(page);
    await allowDownload(page);
    await page.select("#rf-remote-share-consent-basis", "self_subject"); await review(); await shown();
    await page.click('[data-rf-remote-share-preview="true"] input[type="checkbox"]');
    await clickButtonByText(page, "Confirm and share clip", '[data-rf-remote-share-preview="true"] button');
    await waitFor(page, () => !document.querySelector('[data-rf-remote-share-preview="true"]') &&
      document.querySelector('[data-rf-remote-share-panel="true"]')?.textContent.includes("Remote Releases (1)"), 6_000);
    const afterShare = await state(), nextDownload = await downloadIsOn(page);
    return { PASS: opened.value === "" && !opened.oldWords && opened.shown === "Please choose" && opened.label === "Who agreed that you share it?" &&
      opened.choices.slice(1).join("|") === "I am the person in it|A parent or guardian agreed|The adult in it agreed" &&
      opened.help.startsWith("The other person can only see the clip if they may save a copy") &&
      !refused.preview && refused.asked === null && refused.focused && asked.asked === "adult_subject" &&
      cancelled.value === "adult_subject" && otherClip.value === "" && afterShare.value === "" &&
      kept && !otherDownload && !nextDownload,
      download: { kept, otherDownload, nextDownload },
      opened, refused, asked, cancelled, otherClip, afterShare };
  });

  await run("unsavedTrimGuard", async () => {
    const firstTakeId = "44444444444444444444444444444444";
    await page.setViewport({ width: 1280, height: 800 });
    await navigate(page, `${base}/?fixture=library`);
    await openLibraryClipExportTab(page, firstTakeId);

    const beforeTrimDisabled = await page.evaluate(
      () => Boolean(document.querySelector('[data-rf-library-share-remote="true"]')?.disabled),
    );

    await page.click('button[aria-label^="Move In later by"]');
    await waitFor(
      page,
      () =>
        Boolean(document.querySelector('[data-rf-library-share-remote="true"]')?.disabled) &&
        document.body.innerText.includes("Save or discard your trim changes before sharing remotely."),
      6_000,
    );

    const duringDirtyTrim = await page.evaluate(() => ({
      disabled: Boolean(document.querySelector('[data-rf-library-share-remote="true"]')?.disabled),
      hasWarning: document.body.innerText.includes(
        "Save or discard your trim changes before sharing remotely.",
      ),
    }));

    // Discard restores enabled state and clears the guard warning
    await clickButtonByText(page, "Discard");
    await waitFor(
      page,
      () =>
        !document.querySelector('[data-rf-library-share-remote="true"]')?.disabled &&
        !document.body.innerText.includes("Save or discard your trim changes before sharing remotely."),
      6_000,
    );

    // Saving a trim increments trim revision and allows remote share with the saved revision
    await page.click('button[aria-label^="Move In later by"]');
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-library-share-remote="true"]')?.disabled),
      6_000,
    );
    await clickButtonByText(page, "Save trim");
    await waitFor(
      page,
      () =>
        document.body.innerText.includes("Trim saved.") &&
        !document.querySelector('[data-rf-library-share-remote="true"]')?.disabled,
      10_000,
    );

    await page.click('[data-rf-library-share-remote="true"]');
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-remote-share-panel="true"]')),
      8_000,
    );
    await selectRecipientDevice(page, "Coach Jordan Phone");
    await page.select("#rf-remote-share-consent-basis", "guardian");
    await clickButtonByText(page, "Review release details", '[data-rf-remote-share-sheet="true"] button');
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-remote-share-preview="true"]')),
      8_000,
    );
    const savedTrimRevisionHandedOff = await page.evaluate(
      () => window.__RF_REMOTE_SHARE_FIXTURE__?.getLastPrepareInput()?.expectedTrimRevision ?? null,
    );

    const browserErrors = assertNoBrowserErrors(page);

    return {
      PASS:
        !beforeTrimDisabled &&
        duringDirtyTrim.disabled &&
        duringDirtyTrim.hasWarning &&
        savedTrimRevisionHandedOff === 1 &&
        browserErrors.PASS,
      beforeTrimDisabled,
      duringDirtyTrim,
      savedTrimRevisionHandedOff,
    };
  });

  await run("inactiveDirectPeerListenerAndRetry", async () => {
    const firstTakeId = "44444444444444444444444444444444";
    await page.setViewport({ width: 1280, height: 800 });
    await navigate(page, `${base}/?fixture=library`);
    await openLibraryClipExportTab(page, firstTakeId);
    await page.click('[data-rf-library-share-remote="true"]');
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-remote-share-transport="true"]')),
      10_000,
    );

    // Switch to Direct peer transfer (iroh) while listener is inactive
    await selectTransportRadio(page, "Direct peer transfer");
    await clickButtonByText(page, "Save transport settings", '[data-rf-remote-share-transport="true"] button');
    await waitFor(
      page,
      () =>
        document
          .querySelector('[data-rf-remote-share-iroh-listener-inactive="true"]')
          ?.textContent?.trim() === "Direct peer listener is not running.",
      8_000,
    );
    const inactiveListenerNotice = await page.evaluate(
      () =>
        document
          .querySelector('[data-rf-remote-share-iroh-listener-inactive="true"]')
          ?.textContent?.trim() ?? "",
    );

    // Confirm a direct peer release while listener is down -> staged E2EE + Retry publish
    await selectRecipientDevice(page, "Coach Jordan Phone");
    await page.select("#rf-remote-share-consent-basis", "guardian");
    await clickButtonByText(page, "Review release details", '[data-rf-remote-share-sheet="true"] button');
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-remote-share-preview="true"]')),
      8_000,
    );
    await page.click('[data-rf-remote-share-preview="true"] input[type="checkbox"]');
    await clickButtonByText(page, "Confirm and share clip", '[data-rf-remote-share-preview="true"] button');
    await waitFor(
      page,
      () => {
        const text = document.querySelector('[data-rf-remote-share-panel="true"]')?.textContent ?? "";
        return (
          text.includes("The direct peer listener is inactive. The release remains staged.") &&
          text.includes("Staged (E2EE)") &&
          text.includes("Retry publish")
        );
      },
      8_000,
    );
    const stagedDirectButtons = await page.evaluate(() => {
      const panel = document.querySelector('[data-rf-remote-share-panel="true"]');
      const buttons = [...(panel?.querySelectorAll("button") ?? [])].map(b => b.textContent?.trim());
      return {
        hasCopyDirectHandoff: buttons.includes("Copy direct handoff"),
        hasGenericCopyHandoff: buttons.includes("Copy handoff"),
      };
    });

    // Activate direct peer listener and retry publish -> Available + active listener status + Copy direct handoff only
    await page.evaluate(() => window.__RF_REMOTE_SHARE_FIXTURE__?.setIrohListenerActive(true));
    await clickButtonByText(page, "Retry publish", '[data-rf-remote-share-panel="true"] button');
    await waitFor(
      page,
      () => {
        const panelText = document.querySelector('[data-rf-remote-share-panel="true"]')?.textContent ?? "";
        const listenerEl = document.querySelector('[data-rf-remote-share-iroh-listener="true"]');
        return (
          panelText.includes("(Available)") &&
          !panelText.includes("Retry publish") &&
          Boolean(document.querySelector('[data-rf-remote-share-copy-direct-handoff]')) &&
          Boolean(listenerEl?.textContent?.includes("Direct peer listener is active"))
        );
      },
      8_000,
    );
    const publishedDirectButtons = await page.evaluate(() => {
      const panel = document.querySelector('[data-rf-remote-share-panel="true"]');
      const buttons = [...(panel?.querySelectorAll("button") ?? [])].map(b => b.textContent?.trim());
      return {
        hasCopyDirectHandoff: buttons.includes("Copy direct handoff"),
        hasGenericCopyHandoff: buttons.includes("Copy handoff"),
      };
    });

    // Exercise HTTP mailbox Retry upload, revoke, cleanup, and audit log inspection
    await selectTransportRadio(page, "Encrypted remote mailbox");
    await page.waitForSelector("#rf-remote-share-mailbox-url", { timeout: 6_000 });
    await page.type("#rf-remote-share-mailbox-url", "https://mailbox.example.test");
    await clickButtonByText(page, "Save transport settings", '[data-rf-remote-share-transport="true"] button');
    await waitFor(
      page,
      () =>
        document
          .querySelector('[data-rf-remote-share-transport="true"]')
          ?.textContent?.includes("Active: Encrypted remote mailbox"),
      8_000,
    );

    await page.evaluate(() => window.__RF_REMOTE_SHARE_FIXTURE__?.setFailNextMailboxPublish(true));
    await selectRecipientDevice(page, "Coach Jordan Phone");
    await allowDownload(page);
    await page.select("#rf-remote-share-consent-basis", "guardian");
    await clickButtonByText(page, "Review release details", '[data-rf-remote-share-sheet="true"] button');
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-remote-share-preview="true"]')),
      8_000,
    );
    await page.click('[data-rf-remote-share-preview="true"] input[type="checkbox"]');
    await clickButtonByText(page, "Confirm and share clip", '[data-rf-remote-share-preview="true"] button');
    await waitFor(
      page,
      () => {
        const text = document.querySelector('[data-rf-remote-share-panel="true"]')?.textContent ?? "";
        return (
          text.includes("Encrypted release upload did not confirm.") &&
          text.includes("Status unknown (check)") &&
          text.includes("Retry upload")
        );
      },
      8_000,
    );
    // The share is stored, although its delivery failed. Whatever comes next is another share.
    const form = async () => ({ download: await downloadIsOn(page), ...await page.evaluate(() => ({
      reason: document.querySelector("#rf-remote-share-consent-basis")?.value,
      people: document.querySelectorAll('[data-rf-remote-share-compose="true"] label input[type="checkbox"]:checked:not(:disabled)').length,
    })) });
    const afterFailure = await form();

    await clickButtonByText(page, "Retry upload", '[data-rf-remote-share-panel="true"] button');
    await waitFor(
      page,
      () => {
        const text = document.querySelector('[data-rf-remote-share-panel="true"]')?.textContent ?? "";
        return !text.includes("Retry upload") && text.includes("Remote Releases (2)");
      },
      8_000,
    );
    const afterRetry = await form();

    await clickButtonByText(page, "Revoke release", '[data-rf-remote-share-panel="true"] button');
    await waitFor(
      page,
      () =>
        document
          .querySelector('[data-rf-remote-share-panel="true"]')
          ?.textContent?.includes("Clean up staged copy"),
      8_000,
    );
    await clickButtonByText(page, "Clean up staged copy", '[data-rf-remote-share-panel="true"] button');
    await waitFor(
      page,
      () =>
        document
          .querySelector('[data-rf-remote-share-panel="true"]')
          ?.textContent?.includes("Removed local staged copy"),
      8_000,
    );

    await page.evaluate(() => {
      const btn = [...document.querySelectorAll('[data-rf-remote-share-panel="true"] button')].find(
        b => b.textContent?.trim().startsWith("Inspect audit log"),
      );
      btn?.click();
    });
    await waitFor(
      page,
      () =>
        document
          .querySelector('[data-rf-remote-share-panel="true"]')
          ?.textContent?.includes("release.cleanup"),
      8_000,
    );

    const browserErrors = assertNoBrowserErrors(page);

    return {
      PASS:
        inactiveListenerNotice === "Direct peer listener is not running." &&
        !stagedDirectButtons.hasCopyDirectHandoff &&
        !stagedDirectButtons.hasGenericCopyHandoff &&
        publishedDirectButtons.hasCopyDirectHandoff &&
        !publishedDirectButtons.hasGenericCopyHandoff &&
        [afterFailure, afterRetry].every(f => f.reason === "" && f.people === 0 && !f.download) &&
        browserErrors.PASS,
      afterFailure,
      afterRetry,
      inactiveListenerNotice,
      stagedDirectButtons,
      publishedDirectButtons,
    };
  });

  await run("privacyAndScopeFences", async () => {
    // 1. Creator library fixture must never expose Share remotely
    await page.setViewport({ width: 1280, height: 800 });
    await navigate(page, `${base}/?fixture=library&source=creator`);
    await page.waitForSelector("button[data-take-id]", { timeout: 10_000 });
    await page.click("button[data-take-id]");
    await waitFor(page, () => Boolean(document.querySelector('[data-fr="library-header"]')), 8_000);
    await clickButtonByText(page, "Forge");
    await waitFor(
      page,
      () => Boolean(document.querySelector('[role="tablist"][aria-label="Inspector sections"]')),
      8_000,
    );
    const hasExportTab = await page.evaluate(() =>
      [...document.querySelectorAll('[role="tab"]')].some(el => el.textContent?.trim() === "Export"),
    );
    if (hasExportTab) {
      await clickButtonByText(page, "Export", '[role="tab"]');
      await waitFor(
        page,
        () => {
          const tab = [...document.querySelectorAll('[role="tab"]')].find(
            el => el.textContent?.trim() === "Export",
          );
          return tab?.getAttribute("aria-selected") === "true";
        },
        6_000,
      );
    }
    const creatorFence = await page.evaluate(() => ({
      hasShareRemoteButton: Boolean(document.querySelector('[data-rf-library-share-remote="true"]')),
      mentionsShareRemotely: document.body.innerText.includes("Share remotely"),
    }));

    // 2. Room TV live privacy revocation immediately closes an open RemoteShareSheet
    await navigate(page, `${base}/?fixture=capture&chrome=0&surface=desk&state=setup`);
    await waitFor(page, () => document.body.innerText.includes("Review saved clips (4)"), 10_000);
    await clickButtonByText(page, "Review saved clips (4)");
    await openLibraryClipExportTab(page, "44444444444444444444444444444444");
    await page.click('[data-rf-library-share-remote="true"]');
    await waitFor(
      page,
      () =>
        Boolean(document.querySelector('[data-rf-remote-share-sheet="true"]')) &&
        Boolean(document.querySelector('[data-rf-remote-share-panel="true"]')),
      10_000,
    );

    const requestsBeforeRevoke = await page.evaluate(
      () => window.__RF_CAPTURE_FIXTURE__?.getState().liveStillRequests ?? 0,
    );
    await page.evaluate(() =>
      window.__RF_CAPTURE_FIXTURE__?.setSurface("room_tv", { remount: false }),
    );
    await waitFor(
      page,
      () =>
        !document.querySelector('[data-rf-remote-share-sheet="true"]') &&
        document.body.innerText.includes("Review closed. A private, idle display is required."),
      10_000,
    );

    const sheetClosedOnRoomTv = await page.evaluate(() => ({
      sheetOpen: Boolean(document.querySelector('[data-rf-remote-share-sheet="true"]')),
      panelOpen: Boolean(document.querySelector('[data-rf-remote-share-panel="true"]')),
      takeCards: document.querySelectorAll("button[data-take-id]").length,
    }));
    const roomTvPrivacy = await assertRoomTvPrivacyIsolation(page, {
      maxLiveStillRequests: requestsBeforeRevoke,
    });
    const browserErrors = assertNoBrowserErrors(page);

    return {
      PASS:
        !creatorFence.hasShareRemoteButton &&
        !creatorFence.mentionsShareRemotely &&
        !sheetClosedOnRoomTv.sheetOpen &&
        !sheetClosedOnRoomTv.panelOpen &&
        sheetClosedOnRoomTv.takeCards === 0 &&
        roomTvPrivacy.PASS &&
        browserErrors.PASS,
      creatorFence,
      sheetClosedOnRoomTv,
      roomTvPrivacy: roomTvPrivacy.metrics,
    };
  });

  await run("visualOverlapAndClippingOracles", async () => {
    await page.setViewport({ width: 1280, height: 800 });
    await navigate(page, `${base}/?fixture=library`);
    await openLibraryClipExportTab(page, "55555555555555555555555555555555");
    await page.click('[data-rf-library-share-remote="true"]');
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-remote-share-panel="true"]')),
      10_000,
    );

    // Open two-step confirmation preview so all sections of RemoteShareSheet are laid out
    await selectRecipientDevice(page, "Coach Jordan Phone");
    await page.select("#rf-remote-share-consent-basis", "guardian");
    await clickButtonByText(page, "Review release details", '[data-rf-remote-share-sheet="true"] button');
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-remote-share-preview="true"]')),
      8_000,
    );

    const matrix = await assertViewportMatrix(page, {
      cases: SHEET_VIEWPORTS,
      contain: [
        '[data-rf-remote-share-sheet="true"] section[role="dialog"]',
        '[data-rf-remote-share-sheet="true"] header',
        '[data-rf-remote-share-sheet="true"] header button[aria-label="Close remote sharing"]',
      ],
      overflowRoots: [
        '[data-rf-remote-share-sheet="true"] section[role="dialog"]',
        '[data-rf-remote-share-panel="true"]',
      ],
      check: async p => {
        await waitForSettledLayout(p, {
          selectors: [
            '[data-rf-remote-share-sheet="true"] section[role="dialog"]',
            '[data-rf-remote-share-panel="true"]',
          ],
        });
        const interactive = await assertNoInteractiveOverlaps(p, {
          root: '[data-rf-remote-share-sheet="true"]',
        });
        const headerLayout = await assertDisjointRects(p, {
          targets: {
            headerTitle: '[data-rf-remote-share-sheet="true"] header h2',
            closeBtn: '[data-rf-remote-share-sheet="true"] header button[aria-label="Close remote sharing"]',
          },
          order: [["headerTitle", "leftOf", "closeBtn"]],
          contain: "viewport",
        });
        const dialogParts = await assertDisjointRects(p, {
          targets: {
            header: '[data-rf-remote-share-sheet="true"] section[role="dialog"] > header',
            body: '[data-rf-remote-share-sheet="true"] section[role="dialog"] > div',
          },
          order: [["body", "below", "header"]],
          contain: "viewport",
        });
        const textCheck = await assertNoTextCollisionsInSheet(p);
        return {
          interactiveControls: interactive.metrics.checkedElements,
          headerLayout: headerLayout.PASS,
          dialogParts: dialogParts.PASS,
          textBlocks: textCheck.checkedTextBlocks,
        };
      },
    });

    const browserErrors = assertNoBrowserErrors(page);

    return {
      PASS: matrix.PASS && browserErrors.PASS,
      viewportCases: matrix.metrics.cases,
    };
  });

  await run("receiveSharedClipFlow", async () => {
    await page.setViewport({ width: 1280, height: 800 });
    await navigate(page, `${base}/?fixture=library`);
    await openLibraryClipExportTab(page, "55555555555555555555555555555555");
    await page.click('[data-rf-library-share-remote="true"]');
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-remote-share-receive="true"]')),
      10_000,
    );

    const beforeReveal = await page.evaluate(() => ({
      identityCallCount: window.__RF_REMOTE_SHARE_FIXTURE__?.getState().recipientIdentityCallCount ?? -1,
      senderNodeId: window.__RF_REMOTE_SHARE_FIXTURE__?.getState().seededSenderNodeId ?? "",
      deviceKeyVisible: Boolean(document.querySelector('[data-rf-remote-share-device-key="true"]')),
      showKeyBtnPresent: Boolean(document.querySelector('[data-rf-remote-share-show-device-key="true"]')),
      localBundleDefaultVisible: Boolean(document.querySelector("#rf-receive-bundle-dir")),
      saveCopyStartsUnchecked: document.querySelector("#rf-receive-save-copy")?.checked === false,
      submitLabel:
        document.querySelector('[data-rf-remote-share-receive-submit="true"]')?.textContent?.trim() ?? "",
    }));

    // Opt in to revealing this device's pairing key
    await page.click('[data-rf-remote-share-show-device-key="true"]');
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-remote-share-device-key="true"]')),
      6_000,
    );
    const afterReveal = await page.evaluate(() => {
      const box = document.querySelector('[data-rf-remote-share-device-key="true"]');
      return {
        identityCallCount: window.__RF_REMOTE_SHARE_FIXTURE__?.getState().recipientIdentityCallCount ?? -1,
        hasFingerprint: Boolean(box?.textContent?.includes("f0e1d2c3b4a5968778695a4b3c2d1e0f")),
        hasPublicKey: Boolean(box?.textContent?.includes("BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=")),
        hasCopyButton: Boolean(document.querySelector('[data-rf-remote-share-copy-device-key="true"]')),
      };
    });

    // Verify recipient can compute a 6-digit pairing safety code from sender Node ID and nonce
    await setInputValue(page, "#rf-verify-sender-node-id", beforeReveal.senderNodeId);
    await setInputValue(page, "#rf-verify-invite-nonce", "nonce_demo_01");
    await page.click('[data-rf-remote-share-compute-safety-code="true"]');
    await waitFor(
      page,
      () =>
        /Safety code:\s*\d{6}/.test(
          document.querySelector('[data-rf-remote-share-computed-safety-code="true"]')?.textContent ?? "",
        ),
      6_000,
    );

    // View-only local bundle with "Save decrypted copy" checked fails with honest P09 refusal
    await setInputValue(page, "#rf-receive-bundle-dir", "/tmp/rf-bundles");
    await setInputValue(page, "#rf-receive-object-name", "rel_view_only.rfblob");
    await setInputValue(page, "#rf-receive-node-id", beforeReveal.senderNodeId);
    await page.click("#rf-receive-save-copy");
    await page.click('[data-rf-remote-share-receive-submit="true"]');
    await waitFor(
      page,
      () =>
        Boolean(
          document
            .querySelector('[data-rf-remote-share-panel="true"]')
            ?.textContent?.includes("This release is view-only and does not permit saving a copy."),
        ),
      6_000,
    );
    const viewOnlyRefusal = await page.evaluate(() => ({
      hasRefusalText: Boolean(
        document
          .querySelector('[data-rf-remote-share-panel="true"]')
          ?.textContent?.includes("This release is view-only and does not permit saving a copy."),
      ),
      receiptHidden: !document.querySelector('[data-rf-remote-share-received-receipt="true"]'),
    }));

    // Unchecking "Save decrypted copy" opens the view-only bundle cleanly
    await page.click("#rf-receive-save-copy");
    await page.click('[data-rf-remote-share-receive-submit="true"]');
    await waitFor(
      page,
      () =>
        Boolean(
          document
            .querySelector('[data-rf-remote-share-received-receipt="true"]')
            ?.textContent?.includes("View only"),
        ),
      6_000,
    );
    const viewOnlyReceipt = await page.evaluate(senderPrefix => {
      const text =
        document.querySelector('[data-rf-remote-share-received-receipt="true"]')?.textContent ?? "";
      return {
        hasStem: text.includes("session_01_take_04_view_only"),
        hasTakeId: text.includes("66666666666666666666666666666666"),
        hasSenderPrefix: text.includes(senderPrefix),
        hasPermission: text.includes("View only"),
        hasNoSavedPath: !text.includes("received_clips/"),
      };
    }, beforeReveal.senderNodeId.slice(0, 16));

    // Switch to encrypted remote mailbox -> previous receipt cleared; changing URL clears typed token
    await selectReceiveSourceRadio(page, "Encrypted remote mailbox");
    await page.waitForSelector("#rf-receive-mailbox-url", { timeout: 6_000 });
    const mailboxSubmitLabel = await page.evaluate(
      () =>
        document.querySelector('[data-rf-remote-share-receive-submit="true"]')?.textContent?.trim() ?? "",
    );
    await setInputValue(page, "#rf-receive-mailbox-url", "https://mailbox-a.example.test");
    await setInputValue(page, "#rf-receive-mailbox-token", "stale-token-for-a");
    await setInputValue(page, "#rf-receive-mailbox-url", "https://mailbox.example.test");
    const tokenClearedOnUrlChange = await page.evaluate(
      () => (document.querySelector("#rf-receive-mailbox-token")?.value ?? "non-empty") === "",
    );
    await setInputValue(page, "#rf-receive-mailbox-token", "session-secret-token");
    await setInputValue(page, "#rf-receive-object-name", "rel_download_ok.rfblob");
    await page.click("#rf-receive-save-copy");
    await page.click('[data-rf-remote-share-receive-submit="true"]');
    await waitFor(
      page,
      () =>
        Boolean(
          document
            .querySelector('[data-rf-remote-share-received-receipt="true"]')
            ?.textContent?.includes("Download allowed"),
        ),
      6_000,
    );
    const mailboxReceipt = await page.evaluate(senderPrefix => {
      const text =
        document.querySelector('[data-rf-remote-share-received-receipt="true"]')?.textContent ?? "";
      return {
        hasStem: text.includes("session_01_take_05_download_ok"),
        hasTakeId: text.includes("77777777777777777777777777777777"),
        hasSenderPrefix: text.includes(senderPrefix),
        hasPermission: text.includes("Download allowed"),
        hasSavedPath: text.includes("received_clips/session_01_take_05_download_ok-reldownloado.mp4"),
        tokenClearedAfterSubmit:
          (document.querySelector("#rf-receive-mailbox-token")?.value ?? "non-empty") === "",
        fixtureSawToken:
          window.__RF_REMOTE_SHARE_FIXTURE__?.getState().lastPullMailboxReleaseHadToken === true,
      };
    }, beforeReveal.senderNodeId.slice(0, 16));
    if (!tokenClearedOnUrlChange) {
      throw new Error("Expected changing mailbox URL to clear the typed bearer token");
    }

    // Verify desktop (1280x800) and mobile (390x844) layout/overlap/clipping with pairing key + receipt rendered
    const matrix = await assertViewportMatrix(page, {
      cases: SHEET_VIEWPORTS,
      contain: [
        '[data-rf-remote-share-sheet="true"] section[role="dialog"]',
        '[data-rf-remote-share-sheet="true"] header',
      ],
      overflowRoots: [
        '[data-rf-remote-share-sheet="true"] section[role="dialog"]',
        '[data-rf-remote-share-panel="true"]',
        '[data-rf-remote-share-receive="true"]',
      ],
      check: async p => {
        await p.evaluate(() => {
          const body = document.querySelector(
            '[data-rf-remote-share-sheet="true"] section[role="dialog"] > div',
          );
          if (body) body.scrollTop = 0;
        });
        await waitForSettledLayout(p, {
          selectors: [
            '[data-rf-remote-share-sheet="true"] section[role="dialog"]',
            '[data-rf-remote-share-receive="true"]',
          ],
        });
        const dialogParts = await assertDisjointRects(p, {
          targets: {
            header: '[data-rf-remote-share-sheet="true"] section[role="dialog"] > header',
            body: '[data-rf-remote-share-sheet="true"] section[role="dialog"] > div',
          },
          order: [["body", "below", "header"]],
          contain: "viewport",
        });
        const interactive = await assertNoInteractiveOverlaps(p, {
          root: '[data-rf-remote-share-sheet="true"]',
        });
        const textCheck = await assertNoTextCollisionsInSheet(p);
        return {
          dialogParts: dialogParts.PASS,
          interactiveControls: interactive.metrics.checkedElements,
          textBlocks: textCheck.checkedTextBlocks,
        };
      },
    });

    const browserErrors = assertNoBrowserErrors(page);

    return {
      PASS:
        beforeReveal.identityCallCount === 0 &&
        !beforeReveal.deviceKeyVisible &&
        beforeReveal.showKeyBtnPresent &&
        beforeReveal.localBundleDefaultVisible &&
        beforeReveal.saveCopyStartsUnchecked &&
        beforeReveal.submitLabel === "Open local bundle" &&
        afterReveal.identityCallCount === 1 &&
        afterReveal.hasFingerprint &&
        afterReveal.hasPublicKey &&
        afterReveal.hasCopyButton &&
        viewOnlyRefusal.hasRefusalText &&
        viewOnlyRefusal.receiptHidden &&
        viewOnlyReceipt.hasStem &&
        viewOnlyReceipt.hasTakeId &&
        viewOnlyReceipt.hasSenderPrefix &&
        viewOnlyReceipt.hasPermission &&
        viewOnlyReceipt.hasNoSavedPath &&
        mailboxSubmitLabel === "Pull and decrypt clip" &&
        mailboxReceipt.hasStem &&
        mailboxReceipt.hasTakeId &&
        mailboxReceipt.hasSenderPrefix &&
        mailboxReceipt.hasPermission &&
        mailboxReceipt.hasSavedPath &&
        mailboxReceipt.tokenClearedAfterSubmit &&
        mailboxReceipt.fixtureSawToken &&
        matrix.PASS &&
        browserErrors.PASS,
      beforeReveal,
      afterReveal,
      viewOnlyRefusal,
      viewOnlyReceipt,
      mailboxSubmitLabel,
      mailboxReceipt,
      viewportCases: matrix.metrics.cases,
    };
  });

  await run("directPeerHandoffAndReceiveFlow", async () => {
    // 1. Not-compiled state disables Direct peer transfer in Receive a Shared Clip.
    await page.setViewport({ width: 1280, height: 800 });
    await navigate(page, `${base}/?fixture=library&irohCompiled=0`);
    await openLibraryClipExportTab(page, "55555555555555555555555555555555");
    await page.click('[data-rf-library-share-remote="true"]');
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-remote-share-receive="true"]')),
      10_000,
    );
    const notCompiledState = await page.evaluate(() => {
      const receive = document.querySelector('[data-rf-remote-share-receive="true"]');
      const labels = [...(receive?.querySelectorAll("fieldset label") ?? [])];
      const directLabel = labels.find(l => l.textContent?.includes("Direct peer transfer"));
      const directRadio = directLabel?.querySelector('input[type="radio"]');
      const mailboxLabel = labels.find(l => l.textContent?.includes("Encrypted remote mailbox"));
      const mailboxRadio = mailboxLabel?.querySelector('input[type="radio"]');
      return {
        directRadioDisabled: Boolean(directRadio?.disabled),
        showsNotCompiledText: Boolean(directLabel?.textContent?.includes("Not compiled into this build.")),
        mailboxRadioEnabled: Boolean(mailboxRadio && !mailboxRadio.disabled),
      };
    });

    // 2. Full sender publish -> Copy direct handoff (including clipboard fallback) -> Receive flow.
    const takeId = "55555555555555555555555555555555";
    await navigate(page, `${base}/?fixture=library&remoteTransport=iroh&irohListener=active`);
    await openLibraryClipExportTab(page, takeId);
    await page.click('[data-rf-library-share-remote="true"]');
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-remote-share-receive="true"]')),
      10_000,
    );

    await selectRecipientDevice(page, "Coach Jordan Phone");
    await page.select("#rf-remote-share-consent-basis", "guardian");
    await clickButtonByText(page, "Review release details", '[data-rf-remote-share-sheet="true"] button');
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-remote-share-preview="true"]')),
      8_000,
    );
    await page.click('[data-rf-remote-share-preview="true"] input[type="checkbox"]');
    await clickButtonByText(page, "Confirm and share clip", '[data-rf-remote-share-preview="true"] button');
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-remote-share-copy-direct-handoff]')),
      8_000,
    );

    const directRowButtons = await page.evaluate(() => {
      const copyDirectBtn = document.querySelector('[data-rf-remote-share-copy-direct-handoff]');
      const row = copyDirectBtn?.closest("div");
      const labels = [...(row?.querySelectorAll("button") ?? [])].map(b => b.textContent?.trim());
      return {
        hasCopyDirectHandoff: labels.includes("Copy direct handoff"),
        hasGenericCopyHandoff: labels.includes("Copy handoff"),
      };
    });

    // Simulate clipboard failure to verify visible-text fallback shows the opaque RFDP1 code.
    await page.evaluate(() => {
      Object.defineProperty(navigator, "clipboard", {
        configurable: true,
        value: {
          writeText: () => Promise.reject(new Error("Clipboard denied")),
        },
      });
    });
    await page.click('[data-rf-remote-share-copy-direct-handoff]');
    await waitFor(
      page,
      () =>
        Boolean(
          document
            .querySelector('[data-rf-remote-share-feedback="true"]')
            ?.textContent?.includes("RFDP1:"),
        ),
      6_000,
    );
    const copiedContext = await page.evaluate(() => {
      const feedbackText =
        document.querySelector('[data-rf-remote-share-feedback="true"]')?.textContent ?? "";
      const state = window.__RF_REMOTE_SHARE_FIXTURE__?.getState();
      const match = feedbackText.match(/RFDP1:[A-Za-z0-9_-]+/);
      return {
        fallbackCode: match ? match[0] : "",
        fixtureCode: state?.lastDirectHandoffCode ?? "",
        localNodeId: state?.status?.nodeId ?? "",
        seededSenderNodeId: state?.seededSenderNodeId ?? "",
        seededDirectDownloadOkHandoff: state?.seededDirectDownloadOkHandoff ?? "",
        seededDirectUnknownHandoff: state?.seededDirectUnknownHandoff ?? "",
      };
    });

    // Select Direct peer transfer in Receive a Shared Clip and verify form fields and helper text.
    await selectReceiveSourceRadio(page, "Direct peer transfer");
    await page.waitForSelector("#rf-receive-handoff-code", { timeout: 6_000 });
    const directFormState = await page.evaluate(() => {
      const helpText =
        document.querySelector('[data-rf-remote-share-direct-help="true"]')?.textContent?.trim() ?? "";
      return {
        handoffCodeVisible: Boolean(document.querySelector("#rf-receive-handoff-code")),
        nodeIdVisible: Boolean(document.querySelector("#rf-receive-node-id")),
        objectNameHidden: !document.querySelector("#rf-receive-object-name"),
        hasReachabilityHelp: helpText.includes("Both computers must be on and able to reach each other."),
        hasAddressHintHelp: helpText.includes("only says where to connect"),
        hasEnrolledHelp: helpText.includes("only an enrolled device can open the clip"),
        hasNewCodeHelp: helpText.includes("Ask for a new code if this one stops connecting"),
        noBannedPunctuation: !/[\u00b7\u2022\u2219\u2014]/.test(helpText),
      };
    });

    // Pasting handoff code must NEVER autofill Expected sender Node ID.
    await setInputValue(page, "#rf-receive-handoff-code", copiedContext.fallbackCode);
    const nodeIdStayedEmpty = await page.evaluate(
      () => (document.querySelector("#rf-receive-node-id")?.value ?? "non-empty") === "",
    );

    // Malformed code rejection.
    await setInputValue(page, "#rf-receive-handoff-code", "not-a-valid-handoff");
    await setInputValue(page, "#rf-receive-node-id", copiedContext.localNodeId);
    await page.click('[data-rf-remote-share-receive-submit="true"]');
    await waitFor(
      page,
      () =>
        Boolean(
          document
            .querySelector('[data-rf-remote-share-feedback="true"]')
            ?.textContent?.includes("incomplete or damaged"),
        ),
      6_000,
    );
    const malformedRejected = await page.evaluate(() => ({
      hasError: Boolean(
        document
          .querySelector('[data-rf-remote-share-feedback="true"]')
          ?.textContent?.includes("incomplete or damaged"),
      ),
      receiptHidden: !document.querySelector('[data-rf-remote-share-received-receipt="true"]'),
    }));

    // Mismatched Node ID rejection.
    await setInputValue(page, "#rf-receive-handoff-code", copiedContext.fallbackCode);
    await setInputValue(page, "#rf-receive-node-id", "0f0de000000000000000000000000000");
    await page.click('[data-rf-remote-share-receive-submit="true"]');
    await waitFor(
      page,
      () =>
        Boolean(
          document
            .querySelector('[data-rf-remote-share-feedback="true"]')
            ?.textContent?.includes("different sender than the Node ID you entered"),
        ),
      6_000,
    );
    const nodeMismatchRejected = await page.evaluate(() => ({
      hasError: Boolean(
        document
          .querySelector('[data-rf-remote-share-feedback="true"]')
          ?.textContent?.includes("different sender than the Node ID you entered"),
      ),
      receiptHidden: !document.querySelector('[data-rf-remote-share-received-receipt="true"]'),
    }));

    // View-only direct release refuses save-copy checkbox (P09).
    await setInputValue(page, "#rf-receive-node-id", copiedContext.localNodeId);
    await page.click("#rf-receive-save-copy");
    await page.click('[data-rf-remote-share-receive-submit="true"]');
    await waitFor(
      page,
      () =>
        Boolean(
          document
            .querySelector('[data-rf-remote-share-feedback="true"]')
            ?.textContent?.includes("Access denied"),
        ),
      6_000,
    );
    const viewOnlyDirectRefused = await page.evaluate(() => ({
      hasError: Boolean(
        document
          .querySelector('[data-rf-remote-share-feedback="true"]')
          ?.textContent?.includes("Access denied"),
      ),
      receiptHidden: !document.querySelector('[data-rf-remote-share-received-receipt="true"]'),
    }));

    // Unchecking save-copy opens the view-only direct release cleanly.
    await page.click("#rf-receive-save-copy");
    await page.click('[data-rf-remote-share-receive-submit="true"]');
    await waitFor(
      page,
      () =>
        Boolean(
          document
            .querySelector('[data-rf-remote-share-received-receipt="true"]')
            ?.textContent?.includes("View only"),
        ),
      6_000,
    );
    const viewOnlyDirectReceipt = await page.evaluate(
      (expectedTakeId, senderPrefix) => {
        const text =
          document.querySelector('[data-rf-remote-share-received-receipt="true"]')?.textContent ?? "";
        return {
          hasTakeId: text.includes(expectedTakeId),
          hasSenderPrefix: text.includes(senderPrefix),
          hasViewOnly: text.includes("View only"),
          hasNoSavedPath: !text.includes("received_clips/"),
        };
      },
      takeId,
      copiedContext.localNodeId.slice(0, 16),
    );

    // Stale state clearing: editing code clears receipt and save choice.
    await page.click("#rf-receive-save-copy");
    await setInputValue(page, "#rf-receive-handoff-code", `${copiedContext.fallbackCode}A`);
    const clearedOnCodeEdit = await page.evaluate(() => ({
      receiptCleared: !document.querySelector('[data-rf-remote-share-received-receipt="true"]'),
      saveUnchecked:
        document.querySelector("#rf-receive-save-copy")?.checked === false &&
        !document.querySelector('[data-rf-remote-share-feedback="true"]'),
    }));

    // Re-pull, then edit Node ID -> clears receipt and save choice.
    await setInputValue(page, "#rf-receive-handoff-code", copiedContext.fallbackCode);
    await page.click('[data-rf-remote-share-receive-submit="true"]');
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-remote-share-received-receipt="true"]')),
      6_000,
    );
    await page.click("#rf-receive-save-copy");
    await setInputValue(page, "#rf-receive-node-id", `${copiedContext.localNodeId}x`);
    const clearedOnNodeIdEdit = await page.evaluate(() => ({
      receiptCleared: !document.querySelector('[data-rf-remote-share-received-receipt="true"]'),
      saveUnchecked: document.querySelector("#rf-receive-save-copy")?.checked === false,
    }));

    // Re-pull, then switch source -> clears receipt and save choice.
    await setInputValue(page, "#rf-receive-node-id", copiedContext.localNodeId);
    await page.click('[data-rf-remote-share-receive-submit="true"]');
    await waitFor(
      page,
      () => Boolean(document.querySelector('[data-rf-remote-share-received-receipt="true"]')),
      6_000,
    );
    await page.click("#rf-receive-save-copy");
    await selectReceiveSourceRadio(page, "Local encrypted bundle");
    const clearedOnSourceSwitch = await page.evaluate(() => ({
      receiptCleared: !document.querySelector('[data-rf-remote-share-received-receipt="true"]'),
      saveUnchecked: document.querySelector("#rf-receive-save-copy")?.checked === false,
    }));

    // Cancel clears code, Node ID, save choice, receipt, and feedback.
    await selectReceiveSourceRadio(page, "Direct peer transfer");
    await setInputValue(page, "#rf-receive-handoff-code", copiedContext.fallbackCode);
    await setInputValue(page, "#rf-receive-node-id", copiedContext.localNodeId);
    await page.click("#rf-receive-save-copy");
    await clickButtonByText(page, "Cancel", '[data-rf-remote-share-receive="true"] button');
    const clearedOnCancel = await page.evaluate(() => ({
      codeEmpty: (document.querySelector("#rf-receive-handoff-code")?.value ?? "x") === "",
      nodeIdEmpty: (document.querySelector("#rf-receive-node-id")?.value ?? "x") === "",
      saveUnchecked: document.querySelector("#rf-receive-save-copy")?.checked === false,
      receiptCleared: !document.querySelector('[data-rf-remote-share-received-receipt="true"]'),
      feedbackCleared: !document.querySelector('[data-rf-remote-share-feedback="true"]'),
    }));

    // Unknown release returns flat "Access denied" with no metadata.
    await setInputValue(page, "#rf-receive-handoff-code", copiedContext.seededDirectUnknownHandoff);
    await setInputValue(page, "#rf-receive-node-id", copiedContext.localNodeId);
    await page.click('[data-rf-remote-share-receive-submit="true"]');
    await waitFor(
      page,
      () =>
        document.querySelector('[data-rf-remote-share-feedback="true"]')?.textContent?.trim() ===
        "Access denied",
      6_000,
    );
    const unknownDenied = await page.evaluate(() => ({
      exactAccessDenied:
        document.querySelector('[data-rf-remote-share-feedback="true"]')?.textContent?.trim() ===
        "Access denied",
      receiptHidden: !document.querySelector('[data-rf-remote-share-received-receipt="true"]'),
    }));

    // Revoking the published direct peer release hides Copy direct handoff and returns flat "Access denied".
    await clickButtonByText(page, "Revoke release", '[data-rf-remote-share-panel="true"] button');
    await waitFor(
      page,
      () => !document.querySelector('[data-rf-remote-share-copy-direct-handoff]'),
      6_000,
    );
    await setInputValue(page, "#rf-receive-handoff-code", copiedContext.fallbackCode);
    await setInputValue(page, "#rf-receive-node-id", copiedContext.localNodeId);
    await page.click('[data-rf-remote-share-receive-submit="true"]');
    await waitFor(
      page,
      () =>
        document.querySelector('[data-rf-remote-share-feedback="true"]')?.textContent?.trim() ===
        "Access denied",
      6_000,
    );
    const revokedDenied = await page.evaluate(() => ({
      copyDirectHidden: !document.querySelector('[data-rf-remote-share-copy-direct-handoff]'),
      exactAccessDenied:
        document.querySelector('[data-rf-remote-share-feedback="true"]')?.textContent?.trim() ===
        "Access denied",
      receiptHidden: !document.querySelector('[data-rf-remote-share-received-receipt="true"]'),
    }));

    // Recipient does NOT need their own listener active to pull a direct clip (local_only mode).
    await selectTransportRadio(page, "Local only");
    await clickButtonByText(
      page,
      "Save transport settings",
      '[data-rf-remote-share-transport="true"] button',
    );
    await waitFor(
      page,
      () =>
        Boolean(
          document
            .querySelector('[data-rf-remote-share-transport="true"]')
            ?.textContent?.includes("Active: Local only"),
        ),
      6_000,
    );
    await setInputValue(page, "#rf-receive-handoff-code", copiedContext.seededDirectDownloadOkHandoff);
    await setInputValue(page, "#rf-receive-node-id", copiedContext.seededSenderNodeId);
    await page.click("#rf-receive-save-copy");
    await page.click('[data-rf-remote-share-receive-submit="true"]');
    await waitFor(
      page,
      () =>
        Boolean(
          document
            .querySelector('[data-rf-remote-share-received-receipt="true"]')
            ?.textContent?.includes("Download allowed"),
        ),
      6_000,
    );
    const directWithoutListenerReceipt = await page.evaluate(senderPrefix => {
      const text =
        document.querySelector('[data-rf-remote-share-received-receipt="true"]')?.textContent ?? "";
      return {
        listenerInactive: !document.querySelector('[data-rf-remote-share-iroh-listener="true"]'),
        hasDownloadAllowed: text.includes("Download allowed"),
        hasSenderPrefix: text.includes(senderPrefix),
        hasSavedPath: text.includes("received_clips/session_01_take_05_download_ok-reldownloado.mp4"),
      };
    }, copiedContext.seededSenderNodeId.slice(0, 16));

    // Verify desktop (1280x800) and mobile (390x844) overlap and clipping oracles with Direct peer transfer active.
    const matrix = await assertViewportMatrix(page, {
      cases: SHEET_VIEWPORTS,
      contain: [
        '[data-rf-remote-share-sheet="true"] section[role="dialog"]',
        '[data-rf-remote-share-sheet="true"] header',
      ],
      overflowRoots: [
        '[data-rf-remote-share-sheet="true"] section[role="dialog"]',
        '[data-rf-remote-share-panel="true"]',
        '[data-rf-remote-share-receive="true"]',
      ],
      check: async p => {
        await p.evaluate(() => {
          const body = document.querySelector(
            '[data-rf-remote-share-sheet="true"] section[role="dialog"] > div',
          );
          if (body) body.scrollTop = 0;
        });
        await waitForSettledLayout(p, {
          selectors: [
            '[data-rf-remote-share-sheet="true"] section[role="dialog"]',
            '[data-rf-remote-share-receive="true"]',
          ],
        });
        const dialogParts = await assertDisjointRects(p, {
          targets: {
            header: '[data-rf-remote-share-sheet="true"] section[role="dialog"] > header',
            body: '[data-rf-remote-share-sheet="true"] section[role="dialog"] > div',
          },
          order: [["body", "below", "header"]],
          contain: "viewport",
        });
        const interactive = await assertNoInteractiveOverlaps(p, {
          root: '[data-rf-remote-share-sheet="true"]',
        });
        const textCheck = await assertNoTextCollisionsInSheet(p);
        return {
          dialogParts: dialogParts.PASS,
          interactiveControls: interactive.metrics.checkedElements,
          textBlocks: textCheck.checkedTextBlocks,
        };
      },
    });

    const browserErrors = assertNoBrowserErrors(page);

    return {
      PASS:
        notCompiledState.directRadioDisabled &&
        notCompiledState.showsNotCompiledText &&
        notCompiledState.mailboxRadioEnabled &&
        directRowButtons.hasCopyDirectHandoff &&
        !directRowButtons.hasGenericCopyHandoff &&
        copiedContext.fallbackCode.startsWith("RFDP1:") &&
        copiedContext.fallbackCode === copiedContext.fixtureCode &&
        directFormState.handoffCodeVisible &&
        directFormState.nodeIdVisible &&
        directFormState.objectNameHidden &&
        directFormState.hasReachabilityHelp &&
        directFormState.hasAddressHintHelp &&
        directFormState.hasEnrolledHelp &&
        directFormState.hasNewCodeHelp &&
        directFormState.noBannedPunctuation &&
        nodeIdStayedEmpty &&
        malformedRejected.hasError &&
        malformedRejected.receiptHidden &&
        nodeMismatchRejected.hasError &&
        nodeMismatchRejected.receiptHidden &&
        viewOnlyDirectRefused.hasError &&
        viewOnlyDirectRefused.receiptHidden &&
        viewOnlyDirectReceipt.hasTakeId &&
        viewOnlyDirectReceipt.hasSenderPrefix &&
        viewOnlyDirectReceipt.hasViewOnly &&
        viewOnlyDirectReceipt.hasNoSavedPath &&
        clearedOnCodeEdit.receiptCleared &&
        clearedOnCodeEdit.saveUnchecked &&
        clearedOnNodeIdEdit.receiptCleared &&
        clearedOnNodeIdEdit.saveUnchecked &&
        clearedOnSourceSwitch.receiptCleared &&
        clearedOnSourceSwitch.saveUnchecked &&
        clearedOnCancel.codeEmpty &&
        clearedOnCancel.nodeIdEmpty &&
        clearedOnCancel.saveUnchecked &&
        clearedOnCancel.receiptCleared &&
        clearedOnCancel.feedbackCleared &&
        unknownDenied.exactAccessDenied &&
        unknownDenied.receiptHidden &&
        revokedDenied.copyDirectHidden &&
        revokedDenied.exactAccessDenied &&
        revokedDenied.receiptHidden &&
        directWithoutListenerReceipt.listenerInactive &&
        directWithoutListenerReceipt.hasDownloadAllowed &&
        directWithoutListenerReceipt.hasSenderPrefix &&
        directWithoutListenerReceipt.hasSavedPath &&
        matrix.PASS &&
        browserErrors.PASS,
      notCompiledState,
      directRowButtons,
      directFormState,
      nodeIdStayedEmpty,
      malformedRejected,
      nodeMismatchRejected,
      viewOnlyDirectRefused,
      viewOnlyDirectReceipt,
      clearedOnCodeEdit,
      clearedOnNodeIdEdit,
      clearedOnSourceSwitch,
      clearedOnCancel,
      unknownDenied,
      revokedDenied,
      directWithoutListenerReceipt,
      viewportCases: matrix.metrics.cases,
    };
  });

  const expected = [
    "deskLibraryHandoffAndTwoStepConsent",
    "unsavedTrimGuard",
    "inactiveDirectPeerListenerAndRetry",
    "privacyAndScopeFences",
    "visualOverlapAndClippingOracles",
    "receiveSharedClipFlow",
    "directPeerHandoffAndReceiveFlow",
  ];
  const PASS = expected.every(k => results[k]?.PASS);
  return { PASS, results };
}
