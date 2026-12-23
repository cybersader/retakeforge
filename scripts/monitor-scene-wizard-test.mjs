#!/usr/bin/env bun
// Deterministic browser coverage for the inline Create monitor scenes wizard.
import { navigate, standalone, waitFor } from "./lib/browser.mjs";

if (import.meta.main) await standalone(monitorSceneWizard);

export async function monitorSceneWizard(page, base) {
  await page.setViewport({ width: 1280, height: 1000 });

  const results = {};
  const section = async (fixtureCase, name, run) => {
    try {
      await go(fixtureCase);
      results[name] = await run();
    } catch (error) {
      results[name] = { PASS: false, error: error.stack ?? String(error) };
    }
  };

  async function go(fixtureCase) {
    await navigate(page, `${base}/?fixture=monitor-scene-wizard&case=${encodeURIComponent(fixtureCase)}&holdCreation=1`);
    await page.waitForSelector('[data-rf-name="monitor-scene-wizard-offer"]', {
      timeout: 10_000,
    });
  }

  async function openWizard() {
    await page.click('[data-rf-name="open-monitor-scene-wizard"]');
    await page.waitForSelector('[data-rf-name="monitor-scene-wizard-preview"]');
  }

  async function creationCount() {
    return page.$eval("[data-rf-fixture-create-count]", (element) =>
      Number(element.getAttribute("data-rf-fixture-create-count") ?? "-1"),
    );
  }

  async function confirmAndWait() {
    await page.waitForFunction(() => {
      const button = document.querySelector('[data-rf-name="confirm-monitor-scene-wizard"]');
      return button instanceof HTMLButtonElement && !button.disabled;
    });
    await page.click('[data-rf-name="confirm-monitor-scene-wizard"]');
    await waitFor(page, () => typeof window.__rfWizardRelease === "function");
    const busy = await page.$eval('[data-rf-name="monitor-scene-wizard"]', (element) => ({
      ariaBusy: element.getAttribute("aria-busy"),
      live: document.querySelector('[data-rf-name="monitor-scene-wizard-live-status"]')?.textContent?.trim(),
      button: document.querySelector('[data-rf-name="confirm-monitor-scene-wizard"]')?.textContent?.trim(),
    }));
    await page.evaluate(() => window.__rfWizardRelease());
    await page.waitForSelector('[data-rf-name="monitor-scene-wizard-result"]', {
      timeout: 10_000,
    });
    return busy;
  }

  await section("success", "previewCancelAndSuccess", async () => {
    await page.select('select[aria-label="OBS scene for Display 4"]', "Shared Scene");
    const offer = await page.$eval('[data-rf-name="monitor-scene-wizard-offer"]', (element) => ({
      text: element.textContent ?? "",
      dialogs: document.querySelectorAll('[role="dialog"]').length,
      sharedNote: document.querySelector('[data-rf-name="shared-monitor-scene-note"]')?.textContent ?? "",
    }));

    await openWizard();
    const preview = await page.$eval('[data-rf-name="monitor-scene-wizard"]', (element) => ({
      text: element.textContent ?? "",
      dialogs: document.querySelectorAll('[role="dialog"]').length,
      names: [...element.querySelectorAll("code")].map((code) => code.textContent?.trim()),
    }));
    await page.click('[data-rf-name="cancel-monitor-scene-wizard"]');
    await page.waitForSelector('[data-rf-name="monitor-scene-wizard-offer"]');
    const afterCancel = {
      calls: await creationCount(),
      wizardGone: (await page.$$('[data-rf-name="monitor-scene-wizard"]')).length === 0,
    };

    await openWizard();
    const busy = await confirmAndWait();
    const result = await page.$eval('[data-rf-name="monitor-scene-wizard-result"]', (element) => ({
      text: element.textContent ?? "",
      created: [...element.querySelectorAll("span")].filter(
        (span) => span.textContent?.trim() === "Created",
      ).length,
      live: document.querySelector('[data-rf-name="monitor-scene-wizard-live-status"]')?.textContent?.trim(),
      selected: [...document.querySelectorAll('select[aria-label^="OBS scene for "]')].map((select) => select.value),
    }));
    const calls = await creationCount();
    const pass =
      /3 scenes for 4 displays/i.test(offer.text) &&
      /Sharing one scene across multiple displays is valid/i.test(offer.text) &&
      /valid and does not\s*block Verify mappings/i.test(offer.sharedNote) &&
      offer.dialogs === 0 &&
      preview.dialogs === 0 &&
      preview.names.length === 4 &&
      preview.names[0] === "RetakeForge Monitor 1 (3)" &&
      /Adjusted from RetakeForge Monitor 1/i.test(preview.text) &&
      /Fixture Collection/i.test(preview.text) &&
      /4 empty scenes/i.test(preview.text) &&
      afterCancel.calls === 0 &&
      afterCancel.wizardGone &&
      busy.ariaBusy === "true" &&
      /Creating the confirmed OBS scenes/i.test(busy.live ?? "") &&
      /Creating scenes/i.test(busy.button ?? "") &&
      result.created === 4 &&
      /program scene was preserved/i.test(result.text) &&
      /Mapping choices were preserved/i.test(result.text) &&
      /finished/i.test(result.live ?? "") &&
      result.selected.join("|") ===
        "Shared Scene|Shared Scene|RetakeForge Monitor 1|Shared Scene" &&
      !result.selected.some((value) => value === "RetakeForge Monitor 1 (3)") &&
      calls === 1;
    return { offer, preview, afterCancel, busy, result, calls, PASS: pass };
  });

  for (const [fixtureCase, expected] of [
    ["permit", /Turn off Allow monitor switching/i],
    ["assignment", /Stop RetakeForge capture/i],
    ["recording", /Stop OBS file recording/i],
  ]) {
    await section(fixtureCase, `blocker:${fixtureCase}`, async () => {
      await openWizard();
      const state = await page.$eval('[data-rf-name="monitor-scene-wizard"]', (element) => ({
        blocker: element.querySelector('[data-rf-name="monitor-scene-wizard-blocker"]')?.textContent ?? "",
        disabled: (element.querySelector('[data-rf-name="confirm-monitor-scene-wizard"]'))?.disabled,
      }));
      const calls = await creationCount();
      return { ...state, calls, PASS: expected.test(state.blocker) && state.disabled === true && calls === 0 };
    });
  }

  await section("stale", "blocker:stale", async () => {
    await openWizard();
    // Use the page-level Refresh button by exact label. The fixture drops its preview on this read.
    await page.evaluate(() =>
      [...document.querySelectorAll("button")]
        .find((button) => button.textContent?.trim() === "Refresh")
        ?.click(),
    );
    await page.waitForFunction(() =>
      /preview is stale/i.test(
        document.querySelector('[data-rf-name="monitor-scene-wizard-blocker"]')?.textContent ?? "",
      ),
    );
    const state = await page.$eval('[data-rf-name="monitor-scene-wizard"]', (element) => ({
      blocker: element.querySelector('[data-rf-name="monitor-scene-wizard-blocker"]')?.textContent ?? "",
      disabled: (element.querySelector('[data-rf-name="confirm-monitor-scene-wizard"]'))?.disabled,
    }));
    const calls = await creationCount();
    return {
      ...state,
      calls,
      PASS: /preview is stale/i.test(state.blocker) && state.disabled === true && calls === 0,
    };
  });

  for (const [fixtureCase, expected] of [
    ["collision", [/Name collision/i, /Not attempted/i, /No scene was created/i]],
    ["partial", [/Created/i, /Name collision/i, /Not attempted/i]],
    ["indeterminate", [/Unknown/i, /did not retry/i, /Not attempted/i]],
    ["failed", [/Failed/i, /rejected the request/i, /Not attempted/i]],
    ["failed-readback", [/Created/i, /final OBS read-back failed/i, /could not verify/i]],
  ]) {
    await section(fixtureCase, `result:${fixtureCase}`, async () => {
      await openWizard();
      const busy = await confirmAndWait();
      const text = await page.$eval(
        '[data-rf-name="monitor-scene-wizard-result"]',
        (element) => element.textContent ?? "",
      );
      const calls = await creationCount();
      return {
        busy,
        calls,
        matched: expected.map((pattern) => pattern.test(text)),
        PASS: busy.ariaBusy === "true" && calls === 1 && expected.every((pattern) => pattern.test(text)),
      };
    });
  }

  const PASS = Object.values(results).every(result => result.PASS);
  return { ...results, PASS };
}
