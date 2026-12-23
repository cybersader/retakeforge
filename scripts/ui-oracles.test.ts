import { describe, expect, test } from "bun:test";
import {
  blendColorOver,
  CONTRAST_MEDIA_EXCEPTIONS,
  evaluateDisjointRects,
  evaluateLayoutJitter,
  evaluateMonotonicRuler,
  evaluateNoInteractiveOverlaps,
  evaluateThemeMediaInvariance,
  parseCssColor,
  UiOracleError,
  wcagContrastRatio,
} from "./lib/uiOracles.mjs";

const rect = (left: number, top: number, width: number, height: number) => ({
  left,
  top,
  right: left + width,
  bottom: top + height,
  width,
  height,
});

describe("uiOracles pure evaluators (positive and negative controls)", () => {
  test("evaluateLayoutJitter accepts <= 1px subpixel settle and rejects 2px shift or remount", () => {
    const baseline = {
      dock: rect(400, 800, 640, 48),
      play: rect(500, 806, 36, 36),
    };
    const stableSamples = Array.from({ length: 12 }, (_, i) => ({
      t: i * 16.6,
      rects: {
        dock: rect(400 + (i % 2) * 0.4, 800, 640, 48),
        play: rect(500, 806, 36, 36),
      },
      sameNode: { dock: true, play: true },
    }));
    const pass = evaluateLayoutJitter(baseline, stableSamples, {
      tolerancePx: 1,
      requireSameNode: ["dock", "play"],
    });
    expect(pass.PASS).toBe(true);
    expect(pass.metrics.sampleCount).toBe(12);

    const shifted = structuredClone(stableSamples);
    shifted[6].rects.play = rect(503, 806, 36, 36);
    expect(() => evaluateLayoutJitter(baseline, shifted, { tolerancePx: 1 })).toThrow(UiOracleError);

    const remounted = structuredClone(stableSamples);
    remounted[3].sameNode.play = false;
    expect(() =>
      evaluateLayoutJitter(baseline, remounted, { tolerancePx: 1, requireSameNode: ["play"] }),
    ).toThrow(/NODE_REPLACED/);
  });

  test("evaluateDisjointRects verifies non-overlap, ordering, containment, and rejects missing targets", () => {
    const rects = {
      badge: rect(16, 16, 180, 32),
      receipt: rect(16, 56, 220, 40),
      inset: rect(16, 108, 160, 90),
    };
    const pass = evaluateDisjointRects(rects, {
      order: [
        ["receipt", "below", "badge"],
        ["inset", "below", "receipt"],
      ],
      containerRect: rect(0, 0, 390, 844),
    });
    expect(pass.PASS).toBe(true);

    // Overlap negative control
    expect(() =>
      evaluateDisjointRects({
        badge: rect(16, 16, 180, 40),
        receipt: rect(20, 40, 220, 40),
      }),
    ).toThrow(/OVERLAP/);

    // Missing required target negative control (must never pass vacuously)
    expect(() =>
      evaluateDisjointRects({ badge: rect(16, 16, 180, 32), receipt: null }),
    ).toThrow(/MISSING_TARGET/);

    // Out-of-viewport negative control
    expect(() =>
      evaluateDisjointRects(
        { save: rect(330, 800, 90, 40) },
        { containerRect: rect(0, 0, 390, 844) },
      ),
    ).toThrow(/OUT_OF_BOUNDS/);
  });

  test("evaluateMonotonicRuler distinguishes stationary 1x, rightward 0.5x/paused, and rejects sawtooth or frozen frames", () => {
    // Look-Back 1x: stationary relative ruler, thumbnails moving left
    const frames1x = Array.from({ length: 24 }, (_, i) => ({
      t: i * 50,
      ariaValueMax: 22000 + Math.floor(i / 5) * 250,
      labels: [{ text: "-5s", x: 300 + (i % 2) * 0.5 }],
      liveX: 520,
      tiles: [{ id: 1, left: 400 - i * 4, right: 480 - i * 4 }],
    }));
    expect(
      evaluateMonotonicRuler(frames1x, { mode: "lookback-1x", minFrames: 20, minSpanMs: 800, minBoundsUpdates: 4 }).PASS,
    ).toBe(true);

    // Sawtooth negative control on stationary ruler
    const sawtooth1x = frames1x.map((f, i) => ({
      ...f,
      labels: [{ text: "-5s", x: 300 + (i % 5 === 0 ? 12 : 0) }],
    }));
    expect(() =>
      evaluateMonotonicRuler(sawtooth1x, { mode: "lookback-1x", minFrames: 20, minSpanMs: 800, stationaryTolPx: 3.5 }),
    ).toThrow(/RULER_JITTER/);

    // Look-Back 0.5x: ruler moves right, thumbnails move left
    const framesHalf = Array.from({ length: 24 }, (_, i) => ({
      t: i * 50,
      ariaValueMax: 22000 + Math.floor(i / 5) * 250,
      labels: [{ text: "-10s", x: 240 + i * 2.5 }],
      liveX: null,
      tiles: [{ id: 1, left: 380 - i * 2, right: 460 - i * 2 }],
    }));
    expect(
      evaluateMonotonicRuler(framesHalf, { mode: "lookback-0.5x", minFrames: 20, minSpanMs: 800 }).PASS,
    ).toBe(true);

    // Reversal negative control in 0.5x
    const reversedHalf = structuredClone(framesHalf);
    reversedHalf[12].labels[0].x -= 8;
    expect(() =>
      evaluateMonotonicRuler(reversedHalf, { mode: "lookback-0.5x", minFrames: 20, minSpanMs: 800, reversalTolPx: 2 }),
    ).toThrow(/RULER_REVERSAL/);

    // Frozen negative control in 0.5x
    const frozenHalf = framesHalf.map(f => ({
      ...f,
      labels: [{ text: "-10s", x: 240 }],
    }));
    expect(() =>
      evaluateMonotonicRuler(frozenHalf, { mode: "lookback-0.5x", minFrames: 20, minSpanMs: 800 }),
    ).toThrow(/FROZEN_RULER/);

    // Paused: ruler moves right, thumbnails stay stationary
    const framesPaused = Array.from({ length: 24 }, (_, i) => ({
      t: i * 50,
      ariaValueMax: 22000 + Math.floor(i / 5) * 250,
      labels: [{ text: "-10s", x: 240 + i * 4 }],
      liveX: null,
      tiles: [{ id: 1, left: 320, right: 400 }],
    }));
    expect(
      evaluateMonotonicRuler(framesPaused, { mode: "paused", minFrames: 20, minSpanMs: 800 }).PASS,
    ).toBe(true);
  });

  test("evaluateThemeMediaInvariance allows documented Contrast overrides and rejects leaks or inert chrome", () => {
    const baseline = {
      theme: "dark",
      style: "forge",
      chrome: { "--token-surface": "#0a0a10" },
      mediaTokens: {
        "--token-media-stage": "#0a0a10",
        "--token-media-chip": "rgb(10 10 16 / 0.78)",
      },
      surfaces: { mainBg: "rgb(10, 10, 16)" },
    };

    const valid = [
      {
        theme: "light",
        style: "forge",
        chrome: { "--token-surface": "#fafafa" },
        mediaTokens: { ...baseline.mediaTokens },
        surfaces: { ...baseline.surfaces },
      },
      {
        theme: "dark",
        style: "contrast",
        chrome: { "--token-surface": "#000000" },
        mediaTokens: {
          "--token-media-stage": "#0a0a10",
          "--token-media-chip": "rgb(0 0 0 / 0.94)",
        },
        surfaces: { mainBg: "rgb(0, 0, 0)" },
      },
    ];
    expect(
      evaluateThemeMediaInvariance(baseline, valid, { exceptions: { contrast: CONTRAST_MEDIA_EXCEPTIONS } }).PASS,
    ).toBe(true);

    // Media token leak in light theme
    const leaked = structuredClone(valid);
    leaked[0].mediaTokens["--token-media-chip"] = "rgb(255 255 255 / 0.9)";
    expect(() => evaluateThemeMediaInvariance(baseline, leaked)).toThrow(/THEME_LEAK/);

    // Positive control: chrome did not change at all
    const inertChrome = [
      {
        theme: "light",
        style: "forge",
        chrome: { "--token-surface": "#0a0a10" },
        mediaTokens: { ...baseline.mediaTokens },
        surfaces: { ...baseline.surfaces },
      },
    ];
    expect(() => evaluateThemeMediaInvariance(baseline, inertChrome)).toThrow(/NO_CHROME_CHANGE/);
  });

  test("parseCssColor handles rgb, rgba, and CSS Color 4 srgb syntax and computes WCAG contrast accurately", () => {
    expect(parseCssColor("rgba(10, 10, 16, 0.78)")).toEqual({ r: 10, g: 10, b: 16, a: 0.78 });
    const srgb = parseCssColor("color(srgb 0.0392157 0.0392157 0.0627451 / 0.88)");
    expect(srgb).toBeTruthy();
    expect(Math.round(srgb!.r)).toBe(10);
    expect(Math.round(srgb!.b)).toBe(16);
    expect(srgb!.a).toBeCloseTo(0.88, 3);

    const blended = blendColorOver({ r: 10, g: 10, b: 16, a: 0.78 }, { r: 255, g: 255, b: 255, a: 1 });
    expect(wcagContrastRatio({ r: 255, g: 255, b: 255, a: 1 }, blended)).toBeGreaterThanOrEqual(4.5);
  });

  test("evaluateNoInteractiveOverlaps passes disjoint controls, skips related pairs, and rejects collisions or clipping", () => {
    const clean = [
      { id: 0, label: 'button("Pause")', rect: rect(12, 780, 96, 48), relatedIds: [], inHorizontalScroll: false },
      { id: 1, label: 'button("Save 6s")', rect: rect(120, 780, 120, 48), relatedIds: [], inHorizontalScroll: false },
    ];
    expect(evaluateNoInteractiveOverlaps(clean, { viewportWidth: 390 }).PASS).toBe(true);

    const colliding = [
      { id: 0, label: 'button("Show live")', rect: rect(160, 12, 100, 36), relatedIds: [], inHorizontalScroll: false },
      { id: 1, label: 'button("Saved clips")', rect: rect(240, 12, 120, 36), relatedIds: [], inHorizontalScroll: false },
    ];
    expect(() => evaluateNoInteractiveOverlaps(colliding, { viewportWidth: 390 })).toThrow(/INTERACTIVE_OVERLAP/);

    const clipped = [
      { id: 0, label: 'button("Export")', rect: rect(340, 12, 80, 32), relatedIds: [], inHorizontalScroll: false },
    ];
    expect(() => evaluateNoInteractiveOverlaps(clipped, { viewportWidth: 390 })).toThrow(/HORIZONTAL_CLIP/);
  });
});
