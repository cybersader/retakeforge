import { describe, expect, test } from "bun:test";
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { WATCH_TARGETS } from "../src/ipc/diag";
import {
  buildLocalRfbugBundle,
  createFlightRecorder,
  exportDiagnosticsBundle,
  MAX_WATCHED_ELEMENTS,
  STICKY_BUDGET_LIMIT_BYTES,
  STREAM_BUDGET_LIMIT_BYTES,
} from "../src/lib/flightRecorder";
import {
  analyzeRfbugBundle,
  createSampleRfbugBundle,
  parseRfbugFiles,
  scanBundleForPrivacyLeaks,
} from "../src/lib/rfbugAnalysis";
import { formatRfbugReport, loadRfbugFromPath } from "./rfbug-inspect";

describe("frontend 60-second flight recorder and offline inspector", () => {
  test("preallocated typed-array rings stay strictly within RAM budgets", () => {
    const fr = createFlightRecorder(() => 1000);
    const budget = fr.memoryBudget();
    expect(budget.streamPlusRectBytes).toBeLessThanOrEqual(STREAM_BUDGET_LIMIT_BYTES);
    expect(budget.stickyBytes).toBeLessThanOrEqual(STICKY_BUDGET_LIMIT_BYTES);
    expect(budget.totalBytes).toBeGreaterThan(0);
  });

  test("min-RTT clock sync chooses the lowest RTT probe and aligns node_us", async () => {
    let clockMs = 100;
    const fr = createFlightRecorder(() => clockMs);
    const probes = [
      { latencyMs: 12, nodeUs: 5_106_000 },
      { latencyMs: 2, nodeUs: 5_120_000 },
      { latencyMs: 9, nodeUs: 5_140_000 },
    ];
    let idx = 0;
    const sync = await fr.syncClock(async () => {
      const p = probes[idx++];
      clockMs += p.latencyMs;
      return { node_us: p.nodeUs, clock_epoch_id: 42 };
    }, probes.length);

    expect(sync.mode).toBe("tauri_min_rtt");
    expect(sync.min_rtt_us).toBe(2000);
    expect(sync.sample_count).toBe(3);
    // Midpoint during probe 2 was (112 + 114)/2 = 113ms = 113_000us, nodeUs = 5_120_000 => offset = 5_007_000
    expect(sync.offset_us).toBe(5_007_000);
    expect(fr.nowNodeUs()).toBe(Math.round(clockMs * 1000 + sync.offset_us));
  });

  test("watch-list caps at 16 targets, diffs change-only rects, and leaks zero synthetic PII", () => {
    let now = 5000;
    const fr = createFlightRecorder(() => now);
    const canaries = [
      "alice_diver",
      "/home/alice_diver/Videos/secret_dive.mp4",
      "C:\\Users\\Alice\\Desktop\\dive.mp4",
      "105B great entry by Maya",
      "Elgato Cam Link 4K SN-994821",
      "192.168.1.42",
    ];

    const makeMockEl = (target: string, x: number, y: number, w: number, h: number) => ({
      tagName: "DIV",
      inert: false,
      textContent: canaries.join(" "),
      getAttribute(name: string) {
        if (name === "data-fr") return target;
        if (name === "role") return "group";
        if (name === "aria-label") return canaries[3];
        if (name === "title") return canaries[4];
        return null;
      },
      closest() {
        return null;
      },
      getBoundingClientRect() {
        return { x, y, width: w, height: h, right: x + w, bottom: y + h };
      },
    });

    const elements: ReturnType<typeof makeMockEl>[] = [];
    for (let i = 0; i < 20; i++) {
      const target = WATCH_TARGETS[i % WATCH_TARGETS.length];
      elements.push(makeMockEl(i < WATCH_TARGETS.length ? target : "not-in-allowlist", 10 + i * 5, 20, 100, 40));
    }
    const fakeRoot = {
      querySelectorAll: () => elements,
    } as unknown as ParentNode;

    const firstChanges = fr.observeWatchedElements(fakeRoot);
    expect(firstChanges).toBe(MAX_WATCHED_ELEMENTS);

    now += 100;
    // Unchanged layout should emit zero new rect records.
    const unchanged = fr.observeWatchedElements(fakeRoot);
    expect(unchanged).toBe(0);

    now += 100;
    // Shift lb-dock by 14px horizontally -> must record exactly 1 change with shifted=true.
    elements[0] = makeMockEl("lb-dock", 24, 20, 100, 40);
    const shiftChanges = fr.observeWatchedElements(fakeRoot);
    expect(shiftChanges).toBe(1);

    const snap = fr.snapshot(["dock_shift"], fakeRoot);
    expect(snap.skeleton.nodes.length).toBeLessThanOrEqual(MAX_WATCHED_ELEMENTS);
    expect(snap.rects.some(r => r.target === "lb-dock" && r.shifted && r.dx === 14)).toBe(true);

    const archive = buildLocalRfbugBundle(snap, { launcher: "browser_sandbox" });
    const parsed = parseRfbugFiles(archive.bundle_name, archive.files);
    expect(scanBundleForPrivacyLeaks(parsed)).toEqual([]);

    for (const [filename, content] of Object.entries(archive.files)) {
      for (const canary of canaries) {
        expect(content.includes(canary), `canary ${canary} leaked into ${filename}`).toBe(false);
      }
    }
  });

  test("analysis detects layout shifts (>2px), ruler sawtooth jolts, and CLI loads directory bundles", () => {
    const sample = createSampleRfbugBundle();
    const parsed = parseRfbugFiles(sample.bundle_name, sample.files);
    const report = analyzeRfbugBundle(parsed);

    expect(report.privacyFindings).toEqual([]);
    expect(report.layoutShifts.length).toBeGreaterThanOrEqual(2);
    expect(report.layoutShifts.some(s => s.target === "lb-dock" && s.magnitudePx >= 14)).toBe(true);
    expect(report.rulerJolts.length).toBeGreaterThanOrEqual(2);
    expect(report.rulerJolts.some(j => j.subtype === "backward_step")).toBe(true);
    expect(report.backendAnomalies.length).toBeGreaterThanOrEqual(1);

    const tmpRoot = mkdtempSync(join(tmpdir(), "rfbug-cli-test-"));
    try {
      const bundleDir = join(tmpRoot, sample.bundle_name);
      mkdirSync(join(bundleDir, "timeline"), { recursive: true });
      mkdirSync(join(bundleDir, "dom"), { recursive: true });
      for (const [rel, body] of Object.entries(sample.files)) {
        writeFileSync(join(bundleDir, rel), body, "utf8");
      }

      const loaded = loadRfbugFromPath(bundleDir);
      const cliReport = analyzeRfbugBundle(parseRfbugFiles(loaded.bundleName, loaded.files));
      const text = formatRfbugReport(cliReport);
      expect(text).toContain("Privacy check: PASS");
      expect(text).toContain("lb-dock");
      expect(text).toContain("backward_step");
      expect(/[\u00b7\u2022\u2219\u2014]/.test(text)).toBe(false);
    } finally {
      rmSync(tmpRoot, { recursive: true, force: true });
    }
  });

  test("offline inspector accepts only the allowlisted panic event without payload fields", () => {
    const sample = createSampleRfbugBundle();
    const event = {
      node_us: 1, lane: "sticky", category: "diag/meta", kind: "panic_recorded",
      outcome: "error", metric_a: 0, metric_b: 0, metric_c: 0, flags: 0,
    };
    const inspect = (row: object) => analyzeRfbugBundle(parseRfbugFiles(sample.bundle_name, {
      ...sample.files,
      "timeline/rust.ndjson": `${JSON.stringify(row)}\n`,
    }));
    expect(inspect(event).privacyFindings).toEqual([]);
    const poisoned = inspect({ ...event, message: "/home/alice/athlete-jane-doe.mp4" });
    expect(poisoned.privacyFindings.some(f => f.rule === "unknown_field")).toBe(true);
    expect(formatRfbugReport(poisoned)).not.toContain("athlete-jane-doe");
    expect(inspect({ ...event, kind: "panic_USB_Camera_SN12345" }).privacyFindings.length).toBeGreaterThan(0);
  });

  test("privacy scanner rejects injected notes, escaped paths, audio_samples, extra files, and never echoes secrets", () => {
    const sample = createSampleRfbugBundle();
    const manifestObj = JSON.parse(sample.files["manifest.json"]) as Record<string, unknown>;
    manifestObj.audio_samples = 3;
    const poisoned = {
      ...sample.files,
      "manifest.json": JSON.stringify(manifestObj),
      "timeline/fe.ndjson": `${sample.files["timeline/fe.ndjson"]}{"node_us":10,"lane":"stream","category":"ui_action","kind":"ui_click","a":0,"b":0,"c":0,"d":0,"flags":0,"note":"Maya 105B","win_path":"C:\\\\Users\\\\Alice\\\\clip.mp4","ip":"192.168.1.42"}\n`,
    };
    const parsed = parseRfbugFiles(sample.bundle_name, poisoned, ["secret.txt"]);
    const report = analyzeRfbugBundle(parsed);
    const leaks = report.privacyFindings;

    expect(leaks.some(l => l.rule === "unexpected_extra_file")).toBe(true);
    expect(leaks.some(l => l.rule === "audio_samples_nonzero")).toBe(true);
    expect(leaks.some(l => l.rule === "unknown_field")).toBe(true);
    expect(leaks.some(l => l.rule === "windows_user_path")).toBe(true);
    expect(leaks.some(l => l.rule === "ipv4_address")).toBe(true);

    const formatted = formatRfbugReport(report);
    expect(formatted).toContain("Privacy check: FAIL");
    expect(formatted).not.toContain("Maya 105B");
    expect(formatted).not.toContain("Alice");
    expect(formatted).not.toContain("192.168.1.42");
  });

  test("strict privacy validator rejects missing timeline files, scalar NDJSON lines, nested notes, invalid skeleton, and never echoes invalid symptoms", () => {
    const sample = createSampleRfbugBundle();

    // 1. Missing required timeline file
    const { "timeline/rust.ndjson": _removed, ...missingRust } = sample.files;
    const missingReport = analyzeRfbugBundle(parseRfbugFiles(sample.bundle_name, missingRust));
    expect(missingReport.privacyFindings.some(f => f.rule === "missing_required_file")).toBe(true);

    // 2. Scalar NDJSON line
    const scalarReport = analyzeRfbugBundle(
      parseRfbugFiles(sample.bundle_name, {
        ...sample.files,
        "timeline/fe.ndjson": `"/home/alice_diver/secret.mp4"\n`,
      }),
    );
    expect(scalarReport.privacyFindings.some(f => f.rule.startsWith("non_object_ndjson_line"))).toBe(true);

    // 3. Nested clock_sync note + invalid symptom
    const manifestObj = JSON.parse(sample.files["manifest.json"]) as Record<string, unknown>;
    (manifestObj.clock_sync as Record<string, unknown>).note = "secret_clock_note";
    manifestObj.symptoms = ["dock_shift", "LEAKED_SYMPTOM_VALUE"];
    const nestedReport = analyzeRfbugBundle(
      parseRfbugFiles(sample.bundle_name, {
        ...sample.files,
        "manifest.json": JSON.stringify(manifestObj),
      }),
    );
    expect(nestedReport.privacyFindings.some(f => f.location === "manifest.clock_sync.note")).toBe(true);
    expect(nestedReport.privacyFindings.some(f => f.rule === "invalid_symptom_enum")).toBe(true);
    const formatted = formatRfbugReport(nestedReport);
    expect(formatted).not.toContain("LEAKED_SYMPTOM_VALUE");
    expect(formatted).not.toContain("secret_clock_note");

    // 4. Invalid skeleton object
    const badSkeletonReport = analyzeRfbugBundle(
      parseRfbugFiles(sample.bundle_name, {
        ...sample.files,
        "dom/skeleton.json": JSON.stringify({ evil: "note" }),
      }),
    );
    expect(badSkeletonReport.privacyFindings.some(f => f.rule === "invalid_skeleton_structure")).toBe(true);
  });

  test("native desktop export fails closed when freezeId is missing and never falls back to browser download", async () => {
    const fr = createFlightRecorder(() => 1000);
    const snap = fr.snapshot([]);
    let called = false;
    const result = await exportDiagnosticsBundle(snap, {
      launcher: "replay",
      isNativeHost: true,
      freezeId: undefined,
      port: {
        async clock() { return { node_us: 0, clock_epoch_id: 1 }; },
        async freeze() { return { kind: "blocked", reason: "mirrored_display" }; },
        async discard() {},
        async exportBundle() {
          called = true;
          return { kind: "blocked", reason: "mirrored_display" };
        },
      },
    });
    expect(result.kind).toBe("blocked");
    expect(called).toBe(false);
  });

  test("dock jump after 90s stationary retains pre-window baseline and is detected", () => {
    let now = 1_000;
    const fr = createFlightRecorder(() => now);
    fr.recordRectSample("lb-dock", { x: 400, y: 820, w: 600, h: 52, visible: true, inert: false });
    now += 90_000;
    fr.recordRectSample("lb-dock", { x: 414, y: 820, w: 600, h: 52, visible: true, inert: false });

    const snap = fr.snapshot([]);
    const archive = buildLocalRfbugBundle(snap, { launcher: "browser_sandbox" });
    const report = analyzeRfbugBundle(parseRfbugFiles(archive.bundle_name, archive.files));

    expect(report.layoutShifts.length).toBeGreaterThanOrEqual(1);
    expect(report.layoutShifts[0].target).toBe("lb-dock");
    expect(report.layoutShifts[0].dx).toBe(14);
  });

  test("normal 60fps ring aging beyond 60s reports zero drops", () => {
    let now = 0;
    const fr = createFlightRecorder(() => now);
    for (let i = 0; i < 16_385; i++) {
      now += 16.67;
      fr.recordStripFrame(12_000 + now, now, now, 700, 30);
    }
    const snap = fr.snapshot([]);
    expect(snap.dropped.frame_strip).toBe(0);
    expect(snap.events.length).toBeGreaterThan(3_500);
  });

  test("events recorded before clock sync survive sync to a 90s-uptime backend", async () => {
    let now = 50;
    const fr = createFlightRecorder(() => now);
    fr.recordRectSample("lb-dock", { x: 400, y: 820, w: 600, h: 52, visible: true, inert: false });

    await fr.syncClock(async () => {
      now += 2;
      return { node_us: 90_000_000, clock_epoch_id: 9 };
    }, 3);

    const snap = fr.snapshot([]);
    expect(snap.rects.some(r => r.target === "lb-dock")).toBe(true);
    expect(snap.rects[0].node_us).toBeGreaterThanOrEqual(89_000_000);
  });

  test("pending mirrored snapshot recovers once within TTL and expires after TTL", () => {
    let now = 10_000;
    const fr = createFlightRecorder(() => now);
    fr.recordAction("ui_click", 1, 2, 3);
    fr.freezePendingMirrored();

    now += 30_000;
    const recovered = fr.consumePendingMirrored();
    expect(recovered).not.toBeNull();
    expect(recovered!.events.some(e => e.kind === "ui_click")).toBe(true);
    expect(fr.consumePendingMirrored()).toBeNull();

    fr.freezePendingMirrored();
    now += 400_000;
    expect(fr.consumePendingMirrored()).toBeNull();
  });
});
