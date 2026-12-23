#!/usr/bin/env bun
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { basename, join, relative } from "node:path";
import type { RfbugBundleFiles, RfbugLocalArchive } from "../src/lib/flightRecorder";
import {
  analyzeRfbugBundle,
  parseRfbugFiles,
  REQUIRED_BUNDLE_FILES,
  type RfbugAnalysisReport,
} from "../src/lib/rfbugAnalysis";

function walkRelativeFiles(rootDir: string, currentDir = rootDir): string[] {
  const out: string[] = [];
  for (const entry of readdirSync(currentDir)) {
    const full = join(currentDir, entry);
    const stat = statSync(full);
    if (stat.isDirectory()) {
      out.push(...walkRelativeFiles(rootDir, full));
    } else {
      out.push(relative(rootDir, full).replace(/\\/g, "/"));
    }
  }
  return out;
}

export function loadRfbugFromPath(targetPath: string): {
  bundleName: string;
  files: Partial<RfbugBundleFiles>;
  missingFiles: string[];
  extraFiles: string[];
} {
  const stat = statSync(targetPath);
  if (stat.isDirectory()) {
    const allowed = new Set<string>(REQUIRED_BUNDLE_FILES);
    const allFiles = walkRelativeFiles(targetPath);
    const present = new Set(allFiles);
    const missingFiles = REQUIRED_BUNDLE_FILES.filter(f => !present.has(f));
    const extraFiles = allFiles.filter(f => !allowed.has(f));
    const files: Partial<RfbugBundleFiles> = {};
    for (const rel of REQUIRED_BUNDLE_FILES) {
      const full = join(targetPath, rel);
      if (existsSync(full)) files[rel] = readFileSync(full, "utf8");
    }
    return {
      bundleName: basename(targetPath),
      files,
      missingFiles,
      extraFiles,
    };
  }

  const parsed = JSON.parse(readFileSync(targetPath, "utf8")) as Partial<RfbugLocalArchive>;
  if (!parsed.files || typeof parsed.files !== "object") {
    throw new Error(`Not a valid .rfbug.json archive: ${targetPath}`);
  }
  const allowed = new Set<string>(REQUIRED_BUNDLE_FILES);
  const rawFiles = parsed.files as unknown as Record<string, unknown>;
  const missingFiles = REQUIRED_BUNDLE_FILES.filter(f => typeof rawFiles[f] !== "string");
  const extraFiles = Object.keys(rawFiles).filter(k => !allowed.has(k));
  return {
    bundleName: parsed.bundle_name ?? basename(targetPath),
    files: parsed.files as Partial<RfbugBundleFiles>,
    missingFiles,
    extraFiles,
  };
}

export function formatOffsetSeconds(nodeUs: number, minNodeUs: number): string {
  const sec = Math.max(0, (nodeUs - minNodeUs) / 1_000_000);
  return `+${sec.toFixed(2)}s`;
}

export function formatRfbugReport(report: RfbugAnalysisReport): string {
  const lines: string[] = [];
  lines.push(`RetakeForge .rfbug Inspector`);
  lines.push(`Bundle: ${report.bundleName}`);
  lines.push(
    `Summary: launcher=${report.launcher}, day=${report.capturedDay}, window=${report.windowMs}ms, events=${report.counts.totalEvents} (rust=${report.counts.rustEvents}, fe=${report.counts.feEvents}, rects=${report.counts.feRects}, skeleton=${report.counts.skeletonNodes})`,
  );
  if (report.symptoms.length > 0) {
    lines.push(`Symptoms: ${report.symptoms.join(", ")}`);
  }
  const dropEntries = Object.entries(report.droppedByCategory);
  if (dropEntries.length > 0) {
    lines.push(`Dropped by category: ${dropEntries.map(([k, v]) => `${k}=${v}`).join(", ")}`);
  }

  lines.push(
    report.privacyFindings.length === 0
      ? `Privacy check: PASS (C0 only, 0 personal files, 0 video frames, 0 audio samples, 0 leaks)`
      : `Privacy check: FAIL (${report.privacyFindings.length} finding(s))`,
  );
  for (const pf of report.privacyFindings) {
    lines.push(`  [privacy] ${pf.file}: ${pf.rule} at ${pf.location}`);
  }

  lines.push(`Layout shifts (>2px): ${report.layoutShifts.length}`);
  for (const shift of report.layoutShifts.slice(0, 20)) {
    lines.push(
      `  [${formatOffsetSeconds(shift.node_us, report.minNodeUs)}] ${shift.target}: dx=${shift.dx}px, dy=${shift.dy}px, dw=${shift.dw}px, dh=${shift.dh}px (${shift.before.x},${shift.before.y} ${shift.before.w}x${shift.before.h} -> ${shift.after.x},${shift.after.y} ${shift.after.w}x${shift.after.h})`,
    );
  }

  lines.push(`Ruler / wall jolts: ${report.rulerJolts.length}`);
  for (const jolt of report.rulerJolts.slice(0, 20)) {
    lines.push(
      `  [${formatOffsetSeconds(jolt.node_us, report.minNodeUs)}] ${jolt.subtype}: delta=${jolt.deltaMs}ms, wall_px_delta=${jolt.wallPxDelta}px, wall_ms=${jolt.wallMs}, cursor_ms=${jolt.cursorMs}`,
    );
  }

  lines.push(`Backend anomalies: ${report.backendAnomalies.length}`);
  for (const b of report.backendAnomalies.slice(0, 20)) {
    lines.push(
      `  [${formatOffsetSeconds(b.node_us, report.minNodeUs)}] ${b.category} ${b.eventKind} (${b.outcome}) metric_a=${b.metricA}`,
    );
  }

  return lines.join("\n");
}

if (import.meta.main) {
  const args = process.argv.slice(2);
  const asJson = args.includes("--json");
  const strictPrivacy = args.includes("--strict-privacy");
  const target = args.find(a => !a.startsWith("--"));

  if (!target) {
    console.error("Usage: bun run rfbug:inspect <bundle-dir-or-rfbug-json> [--json] [--strict-privacy]");
    process.exit(1);
  }

  const loaded = loadRfbugFromPath(target);
  const parsed = parseRfbugFiles(loaded.bundleName, loaded.files, loaded.extraFiles, loaded.missingFiles);
  const report = analyzeRfbugBundle(parsed);

  if (asJson) {
    console.log(JSON.stringify(report, null, 2));
  } else {
    console.log(formatRfbugReport(report));
  }

  if (strictPrivacy && report.privacyFindings.length > 0) {
    process.exit(2);
  }
}
