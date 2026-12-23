import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import {
  createKeyframeResolveTracker,
  keyframeIntervalAdvice,
  LONG_GOP_THRESHOLD_SECONDS,
  REQUIRED_SHORT_GOPS,
  type KeyframeAdviceInput,
} from "../src/lib/keyframeAdvice";

/** A streaming session whose last COMPLETED GOP measured `seconds` long. */
const measured = (seconds: number, over: Partial<KeyframeAdviceInput> = {}): KeyframeAdviceInput => ({
  is_streaming: true,
  gops_completed: 1,
  last_gop_assembly_us: Math.round(seconds * 1_000_000),
  ...over,
});

describe("keyframe interval advice", () => {
  test("says nothing when not streaming, whatever was last measured", () => {
    expect(keyframeIntervalAdvice(measured(8.3, { is_streaming: false }))).toBeNull();
  });

  test("an absent measurement is unknown, never a warning", () => {
    // The very state a long interval produces before its first GOP closes. Warning here would fire
    // on the first poll of every session, including correctly configured ones.
    expect(keyframeIntervalAdvice({ is_streaming: true, gops_completed: 0, last_gop_assembly_us: 0 })).toBeNull();
    // A completed count with no duration yet (older backends omit the field entirely).
    expect(keyframeIntervalAdvice({ is_streaming: true, gops_completed: 3, last_gop_assembly_us: 0 })).toBeNull();
    expect(keyframeIntervalAdvice({ is_streaming: true, gops_completed: 3, last_gop_assembly_us: undefined })).toBeNull();
    // A duration with no completed GOP is not a completed measurement either.
    expect(keyframeIntervalAdvice({ is_streaming: true, gops_completed: 0, last_gop_assembly_us: 8_300_000 })).toBeNull();
  });

  test("the recommended 1 s interval and the 2.5 s boundary do not warn", () => {
    expect(keyframeIntervalAdvice(measured(1.0))).toBeNull();
    expect(keyframeIntervalAdvice(measured(2.0))).toBeNull();
    // At the threshold exactly: still fine. The rule is "exceeds", not "reaches".
    expect(keyframeIntervalAdvice(measured(LONG_GOP_THRESHOLD_SECONDS))).toBeNull();
    expect(LONG_GOP_THRESHOLD_SECONDS).toBe(2.5);
  });

  test("just over the threshold warns", () => {
    expect(keyframeIntervalAdvice(measured(2.6))).toEqual({ longGop: true, seconds: 2.6 });
  });

  test("an OBS auto profile (keyint 250 at 30 fps) reports 8.3 s", () => {
    const advice = keyframeIntervalAdvice({
      is_streaming: true,
      gops_completed: 1,
      last_gop_assembly_us: 8_300_000,
    });
    expect(advice).toEqual({ longGop: true, seconds: 8.3 });
  });

  test("seconds are rounded to one decimal for display", () => {
    expect(keyframeIntervalAdvice(measured(8.3333))?.seconds).toBe(8.3);
    expect(keyframeIntervalAdvice({ is_streaming: true, gops_completed: 2, last_gop_assembly_us: 4_060_000 })?.seconds).toBe(4.1);
  });

  test("a nonsense measurement is unknown, not a warning", () => {
    expect(keyframeIntervalAdvice({ is_streaming: true, gops_completed: 1, last_gop_assembly_us: -5 })).toBeNull();
    expect(keyframeIntervalAdvice({ is_streaming: true, gops_completed: 1, last_gop_assembly_us: NaN })).toBeNull();
  });
});

describe("auto-resolve needs a run of short GOPs", () => {
  /** One poll sample: a GOP of `seconds`, identified by `n` (the gops_completed high-water). */
  const sample = (seconds: number, n: number): KeyframeAdviceInput => ({
    is_streaming: true,
    gops_completed: n,
    last_gop_assembly_us: Math.round(seconds * 1_000_000),
  });
  /** Feed samples in order; return whether the tracker ever reported resolved. */
  const feed = (samples: KeyframeAdviceInput[]) => {
    const tracker = createKeyframeResolveTracker();
    return samples.reduce((seen, s) => tracker.observe(s) || seen, false);
  };

  test("one short GOP after long ones does not resolve", () => {
    // x264 cuts a keyframe at a scene change, so a keyint-250 session produces isolated short
    // GOPs. Resolving on that would hide the banner for the rest of the session.
    expect(feed([sample(8.3, 1), sample(8.3, 2), sample(0.9, 3)])).toBe(false);
  });

  test("three consecutive distinct short GOPs resolve", () => {
    expect(REQUIRED_SHORT_GOPS).toBe(3);
    expect(feed([sample(8.3, 1), sample(1.0, 2), sample(1.0, 3), sample(1.0, 4)])).toBe(true);
  });

  test("alternating long and short never resolves", () => {
    expect(feed([sample(8.3, 1), sample(1.0, 2), sample(8.3, 3), sample(1.0, 4), sample(8.3, 5), sample(1.0, 6)])).toBe(false);
  });

  test("the same gops_completed repeated across polls counts once", () => {
    // The shell polls every 1.5 s; a long GOP outlives several polls, and at 1 s intervals a poll
    // can still re-read the same completed GOP. Three reads of ONE short GOP is not three GOPs.
    expect(feed([sample(1.0, 7), sample(1.0, 7), sample(1.0, 7), sample(1.0, 7)])).toBe(false);
    // The same GOP twice plus two genuinely new ones does reach three.
    expect(feed([sample(1.0, 7), sample(1.0, 7), sample(1.0, 8), sample(1.0, 9)])).toBe(true);
  });

  test("unmeasured samples neither count nor reset the streak", () => {
    const tracker = createKeyframeResolveTracker();
    expect(tracker.observe(sample(1.0, 1))).toBe(false);
    // Not streaming, no completed GOP, and a zero duration are all gaps in evidence.
    expect(tracker.observe({ is_streaming: false, gops_completed: 9, last_gop_assembly_us: 8_300_000 })).toBe(false);
    expect(tracker.observe({ is_streaming: true, gops_completed: 0, last_gop_assembly_us: 0 })).toBe(false);
    expect(tracker.observe({ is_streaming: true, gops_completed: 2, last_gop_assembly_us: 0 })).toBe(false);
    expect(tracker.observe(sample(1.0, 2))).toBe(false);
    // The streak survived the gaps, so the third real short measurement still resolves.
    expect(tracker.observe(sample(1.0, 3))).toBe(true);
  });

  test("resolution is sticky once reached", () => {
    const tracker = createKeyframeResolveTracker();
    [1, 2, 3].forEach((n) => tracker.observe(sample(1.0, n)));
    expect(tracker.observe(sample(8.3, 4))).toBe(true);
  });
});

describe("keyframe banner wiring", () => {
  const SHELL = readFileSync(join(import.meta.dir, "../src/components/AppFrame.tsx"), "utf8");

  test("the Forge shell derives the banner from the helper, not from its own threshold", () => {
    expect(SHELL).toContain("keyframeIntervalAdvice(liveStats())");
    // Dismissible and self-resolving, exactly like the port nag beside it.
    expect(SHELL).toContain("setKeyframeNagDismissed(true)");
    expect(SHELL).toContain("setKeyframeNagResolved(true)");
  });

  test("the banner copy names the measurement and the exact OBS settings, with no em-dash", () => {
    const copy = SHELL.slice(SHELL.indexOf("OBS keyframe interval is about"));
    const line = copy.slice(0, copy.indexOf("</span>"));
    expect(line).toContain("Keyframe Interval 1, B-frames 0");
    expect(line).toContain("cut, retried, or");
    expect(line).not.toContain("—");
  });

  test("the legacy banner is no longer hard-coded off", () => {
    const LEGACY = readFileSync(join(import.meta.dir, "../src/components/overlays/OBSWarningBanner.tsx"), "utf8");
    expect(LEGACY).not.toContain("false && app.stats().is_streaming");
    expect(LEGACY).toContain("keyframeIntervalAdvice(app.stats())");
  });
});
