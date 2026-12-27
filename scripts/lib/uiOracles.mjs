// Shared browser stability, geometry, motion, accessibility, theme, and privacy oracles.
// Pure evaluators are exported alongside Puppeteer helpers so synthetic traces can test
// every oracle directly in Bun without launching Chromium.

export const DEFAULT_VIEWPORTS = [
  { name: "desktop", width: 1440, height: 900 },
  { name: "tablet", width: 728, height: 900 },
  { name: "phone", width: 390, height: 844 },
  { name: "compact-phone", width: 360, height: 800 },
];

export const CONTRAST_MEDIA_EXCEPTIONS = [
  "--token-media-chip",
  "--token-media-dock-bg",
  "--token-media-dock-border",
  "--token-media-text-secondary",
];

export class UiOracleError extends Error {
  constructor(oracle, code, message, details = {}) {
    super(`[${oracle}:${code}] ${message}`);
    this.name = "UiOracleError";
    this.oracle = oracle;
    this.code = code;
    this.details = { PASS: false, oracle, code, message, ...details };
  }
}

function clamp01(n) {
  return Math.max(0, Math.min(1, n));
}

export function parseCssColor(raw) {
  if (!raw || typeof raw !== "string") return null;
  const s = raw.trim().toLowerCase();
  if (s === "transparent") return { r: 0, g: 0, b: 0, a: 0 };

  const rgbMatch = s.match(
    /^rgba?\(\s*([\d.]+)\s*[,\s]\s*([\d.]+)\s*[,\s]\s*([\d.]+)(?:\s*[,/]\s*([\d.]+%?))?\s*\)$/,
  );
  if (rgbMatch) {
    let a = 1;
    if (rgbMatch[4] !== undefined) {
      a = rgbMatch[4].endsWith("%") ? parseFloat(rgbMatch[4]) / 100 : parseFloat(rgbMatch[4]);
    }
    return {
      r: Number(rgbMatch[1]),
      g: Number(rgbMatch[2]),
      b: Number(rgbMatch[3]),
      a: clamp01(a),
    };
  }

  const srgbMatch = s.match(
    /^color\(\s*srgb\s+([\d.eE+-]+)\s+([\d.eE+-]+)\s+([\d.eE+-]+)(?:\s*\/\s*([\d.eE+-]+%?))?\s*\)$/,
  );
  if (srgbMatch) {
    let a = 1;
    if (srgbMatch[4] !== undefined) {
      a = srgbMatch[4].endsWith("%") ? parseFloat(srgbMatch[4]) / 100 : parseFloat(srgbMatch[4]);
    }
    return {
      r: clamp01(parseFloat(srgbMatch[1])) * 255,
      g: clamp01(parseFloat(srgbMatch[2])) * 255,
      b: clamp01(parseFloat(srgbMatch[3])) * 255,
      a: clamp01(a),
    };
  }

  return null;
}

export function blendColorOver(fg, bg) {
  const a = clamp01(fg.a ?? 1);
  return {
    r: fg.r * a + bg.r * (1 - a),
    g: fg.g * a + bg.g * (1 - a),
    b: fg.b * a + bg.b * (1 - a),
    a: 1,
  };
}

function relativeLuminance(rgb) {
  const ch = c => {
    const s = clamp01(c / 255);
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * ch(rgb.r) + 0.7152 * ch(rgb.g) + 0.0722 * ch(rgb.b);
}

export function wcagContrastRatio(fg, bg) {
  const effectiveFg = (fg.a ?? 1) < 1 ? blendColorOver(fg, bg) : fg;
  const l1 = relativeLuminance(effectiveFg);
  const l2 = relativeLuminance(bg);
  return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
}

export function evaluateLayoutJitter(baseline, samples, opts = {}) {
  const tolerancePx = opts.tolerancePx ?? 1;
  const targetNames = Object.keys(baseline);
  if (targetNames.length === 0) {
    throw new UiOracleError("assertNoLayoutJitter", "MISSING_TARGET", "No baseline targets provided");
  }
  if (!Array.isArray(samples) || samples.length === 0) {
    throw new UiOracleError("assertNoLayoutJitter", "INSUFFICIENT_SAMPLES", "No layout samples collected");
  }

  const maxDeltas = {};
  const ranges = {};

  for (const name of targetNames) {
    const baseRect = baseline[name];
    if (!baseRect || baseRect.width <= 0 || baseRect.height <= 0) {
      throw new UiOracleError(
        "assertNoLayoutJitter",
        "MISSING_TARGET",
        `Baseline target "${name}" is missing or empty`,
        { target: name, baseline: baseRect },
      );
    }

    const bounds = {
      left: [baseRect.left, baseRect.left],
      top: [baseRect.top, baseRect.top],
      width: [baseRect.width, baseRect.width],
      height: [baseRect.height, baseRect.height],
    };
    let worstDelta = 0;

    for (let i = 0; i < samples.length; i++) {
      const frame = samples[i];
      const rect = frame.rects?.[name];
      if (!rect || rect.width <= 0 || rect.height <= 0) {
        throw new UiOracleError(
          "assertNoLayoutJitter",
          "MISSING_TARGET",
          `Target "${name}" vanished or collapsed at frame ${i}`,
          { target: name, frame: i, rect },
        );
      }

      if (opts.requireSameNode?.includes(name) && frame.sameNode?.[name] === false) {
        throw new UiOracleError(
          "assertNoLayoutJitter",
          "NODE_REPLACED",
          `Target "${name}" was remounted at frame ${i}`,
          { target: name, frame: i },
        );
      }

      for (const prop of ["left", "top", "width", "height"]) {
        const delta = Math.abs(rect[prop] - baseRect[prop]);
        if (delta > worstDelta) worstDelta = delta;
        if (rect[prop] < bounds[prop][0]) bounds[prop][0] = rect[prop];
        if (rect[prop] > bounds[prop][1]) bounds[prop][1] = rect[prop];
        if (delta > tolerancePx) {
          throw new UiOracleError(
            "assertNoLayoutJitter",
            "LAYOUT_SHIFT",
            `Target "${name}" shifted on ${prop} by ${delta.toFixed(2)}px (max ${tolerancePx}px) at frame ${i}`,
            {
              target: name,
              property: prop,
              frame: i,
              expected: { maxDeltaPx: tolerancePx },
              actual: {
                baselinePx: Number(baseRect[prop].toFixed(2)),
                observedPx: Number(rect[prop].toFixed(2)),
                deltaPx: Number(delta.toFixed(2)),
              },
            },
          );
        }
        const range = bounds[prop][1] - bounds[prop][0];
        if (range > tolerancePx) {
          throw new UiOracleError(
            "assertNoLayoutJitter",
            "LAYOUT_SHIFT",
            `Target "${name}" peak-to-peak ${prop} range ${range.toFixed(2)}px exceeds ${tolerancePx}px`,
            {
              target: name,
              property: prop,
              frame: i,
              expected: { maxRangePx: tolerancePx },
              actual: {
                minPx: Number(bounds[prop][0].toFixed(2)),
                maxPx: Number(bounds[prop][1].toFixed(2)),
                rangePx: Number(range.toFixed(2)),
              },
            },
          );
        }
      }
    }

    maxDeltas[name] = Number(worstDelta.toFixed(3));
    ranges[name] = {
      left: Number((bounds.left[1] - bounds.left[0]).toFixed(3)),
      top: Number((bounds.top[1] - bounds.top[0]).toFixed(3)),
      width: Number((bounds.width[1] - bounds.width[0]).toFixed(3)),
      height: Number((bounds.height[1] - bounds.height[0]).toFixed(3)),
    };
  }

  return {
    PASS: true,
    oracle: "assertNoLayoutJitter",
    metrics: { sampleCount: samples.length, maxDeltas, ranges },
  };
}

export function evaluateDisjointRects(rects, opts = {}) {
  const tolerancePx = opts.tolerancePx ?? 1;
  const names = Object.keys(rects);
  const optional = new Set(opts.optional ?? []);

  for (const name of names) {
    const r = rects[name];
    if (!r || r.width <= 0 || r.height <= 0) {
      if (optional.has(name)) continue;
      throw new UiOracleError(
        "assertDisjointRects",
        "MISSING_TARGET",
        `Required target "${name}" is missing or has zero area`,
        { target: name, rect: r },
      );
    }
  }

  const present = names.filter(n => rects[n] && rects[n].width > 0 && rects[n].height > 0);
  const pairs = opts.pairs ?? (() => {
    const out = [];
    for (let i = 0; i < present.length; i++) {
      for (let j = i + 1; j < present.length; j++) out.push([present[i], present[j]]);
    }
    return out;
  })();

  for (const [aName, bName] of pairs) {
    const a = rects[aName];
    const b = rects[bName];
    if (!a || !b) {
      if (optional.has(aName) || optional.has(bName)) continue;
      throw new UiOracleError(
        "assertDisjointRects",
        "MISSING_TARGET",
        `Pair (${aName}, ${bName}) has missing target`,
        { pair: [aName, bName] },
      );
    }
    const overlapX = Math.min(a.right, b.right) - Math.max(a.left, b.left);
    const overlapY = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
    if (overlapX > tolerancePx && overlapY > tolerancePx) {
      throw new UiOracleError(
        "assertDisjointRects",
        "OVERLAP",
        `Targets "${aName}" and "${bName}" overlap by ${overlapX.toFixed(1)}x${overlapY.toFixed(1)}px`,
        {
          pair: [aName, bName],
          overlapPx: { x: Number(overlapX.toFixed(2)), y: Number(overlapY.toFixed(2)) },
          rects: { [aName]: a, [bName]: b },
        },
      );
    }
  }

  for (const [aName, relation, bName] of opts.order ?? []) {
    const a = rects[aName];
    const b = rects[bName];
    if (!a || !b) {
      throw new UiOracleError(
        "assertDisjointRects",
        "MISSING_TARGET",
        `Order check "${aName} ${relation} ${bName}" has missing target`,
        { order: [aName, relation, bName] },
      );
    }
    let ok = false;
    if (relation === "below") ok = a.top >= b.bottom - tolerancePx;
    else if (relation === "above") ok = a.bottom <= b.top + tolerancePx;
    else if (relation === "rightOf") ok = a.left >= b.right - tolerancePx;
    else if (relation === "leftOf") ok = a.right <= b.left + tolerancePx;
    else throw new UiOracleError("assertDisjointRects", "INVALID_RELATION", `Unknown relation: ${relation}`);

    if (!ok) {
      throw new UiOracleError(
        "assertDisjointRects",
        "ORDER_VIOLATION",
        `Expected "${aName}" to be ${relation} "${bName}"`,
        { order: [aName, relation, bName], rects: { [aName]: a, [bName]: b } },
      );
    }
  }

  if (opts.containerRect) {
    const c = opts.containerRect;
    const containTargets = opts.containTargets ?? present;
    for (const name of containTargets) {
      const r = rects[name];
      if (!r) {
        if (optional.has(name)) continue;
        throw new UiOracleError("assertDisjointRects", "MISSING_TARGET", `Contain target "${name}" missing`, { target: name });
      }
      const out =
        r.left < c.left - tolerancePx ||
        r.top < c.top - tolerancePx ||
        r.right > c.right + tolerancePx ||
        r.bottom > c.bottom + tolerancePx;
      if (out) {
        throw new UiOracleError(
          "assertDisjointRects",
          "OUT_OF_BOUNDS",
          `Target "${name}" extends outside its container`,
          { target: name, rect: r, container: c },
        );
      }
    }
  }

  return {
    PASS: true,
    oracle: "assertDisjointRects",
    metrics: { checkedPairs: pairs.length, checkedOrders: (opts.order ?? []).length, present },
  };
}

export function evaluateNoInteractiveOverlaps(items, opts = {}) {
  const tolerancePx = opts.tolerancePx ?? 1;
  const viewportWidth = opts.viewportWidth ?? null;
  const checkHorizontalClip = opts.checkHorizontalClip !== false && viewportWidth !== null;
  const minCount = opts.minCount ?? 1;

  if (!Array.isArray(items) || items.length < minCount) {
    throw new UiOracleError(
      "assertNoInteractiveOverlaps",
      "INSUFFICIENT_TARGETS",
      `Expected at least ${minCount} visible interactive element(s), found ${items?.length ?? 0}`,
      { expectedMin: minCount, actual: items?.length ?? 0 },
    );
  }

  const overlaps = [];
  const clipped = [];

  for (let i = 0; i < items.length; i++) {
    const a = items[i];
    if (checkHorizontalClip && !a.inHorizontalScroll) {
      if (a.rect.left < -tolerancePx || a.rect.right > viewportWidth + tolerancePx) {
        clipped.push({
          element: a.label,
          rect: a.rect,
          viewportWidth,
        });
      }
    }
    for (let j = i + 1; j < items.length; j++) {
      const b = items[j];
      if (a.relatedIds?.includes(b.id) || b.relatedIds?.includes(a.id)) continue;
      const overlapX = Math.min(a.rect.right, b.rect.right) - Math.max(a.rect.left, b.rect.left);
      const overlapY = Math.min(a.rect.bottom, b.rect.bottom) - Math.max(a.rect.top, b.rect.top);
      if (overlapX > tolerancePx && overlapY > tolerancePx) {
        overlaps.push({
          a: a.label,
          b: b.label,
          overlapPx: { x: Number(overlapX.toFixed(2)), y: Number(overlapY.toFixed(2)) },
          rects: { a: a.rect, b: b.rect },
        });
      }
    }
  }

  if (overlaps.length > 0 || clipped.length > 0) {
    const parts = [];
    if (overlaps.length > 0) {
      const first = overlaps[0];
      parts.push(
        `${overlaps.length} interactive overlap(s), e.g. "${first.a}" vs "${first.b}" (${first.overlapPx.x}x${first.overlapPx.y}px)`,
      );
    }
    if (clipped.length > 0) {
      parts.push(`${clipped.length} horizontally clipped control(s), e.g. "${clipped[0].element}"`);
    }
    throw new UiOracleError(
      "assertNoInteractiveOverlaps",
      overlaps.length > 0 ? "INTERACTIVE_OVERLAP" : "HORIZONTAL_CLIP",
      parts.join("; "),
      { overlaps: overlaps.slice(0, 12), clipped: clipped.slice(0, 12) },
    );
  }

  return {
    PASS: true,
    oracle: "assertNoInteractiveOverlaps",
    metrics: { checkedElements: items.length, overlaps: 0, clipped: 0 },
  };
}

export function evaluateMonotonicRuler(frames, opts = {}) {
  const mode = opts.mode ?? "lookback-1x";
  const minFrames = opts.minFrames ?? 12;
  const minSpanMs = opts.minSpanMs ?? 500;
  const minBoundsUpdates = opts.minBoundsUpdates ?? 0;
  const stationaryTolPx = opts.stationaryTolPx ?? 3.5;
  const reversalTolPx = opts.reversalTolPx ?? 2;
  const minDisplacementPx = opts.minDisplacementPx ?? 3;

  if (!Array.isArray(frames) || frames.length < minFrames) {
    throw new UiOracleError(
      "assertMonotonicRuler",
      "INSUFFICIENT_SAMPLES",
      `Expected at least ${minFrames} painted frames, got ${frames?.length ?? 0}`,
      { mode, expectedMinFrames: minFrames, actualFrames: frames?.length ?? 0 },
    );
  }

  const spanMs = frames[frames.length - 1].t - frames[0].t;
  if (spanMs < minSpanMs) {
    throw new UiOracleError(
      "assertMonotonicRuler",
      "INSUFFICIENT_SPAN",
      `Observed span ${spanMs.toFixed(1)}ms is below ${minSpanMs}ms`,
      { mode, spanMs, minSpanMs },
    );
  }

  const distinctBounds = new Set(frames.map(f => f.ariaValueMax).filter(v => Number.isFinite(v))).size;
  if (minBoundsUpdates > 0 && distinctBounds < minBoundsUpdates) {
    throw new UiOracleError(
      "assertMonotonicRuler",
      "STALE_BOUNDS",
      `Expected at least ${minBoundsUpdates} bounds updates, saw ${distinctBounds}`,
      { mode, distinctBounds, minBoundsUpdates },
    );
  }

  // Group ruler label tracks by label text (e.g. "-5s", "-10s", "Live")
  const labelTracks = new Map();
  for (let i = 0; i < frames.length; i++) {
    const f = frames[i];
    for (const lbl of f.labels ?? []) {
      if (!labelTracks.has(lbl.text)) labelTracks.set(lbl.text, []);
      labelTracks.get(lbl.text).push({ frame: i, t: f.t, x: lbl.x });
    }
    if (Number.isFinite(f.liveX)) {
      if (!labelTracks.has("__live__")) labelTracks.set("__live__", []);
      labelTracks.get("__live__").push({ frame: i, t: f.t, x: f.liveX });
    }
  }

  // Pick the longest-tracked ruler label
  let bestLabelName = null;
  let bestLabelTrack = [];
  for (const [name, track] of labelTracks.entries()) {
    if (track.length > bestLabelTrack.length) {
      bestLabelName = name;
      bestLabelTrack = track;
    }
  }

  // Group thumbnail tracks by bitmap identity, using the unclipped left edge (left > 4)
  // so right-edge clipping at the live wall never masquerades as source-tile movement.
  const tileTracks = new Map();
  for (let i = 0; i < frames.length; i++) {
    const f = frames[i];
    for (const tile of f.tiles ?? []) {
      if (tile.left <= 4) continue;
      if (!tileTracks.has(tile.id)) tileTracks.set(tile.id, []);
      tileTracks.get(tile.id).push({ frame: i, t: f.t, x: tile.left });
    }
  }
  let bestTileId = null;
  let bestTileTrack = [];
  for (const [id, track] of tileTracks.entries()) {
    if (track.length > bestTileTrack.length) {
      bestTileId = id;
      bestTileTrack = track;
    }
  }

  const expectedRuler = mode === "lookback-0.5x" || mode === "paused" ? "right" : "stationary";
  const expectedTiles = mode === "paused" ? "stationary" : "left";

  const metrics = {
    mode,
    frameCount: frames.length,
    spanMs: Number(spanMs.toFixed(1)),
    distinctBounds,
    rulerLabel: bestLabelName,
    rulerSamples: bestLabelTrack.length,
    tileId: bestTileId,
    tileSamples: bestTileTrack.length,
  };

  if (bestLabelTrack.length >= Math.max(4, Math.floor(minFrames / 2))) {
    const xs = bestLabelTrack.map(p => p.x);
    const minX = Math.min(...xs);
    const maxX = Math.max(...xs);
    const netDx = xs[xs.length - 1] - xs[0];
    let worstReversal = 0;
    let worstReversalFrame = -1;

    if (expectedRuler === "stationary") {
      const range = maxX - minX;
      metrics.rulerRangePx = Number(range.toFixed(2));
      if (range > stationaryTolPx) {
        throw new UiOracleError(
          "assertMonotonicRuler",
          "RULER_JITTER",
          `Stationary ruler "${bestLabelName}" moved ${range.toFixed(2)}px peak-to-peak (max ${stationaryTolPx}px)`,
          { ...metrics, minX, maxX, stationaryTolPx },
        );
      }
    } else if (expectedRuler === "right") {
      for (let i = 1; i < bestLabelTrack.length; i++) {
        const dx = bestLabelTrack[i].x - bestLabelTrack[i - 1].x;
        if (dx < -reversalTolPx && Math.abs(dx) > worstReversal) {
          worstReversal = Math.abs(dx);
          worstReversalFrame = bestLabelTrack[i].frame;
        }
      }
      metrics.rulerNetDxPx = Number(netDx.toFixed(2));
      metrics.rulerWorstReversalPx = Number(worstReversal.toFixed(2));
      if (netDx < minDisplacementPx) {
        throw new UiOracleError(
          "assertMonotonicRuler",
          "FROZEN_RULER",
          `Expected ruler "${bestLabelName}" to move right by >= ${minDisplacementPx}px in ${mode}, moved ${netDx.toFixed(2)}px`,
          { ...metrics, minDisplacementPx },
        );
      }
      if (worstReversal > reversalTolPx) {
        throw new UiOracleError(
          "assertMonotonicRuler",
          "RULER_REVERSAL",
          `Ruler "${bestLabelName}" reversed left by ${worstReversal.toFixed(2)}px at frame ${worstReversalFrame} (max ${reversalTolPx}px)`,
          { ...metrics, worstReversalFrame, reversalTolPx },
        );
      }
    }
  } else if (!opts.allowMissingRuler) {
    throw new UiOracleError(
      "assertMonotonicRuler",
      "MISSING_RULER_TRACK",
      `Could not track any painted ruler label across ${frames.length} frames`,
      metrics,
    );
  }

  if (bestTileTrack.length >= Math.max(4, Math.floor(minFrames / 2))) {
    const xs = bestTileTrack.map(p => p.x);
    const minX = Math.min(...xs);
    const maxX = Math.max(...xs);
    const netDx = xs[xs.length - 1] - xs[0];
    let worstReversal = 0;

    if (expectedTiles === "left") {
      for (let i = 1; i < bestTileTrack.length; i++) {
        const dx = bestTileTrack[i].x - bestTileTrack[i - 1].x;
        if (dx > reversalTolPx && dx > worstReversal) worstReversal = dx;
      }
      metrics.tileNetDxPx = Number(netDx.toFixed(2));
      metrics.tileWorstReversalPx = Number(worstReversal.toFixed(2));
      if (-netDx < minDisplacementPx) {
        throw new UiOracleError(
          "assertMonotonicRuler",
          "FROZEN_TILES",
          `Expected filmstrip thumbnails to move left by >= ${minDisplacementPx}px in ${mode}, moved ${netDx.toFixed(2)}px`,
          { ...metrics, minDisplacementPx },
        );
      }
      if (worstReversal > reversalTolPx) {
        throw new UiOracleError(
          "assertMonotonicRuler",
          "TILE_REVERSAL",
          `Filmstrip thumbnail reversed right by ${worstReversal.toFixed(2)}px in ${mode}`,
          { ...metrics, reversalTolPx },
        );
      }
    } else if (expectedTiles === "stationary") {
      const range = maxX - minX;
      metrics.tileRangePx = Number(range.toFixed(2));
      if (range > stationaryTolPx) {
        throw new UiOracleError(
          "assertMonotonicRuler",
          "TILE_DRIFT",
          `Paused thumbnails drifted ${range.toFixed(2)}px (max ${stationaryTolPx}px)`,
          { ...metrics, stationaryTolPx },
        );
      }
    }
  }

  return { PASS: true, oracle: "assertMonotonicRuler", metrics };
}

export function evaluateThemeMediaInvariance(baseline, snapshots, opts = {}) {
  const exceptions = opts.exceptions ?? { contrast: CONTRAST_MEDIA_EXCEPTIONS };
  const requireChromeChange = opts.requireChromeChange !== false;
  let sawChromeDiff = false;
  const leaks = [];

  for (const snap of snapshots) {
    const allowed = new Set(exceptions[snap.style] ?? []);
    if (snap.chrome && baseline.chrome) {
      for (const [key, val] of Object.entries(snap.chrome)) {
        if (val !== baseline.chrome[key]) sawChromeDiff = true;
      }
    }
    for (const [token, val] of Object.entries(snap.mediaTokens ?? {})) {
      if (allowed.has(token)) continue;
      if (val !== baseline.mediaTokens?.[token]) {
        leaks.push({
          theme: snap.theme,
          style: snap.style,
          kind: "token",
          key: token,
          expected: baseline.mediaTokens?.[token],
          actual: val,
        });
      }
    }
    for (const [surfaceKey, val] of Object.entries(snap.surfaces ?? {})) {
      if (snap.style === "contrast" && opts.allowContrastSurfaceChange !== false) continue;
      if (val !== baseline.surfaces?.[surfaceKey]) {
        leaks.push({
          theme: snap.theme,
          style: snap.style,
          kind: "surface",
          key: surfaceKey,
          expected: baseline.surfaces?.[surfaceKey],
          actual: val,
        });
      }
    }
  }

  if (leaks.length > 0) {
    throw new UiOracleError(
      "assertThemeMediaInvariance",
      "THEME_LEAK",
      `${leaks.length} media-plane value(s) changed across theme/style switches`,
      { leaks },
    );
  }
  if (requireChromeChange && snapshots.some(s => s.theme !== baseline.theme || s.style !== baseline.style) && !sawChromeDiff) {
    throw new UiOracleError(
      "assertThemeMediaInvariance",
      "NO_CHROME_CHANGE",
      "Chrome tokens did not change across theme/style switches (positive control failed)",
      { baselineChrome: baseline.chrome },
    );
  }

  return {
    PASS: true,
    oracle: "assertThemeMediaInvariance",
    metrics: { checkedCombos: snapshots.length, sawChromeDiff },
  };
}

export async function waitForSettledLayout(page, opts = {}) {
  const stableFrames = opts.stableFrames ?? 3;
  const tolerancePx = opts.tolerancePx ?? 0.25;
  const timeoutMs = opts.timeoutMs ?? 5000;
  const selectors = opts.selectors ?? [];

  const result = await page.evaluate(
    async ({ stableFrames, tolerancePx, timeoutMs, selectors }) => {
      if (document.fonts?.ready) {
        await Promise.race([
          document.fonts.ready,
          new Promise(r => setTimeout(r, Math.min(1000, timeoutMs))),
        ]);
      }
      const snapshot = () => {
        const vals = [
          window.innerWidth,
          window.innerHeight,
          document.documentElement.scrollWidth,
          document.documentElement.clientWidth,
        ];
        for (const sel of selectors) {
          const r = document.querySelector(sel)?.getBoundingClientRect();
          if (r) vals.push(r.left, r.top, r.width, r.height);
          else vals.push(-1, -1, -1, -1);
        }
        return vals;
      };
      const start = performance.now();
      let prev = snapshot();
      let streak = 0;
      return await new Promise(resolve => {
        function step() {
          const curr = snapshot();
          const same = curr.length === prev.length && curr.every((v, i) => Math.abs(v - prev[i]) <= tolerancePx);
          streak = same ? streak + 1 : 0;
          prev = curr;
          if (streak >= stableFrames) {
            resolve({ settled: true, elapsedMs: performance.now() - start });
            return;
          }
          if (performance.now() - start >= timeoutMs) {
            resolve({ settled: false, elapsedMs: performance.now() - start });
            return;
          }
          requestAnimationFrame(step);
        }
        requestAnimationFrame(step);
      });
    },
    { stableFrames, tolerancePx, timeoutMs, selectors },
  );

  if (!result.settled) {
    throw new UiOracleError(
      "waitForSettledLayout",
      "NOT_SETTLED",
      `Layout did not settle within ${timeoutMs}ms`,
      { timeoutMs, selectors },
    );
  }
  return result;
}

export async function assertNoLayoutJitter(page, opts = {}) {
  const targets = opts.targets ?? {};
  const names = Object.keys(targets);
  if (names.length === 0) {
    throw new UiOracleError("assertNoLayoutJitter", "MISSING_TARGET", "targets map cannot be empty");
  }
  const frames = opts.frames ?? 12;
  const stableFrames = opts.stableFrames ?? 3;
  const tolerancePx = opts.tolerancePx ?? 1;
  const timeoutMs = opts.timeoutMs ?? 6000;

  await waitForSettledLayout(page, { stableFrames, selectors: Object.values(targets), timeoutMs });

  const baseline = await page.evaluate(map => {
    const refs = {};
    const rects = {};
    for (const [name, sel] of Object.entries(map)) {
      const el = document.querySelector(sel);
      refs[name] = el;
      const r = el?.getBoundingClientRect();
      rects[name] = r ? { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height } : null;
    }
    window.__rfJitterProbe = {
      active: true,
      refs,
      map,
      samples: [],
      rafId: 0,
    };
    const tick = () => {
      const p = window.__rfJitterProbe;
      if (!p || !p.active) return;
      const sampleRects = {};
      const sameNode = {};
      for (const [name, sel] of Object.entries(p.map)) {
        const el = document.querySelector(sel);
        const r = el?.getBoundingClientRect();
        sampleRects[name] = r
          ? { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height }
          : null;
        sameNode[name] = Boolean(el && p.refs[name] && el === p.refs[name]);
      }
      p.samples.push({ t: performance.now(), rects: sampleRects, sameNode });
      if (p.samples.length > 360) p.samples.shift();
      p.rafId = requestAnimationFrame(tick);
    };
    window.__rfJitterProbe.rafId = requestAnimationFrame(tick);
    return rects;
  }, targets);

  try {
    if (opts.action) await opts.action(page);
    if (opts.ready) {
      await page.waitForFunction(opts.ready, { timeout: timeoutMs });
    }
    const startCount = await page.evaluate(() => window.__rfJitterProbe?.samples.length ?? 0);
    await page.waitForFunction(
      (minTotal) => (window.__rfJitterProbe?.samples.length ?? 0) >= minTotal,
      { timeout: timeoutMs },
      startCount + frames,
    );
    const samples = await page.evaluate(() => {
      const p = window.__rfJitterProbe;
      if (!p) return [];
      p.active = false;
      cancelAnimationFrame(p.rafId);
      return p.samples;
    });
    return evaluateLayoutJitter(baseline, samples, {
      tolerancePx,
      requireSameNode: opts.requireSameNode,
    });
  } finally {
    await page.evaluate(() => {
      const p = window.__rfJitterProbe;
      if (p) {
        p.active = false;
        cancelAnimationFrame(p.rafId);
        delete window.__rfJitterProbe;
      }
    }).catch(() => {});
  }
}

export async function assertDisjointRects(page, opts = {}) {
  const targets = opts.targets ?? {};
  const contain = opts.contain ?? "viewport";

  const measured = await page.evaluate(({ targets, contain }) => {
    const rects = {};
    for (const [name, sel] of Object.entries(targets)) {
      const el = document.querySelector(sel);
      if (!el || el.closest("[inert]")) {
        rects[name] = null;
        continue;
      }
      const cs = getComputedStyle(el);
      if (cs.display === "none" || cs.visibility === "hidden" || parseFloat(cs.opacity) === 0) {
        rects[name] = null;
        continue;
      }
      const r = el.getBoundingClientRect();
      rects[name] = { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height };
    }
    let containerRect = null;
    if (contain === "viewport") {
      containerRect = { left: 0, top: 0, right: window.innerWidth, bottom: window.innerHeight, width: window.innerWidth, height: window.innerHeight };
    } else if (typeof contain === "string") {
      const c = document.querySelector(contain)?.getBoundingClientRect();
      containerRect = c ? { left: c.left, top: c.top, right: c.right, bottom: c.bottom, width: c.width, height: c.height } : null;
    }
    return { rects, containerRect };
  }, { targets, contain });

  return evaluateDisjointRects(measured.rects, {
    ...opts,
    containerRect: contain ? measured.containerRect : null,
  });
}

export async function assertNoInteractiveOverlaps(page, opts = {}) {
  const root = opts.root ?? "body";
  const selector =
    opts.selector ??
    'button, a[href], input:not([type="hidden"]), select, textarea, [role="button"], [role="tab"], [role="switch"]';
  const exclude = opts.exclude ?? [];
  const onlyInViewport = opts.onlyInViewport === true;

  const measured = await page.evaluate(
    ({ root, selector, exclude, onlyInViewport }) => {
      const rootEl = document.querySelector(root);
      if (!rootEl) return { missingRoot: true, items: [], viewportWidth: window.innerWidth };

      const isExcluded = el => exclude.some(sel => el.matches(sel) || Boolean(el.closest(sel)));
      const hasHorizontalScrollAncestor = el => {
        let cur = el.parentElement;
        while (cur && cur !== document.body && cur !== document.documentElement) {
          const cs = getComputedStyle(cur);
          if ((cs.overflowX === "auto" || cs.overflowX === "scroll") && cur.scrollWidth > cur.clientWidth + 1) {
            return true;
          }
          cur = cur.parentElement;
        }
        return false;
      };
      const labelOf = el => {
        const tag = el.tagName.toLowerCase();
        const aria = (el.getAttribute("aria-label") ?? "").trim();
        const text = (el.textContent ?? "").replace(/\s+/g, " ").trim().slice(0, 40);
        const cls = typeof el.className === "string"
          ? el.className.trim().split(/\s+/).filter(Boolean).slice(0, 2).map(c => `.${c}`).join("")
          : "";
        return `${tag}${cls}${aria ? `[${aria}]` : text ? `("${text}")` : ""}`;
      };

      const nodes = [...rootEl.querySelectorAll(selector)];
      const visible = [];
      for (const el of nodes) {
        if (el.closest("[inert]") || el.closest('[aria-hidden="true"]')) continue;
        if (isExcluded(el)) continue;
        const cs = getComputedStyle(el);
        if (cs.display === "none" || cs.visibility === "hidden" || parseFloat(cs.opacity) === 0) continue;
        const r = el.getBoundingClientRect();
        if (r.width <= 0 || r.height <= 0) continue;
        if (onlyInViewport && (r.bottom <= 0 || r.top >= window.innerHeight)) continue;
        visible.push({ el, rect: { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height } });
      }

      const items = visible.map((entry, idx) => {
        const relatedIds = [];
        for (let j = 0; j < visible.length; j++) {
          if (idx === j) continue;
          if (entry.el.contains(visible[j].el) || visible[j].el.contains(entry.el)) {
            relatedIds.push(j);
          }
        }
        return {
          id: idx,
          label: labelOf(entry.el),
          rect: entry.rect,
          relatedIds,
          inHorizontalScroll: hasHorizontalScrollAncestor(entry.el),
        };
      });

      return { missingRoot: false, items, viewportWidth: window.innerWidth };
    },
    { root, selector, exclude, onlyInViewport },
  );

  if (measured.missingRoot) {
    throw new UiOracleError("assertNoInteractiveOverlaps", "MISSING_TARGET", `Root not found: ${root}`, { root });
  }

  return evaluateNoInteractiveOverlaps(measured.items, {
    tolerancePx: opts.tolerancePx,
    viewportWidth: measured.viewportWidth,
    checkHorizontalClip: opts.checkHorizontalClip,
    minCount: opts.minCount,
  });
}

export function assertNoBrowserErrors(page) {
  const diag = page?.__rfDiagnostics;
  const consoleErrors = (diag?.consoleErrors ?? []).slice();
  const pageErrors = (diag?.pageErrors ?? []).slice();
  if (consoleErrors.length > 0 || pageErrors.length > 0) {
    throw new UiOracleError(
      "assertNoBrowserErrors",
      "BROWSER_ERROR",
      `Encountered ${pageErrors.length} page error(s) and ${consoleErrors.length} console error(s)`,
      { pageErrors, consoleErrors },
    );
  }
  return { PASS: true, oracle: "assertNoBrowserErrors", metrics: { pageErrors: 0, consoleErrors: 0 } };
}

export async function installFilmstripProbe(page, canvasSelector = "#delay-frames canvas", sliderSelector = "#delay-frames") {
  const installed = await page.evaluate(({ canvasSelector, sliderSelector }) => {
    const canvas = document.querySelector(canvasSelector);
    if (!canvas) return false;
    const ctx = canvas.getContext("2d");
    if (!ctx) return false;

    const existing = window.__rfStripProbe;
    if (existing?.restore) existing.restore();

    const orig = {
      clearRect: ctx.clearRect.bind(ctx),
      fillText: ctx.fillText.bind(ctx),
      fillRect: ctx.fillRect.bind(ctx),
      drawImage: ctx.drawImage.bind(ctx),
    };

    const bitmapIds = new WeakMap();
    let nextBitmapId = 1;
    let current = null;
    const frames = [];

    const flush = () => {
      if (!current) return;
      frames.push(current);
      if (frames.length > 240) frames.shift();
      current = null;
    };

    ctx.clearRect = function (...args) {
      flush();
      const slider = document.querySelector(sliderSelector);
      const valNow = slider?.getAttribute("aria-valuenow");
      const valMax = slider?.getAttribute("aria-valuemax");
      current = {
        t: performance.now(),
        width: canvas.clientWidth,
        height: canvas.clientHeight,
        dpr: window.devicePixelRatio || 1,
        ariaValueNow: valNow !== null && valNow !== undefined ? Number(valNow) : null,
        ariaValueMax: valMax !== null && valMax !== undefined ? Number(valMax) : null,
        labels: [],
        liveX: null,
        tiles: [],
      };
      return orig.clearRect(...args);
    };

    ctx.fillText = function (text, x, y, ...rest) {
      if (current) {
        const s = String(text).trim();
        if (s === "Live") current.liveX = Number(x);
        else if (/^-\d+s$/.test(s)) current.labels.push({ text: s, x: Number(x) });
      }
      return orig.fillText(text, x, y, ...rest);
    };

    ctx.drawImage = function (image, ...args) {
      if (current && image && typeof image === "object") {
        let id = bitmapIds.get(image);
        if (!id) {
          id = nextBitmapId++;
          bitmapIds.set(image, id);
        }
        let dx = 0;
        let dw = 0;
        if (args.length === 8) {
          dx = Number(args[4]);
          dw = Number(args[6]);
        } else if (args.length >= 4) {
          dx = Number(args[0]);
          dw = Number(args[2]);
        }
        current.tiles.push({ id, left: dx, right: dx + dw });
      }
      return orig.drawImage(image, ...args);
    };

    window.__rfStripProbe = {
      frames,
      reset() {
        current = null;
        frames.length = 0;
      },
      read() {
        flush();
        return frames.slice();
      },
      restore() {
        ctx.clearRect = orig.clearRect;
        ctx.fillText = orig.fillText;
        ctx.fillRect = orig.fillRect;
        ctx.drawImage = orig.drawImage;
        delete window.__rfStripProbe;
      },
    };
    return true;
  }, { canvasSelector, sliderSelector });

  if (!installed) {
    throw new UiOracleError("installFilmstripProbe", "MISSING_TARGET", `Canvas not found for ${canvasSelector}`);
  }

  return {
    reset: () => page.evaluate(() => window.__rfStripProbe?.reset()),
    read: () => page.evaluate(() => window.__rfStripProbe?.read() ?? []),
    restore: () => page.evaluate(() => window.__rfStripProbe?.restore()).catch(() => {}),
  };
}

export async function assertMonotonicRuler(page, opts = {}) {
  const minFrames = opts.minFrames ?? 18;
  const minSpanMs = opts.minSpanMs ?? 700;
  const timeoutMs = opts.timeoutMs ?? 6000;

  let probe = opts.probe;
  let ownedProbe = false;
  if (!probe) {
    probe = await installFilmstripProbe(page, opts.canvas ?? "#delay-frames canvas", opts.slider ?? "#delay-frames");
    ownedProbe = true;
  } else if (opts.reset !== false) {
    await probe.reset();
  }

  try {
    await page.waitForFunction(
      ({ minFrames, minSpanMs }) => {
        const list = window.__rfStripProbe?.frames ?? [];
        if (list.length < minFrames) return false;
        return list[list.length - 1].t - list[0].t >= minSpanMs;
      },
      { timeout: timeoutMs },
      { minFrames, minSpanMs },
    );
    const frames = await probe.read();
    return evaluateMonotonicRuler(frames, {
      mode: opts.mode,
      minFrames,
      minSpanMs,
      minBoundsUpdates: opts.minBoundsUpdates ?? 0,
      stationaryTolPx: opts.stationaryTolPx,
      reversalTolPx: opts.reversalTolPx,
      minDisplacementPx: opts.minDisplacementPx,
      allowMissingRuler: opts.allowMissingRuler,
    });
  } finally {
    if (ownedProbe) await probe.restore();
  }
}

export async function assertZeroNestedBorders(page, opts = {}) {
  const root = opts.root ?? "body";
  const mode = opts.mode ?? "nested";
  const includeShadowRings = opts.includeShadowRings !== false;
  const allow = opts.allow ?? [];

  const result = await page.evaluate(({ root, mode, includeShadowRings, allow }) => {
    const rootEl = document.querySelector(root);
    if (!rootEl) return { missingRoot: true, violations: [] };

    const alphaOf = colorStr => {
      if (!colorStr || colorStr === "transparent") return 0;
      const rgba = colorStr.match(/^rgba?\([^)]+[,/]\s*([\d.]+%?)\s*\)$/i);
      if (rgba) return rgba[1].endsWith("%") ? parseFloat(rgba[1]) / 100 : parseFloat(rgba[1]);
      const srgb = colorStr.match(/^color\(\s*srgb[^)]+\/\s*([\d.]+%?)\s*\)$/i);
      if (srgb) return srgb[1].endsWith("%") ? parseFloat(srgb[1]) / 100 : parseFloat(srgb[1]);
      return 1;
    };

    const hasShadowHairline = shadowStr => {
      if (!shadowStr || shadowStr === "none") return false;
      const parts = shadowStr.split(/,(?![^(]*\))/);
      for (const part of parts) {
        const colorMatch = part.match(/(?:rgba?\([^)]+\)|color\([^)]+\))/i);
        const alpha = colorMatch ? alphaOf(colorMatch[0]) : 1;
        if (alpha <= 0.01) continue;
        const lengths = part.replace(/(?:rgba?\([^)]+\)|color\([^)]+\))/gi, "").match(/-?[\d.]+px/g);
        if (!lengths || lengths.length < 4) continue;
        const [ox, oy, blur, spread] = lengths.map(v => parseFloat(v));
        if (Math.abs(ox) <= 0.5 && Math.abs(oy) <= 0.5 && blur <= 1 && spread >= 0.5) {
          return true;
        }
      }
      return false;
    };

    const describe = el => {
      const tag = el.tagName.toLowerCase();
      const id = el.id ? `#${el.id}` : "";
      const role = el.getAttribute("role") ? `[role="${el.getAttribute("role")}"]` : "";
      const cls = typeof el.className === "string"
        ? el.className.trim().split(/\s+/).filter(Boolean).slice(0, 3).map(c => `.${c}`).join("")
        : "";
      return `${tag}${id}${role}${cls}`;
    };

    const isAllowed = el => allow.some(sel => el.matches(sel));

    const classifyBox = (el, cs, rect) => {
      let sides = 0;
      for (const side of ["Top", "Right", "Bottom", "Left"]) {
        const w = parseFloat(cs[`border${side}Width`]);
        const style = cs[`border${side}Style`];
        const a = alphaOf(cs[`border${side}Color`]);
        if (w >= 0.5 && style !== "none" && style !== "hidden" && a > 0.01) sides += 1;
      }
      if (sides >= 3) return { boxed: true, reason: "css-border", sides };

      if (includeShadowRings) {
        const isMediaBoundary =
          el.classList.contains("rf-media-edge") ||
          el.classList.contains("rf-media-halo") ||
          el.classList.contains("rf-media-playhead-glow") ||
          el.classList.contains("lb-lamp") ||
          el.matches('[data-rf-name="Take row"]') ||
          cs.position === "absolute";
        if (!isMediaBoundary && hasShadowHairline(cs.boxShadow)) {
          return { boxed: true, reason: "shadow-ring", sides: 4 };
        }
      }
      return { boxed: false, reason: null, sides };
    };

    const isLeafControl = (el, cs, rect) => {
      const tag = el.tagName;
      if (tag === "INPUT" || tag === "SELECT" || tag === "TEXTAREA") return true;
      if (tag === "BUTTON") {
        const isCardButton = el.matches("[data-take-id]") || (rect.width > 180 && rect.height > 72);
        return !isCardButton;
      }
      if (tag === "LABEL" && el.querySelector("input, select") && rect.height <= 44) return true;
      if ((cs.display === "inline" || cs.display === "inline-flex") && rect.height <= 28 && !el.querySelector("div, section, article, ul, ol, table")) {
        return true;
      }
      return false;
    };

    const violations = [];

    const walk = (el, boxedAncestor) => {
      if (!(el instanceof Element)) return;
      if (el.hasAttribute("inert") || el.getAttribute("aria-hidden") === "true") return;
      const tag = el.tagName;
      if (tag === "SVG" || tag === "IMG" || tag === "VIDEO" || tag === "CANVAS" || tag === "SCRIPT" || tag === "STYLE") return;

      const cs = getComputedStyle(el);
      if (cs.display === "none" || cs.visibility === "hidden" || parseFloat(cs.opacity) === 0) return;
      if (cs.pointerEvents === "none" || el.classList.contains("rf-focus-border")) return;

      const rect = el.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) return;

      const box = classifyBox(el, cs, rect);
      const leaf = isLeafControl(el, cs, rect);
      const exempt = isAllowed(el);

      let nextAncestor = boxedAncestor;
      if (box.boxed && !exempt) {
        if (mode === "borderless" && el !== rootEl && !leaf) {
          violations.push({
            outer: describe(rootEl),
            inner: describe(el),
            reason: box.reason,
            sides: box.sides,
          });
        } else if (mode === "nested" && boxedAncestor && !leaf) {
          violations.push({
            outer: describe(boxedAncestor),
            inner: describe(el),
            reason: box.reason,
            sides: box.sides,
          });
        }
        if (!leaf) nextAncestor = el;
      }

      for (const child of el.children) {
        walk(child, nextAncestor);
      }
    };

    walk(rootEl, null);
    return { missingRoot: false, violations };
  }, { root, mode, includeShadowRings, allow });

  if (result.missingRoot) {
    throw new UiOracleError("assertZeroNestedBorders", "MISSING_TARGET", `Root not found: ${root}`, { root });
  }
  if (result.violations.length > 0) {
    throw new UiOracleError(
      "assertZeroNestedBorders",
      "NESTED_BORDERS",
      `Found ${result.violations.length} nested/boxed border violation(s) under ${root}`,
      { root, mode, violations: result.violations },
    );
  }
  return { PASS: true, oracle: "assertZeroNestedBorders", metrics: { root, mode, violations: 0 } };
}

export async function assertViewportMatrix(page, opts = {}) {
  const cases = opts.cases ?? DEFAULT_VIEWPORTS;
  const tolerancePx = opts.tolerancePx ?? 1;
  const timeoutMs = opts.timeoutMs ?? 8000;
  const original = page.viewport() ?? { width: 1280, height: 860 };
  const perViewport = [];

  try {
    for (const vp of cases) {
      await page.setViewport({ width: vp.width, height: vp.height, deviceScaleFactor: vp.dpr ?? 1 });
      if (opts.prepare) await opts.prepare(page, vp);
      if (opts.ready) await page.waitForFunction(opts.ready, { timeout: timeoutMs });
      await waitForSettledLayout(page, {
        stableFrames: opts.stableFrames ?? 3,
        selectors: opts.contain ?? [],
        timeoutMs,
      });

      const check = await page.evaluate(({ contain, overflowRoots, tolerancePx }) => {
        const docOverflow = document.documentElement.scrollWidth - document.documentElement.clientWidth;
        const containerOverflows = [];
        for (const sel of overflowRoots) {
          const el = document.querySelector(sel);
          if (!el) {
            containerOverflows.push({ selector: sel, missing: true });
            continue;
          }
          const delta = el.scrollWidth - el.clientWidth;
          if (delta > tolerancePx) containerOverflows.push({ selector: sel, delta });
        }
        const clipped = [];
        for (const sel of contain) {
          const el = document.querySelector(sel);
          if (!el) {
            clipped.push({ selector: sel, missing: true });
            continue;
          }
          const r = el.getBoundingClientRect();
          if (r.width <= 0 || r.height <= 0 || r.left < -tolerancePx || r.right > window.innerWidth + tolerancePx) {
            clipped.push({ selector: sel, rect: { left: r.left, right: r.right, width: r.width, height: r.height } });
          }
        }
        return { docOverflow, containerOverflows, clipped };
      }, { contain: opts.contain ?? [], overflowRoots: opts.overflowRoots ?? [], tolerancePx });

      if (check.docOverflow > tolerancePx || check.containerOverflows.length > 0 || check.clipped.length > 0) {
        throw new UiOracleError(
          "assertViewportMatrix",
          "VIEWPORT_OVERFLOW",
          `Viewport ${vp.width}x${vp.height} failed overflow/containment check`,
          { viewport: vp, ...check },
        );
      }

      const custom = opts.check ? await opts.check(page, vp) : undefined;
      perViewport.push({ viewport: vp, docOverflow: check.docOverflow, custom });
    }
    return { PASS: true, oracle: "assertViewportMatrix", metrics: { cases: perViewport } };
  } finally {
    await page.setViewport(original).catch(() => {});
  }
}

export async function assertThemeMediaInvariance(page, opts = {}) {
  const mediaTokens = opts.mediaTokens ?? [
    "--token-media-stage",
    "--token-media-chip",
    "--token-media-dock-bg",
    "--token-media-dock-border",
    "--token-media-text",
    "--token-media-text-secondary",
    "--token-media-rail",
    "--token-media-playhead",
    "--token-media-action",
  ];
  const chromeTokens = opts.chromeTokens ?? ["--token-surface", "--token-text-primary", "--token-accent"];
  const surfaces = opts.surfaces ?? {};
  const combos = opts.combos ?? [
    { theme: "light", style: "forge" },
    { theme: "dark", style: "carbon" },
    { theme: "light", style: "carbon" },
    { theme: "dark", style: "slate" },
    { theme: "dark", style: "paper" },
    { theme: "dark", style: "contrast" },
  ];

  const snapshot = await page.evaluate(({ mediaTokens, chromeTokens, surfaces, combos }) => {
    const html = document.documentElement;
    const prevTheme = html.getAttribute("data-theme");
    const prevStyle = html.getAttribute("data-style");

    const sample = (theme, style) => {
      html.setAttribute("data-theme", theme);
      html.setAttribute("data-style", style);
      const rootStyle = getComputedStyle(html);
      const mediaVals = {};
      for (const tok of mediaTokens) mediaVals[tok] = rootStyle.getPropertyValue(tok).trim();
      const chromeVals = {};
      for (const tok of chromeTokens) chromeVals[tok] = rootStyle.getPropertyValue(tok).trim();
      const surfaceVals = {};
      for (const [key, spec] of Object.entries(surfaces)) {
        const el = document.querySelector(spec.selector);
        const cs = el ? getComputedStyle(el) : null;
        surfaceVals[key] = cs ? cs[spec.property] : null;
      }
      return { theme, style, mediaTokens: mediaVals, chrome: chromeVals, surfaces: surfaceVals };
    };

    try {
      const baseline = sample("dark", "forge");
      const results = combos.map(c => sample(c.theme, c.style));
      return { baseline, results };
    } finally {
      if (prevTheme === null) html.removeAttribute("data-theme");
      else html.setAttribute("data-theme", prevTheme);
      if (prevStyle === null) html.removeAttribute("data-style");
      else html.setAttribute("data-style", prevStyle);
    }
  }, { mediaTokens, chromeTokens, surfaces, combos });

  return evaluateThemeMediaInvariance(snapshot.baseline, snapshot.results, opts);
}

export async function assertFocusSurvival(page, transitionFn, opts = {}) {
  const timeoutMs = opts.timeoutMs ?? 6000;
  if (opts.focusSelector) {
    const focused = await page.evaluate(sel => {
      const el = document.querySelector(sel);
      if (!el) return false;
      el.focus();
      return document.activeElement === el;
    }, opts.focusSelector);
    if (!focused) {
      throw new UiOracleError("assertFocusSurvival", "MISSING_TARGET", `Could not focus ${opts.focusSelector}`);
    }
  }

  await transitionFn(page);
  if (opts.ready) await page.waitForFunction(opts.ready, { timeout: timeoutMs });

  const state = await page.evaluate(({ expectWithin, expectReturnTo }) => {
    const active = document.activeElement;
    if (!active) return { exists: false };
    const cs = getComputedStyle(active);
    const isBody = active === document.body || active === document.documentElement;
    return {
      exists: true,
      isBody,
      isConnected: active.isConnected,
      tag: active.tagName.toLowerCase(),
      text: (active.textContent ?? "").trim().slice(0, 60),
      ariaLabel: active.getAttribute("aria-label"),
      inInert: Boolean(active.closest("[inert]")),
      inAriaHidden: Boolean(active.closest('[aria-hidden="true"]')),
      hidden: cs.display === "none" || cs.visibility === "hidden",
      matchesWithin: expectWithin ? Boolean(active.closest(expectWithin)) : true,
      matchesReturnTo: expectReturnTo ? Boolean(active.matches(expectReturnTo)) : true,
    };
  }, { expectWithin: opts.expectWithin ?? null, expectReturnTo: opts.expectReturnTo ?? null });

  if (!state.exists || !state.isConnected) {
    throw new UiOracleError("assertFocusSurvival", "FOCUS_LOST", "Active element is missing or disconnected", state);
  }
  if (!state.isBody && (state.inInert || state.inAriaHidden || state.hidden)) {
    throw new UiOracleError(
      "assertFocusSurvival",
      "FOCUS_TRAPPED_HIDDEN",
      `Focus is trapped inside an inert or hidden element (${state.tag})`,
      state,
    );
  }
  if (state.isBody && !opts.allowBodyFallback) {
    throw new UiOracleError("assertFocusSurvival", "FOCUS_LOST", "Focus dropped unexpectedly to document.body", state);
  }
  if (opts.expectWithin && !state.matchesWithin) {
    throw new UiOracleError(
      "assertFocusSurvival",
      "FOCUS_OUTSIDE_SCOPE",
      `Expected focus inside ${opts.expectWithin}, got ${state.tag}`,
      state,
    );
  }
  if (opts.expectReturnTo && !state.matchesReturnTo) {
    throw new UiOracleError(
      "assertFocusSurvival",
      "FOCUS_NOT_RESTORED",
      `Expected focus to return to ${opts.expectReturnTo}, got ${state.tag}`,
      state,
    );
  }

  return { PASS: true, oracle: "assertFocusSurvival", metrics: state };
}

export async function assertMediaOverlayContrast(page, opts = {}) {
  const selectors = opts.selectors ?? [".lb-badge", ".lb-dock", ".rf-save-receipt"];
  const minAlpha = opts.minAlpha ?? 0.65;
  const minRatio = opts.minRatio ?? 4.5;

  const samples = await page.evaluate(selectors => {
    const out = [];
    for (const sel of selectors) {
      const el = document.querySelector(sel);
      if (!el || el.closest("[inert]")) continue;
      const cs = getComputedStyle(el);
      if (cs.display === "none" || cs.visibility === "hidden" || parseFloat(cs.opacity) === 0) continue;
      const rect = el.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) continue;
      out.push({ selector: sel, bg: cs.backgroundColor, fg: cs.color });
    }
    return out;
  }, selectors);

  if (samples.length === 0 && !opts.allowEmpty) {
    throw new UiOracleError("assertMediaOverlayContrast", "MISSING_TARGET", "No visible media overlays matched", { selectors });
  }

  const checked = [];
  for (const item of samples) {
    const bg = parseCssColor(item.bg);
    const fg = parseCssColor(item.fg);
    if (!bg || !fg) {
      throw new UiOracleError("assertMediaOverlayContrast", "UNPARSEABLE_COLOR", `Could not parse colors on ${item.selector}`, item);
    }
    if (bg.a < minAlpha) {
      throw new UiOracleError(
        "assertMediaOverlayContrast",
        "UNBACKED_OVERLAY",
        `Media overlay ${item.selector} alpha ${bg.a.toFixed(2)} is below ${minAlpha}`,
        { selector: item.selector, bg, minAlpha },
      );
    }
    const overWhite = wcagContrastRatio(fg, blendColorOver(bg, { r: 255, g: 255, b: 255, a: 1 }));
    const overBlack = wcagContrastRatio(fg, blendColorOver(bg, { r: 0, g: 0, b: 0, a: 1 }));
    const worst = Math.min(overWhite, overBlack);
    if (worst < minRatio) {
      throw new UiOracleError(
        "assertMediaOverlayContrast",
        "LOW_CONTRAST",
        `Media overlay ${item.selector} worst-case contrast ${worst.toFixed(2)} is below ${minRatio}`,
        { selector: item.selector, overWhite: Number(overWhite.toFixed(2)), overBlack: Number(overBlack.toFixed(2)), minRatio },
      );
    }
    checked.push({ selector: item.selector, alpha: Number(bg.a.toFixed(2)), overWhite: Number(overWhite.toFixed(2)) });
  }

  return { PASS: true, oracle: "assertMediaOverlayContrast", metrics: { checked } };
}

export async function assertTabularNumerals(page, opts = {}) {
  const root = opts.root ?? "body";
  const violations = await page.evaluate(root => {
    const container = document.querySelector(root);
    if (!container) return [{ missingRoot: root }];
    const rx = /^(?:[+-]?\d+(?:\.\d+)?s|\d{1,2}:\d{2}(?:\.\d+)?|\d+(?:\.\d+)?x|\d+\s+of\s+\d+)$/i;
    const bad = [];
    for (const el of container.querySelectorAll("*")) {
      if (el.children.length > 0 || el.closest("[inert]")) continue;
      const text = (el.textContent ?? "").trim();
      if (!text || !rx.test(text)) continue;
      const cs = getComputedStyle(el);
      if (cs.display === "none" || cs.visibility === "hidden") continue;
      if (!cs.fontVariantNumeric.includes("tabular-nums")) {
        bad.push({ tag: el.tagName.toLowerCase(), text, fontVariantNumeric: cs.fontVariantNumeric });
      }
    }
    return bad;
  }, root);

  if (violations.length > 0) {
    throw new UiOracleError(
      "assertTabularNumerals",
      "NON_TABULAR_NUMERIC",
      `${violations.length} numeric readout(s) under ${root} lack tabular-nums`,
      { root, violations },
    );
  }
  return { PASS: true, oracle: "assertTabularNumerals", metrics: { root, violations: 0 } };
}

export async function assertAccessibleNames(page, opts = {}) {
  const root = opts.root ?? "body";
  const strictIconLabels = opts.strictIconLabels !== false;

  const violations = await page.evaluate(({ root, strictIconLabels }) => {
    const container = document.querySelector(root);
    if (!container) return [{ missingRoot: root }];
    const controls = container.querySelectorAll(
      'button, a[href], [role="button"], [role="tab"], [role="slider"], [role="switch"], input, select, textarea',
    );
    const bad = [];
    for (const el of controls) {
      if (el.disabled || el.closest("[inert]") || el.closest('[aria-hidden="true"]')) continue;
      const cs = getComputedStyle(el);
      if (cs.display === "none" || cs.visibility === "hidden" || parseFloat(cs.opacity) === 0) continue;
      const rect = el.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) continue;

      const labelledBy = (el.getAttribute("aria-labelledby") ?? "")
        .split(/\s+/)
        .map(id => document.getElementById(id)?.textContent?.trim() ?? "")
        .join(" ")
        .trim();
      const ariaLabel = (el.getAttribute("aria-label") ?? "").trim();
      let labelText = "";
      if (el.id) {
        labelText = (document.querySelector(`label[for="${CSS.escape(el.id)}"]`)?.textContent ?? "").trim();
      }
      if (!labelText) labelText = (el.closest("label")?.textContent ?? "").trim();

      const clone = el.cloneNode(true);
      clone.querySelectorAll?.('svg, [aria-hidden="true"]').forEach(n => n.remove());
      const visibleText = (clone.textContent ?? "").replace(/\s+/g, " ").trim();
      const title = (el.getAttribute("title") ?? "").trim();

      const primaryName = labelledBy || ariaLabel || labelText || visibleText;
      if (!primaryName && !title) {
        bad.push({ tag: el.tagName.toLowerCase(), reason: "nameless", html: el.outerHTML.slice(0, 120) });
      } else if (strictIconLabels && !primaryName && title) {
        bad.push({ tag: el.tagName.toLowerCase(), reason: "title-only-icon", title });
      }
    }
    return bad;
  }, { root, strictIconLabels });

  if (violations.length > 0) {
    throw new UiOracleError(
      "assertAccessibleNames",
      "MISSING_ACCESSIBLE_NAME",
      `${violations.length} control(s) under ${root} lack an accessible name`,
      { root, violations },
    );
  }
  return { PASS: true, oracle: "assertAccessibleNames", metrics: { root, violations: 0 } };
}

export async function assertRoomTvPrivacyIsolation(page, opts = {}) {
  const allowFrameStep = opts.allowFrameStep === true;
  const checkLiveStillRequests = opts.checkLiveStillRequests !== false;
  const maxLiveStillRequests = opts.maxLiveStillRequests ?? 0;

  const audit = await page.evaluate(({ allowFrameStep, checkLiveStillRequests }) => {
    const text = document.body.innerText ?? "";
    const strippedForCounts = text
      .replace(/\(60s\)/g, "")
      .replace(/\(F11\)/g, "")
      .replace(/\(recommended\)/gi, "")
      .replace(/\(optional backup\)/gi, "")
      .replace(/\(\d+(?:\.\d+)?\s*fps\)/gi, "");

    const privateControlMatch = text.match(
      /\b(?:Saved clips|Back to camera|Confirm export|While the delayed video gets ready|Show the camera picture|Use a phone as the remote|Share clips|Report a problem|Start now|Hide live|Show live|Packs)\b/i,
    );
    const divingMatch = text.match(/\b105B\b|Diving Forge|By dive|dryland|Appliance Setup/i);
    const privateCountMatch = strippedForCounts.match(/\(\d+\)/);
    const frameStepMatch = allowFrameStep ? null : text.match(/(?:^|[\s(])[-+]1f(?:$|[\s)])/i);

    const cardCount = document.querySelectorAll("button[data-take-id]").length;
    const privateStartCount = document.querySelectorAll(
      '[data-rf-live-preview="true"], [data-rf-start-settings="true"], [data-rf-play-now="true"], [data-rf-start-settings-trigger="true"]',
    ).length;
    const heldFrameCount = document.querySelectorAll('[data-rf-held-frame="true"]').length;
    const liveInsetCount = document.querySelectorAll('[data-rf-live-inset="true"], [data-rf-live-show="true"]').length;
    const liveStillRequests = checkLiveStillRequests
      ? (window.__RF_CAPTURE_FIXTURE__?.getState?.().liveStillRequests ?? 0)
      : 0;

    return {
      privateControl: privateControlMatch?.[0] ?? null,
      divingLeak: divingMatch?.[0] ?? null,
      privateCount: privateCountMatch?.[0] ?? null,
      frameStep: frameStepMatch?.[0] ?? null,
      cardCount,
      privateStartCount,
      heldFrameCount,
      liveInsetCount,
      liveStillRequests,
    };
  }, { allowFrameStep, checkLiveStillRequests });

  const reasons = [];
  if (audit.privateControl) reasons.push(`private control visible: "${audit.privateControl}"`);
  if (audit.divingLeak) reasons.push(`domain-pack string leaked: "${audit.divingLeak}"`);
  if (audit.privateCount) reasons.push(`private count leaked: "${audit.privateCount}"`);
  if (audit.frameStep) reasons.push(`frame-stepping control visible: "${audit.frameStep}"`);
  if (audit.cardCount > 0) reasons.push(`library cards visible (${audit.cardCount})`);
  if (audit.privateStartCount > 0) reasons.push(`private start controls visible (${audit.privateStartCount})`);
  if (audit.heldFrameCount > 0) reasons.push(`held-frame element visible (${audit.heldFrameCount})`);
  if (audit.liveInsetCount > 0) reasons.push(`live-inset element visible (${audit.liveInsetCount})`);
  if (audit.liveStillRequests > maxLiveStillRequests) {
    reasons.push(`live still requests exceeded baseline (${audit.liveStillRequests} > ${maxLiveStillRequests})`);
  }

  if (reasons.length > 0) {
    throw new UiOracleError(
      "assertRoomTvPrivacyIsolation",
      "PRIVACY_LEAK",
      reasons.join("; "),
      audit,
    );
  }
  return { PASS: true, oracle: "assertRoomTvPrivacyIsolation", metrics: audit };
}
