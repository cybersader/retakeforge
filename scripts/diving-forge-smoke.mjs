// bun scripts/diving-forge-smoke.mjs (serves the current Vite build, or BASE)
import assert from "node:assert/strict";
import { clickText, navigate, runScenario, waitFor, withBase, withBrowser } from "./lib/browser.mjs";

async function divingForge(page, base) {
  const errors = [];
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  // runScenario also rejects immediately on pageerror and renderer crashes.
  await navigate(page, `${base}/?fixture=diving-forge`);
  const surface = await page.waitForSelector('[data-phase="locked"]');
  const canvas = await page.waitForSelector("canvas");
  const frame = () => surface.evaluate(el => Number(el.dataset.frame));
  const transport = name => page.waitForSelector(`[data-transport="${name}"]`);
  const first = await frame();
  await waitFor(page, n => Number(document.querySelector("[data-frame]").dataset.frame) > n, 5000, first);
  assert.ok(await canvas.evaluate(el => el.getContext("2d").getImageData(640, 540, 1, 1).data[2] > 50));
  await clickText(page, /^15s$/);
  await waitFor(page, () => document.body.innerText.includes("15.0s / 15.0s"));
  // Use real pointer input: HTMLElement.click() would not leave Replay focused.
  await page.click("fieldset > button:first-child");
  await transport("instant_replay");
  assert.ok(await page.evaluate(() => document.body.innerText.includes("23.0s / 15.0s")));
  assert.match(await page.evaluate(() => document.activeElement.textContent), /-8s Replay/);
  await page.keyboard.press("Space");
  await transport("frozen");
  await page.keyboard.press("Enter");
  await transport("instant_replay");
  await clickText(page, /^0.5x$/);
  await transport("slow_motion");
  await clickText(page, /^Freeze$/);
  await transport("frozen");
  const frozen = await frame();
  await clickText(page, /^\+1f$/);
  await transport("frame_step");
  assert.equal(await frame(), frozen + 1);
  await clickText(page, /^Mark Dive/);
  await waitFor(page, () => document.body.innerText.includes("Mark Dive (1)"));
  await clickText(page, /^Resume Delay$/);
  await transport("delay_live");
  await clickText(page, /Sim Controls/);
  await clickText(page, /^Inject \+600ms Drift$/);
  await page.waitForSelector('[data-correction="soft_nudge"]');
  await clickText(page, /^Simulate Signal Drop$/);
  await page.waitForSelector('[data-phase="resyncing"]');
  assert.match(await page.$eval('[role="status"]', el => el.textContent), /Signal lost/);
  await clickText(page, /^Pool TV Kiosk$/);
  await page.waitForSelector('[data-kiosk="true"]');
  assert.equal(await page.$("header, footer, fieldset"), null);
  assert.ok(await canvas.evaluate(el => el === document.querySelector("canvas") && el.clientWidth === innerWidth));
  await page.keyboard.press("Escape");
  await page.waitForSelector('[data-kiosk="false"]');
  assert.ok(await canvas.evaluate(el => el === document.querySelector("canvas")));
  await page.click('[aria-label="Appliance Setup"]');
  await page.waitForSelector("dialog[open]");
  assert.ok(await page.$eval('dialog input[type="checkbox"]', el => el.checked));
  assert.equal(await page.$eval('dialog select:nth-of-type(1)', el => el.value), "obs_rtmp");
  await page.keyboard.press("Escape");
  await page.waitForSelector("dialog", { hidden: true });
  await clickText(page, /^Clear Buffer$/);
  await page.waitForSelector('[data-phase="warming_up"]');

  await page.setViewport({ width: 390, height: 844 });
  await navigate(page, `${base}/?fixture=diving-forge&delay=1&cold=1&kiosk=1`);
  await page.waitForSelector('[data-kiosk="true"] [data-phase="warming_up"]');
  await page.waitForSelector('[data-phase="locked"]');
  await page.keyboard.press("Escape");
  await page.waitForSelector("fieldset");
  assert.ok(await page.$eval("main", el => el.scrollWidth === el.clientWidth));
  assert.equal(await page.$eval("#df-delay", el => el.value), "1");
  assert.deepEqual(errors, []);
  return { PASS: true, scenario: "Diving Forge", errors };
}

if (import.meta.main) {
  if (!process.env.BASE && !await Bun.file(`${import.meta.dir}/../dist/index.html`).exists()) {
    const build = Bun.spawnSync(["bunx", "--no-install", "vite", "build"], {
      cwd: `${import.meta.dir}/..`, stdout: "inherit", stderr: "inherit",
    });
    if (!build.success) throw new Error("Vite build failed");
  }
  const result = await withBase(base => withBrowser(browser => runScenario(browser, divingForge, base, 45_000)));
  console.log(JSON.stringify(result));
}
