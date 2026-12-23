import { describe, expect, test } from "bun:test";
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { basename, join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";

const repoRoot = fileURLToPath(new URL("..", import.meta.url));
const stylesPath = fileURLToPath(new URL("../src/styles.css", import.meta.url));
const componentsDir = fileURLToPath(new URL("../src/components", import.meta.url));
const fixturesDir = fileURLToPath(new URL("../src/fixtures", import.meta.url));
const libraryDir = fileURLToPath(new URL("../src/components/library", import.meta.url));
const delayDir = fileURLToPath(new URL("../src/components/delay", import.meta.url));
const delayFilmstripPath = fileURLToPath(new URL("../src/lib/delayFilmstrip.ts", import.meta.url));
const issueCaptureSheetPath = fileURLToPath(new URL("../src/components/shared/IssueCaptureSheet.tsx", import.meta.url));
const updateSettingsPath = fileURLToPath(new URL("../src/components/settings/UpdateSettings.tsx", import.meta.url));
const updateSheetPath = fileURLToPath(new URL("../src/components/shared/UpdateSheet.tsx", import.meta.url));
const remoteShareSettingsPath = fileURLToPath(new URL("../src/components/settings/RemoteShareSettings.tsx", import.meta.url));
const remoteShareSheetPath = fileURLToPath(new URL("../src/components/shared/RemoteShareSheet.tsx", import.meta.url));

const RAW_TAILWIND_COLOR =
  /(?:^|[\s"'`:{(!])!?(?:bg|text|border(?:-[xytrblse])?|accent|fill|stroke|outline|ring(?:-offset)?|divide|decoration|from|via|to|shadow|placeholder)-(?:black|white|(?:slate|gray|zinc|neutral|stone|red|orange|amber|yellow|lime|green|emerald|teal|cyan|sky|blue|indigo|violet|purple|fuchsia|pink|rose)-\d{2,3})(?:\/(?:\d+|\[[^\]]+\]))?(?=$|[\s"'`},;)!])/gm;

const RAW_HEX = /(?<!&)#(?:[\da-f]{8}|[\da-f]{6}|[\da-f]{4}|[\da-f]{3})\b/gi;

// Per-file high-water-mark ratchet for legacy Studio components outside library/ and delay/.
// Unlisted files have an implicit ceiling of 0. Regressions fail immediately; paying down debt
// also fails until the stale budget entry here is tightened or removed.
interface LegacyBudget {
  hex?: number;
  rawTw?: number;
  midDot?: number;
  emDash?: number;
}

const LEGACY_VIOLATION_BUDGETS: Record<string, LegacyBudget> = {
  "src/components/AppFrame.tsx": { midDot: 10 },
  "src/components/BufferBar.tsx": { midDot: 2 },
  "src/components/ControlBar.tsx": { rawTw: 2 },
  "src/components/ForgeSettings.tsx": { rawTw: 1, midDot: 23 },
  "src/components/GopTimeline.tsx": { rawTw: 4 },
  "src/components/SegmentTimeline.tsx": { midDot: 1 },
  "src/components/SettingsPanel.tsx": { rawTw: 1 },
  "src/components/StatusIndicator.tsx": { midDot: 1 },
  "src/components/WorkspacePicker.tsx": { midDot: 4 },
  "src/components/chrome/ObsControl.tsx": { midDot: 9, emDash: 1 },
  "src/components/modals/ExportModal.tsx": { rawTw: 2 },
  "src/components/modals/SettingsModal.tsx": { rawTw: 1 },
  "src/components/modes/CaptureEdit.tsx": { rawTw: 38, midDot: 20 },
  "src/components/modes/Compare.tsx": { rawTw: 5, midDot: 4 },
  "src/components/modes/DelayLoop.tsx": { rawTw: 6 },
  "src/components/modes/ExportPrep.tsx": { rawTw: 25, midDot: 17 },
  "src/components/modes/Review.tsx": { rawTw: 5, midDot: 4 },
  "src/components/modules/ActionBar/ActionButton.tsx": { rawTw: 6 },
  "src/components/modules/ExportBar/ExportBar.tsx": { rawTw: 5 },
  "src/components/modules/SegmentBrowser/BrowserHeader.tsx": { midDot: 2 },
  "src/components/modules/SegmentBrowser/TakeRow.tsx": { midDot: 1 },
  "src/components/modules/StatusStrip.tsx": { rawTw: 3 },
  "src/components/modules/Viewport/TakePlayer.tsx": { rawTw: 13, midDot: 1, emDash: 2 },
  "src/components/modules/Viewport/VideoPlayer.tsx": { hex: 2, emDash: 1 },
  "src/components/modules/Viewport/Viewport.tsx": { hex: 6, rawTw: 9, midDot: 1 },
  "src/components/modules/Viewport/VirtualCamMonitor.tsx": { rawTw: 2, emDash: 2 },
  "src/components/modules/WaveformTimeline/WaveformTimeline.tsx": { hex: 3 },
  "src/components/onboarding/FirstRun.tsx": { rawTw: 1, midDot: 5 },
  "src/components/overlays/HelpOverlay.tsx": { rawTw: 1 },
  "src/components/overlays/HotkeyHelp.tsx": { rawTw: 1, midDot: 2 },
  "src/components/overlays/OBSWarningBanner.tsx": { rawTw: 7 },
  "src/components/overlays/OnboardingWelcome.tsx": { rawTw: 1 },
  "src/components/settings/AutomationSettings.tsx": { midDot: 9 },
  "src/components/settings/CommandViews.tsx": { midDot: 14, emDash: 1 },
  "src/components/shared/FrameStrip.tsx": { rawTw: 1 },
  "src/components/shared/ModuleHoverName.tsx": { rawTw: 1 },
  "src/components/shared/SegmentBrowser.tsx": { midDot: 14 },
  "src/components/shared/TakeTile.tsx": { rawTw: 4, midDot: 2 },
  "src/components/shared/Timeline.tsx": { rawTw: 1, midDot: 3 },
  "src/components/shared/ViewportControls.tsx": { rawTw: 4, midDot: 1 },
  "src/components/transcript/TakeTranscriptControls.tsx": { rawTw: 1 },
};

function walkFiles(dir: string): string[] {
  if (!existsSync(dir)) return [];
  const results: string[] = [];
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry);
    if (statSync(full).isDirectory()) results.push(...walkFiles(full));
    else if (/\.(tsx|ts|css)$/.test(entry)) results.push(full);
  }
  return results.sort();
}

function stripCommentsAst(source: string, fileName: string): string {
  const sf = ts.createSourceFile(fileName, source, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  const ranges: { pos: number; end: number }[] = [];
  const seen = new Set<string>();
  const add = (r: { pos: number; end: number }) => {
    const key = `${r.pos}:${r.end}`;
    if (!seen.has(key)) {
      seen.add(key);
      ranges.push(r);
    }
  };
  function visit(node: ts.Node) {
    const leading = ts.getLeadingCommentRanges(source, node.pos);
    if (leading) leading.forEach(add);
    const trailing = ts.getTrailingCommentRanges(source, node.end);
    if (trailing) trailing.forEach(add);
    if (ts.isJsxExpression(node) && !node.expression) {
      add({ pos: node.getStart(sf), end: node.getEnd() });
    }
    ts.forEachChild(node, visit);
  }
  visit(sf);
  const chars = [...source];
  for (const r of ranges) {
    for (let i = r.pos; i < r.end; i++) {
      if (chars[i] !== "\n") chars[i] = " ";
    }
  }
  return chars.join("");
}

function parseBlockTokens(block: string): string[] {
  return [...block.matchAll(/(--token-[a-z0-9-]+)\s*:/g)].map(m => m[1]);
}

function hexToRgb(hex: string): [number, number, number] {
  const clean = hex.replace("#", "");
  const n = parseInt(clean, 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}

function relLuminance([r, g, b]: [number, number, number]): number {
  const f = (c: number) => {
    const s = c / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b);
}

function contrastRatio(fg: [number, number, number], bg: [number, number, number]): number {
  const l1 = relLuminance(fg);
  const l2 = relLuminance(bg);
  return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
}

function blendOver(rgb: [number, number, number], alpha: number, bg: [number, number, number]): [number, number, number] {
  return [
    Math.round(rgb[0] * alpha + bg[0] * (1 - alpha)),
    Math.round(rgb[1] * alpha + bg[1] * (1 - alpha)),
    Math.round(rgb[2] * alpha + bg[2] * (1 - alpha)),
  ];
}

describe("design tokens and feedback-loop ratchets", () => {
  const css = readFileSync(stylesPath, "utf8");
  const defined = new Set<string>();
  const definedPrimitives = new Set<string>();
  for (const match of css.matchAll(/(--(?:token|rf)-[a-z0-9-]+)\s*:/g)) {
    defined.add(match[1]);
    if (match[1].startsWith("--rf-")) definedPrimitives.add(match[1]);
  }

  test("v5 chrome, media, capture, and marker semantic tokens exist in styles.css", () => {
    for (const name of [
      "--token-surface",
      "--token-surface-raised",
      "--token-surface-subtle",
      "--token-surface-hover",
      "--token-surface-active",
      "--token-hairline",
      "--token-hairline-strong",
      "--token-text-primary",
      "--token-text-secondary",
      "--token-text-tertiary",
      "--token-accent",
      "--token-accent-text",
      "--token-trim",
      "--token-trim-rail",
      "--token-trim-quiet",
      "--token-trim-dim",
      "--token-playhead",
      "--token-media-scrim",
      "--token-media-chip",
      "--token-media-text",
      "--token-media-text-secondary",
      "--token-media-text-tertiary",
      "--token-media-halo",
      "--token-media-playhead",
      "--token-media-rail",
      "--token-media-dim",
      "--token-media-hold",
      "--token-media-seam",
      "--token-media-edge",
      "--token-media-stage",
      "--token-media-glow",
      "--token-media-frost",
      "--token-media-control",
      "--token-media-control-hover",
      "--token-media-control-active",
      "--token-media-emphasis",
      "--token-media-emphasis-text",
      "--token-media-dock-bg",
      "--token-media-dock-border",
      "--token-media-ring-track",
      "--token-media-ring-fill",
      "--token-media-live",
      "--token-media-lookback",
      "--token-media-action",
      "--token-media-action-hover",
      "--token-media-action-text",
      "--token-media-alert",
      "--token-media-focus",
      "--token-marker-highlight",
      "--token-marker-chapter",
      "--token-marker-retry",
      "--token-marker-note",
      "--token-font-ui",
      "--token-font-code",
      "--token-ease",
    ]) {
      expect(defined.has(name), `missing ${name}`).toBe(true);
    }
  });

  test("every var(--token-*) and var(--rf-*) referenced in styles.css is defined", () => {
    const missing: string[] = [];
    for (const match of css.matchAll(/var\((--(?:token|rf)-[a-z0-9-]+)/g)) {
      if (!defined.has(match[1])) missing.push(match[1]);
    }
    expect(missing).toEqual([]);
  });

  test("light and system-light theme blocks stay in parity and never override media tokens", () => {
    const lightBlock = css.match(/\[data-theme="light"\]\s*\{([^}]+)\}/)?.[1];
    const systemLightBlock = css.match(/@media\s*\(prefers-color-scheme:\s*light\)\s*\{\s*\[data-theme="system"\]\s*\{([^}]+)\}/)?.[1];
    expect(lightBlock).toBeTruthy();
    expect(systemLightBlock).toBeTruthy();
    const lightTokens = parseBlockTokens(lightBlock!).sort();
    const systemTokens = parseBlockTokens(systemLightBlock!).sort();
    expect(systemTokens).toEqual(lightTokens);

    for (const match of css.matchAll(/\[data-theme="(?:light|system)"\][^{]*\{([^}]+)\}/g)) {
      for (const tok of parseBlockTokens(match[1])) {
        expect(tok.startsWith("--token-media-"), `media token must not vary by theme: ${tok}`).toBe(false);
      }
    }
  });

  test("on-media chip, dock, Save button, dark secondary text, and light chrome text satisfy WCAG AA contrast", () => {
    const chipMatch = css.match(/--token-media-chip:\s*rgb\((\d+)\s+(\d+)\s+(\d+)\s*\/\s*([\d.]+)\)/);
    expect(chipMatch).toBeTruthy();
    const chipOverWhite = blendOver(
      [Number(chipMatch![1]), Number(chipMatch![2]), Number(chipMatch![3])],
      Number(chipMatch![4]),
      [255, 255, 255],
    );
    expect(contrastRatio([255, 255, 255], chipOverWhite)).toBeGreaterThanOrEqual(4.5);

    const dockMatch = css.match(/--token-media-dock-bg:\s*rgb\((\d+)\s+(\d+)\s+(\d+)\s*\/\s*([\d.]+)\)/);
    expect(dockMatch).toBeTruthy();
    const dockOverWhite = blendOver(
      [Number(dockMatch![1]), Number(dockMatch![2]), Number(dockMatch![3])],
      Number(dockMatch![4]),
      [255, 255, 255],
    );
    expect(contrastRatio([255, 255, 255], dockOverWhite)).toBeGreaterThanOrEqual(4.5);

    const orangeHex = css.match(/--rf-orange-500:\s*(#[0-9a-fA-F]{6})/)?.[1];
    const inkHex = css.match(/--rf-ink-950:\s*(#[0-9a-fA-F]{6})/)?.[1];
    const secondaryHex = css.match(/--rf-gray-400:\s*(#[0-9a-fA-F]{6})/)?.[1];
    const lightSurfaceHex = css.match(/--rf-paper-50:\s*(#[0-9a-fA-F]{6})/)?.[1];
    const lightInkHex = css.match(/--rf-ink-text:\s*(#[0-9a-fA-F]{6})/)?.[1];
    const lightSecondaryHex = css.match(/--rf-gray-600:\s*(#[0-9a-fA-F]{6})/)?.[1];
    expect(orangeHex && inkHex && secondaryHex && lightSurfaceHex && lightInkHex && lightSecondaryHex).toBeTruthy();
    expect(contrastRatio(hexToRgb(inkHex!), hexToRgb(orangeHex!))).toBeGreaterThanOrEqual(4.5);
    expect(contrastRatio(hexToRgb(secondaryHex!), hexToRgb(inkHex!))).toBeGreaterThanOrEqual(4.5);
    expect(contrastRatio(hexToRgb(lightInkHex!), hexToRgb(lightSurfaceHex!))).toBeGreaterThanOrEqual(4.5);
    expect(contrastRatio(hexToRgb(lightSecondaryHex!), hexToRgb(lightSurfaceHex!))).toBeGreaterThanOrEqual(4.5);
  });

  test("library, delay, all fixtures, and delayFilmstrip pass strict zero-violation scans", () => {
    const libraryFiles = walkFiles(libraryDir);
    const delayFiles = walkFiles(delayDir);
    const fixtureFiles = walkFiles(fixturesDir);
    expect(libraryFiles.length).toBeGreaterThanOrEqual(7);
    expect(delayFiles.length).toBeGreaterThanOrEqual(6);
    expect(fixtureFiles.length).toBeGreaterThanOrEqual(4);
    expect(existsSync(delayFilmstripPath)).toBe(true);

    const libNames = libraryFiles.map(f => basename(f));
    for (const req of ["LibraryGallery.tsx", "LibraryPlayer.tsx", "LibraryTrimBar.tsx", "LibraryMetaEditor.tsx"]) {
      expect(libNames).toContain(req);
    }
    const delayNames = delayFiles.map(f => basename(f));
    for (const req of ["DelayStage.tsx", "CameraSetup.tsx", "LookBackOverlay.tsx", "SaveControl.tsx", "DelayCanvasPlayer.tsx", "DivingForgeSetupDrawer.tsx"]) {
      expect(delayNames).toContain(req);
    }

    const targets = [
      ...libraryFiles.map(file => ({ file, checkRawUtilities: true, checkInlineStyle: true })),
      ...delayFiles.map(file => ({ file, checkRawUtilities: true, checkInlineStyle: true })),
      ...fixtureFiles.map(file => ({ file, checkRawUtilities: true, checkInlineStyle: true })),
      { file: issueCaptureSheetPath, checkRawUtilities: true, checkInlineStyle: true },
      { file: updateSettingsPath, checkRawUtilities: true, checkInlineStyle: true },
      { file: updateSheetPath, checkRawUtilities: true, checkInlineStyle: true },
      { file: remoteShareSettingsPath, checkRawUtilities: true, checkInlineStyle: true },
      { file: remoteShareSheetPath, checkRawUtilities: true, checkInlineStyle: true },
      { file: delayFilmstripPath, checkRawUtilities: false, checkInlineStyle: false },
    ];

    for (const { file, checkRawUtilities, checkInlineStyle } of targets) {
      const rel = relative(repoRoot, file).replace(/\\/g, "/");
      const content = readFileSync(file, "utf8");
      const rawHex = content.match(RAW_HEX) ?? [];
      expect(rawHex, `raw hex in ${rel}`).toEqual([]);
      const primitives = content.match(/--rf-[a-z0-9-]+/g) ?? [];
      expect(primitives, `primitive token in ${rel}`).toEqual([]);
      const missingTokens: string[] = [];
      for (const match of content.matchAll(/--token-[a-z0-9-]+/g)) {
        if (!defined.has(match[0])) missingTokens.push(match[0]);
      }
      expect(missingTokens, `undefined token in ${rel}`).toEqual([]);
      if (checkRawUtilities) {
        const rawUtils = content.match(RAW_TAILWIND_COLOR) ?? [];
        expect(rawUtils, `raw Tailwind color utility in ${rel}`).toEqual([]);
      }
      if (checkInlineStyle) {
        expect(/<style\b/i.test(content), `inline <style> tag in ${rel}`).toBe(false);
      }
      expect(/[\u00b7\u2022\u2219]/.test(content), `middle dot in ${rel}`).toBe(false);
      expect(content.includes("\u2014"), `em dash in ${rel}`).toBe(false);
    }
  });

  test("all Studio components obey global invariants and AST high-water-mark ratchets", () => {
    const allComponentFiles = walkFiles(componentsDir);
    expect(allComponentFiles.length).toBeGreaterThanOrEqual(70);

    const seenBudgetKeys = new Set<string>();
    const violations: string[] = [];

    for (const file of allComponentFiles) {
      const rel = relative(repoRoot, file).replace(/\\/g, "/");
      const raw = readFileSync(file, "utf8");

      // Global zero-violation invariants across every component in Studio, Replay, and Diving Forge
      const tier1Primitives = (raw.match(/--rf-[a-z0-9-]+/g) ?? []).filter(name => definedPrimitives.has(name));
      if (tier1Primitives.length > 0) {
        violations.push(`${rel}: Tier-1 primitive reference(s) ${tier1Primitives.join(", ")}`);
      }
      const undefinedTokens = [...raw.matchAll(/--token-[a-z0-9-]+/g)]
        .map(m => m[0])
        .filter(tok => !defined.has(tok));
      if (undefinedTokens.length > 0) {
        violations.push(`${rel}: undefined semantic token(s) ${undefinedTokens.join(", ")}`);
      }
      if (/<style\b/i.test(raw)) {
        violations.push(`${rel}: inline <style> tag is forbidden`);
      }

      if (rel.startsWith("src/components/library/") || rel.startsWith("src/components/delay/")) {
        continue;
      }

      const code = stripCommentsAst(raw, rel);
      const actual: Required<LegacyBudget> = {
        hex: (code.match(RAW_HEX) ?? []).length,
        rawTw: (code.match(RAW_TAILWIND_COLOR) ?? []).length,
        midDot: (code.match(/[\u00b7\u2022\u2219]/g) ?? []).length,
        emDash: (code.match(/\u2014/g) ?? []).length,
      };
      const budget = LEGACY_VIOLATION_BUDGETS[rel] ?? {};
      if (rel in LEGACY_VIOLATION_BUDGETS) seenBudgetKeys.add(rel);

      for (const metric of ["hex", "rawTw", "midDot", "emDash"] as const) {
        const cap = budget[metric] ?? 0;
        if (actual[metric] > cap) {
          violations.push(`${rel}: ${metric} regressed (${actual[metric]} > budget ${cap})`);
        } else if (actual[metric] < cap) {
          violations.push(`${rel}: ${metric} improved (${actual[metric]} < budget ${cap}); lower LEGACY_VIOLATION_BUDGETS`);
        }
      }
    }

    for (const key of Object.keys(LEGACY_VIOLATION_BUDGETS)) {
      if (!seenBudgetKeys.has(key)) {
        violations.push(`LEGACY_VIOLATION_BUDGETS has stale entry for missing file: ${key}`);
      }
    }

    expect(violations).toEqual([]);
  });
});
