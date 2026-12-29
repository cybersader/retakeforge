#!/usr/bin/env bun
// sim-capture-test.mjs: drive the simulated live capture UI (?data=sim) in a headless browser
// and assert capture behavior end-to-end through the real forge UI: a take grows over time,
// Retry spawns a new growing take (old kept as Alternative), and Discard marks a take.
// No OBS or Tauri required.
//
// Usage:  bun scripts/sim-capture-test.mjs            (needs `bun run dev` on :5173)
//         BASE=http://localhost:5173 bun scripts/sim-capture-test.mjs
// Also runs against a static build (`bunx vite build && bunx vite preview --port 5173`),
// which is how CI runs it (.github/workflows/sim-test.yml, push-on-src + weekly cron).
// Chromium: env CHROME / PUPPETEER_EXECUTABLE_PATH, system Chrome, or Playwright cache.
//
// Note when running on slow or mounted filesystems:
//  - If file-watching HMR is inactive, restart the dev server after editing src/.
//  - A freshly started dev server cold-transforms the module graph on first load, so the
//    initial goto uses a generous timeout.
import { mkdtempSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { navigate, openProject, standalone, waitFor } from "./lib/browser.mjs";

// The runner owns the page-error/deadline race. Save the winning failure once,
// while the context is still open. Launch failures have no page to photograph.
simCapture.onFailure = async (result, page) => {
  const artifacts = mkdtempSync(join(tmpdir(), "rf-sim-capture-"));
  console.error(`Sim capture artifacts: ${artifacts}`);
  writeFileSync(join(artifacts, "sim-result.json"), JSON.stringify(result, null, 2) + "\n");
  if (page) await page.screenshot({ path: join(artifacts, "sim-capture.png") });
};

if (import.meta.main) await standalone(simCapture);

export async function simCapture(p, base) {
await openProject(p, base);
const waitFn = (fn, timeout, arg) => waitFor(p, fn, timeout, arg);

// Explicit capture: streaming is ingest-only until "Start Recording" is pressed (no takes auto-
// create). Assert the affordance is present + no takes yet, then start recording.
const beforeStart = await p.evaluate(() => ({
  hasStartButton: !!document.querySelector('[data-rf-name="Start recording"]'),
  takeRows: document.querySelectorAll('[data-rf-name="Take row"]').length,
  // #93 anchor: with NO explicit anchor there is NO indicator (phantom row removed — design call;
  // the Transport's Start Recording button is the affordance).
  preArmIndicators: document.querySelectorAll('[data-rf-name="Anchor indicator"]').length,
}));
await p.evaluate(() => document.querySelector('[data-rf-name="Start recording"]')?.click());
// The first GOP lands a take shortly after recording starts.
await waitFn(() => document.querySelectorAll('[data-rf-name="Take row"]').length > 0, 15000);
await waitFn(() => /\d+:\d+/.test(document.querySelector('[data-rf-recording="true"] [data-rf-name="Take duration"]')?.textContent ?? ""));

// Read the take rows + the active take's displayed duration from the Segment Browser.
const readState = () => p.evaluate(() => {
  const rows = [...document.querySelectorAll('[data-rf-name="Take row"]')];
  const durs = [...document.querySelectorAll('[data-rf-name="Take duration"]')].map((e) => (e.textContent || "").trim());
  // Keep row positions even when the REC chip hides the keep-status badge.
  const badges = rows.map((row) => row.querySelector('[data-rf-name="Take state badge"]')?.getAttribute("data-take-state") ?? null);
  const recRows = document.querySelectorAll('[data-rf-recording="true"]').length;
  const recIndex = rows.findIndex((row) => row.getAttribute("data-rf-recording") === "true");
  return { takeRows: rows.length, durations: durs, badges, recRows, recIndex };
});

const waitRecGrowing = () => waitFn(() => {
  const row = document.querySelector('[data-rf-recording="true"]');
  const dur = row?.querySelector('[data-rf-name="Take duration"]')?.textContent || "";
  return /[1-9]/.test(dur);
}, 10000);

const t0 = await readState();
// Growth is a TIME measurement: poll until the displayed durations change (synthetic stream
// ticks ~1s), capped — a fixed sleep flakes on loaded shared runners.
await waitFn((prev) => {
  const durs = [...document.querySelectorAll('[data-rf-name="Take duration"]')].map((e) => (e.textContent || "").trim());
  return JSON.stringify(durs) !== prev;
}, 10000, JSON.stringify(t0.durations));
const t1 = await readState();

// Snapshot the live recording chrome DURING steady recording (before retry/discard mutate it).
// Transport timer + viewport take-timer must read the GROWING recording take (non-zero here).
const liveChrome = await p.evaluate(() => {
  const body = document.body.innerText;
  const vp = document.querySelector('[data-rf-name="Viewport status"]')?.textContent || "";
  const tr = (document.querySelector('[data-rf-name="Transport status"]')?.textContent || "").replace(/\s+/g, " ");
  return {
    viewport_take_timer: /take \d+:\d\d/.test(body),
    viewport_rec: /REC/.test(vp),
    transport_rec_nonzero: /REC\s*\d?\d:[0-5]\d/.test(tr) && !/REC\s*0?0:00/.test(tr),
    transport_status: tr.trim(),
    inspector_no_take: /No take/.test(body),
  };
});

// Retry → a NEW take should appear (count +1) and start growing.
const beforeRetry = (await readState()).takeRows;
await p.evaluate(() => [...document.querySelectorAll("button")].find((b) => /Retry/.test(b.getAttribute("title") || "") || /Retry/.test(b.textContent || ""))?.click());
await waitFn((n) => document.querySelectorAll('[data-rf-name="Take row"]').length === n + 1, 10000, beforeRetry);
await waitFn(() => !!document.querySelector('[data-take-state="alternative"]'), 10000);
const retryGrew = await waitRecGrowing();
const afterRetry = await readState();

// Discard ends this take; the next simulated GOP starts a new recording row.
await p.evaluate(() => [...document.querySelectorAll('[data-module="action-bar"] button')].find((b) => /Discard/.test(b.getAttribute("title") || "") || /Discard/.test(b.textContent || ""))?.click());
await waitFn(() => !!document.querySelector('[data-take-state="discarded"]') &&
  !!document.querySelector('[data-rf-recording="true"]'), 10000);
const afterDiscard = await readState();

// Live chrome (now fed by the sim stream-stats): viewport take-timer overlay + viewport REC state.
// Scope the REC check to the VIEWPORT STATUS overlay — NOT the whole body, because the recording
// take's row now carries its own ● REC chip (it keeps recording while you preview another take).
const chrome = await p.evaluate(() => {
  const body = document.body.innerText;
  const vp = document.querySelector('[data-rf-name="Viewport status"]')?.textContent || "";
  const tr = document.querySelector('[data-rf-name="Transport status"]')?.textContent || "";
  return {
    viewport_take_timer: /take \d+:\d\d/.test(body), // "take 00:05, 8.0 Mbps, N GOPs"
    viewport_rec: /REC/.test(vp), // viewport overlay shows the live REC state
    // Transport recording timer reads the RECORDING take (not the selection-scoped previewTake),
    // so it shows a NON-ZERO mm:ss while recording into a non-selected segment (the "shows zeros" bug).
    transport_rec_nonzero: /REC\s*0?0:0[1-9]|REC\s*\d?\d:[0-5]\d/.test(tr.replace(/\s+/g, " ")) && !/00:00/.test(tr),
    transport_status: tr.replace(/\s+/g, " ").trim(),
    // The Take Inspector must NOT say "No take" while recording (it now reads the recording take).
    inspector_no_take: /No take/.test(body),
    shows_gops: /GOPs/.test(body),
    // #99 autosave indicator: the "saved" chip renders once stats report an autosave
    // (sim stats feed last_autosave_epoch_ms every tick).
    autosave_chip: !!document.querySelector('[data-rf-name="Autosave indicator"]'),
    // #97 pipeline diagnostics: "gop 1.0s, mux 3.2ms, age 0.Xs" while live.
    pipeline_stats: /gop \d+\.\ds .* mux \d+\.\dms .* age/.test(
      document.querySelector('[data-rf-name="Pipeline stats"]')?.textContent || ""),
  };
});

// Transport context: previewing a take flips the viewport from REC to PREVIEW (the transport is
// playback-only). Ingest continues, so the recording take row keeps its REC indicator and only
// the viewport overlay flips. Clicking the take Play button must trigger the same select and
// preview path as a row click.
await p.evaluate(() => document.querySelector('[data-rf-name="Play take"]')?.click());
await waitFn(() => /PREVIEW/i.test(document.querySelector('[data-rf-name="Viewport status"]')?.textContent || ""), 8000);
const preview = await p.evaluate(() => {
  const vp = document.querySelector('[data-rf-name="Viewport status"]')?.textContent || "";
  return { shows_preview: /PREVIEW/i.test(vp), viewport_rec_gone: !/REC/.test(vp) };
});
// Back to live (#102 cancel-anywhere): Esc must end the preview and return the viewport
// to the live REC state (the PREVIEW chip is also clickable, same handler).
await p.keyboard.press("Escape");
await waitFn(() => {
  const vp = document.querySelector('[data-rf-name="Viewport status"]')?.textContent || "";
  return !/PREVIEW/i.test(vp) && /REC/.test(vp);
}, 8000);
const backToLive = await p.evaluate(() => {
  const vp = document.querySelector('[data-rf-name="Viewport status"]')?.textContent || "";
  return { preview_gone: !/PREVIEW/i.test(vp), rec_back: /REC/.test(vp) };
});

// Anchor: with no explicit anchor before recording, no indicator is shown; while recording,
// the indicator stays hidden because the REC take row itself shows the active target. Capture
// follows +Segment, and the "anchor here" action moves it back by starting a fresh take there
// while keeping the prior recording take as Good.
const readRecSeg = () => p.evaluate(() =>
  document.querySelector('[data-rf-recording="true"]')?.closest("[data-seg-id]")?.getAttribute("data-seg-id") ?? null);
const indicatorCount = () => p.evaluate(() => document.querySelectorAll('[data-rf-name="Anchor indicator"]').length);
const recSegDuring = await readRecSeg();
const indicatorsWhileRec = await indicatorCount(); // must be 0 — REC row is the indicator
await p.evaluate(() => [...document.querySelectorAll('[data-module="action-bar"] button')].find((e) => /Segment/.test(e.textContent || ""))?.click());
// capture moves to the new segment (REC row's seg-id changes)
await waitFn((prev) => {
  const seg = document.querySelector('[data-rf-recording="true"]')?.closest("[data-seg-id]")?.getAttribute("data-seg-id") ?? null;
  return seg != null && seg !== prev;
}, 10000, recSegDuring);
const recSegAfterNewSeg = await readRecSeg();
const seg1TakesBefore = await p.evaluate(() => document.querySelector("[data-seg-id]")?.querySelectorAll('[data-rf-name="Take row"]').length ?? 0);
await p.evaluate(() => document.querySelector("[data-seg-id]")?.querySelector('[data-rf-name="Anchor here"]')?.click());
// record-here: a fresh take grows back in segment 1
await waitFn((n) => (document.querySelector("[data-seg-id]")?.querySelectorAll('[data-rf-name="Take row"]').length ?? 0) === n + 1, 10000, seg1TakesBefore);
const recSegAfterBack = await readRecSeg();
const seg1Anchor = await p.evaluate(() => {
  const card = document.querySelector("[data-seg-id]");
  return {
    takeRows: card?.querySelectorAll('[data-rf-name="Take row"]').length ?? 0,
    recRows: card?.querySelectorAll('[data-rf-recording="true"]').length ?? 0,
  };
});
const anchorOk =
  beforeStart.preArmIndicators === 0 &&
  indicatorsWhileRec === 0 &&
  recSegDuring != null &&
  recSegAfterNewSeg != null && recSegAfterNewSeg !== recSegDuring &&
  recSegAfterBack === recSegDuring &&
  seg1Anchor.takeRows === seg1TakesBefore + 1 &&
  seg1Anchor.recRows === 1;

// ANCHOR take-level (#100): while recording, the "⌖ insert here" slot after take 1 makes the
// NEXT take record BETWEEN take 1 and take 2 — and the anchor CHAINS, so a following +Take
// lands right after the inserted one (not back at the bottom).
const seg1Probe = () => p.evaluate(() => {
  const card = document.querySelector("[data-seg-id]");
  const rows = [...(card?.querySelectorAll('[data-rf-name="Take row"]') ?? [])];
  return { rows: rows.length, recIndex: rows.findIndex((r) => r.getAttribute("data-rf-recording") === "true") };
});
// The recording take must be NON-EMPTY before re-anchoring: recordAfterTake (like the backend's
// #136 de-dup) REMOVES an empty recording take, and startNewTake is idempotent on one — so
// clicking too fast makes the row count stay flat / the verb no-op. Wait for real growth first
// (also the realistic user timing; polled waits made the harness faster than the sim's 1s ticks).
await waitRecGrowing();
const beforeInsert = await seg1Probe();
await p.evaluate(() => document.querySelector("[data-seg-id]")?.querySelector('[data-rf-name="Anchor after take"]')?.click());
// the inserted take starts growing between rows 1 and 2
await waitFn((n) => (document.querySelector("[data-seg-id]")?.querySelectorAll('[data-rf-name="Take row"]').length ?? 0) === n + 1, 10000, beforeInsert.rows);
const afterInsert = await seg1Probe();
await waitRecGrowing(); // +Take is idempotent on an empty recording take — let the inserted one grow first
await p.evaluate(() => [...document.querySelectorAll('[data-module="action-bar"] button')].find((e) => /start a fresh take in this segment/.test(e.getAttribute("title") || ""))?.click());
// chained: +Take lands AFTER the inserted take, still mid-list
await waitFn((n) => (document.querySelector("[data-seg-id]")?.querySelectorAll('[data-rf-name="Take row"]').length ?? 0) === n + 2, 10000, beforeInsert.rows);
const afterChain = await seg1Probe();
const insertOk =
  afterInsert.rows === beforeInsert.rows + 1 && afterInsert.recIndex === 1 &&
  afterChain.rows === beforeInsert.rows + 2 && afterChain.recIndex === 2;

// DRAG-TO-MOVE segments (#96): drag segment 2's header above segment 1 → order flips,
// with the drop-indicator line appearing during the drag.
const segOrder = () => p.evaluate(() =>
  [...document.querySelectorAll("[data-seg-id]")].map((el) => el.getAttribute("data-seg-id")));
const orderBefore = await segOrder();
let sawDropLine = false;
{
  const rects = await p.evaluate(() => {
    const cards = [...document.querySelectorAll("[data-seg-id]")];
    const header = (c) => c.querySelector("div").getBoundingClientRect();
    return cards.map((c) => { const r = header(c); return { x: r.left + r.width / 2, y: r.top + r.height / 2, top: c.getBoundingClientRect().top }; });
  });
  if (rects.length >= 2) {
    await p.mouse.move(rects[1].x, rects[1].y);
    await p.mouse.down();
    await p.mouse.move(rects[1].x, rects[1].y - 12, { steps: 4 }); // pass the threshold
    await p.mouse.move(rects[0].x, rects[0].top - 6, { steps: 8 }); // above card 1
    sawDropLine = await waitFn(() => !!document.querySelector('[data-rf-name="Drop indicator"]'));
    await p.mouse.up();
    await waitFn(id => document.querySelector("[data-seg-id]")?.getAttribute("data-seg-id") === id, 10_000, orderBefore[1]);
  }
}
const orderAfter = await segOrder();
const dragOk =
  orderBefore.length >= 2 &&
  sawDropLine &&
  orderAfter[0] === orderBefore[1] &&
  orderAfter[1] === orderBefore[0];

// Select-to-view: with the take-click variant set to `select`, clicking a take row must flip
// the viewport to PREVIEW (the take loads paused; in sim mode only the context flips because
// the player is Tauri-gated) and Esc must return to live. Requires a fresh boot because the
// variant is read via localStorage at app load, and the sim project is in-memory.
await p.evaluate(() => {
  const cur = JSON.parse(localStorage.getItem("rf-appearance") || "{}");
  localStorage.setItem("rf-appearance", JSON.stringify({ ...cur, "take-click": "select" }));
});
await navigate(p, `${base}/?ui=forge&data=sim`);
// Second boot skips the picker (last-project persistence auto-opens it) and lands in
// Capture with a FRESH in-memory sim project — wait for the capture UI directly.
await waitFn(() => !!document.querySelector('[data-rf-name="Start recording"]'), 60000);
await p.evaluate(() => document.querySelector('[data-rf-name="Start recording"]')?.click());
await waitFn(() => document.querySelectorAll('[data-rf-name="Take row"]').length > 0, 15000);
await waitRecGrowing();
// Row CLICK (not the ▶ button) — in the select variant this used to only mark the inspector;
// with select-to-view it loads the take in the viewport (PREVIEW context, paused).
// REAL mouse click (like the drag test): the row sits under pointer-event drag plumbing,
// so a synthetic element.click() can be swallowed — coordinates fire the full sequence.
{
  const r = await p.evaluate(() => {
    const row = document.querySelector('[data-rf-name="Take row"]');
    if (!row) return null;
    const b = row.getBoundingClientRect();
    return { x: b.left + b.width * 0.6, y: b.top + b.height / 2 };
  });
  if (r) await p.mouse.click(r.x, r.y);
}
const selectFlip = await waitFn(() => /PREVIEW/i.test(document.querySelector('[data-rf-name="Viewport status"]')?.textContent || ""), 8000);
await p.keyboard.press("Escape");
const selectEscBack = await waitFn(() => {
  const vp = document.querySelector('[data-rf-name="Viewport status"]')?.textContent || "";
  return !/PREVIEW/i.test(vp) && /REC/.test(vp);
}, 8000);
const selectToViewOk = selectFlip && selectEscBack;

const grew = JSON.stringify(t0.durations) !== JSON.stringify(t1.durations);
// Retry and Discard append at the default anchor, so check the previous REC row in place.
const oneRecording = t1.recRows === 1 && afterRetry.recRows === 1;
const retryKeptAlt = afterRetry.badges[t1.recIndex] === "alternative" && afterRetry.recIndex === beforeRetry;
const discardOk = afterDiscard.takeRows === afterRetry.takeRows + 1 &&
  afterDiscard.badges[t1.recIndex] === "alternative" &&
  afterRetry.badges[afterRetry.recIndex] !== "discarded" &&
  afterDiscard.badges[afterRetry.recIndex] === "discarded" &&
  afterDiscard.recRows === 1 && afterDiscard.recIndex === afterRetry.takeRows;
const explicitStart = beforeStart.hasStartButton && beforeStart.takeRows === 0;
return {
  explicit_start: { ...beforeStart, ok: explicitStart }, // ingest-only until Start Recording
  takes_render: t0.takeRows > 0,
  take_grew_over_3s: grew,
  durations_t0: t0.durations, durations_after3s: t1.durations,
  retry_added_a_take: afterRetry.takeRows === beforeRetry + 1,
  takeRows_before_after_retry: [beforeRetry, afterRetry.takeRows],
  recRows_live_afterRetry: [t1.recRows, afterRetry.recRows],
  badges_after_retry: afterRetry.badges,
  retry_kept_prior_as_ALT: retryKeptAlt,
  retry_take_grew: retryGrew,
  exactly_one_recording: oneRecording,
  badges_after_discard: afterDiscard.badges,
  recording_row_after_discard: afterDiscard.recIndex,
  discard_marked_recording_take: discardOk,
  live_chrome: liveChrome, // measured DURING steady recording (transport timer non-zero, no "No take")
  chrome, // measured after discard (a fresh take just started → timer ~0 is correct, so not asserted)
  preview_flip: preview, // clicking a take's ▶ → viewport PREVIEW + viewport REC gone
  back_to_live: backToLive, // Esc ends the preview (#102 cancel-anywhere)
  anchor: { // #93: NO indicator pre-arm-default or while recording (REC row is the truth), ⌖ moves capture
    pre_arm_indicators: beforeStart.preArmIndicators,
    indicators_while_recording: indicatorsWhileRec,
    rec_seg: { during: recSegDuring, after_new_segment: recSegAfterNewSeg, after_anchor_back: recSegAfterBack },
    seg1_rows_before_after: [seg1TakesBefore, seg1Anchor.takeRows], seg1_recording_rows: seg1Anchor.recRows,
    ok: anchorOk,
  },
  anchor_take_level: { // #100: insert AFTER take 1 → REC at index 1; chained +Take → REC at index 2
    before: beforeInsert, after_insert: afterInsert, after_chained_take: afterChain,
    ok: insertOk,
  },
  drag_move: { // #96: drag seg 2's header above seg 1 → order flips, drop line shown
    order_before: orderBefore, order_after: orderAfter, saw_drop_line: sawDropLine,
    ok: dragOk,
  },
  select_to_view: { // #158: 'select' variant row click → PREVIEW context (paused), Esc → live
    flip: selectFlip, esc_back: selectEscBack, ok: selectToViewOk,
  },
  PASS: explicitStart && t0.takeRows > 0 && grew && afterRetry.takeRows === beforeRetry + 1
    && oneRecording && retryKeptAlt && retryGrew && discardOk
    && liveChrome.viewport_take_timer && liveChrome.viewport_rec
    && liveChrome.transport_rec_nonzero && !liveChrome.inspector_no_take
    && preview.shows_preview && preview.viewport_rec_gone
    && backToLive.preview_gone && backToLive.rec_back
    && anchorOk && insertOk && dragOk && selectToViewOk && chrome.autosave_chip && chrome.pipeline_stats,
};
}
