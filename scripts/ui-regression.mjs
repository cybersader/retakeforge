#!/usr/bin/env bun
// Build with `bunx --no-install vite build`, or set BASE to an existing server.
// Set RF_UI_CONCURRENCY=1..4 (default 2) and optional RF_UI_REPORT_DIR.
import { mkdirSync, writeFileSync } from "node:fs";
import { availableParallelism } from "node:os";
import { join, relative, resolve } from "node:path";
import { failureReport, runScenario, withBase, withBrowser } from "./lib/browser.mjs";
import { simCapture } from "./sim-capture-test.mjs";
import { uiChecks } from "./ui-checks.mjs";
import { unhideFeedback } from "./oneoff-unhide-feedback.mjs";
import { hotkeyCrosslinks } from "./oneoff-hotkey-crosslinks.mjs";
import { firstRun } from "./oneoff-first-run.mjs";
import { commandTargetTest } from "./oneoff-command-target.mjs";
import { trueTextsTest } from "./oneoff-true-texts.mjs";
import { projectDelete } from "./oneoff-project-delete.mjs";
import { livePreviewTest } from "./live-preview-test.mjs";
import { monitorSceneWizard } from "./monitor-scene-wizard-test.mjs";
import { libraryShellTest, libraryUnsavedTest } from "./library-shell-test.mjs";
import { libraryRemoteGridTest, libraryRemoteLayersTest, libraryRemoteSafetyTest, libraryRemoteWatchTest } from "./library-remote-test.mjs";
import { backAndStartAgainTest, captureComingBackTest, captureScreensTest } from "./capture-stage-test.mjs";
import { remoteAroundLiveDelayTest, remoteEdgesTest, remoteOnePressTest, remoteStartScreensTest, remoteWindowsTest } from "./remote-only-test.mjs";
import { saveRangeControlsTest, saveRangeHandoverTest } from "./save-range-test.mjs";
import { coachKeysTest, coachPanelTest, coachSaveTest, coachTrimTest } from "./coach-habits-test.mjs";
import { lookBackPressesTest, lookBackScreenTest } from "./look-back-state-test.mjs";
import { replayHintsTest } from "./replay-hints-test.mjs";
import { calmLookBackTest } from "./calm-look-back-test.mjs";
import { remoteControlTest } from "./remote-control-test.mjs";
import { phoneMomentsTest, phoneStationTest, phoneWalkTest } from "./phone-page-test.mjs";
import { diagFlightRecorderTest } from "./diag-flight-recorder-test.mjs";
import { tvSatelliteTest } from "./tv-satellite-test.mjs";
import { responsiveLayoutOraclesTest } from "./responsive-layout-oracles-test.mjs";
import { tvClipsTest } from "./tv-clips-test.mjs";
import { startDetailsTest, startPracticeTest } from "./start-hold-test.mjs";
import { undoPressesTest, undoScreensTest } from "./undo-test.mjs";
import { startSettingsTest } from "./start-settings-test.mjs";
import { remoteShareUiTest } from "./remote-share-ui-test.mjs";
import { remoteWaysBrowserTest } from "./remote-ways-test.mjs";
import { cameraComesBackTest } from "./camera-comes-back-test.mjs";

const scenarios = [
  { name: "sim-capture-test", run: simCapture, heavy: false },
  { name: "ui-checks", run: uiChecks, heavy: false },
  { name: "oneoff-unhide-feedback", run: unhideFeedback, heavy: false },
  { name: "oneoff-hotkey-crosslinks", run: hotkeyCrosslinks, heavy: false },
  { name: "oneoff-first-run", run: firstRun, heavy: false },
  { name: "oneoff-true-texts", run: trueTextsTest, heavy: false },
  { name: "oneoff-command-target", run: commandTargetTest, heavy: false },
  { name: "oneoff-project-delete", run: projectDelete, heavy: false },
  { name: "live-preview-test", run: livePreviewTest, heavy: false },
  { name: "monitor-scene-wizard-test", run: monitorSceneWizard, heavy: false },
  { name: "library-shell-test", run: libraryShellTest, heavy: false },
  { name: "library-unsaved", file: "library-shell-test", run: libraryUnsavedTest, heavy: false },
  { name: "library-remote-grid", file: "library-remote-test", run: libraryRemoteGridTest, heavy: false },
  { name: "library-remote-watch", file: "library-remote-test", run: libraryRemoteWatchTest, heavy: false },
  { name: "library-remote-layers", file: "library-remote-test", run: libraryRemoteLayersTest, heavy: false },
  { name: "library-remote-safety", file: "library-remote-test", run: libraryRemoteSafetyTest, heavy: false },
  { name: "back-and-start-again", file: "capture-stage-test", run: backAndStartAgainTest, heavy: false },
  { name: "remote-only-practice", file: "remote-only-test", run: remoteAroundLiveDelayTest, heavy: false },
  { name: "remote-only-edges", file: "remote-only-test", run: remoteEdgesTest, heavy: false },
  { name: "remote-only-windows", file: "remote-only-test", run: remoteWindowsTest, heavy: false },
  { name: "remote-only-start-screens", file: "remote-only-test", run: remoteStartScreensTest, heavy: false },
  { name: "remote-only-one-press", file: "remote-only-test", run: remoteOnePressTest, heavy: false },
  { name: "capture-stage-test", run: captureScreensTest, heavy: true },
  { name: "capture-coming-back", file: "capture-stage-test", run: captureComingBackTest, heavy: true },
  { name: "save-range-controls", file: "save-range-test", run: saveRangeControlsTest, heavy: true },
  { name: "save-range-handover", file: "save-range-test", run: saveRangeHandoverTest, heavy: true },
  { name: "replay-hints", file: "replay-hints-test", run: replayHintsTest, heavy: true },
  { name: "calm-look-back", file: "calm-look-back-test", run: calmLookBackTest, heavy: true },
  { name: "look-back-screen", file: "look-back-state-test", run: lookBackScreenTest, heavy: true },
  { name: "look-back-presses", file: "look-back-state-test", run: lookBackPressesTest, heavy: true },
  { name: "coach-save", file: "coach-habits-test", run: coachSaveTest, heavy: false },
  { name: "coach-keys", file: "coach-habits-test", run: coachKeysTest, heavy: false },
  { name: "coach-panel", file: "coach-habits-test", run: coachPanelTest, heavy: false },
  { name: "coach-trim", file: "coach-habits-test", run: coachTrimTest, heavy: false },
  { name: "remote-control-test", run: remoteControlTest, heavy: false },
  { name: "phone-walk", file: "phone-page-test", run: phoneWalkTest, heavy: false },
  { name: "phone-moments", file: "phone-page-test", run: phoneMomentsTest, heavy: false },
  { name: "phone-station", file: "phone-page-test", run: phoneStationTest, heavy: false },
  { name: "diag-flight-recorder-test", run: diagFlightRecorderTest, heavy: false },
  { name: "tv-satellite-test", run: tvSatelliteTest, heavy: false },
  { name: "responsive-layout-oracles-test", run: responsiveLayoutOraclesTest, heavy: false },
  { name: "tv-clips-test", run: tvClipsTest, heavy: false },
  { name: "start-practice", file: "start-hold-test", run: startPracticeTest, heavy: true },
  { name: "start-details", file: "start-hold-test", run: startDetailsTest, heavy: true },
  { name: "undo-presses", file: "undo-test", run: undoPressesTest, heavy: true },
  { name: "undo-screens", file: "undo-test", run: undoScreensTest, heavy: true },
  { name: "start-settings-test", run: startSettingsTest, heavy: false },
  { name: "remote-share-ui-test", run: remoteShareUiTest, heavy: false },
  { name: "remote-ways", file: "remote-ways-test", run: remoteWaysBrowserTest, heavy: false },
  { name: "camera-comes-back", file: "camera-comes-back-test", run: cameraComesBackTest, heavy: false },
];

function parseConcurrency() {
  const cpuCap = Math.max(1, Math.min(4, availableParallelism()));
  const raw = process.env.RF_UI_CONCURRENCY;
  if (!raw) return Math.min(2, cpuCap);
  if (!/^[1-4]$/.test(raw.trim())) {
    throw new Error(`Invalid RF_UI_CONCURRENCY="${raw}". Expected an integer from 1 to 4.`);
  }
  return Math.min(Number(raw.trim()), cpuCap);
}

function makeReportDir() {
  const stamp = new Date().toISOString().replace(/[:.]/g, "-");
  const runId = `${stamp}-${process.pid}`;
  const baseDir = process.env.RF_UI_REPORT_DIR
    ? resolve(process.env.RF_UI_REPORT_DIR)
    : resolve(import.meta.dir, "../.workspace/ui-reports", runId);
  mkdirSync(baseDir, { recursive: true });
  return { runId, reportDir: baseDir };
}

function renderMarkdown(report) {
  const lines = [
    `# UI Regression Report (${report.PASS ? "PASS" : "FAIL"})`,
    "",
    `- Run ID: \`${report.runId}\``,
    `- Wall time: **${report.wallSecs}s** (concurrency: ${report.concurrency})`,
    `- Browser: \`${report.browserVersion}\` on \`${report.platform}\``,
    `- Passed: ${report.summary.filter(s => s.pass).length} / ${report.summary.length}`,
    "",
  ];

  const failed = report.summary.filter(s => !s.pass);
  if (failed.length > 0) {
    lines.push("## Failures", "");
    for (const item of failed) {
      lines.push(`- **${item.script}** (${item.status}, ${item.secs}s): ${item.error ?? "Failed subtest"}`);
      for (const art of item.artifacts ?? []) {
        const rel = relative(report.reportDir, art.dir).replace(/\\/g, "/");
        lines.push(`  - Section \`${art.section}\` artifacts: \`${rel}/\``);
      }
    }
    lines.push("");
  }

  lines.push("## Scenario Timings", "", "| Scenario | Status | Time (s) | Subtests |", "| --- | --- | ---: | --- |");
  for (const item of report.summary) {
    const sub = item.subtests
      ? `${item.subtests.passed}/${item.subtests.total}`
      : "-";
    lines.push(`| \`${item.script}\` | ${item.pass ? "PASS" : "FAIL"} | ${item.secs} | ${sub} |`);
  }
  lines.push("");
  return lines.join("\n");
}

function summarizeSubtests(result) {
  if (!result || typeof result !== "object" || !result.results || typeof result.results !== "object") return undefined;
  const entries = Object.entries(result.results);
  const failed = entries.filter(([, v]) => !v?.PASS).map(([k]) => k);
  return {
    total: entries.length,
    passed: entries.length - failed.length,
    failed,
  };
}

const concurrency = parseConcurrency();
const { runId, reportDir } = makeReportDir();
const suiteStart = performance.now();

await withBase(base => withBrowser(async (browser, signal) => {
  const browserVersion = await browser.version().catch(() => "unknown");
  const summary = new Array(scenarios.length);

  // Schedule longest/heavy scenarios first while keeping at most one heavy scenario
  // active at a time so CPU-sensitive motion probes do not contend with each other.
  const pending = scenarios
    .map((spec, index) => ({ ...spec, index }))
    .sort((a, b) => Number(b.heavy) - Number(a.heavy) || a.index - b.index);

  let activeHeavy = 0;
  let fatalAbort = false;

  const takeNext = () => {
    if (fatalAbort || signal.aborted) return null;
    for (let i = 0; i < pending.length; i++) {
      const candidate = pending[i];
      if (candidate.heavy && activeHeavy >= 1 && concurrency > 1) continue;
      pending.splice(i, 1);
      if (candidate.heavy) activeHeavy += 1;
      return candidate;
    }
    return null;
  };

  async function runOne(item) {
    const script = `scripts/${item.file ?? item.name}.mjs`;
    const start = performance.now();
    let pass = false;
    let status = "failed";
    let errorMsg;
    let subtests;
    let artifacts = [];
    try {
      const result = await runScenario(browser, item.run, base, {
        scenarioName: item.name,
        artifactDir: reportDir,
      });
      pass = Boolean(result?.PASS);
      status = pass ? "passed" : "failed";
      subtests = summarizeSubtests(result);
      artifacts = result?.artifacts ?? [];
      if (!pass) {
        errorMsg = subtests?.failed?.length
          ? `Failed section(s): ${subtests.failed.join(", ")}`
          : (result?.error ?? "Scenario returned PASS=false");
        console.error(JSON.stringify(result, null, 2));
      }
    } catch (error) {
      status = /exceeded \d+ ms/.test(String(error)) ? "timed_out" : "error";
      errorMsg = error?.message ?? String(error);
      console.error(error?.stack ?? error);
      if (!browser.connected) fatalAbort = true;
    } finally {
      if (item.heavy) activeHeavy = Math.max(0, activeHeavy - 1);
    }

    const secs = Number(((performance.now() - start) / 1000).toFixed(3));
    summary[item.index] = {
      script,
      pass,
      status,
      secs,
      ...(subtests ? { subtests } : {}),
      ...(errorMsg ? { error: errorMsg } : {}),
      ...(artifacts.length ? { artifacts } : {}),
    };
    console.log(`${pass ? "PASS" : "FAIL"}  ${script} (${secs}s)`);
  }

  // Bounded worker loop that yields briefly when only heavy items remain while one is active.
  let activeWorkers = 0;
  await new Promise((resolveDone, rejectDone) => {
    const pump = () => {
      if (signal.aborted) {
        fatalAbort = true;
      }
      while (activeWorkers < concurrency) {
        const next = takeNext();
        if (!next) break;
        activeWorkers += 1;
        runOne(next)
          .catch(rejectDone)
          .finally(() => {
            activeWorkers -= 1;
            if (pending.length === 0 && activeWorkers === 0) {
              resolveDone();
            } else {
              pump();
            }
          });
      }
      if (pending.length === 0 && activeWorkers === 0) {
        resolveDone();
      } else if (fatalAbort && activeWorkers === 0) {
        for (const leftover of pending) {
          summary[leftover.index] = {
            script: `scripts/${leftover.file ?? leftover.name}.mjs`,
            pass: false,
            status: "not_run",
            secs: 0,
            error: "Skipped after browser disconnect or abort",
          };
        }
        pending.length = 0;
        resolveDone();
      }
    };
    pump();
  });

  const wallSecs = Number(((performance.now() - suiteStart) / 1000).toFixed(3));
  const PASS = summary.every(s => s?.pass);
  const report = {
    schema: "rf.ui-report.v1",
    runId,
    startedAt: new Date(Date.now() - wallSecs * 1000).toISOString(),
    wallSecs,
    concurrency,
    browserVersion,
    platform: process.platform,
    reportDir,
    summary,
    PASS,
  };

  writeFileSync(join(reportDir, "report.json"), JSON.stringify(report, null, 2) + "\n");
  writeFileSync(join(reportDir, "report.md"), renderMarkdown(report));
  return report;
})).catch(failureReport).then(report => {
  console.log(JSON.stringify(report, null, 2));
  if (!report.PASS) process.exitCode = 1;
});
