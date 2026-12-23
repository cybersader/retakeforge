import {
  SYMPTOM_CHIPS,
  WATCH_TARGETS,
  type DomSkeletonPayload,
  type FeEventRecord,
  type FeRectRecord,
  type SymptomTag,
  type WatchTarget,
} from "../ipc/diag";
import { buildLocalRfbugBundle, type RfbugBundleFiles, type RfbugLocalArchive } from "./flightRecorder";

export const REQUIRED_BUNDLE_FILES: readonly (keyof RfbugBundleFiles)[] = [
  "manifest.json",
  "consent.json",
  "timeline/rust.ndjson",
  "timeline/fe.ndjson",
  "timeline/fe_rects.ndjson",
  "dom/skeleton.json",
];

const ALLOWED_LAUNCHERS = new Set(["studio", "replay", "browser_sandbox"]);
const ALLOWED_PLATFORMS = new Set(["linux", "windows", "macos", "other", "browser"]);
const ALLOWED_ARCHS = new Set(["x86_64", "aarch64", "other", "web"]);
const ALLOWED_LANES = new Set(["sticky", "stream"]);
const ALLOWED_SYMPTOMS = new Set<string>(SYMPTOM_CHIPS.map(c => c.id));
const ALLOWED_TARGETS = new Set<string>(WATCH_TARGETS);
const ALLOWED_ROLES = new Set([
  "region",
  "group",
  "button",
  "slider",
  "canvas",
  "status",
  "dialog",
  "alert",
  "main",
  "aside",
  "header",
  "other",
]);
const ALLOWED_RUST_CATEGORIES = new Set([
  "rs/gop",
  "rs/delay",
  "rs/save",
  "rs/display",
  "ipc/delay",
  "state/transition",
  "ui/action",
  "frame/strip",
  "layout/rect",
  "input/pointer",
  "diag/meta",
]);
const ALLOWED_FE_CATEGORIES = new Set([
  "rs_gop",
  "rs_delay",
  "rs_save",
  "rs_display",
  "ipc_delay",
  "state_transition",
  "ui_action",
  "frame_strip",
  "layout_rect",
  "input_pointer",
  "diag_meta",
]);
const ALLOWED_RUST_KINDS = new Set([
  "gop_pushed",
  "gop_dropped",
  "gop_lag",
  "stream_started",
  "stream_stopped",
  "delay_tick",
  "delay_underrun",
  "delay_resync",
  "delay_mode_changed",
  "save_requested",
  "save_committed",
  "save_retry",
  "save_failed",
  "display_verified_desk",
  "display_mirrored",
  "display_revoked",
  "ipc_step",
  "ipc_rejected",
  "pressure_shed",
  "freeze_taken",
  "bundle_exported",
  "panic_recorded",
]);
const ALLOWED_FE_KINDS = new Set([
  "strip_frame",
  "wall_observe",
  "pointer_down",
  "pointer_move",
  "pointer_up",
  "wheel_scrub",
  "key_action",
  "ui_click",
  "mode_transition",
  "status_transition",
  "ipc_request",
  "ipc_reply",
  "ipc_error",
  "clock_sync",
  "surface_change",
  "sheet_opened",
  "sheet_revoked",
]);
const ALLOWED_OUTCOMES = new Set(["ok", "warn", "rejected", "error", "shed"]);
const ALLOWED_ENTITY_DOMAINS = new Set(["session", "take", "reader", "source"]);

const MANIFEST_KEYS = new Set([
  "schema_version",
  "format",
  "app_version",
  "launcher",
  "platform",
  "arch",
  "captured_day",
  "captured_node_us",
  "window_ms",
  "clock_sync",
  "counts",
  "bytes",
  "dropped_by_category",
  "stream_shed_active",
  "hmac_domain_version",
  "personal_files",
  "video_frames",
  "audio_samples",
  "screenshots",
  "symptoms",
]);

const CONSENT_KEYS = new Set([
  "tier",
  "local_only",
  "release_granted",
  "included_classes",
  "excluded_classes",
  "raw_logs_excluded",
  "media_excluded",
  "symptoms",
]);

const RUST_EVENT_KEYS = new Set([
  "node_us",
  "lane",
  "category",
  "kind",
  "outcome",
  "entity_domain",
  "entity_hmac",
  "metric_a",
  "metric_b",
  "metric_c",
  "flags",
]);

const FE_EVENT_KEYS = new Set(["node_us", "lane", "category", "kind", "a", "b", "c", "d", "flags"]);
const FE_RECT_KEYS = new Set([
  "node_us",
  "target",
  "x",
  "y",
  "w",
  "h",
  "dx",
  "dy",
  "dpr_x100",
  "visible",
  "inert",
  "shifted",
]);
const SKELETON_KEYS = new Set(["viewport_w", "viewport_h", "dpr_x100", "captured_node_us", "nodes"]);
const SKELETON_NODE_KEYS = new Set(["target", "role", "x", "y", "w", "h", "visible", "inert", "clipped"]);
const CLOCK_SYNC_KEYS = new Set(["mode", "offset_us", "min_rtt_us", "sample_count"]);
const ALLOWED_CLOCK_MODES = new Set(["tauri_min_rtt", "browser_local"]);
const COUNTS_KEYS = new Set([
  "rust_events",
  "rust_sticky",
  "rust_stream",
  "fe_events",
  "fe_rects",
  "skeleton_nodes",
  "total_events",
]);
const BYTES_KEYS = new Set([
  "rust_ndjson",
  "fe_ndjson",
  "fe_rects_ndjson",
  "skeleton_json",
  "consent_json",
  "total_bytes",
]);

export interface RustDiagEvent {
  node_us: number;
  lane: "sticky" | "stream";
  category: string;
  kind: string;
  outcome: string;
  entity_domain?: string;
  entity_hmac?: string;
  metric_a: number;
  metric_b: number;
  metric_c: number;
  flags: number;
}

export interface ParsedRfbugBundle {
  bundleName: string;
  manifest: Record<string, unknown>;
  consent: Record<string, unknown>;
  rustEvents: RustDiagEvent[];
  feEvents: FeEventRecord[];
  feRects: FeRectRecord[];
  skeleton: DomSkeletonPayload;
  rawFiles: RfbugBundleFiles;
  missingFiles: string[];
  extraFiles: string[];
  parseErrors: { file: string; rule: string }[];
  rawSkeleton: unknown;
}

export interface LayoutShiftFinding {
  kind: "layout_shift";
  node_us: number;
  target: WatchTarget;
  dx: number;
  dy: number;
  dw: number;
  dh: number;
  magnitudePx: number;
  before: { x: number; y: number; w: number; h: number };
  after: { x: number; y: number; w: number; h: number };
}

export interface RulerJoltFinding {
  kind: "ruler_jolt";
  node_us: number;
  subtype: "backward_step" | "forward_leap" | "sawtooth_run";
  deltaMs: number;
  wallPxDelta: number;
  wallMs: number;
  cursorMs: number;
}

export interface BackendAnomalyFinding {
  kind: "backend_anomaly";
  node_us: number;
  category: string;
  eventKind: string;
  outcome: string;
  metricA: number;
}

export interface PrivacyLeakFinding {
  file: string;
  rule: string;
  location: string;
}

export interface RfbugAnalysisReport {
  bundleName: string;
  launcher: string;
  capturedDay: string;
  windowMs: number;
  minNodeUs: number;
  maxNodeUs: number;
  counts: {
    rustEvents: number;
    feEvents: number;
    feRects: number;
    skeletonNodes: number;
    totalEvents: number;
  };
  droppedByCategory: Record<string, number>;
  symptoms: SymptomTag[];
  layoutShifts: LayoutShiftFinding[];
  rulerJolts: RulerJoltFinding[];
  backendAnomalies: BackendAnomalyFinding[];
  privacyFindings: PrivacyLeakFinding[];
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isFiniteNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

function parseJsonSafe(raw: string, file: string, errors: { file: string; rule: string }[]): unknown {
  if (!raw.trim()) {
    errors.push({ file, rule: "missing_or_empty_file" });
    return null;
  }
  try {
    return JSON.parse(raw);
  } catch {
    errors.push({ file, rule: "invalid_json" });
    return null;
  }
}

function parseNdjsonSafe(raw: string, file: string, errors: { file: string; rule: string }[]): unknown[] {
  const out: unknown[] = [];
  const lines = raw.split(/\r?\n/);
  for (let i = 0; i < lines.length; i++) {
    const trimmed = lines[i].trim();
    if (!trimmed) continue;
    try {
      const value = JSON.parse(trimmed);
      if (!isPlainObject(value)) {
        errors.push({ file, rule: `non_object_ndjson_line_${i + 1}` });
      }
      out.push(value);
    } catch {
      errors.push({ file, rule: `invalid_ndjson_line_${i + 1}` });
    }
  }
  return out;
}

export function parseRfbugFiles(
  bundleName: string,
  files: Partial<RfbugBundleFiles>,
  extraFiles: string[] = [],
  missingFilesInput: string[] = [],
): ParsedRfbugBundle {
  const missingFiles = [...missingFilesInput];
  for (const req of REQUIRED_BUNDLE_FILES) {
    if (files[req] === undefined && !missingFiles.includes(req)) {
      missingFiles.push(req);
    }
  }
  const normalizedFiles: RfbugBundleFiles = {
    "manifest.json": files["manifest.json"] ?? "",
    "consent.json": files["consent.json"] ?? "",
    "timeline/rust.ndjson": files["timeline/rust.ndjson"] ?? "",
    "timeline/fe.ndjson": files["timeline/fe.ndjson"] ?? "",
    "timeline/fe_rects.ndjson": files["timeline/fe_rects.ndjson"] ?? "",
    "dom/skeleton.json": files["dom/skeleton.json"] ?? "",
  };

  const parseErrors: { file: string; rule: string }[] = [];
  const manifestRaw = parseJsonSafe(normalizedFiles["manifest.json"], "manifest.json", parseErrors);
  const consentRaw = parseJsonSafe(normalizedFiles["consent.json"], "consent.json", parseErrors);
  const skeletonRaw = parseJsonSafe(normalizedFiles["dom/skeleton.json"], "dom/skeleton.json", parseErrors);
  const rustRaw = parseNdjsonSafe(normalizedFiles["timeline/rust.ndjson"], "timeline/rust.ndjson", parseErrors);
  const feRaw = parseNdjsonSafe(normalizedFiles["timeline/fe.ndjson"], "timeline/fe.ndjson", parseErrors);
  const rectRaw = parseNdjsonSafe(normalizedFiles["timeline/fe_rects.ndjson"], "timeline/fe_rects.ndjson", parseErrors);

  const manifest = isPlainObject(manifestRaw) ? manifestRaw : {};
  const consent = isPlainObject(consentRaw) ? consentRaw : {};
  const skeleton: DomSkeletonPayload =
    isPlainObject(skeletonRaw) && Array.isArray(skeletonRaw.nodes)
      ? (skeletonRaw as unknown as DomSkeletonPayload)
      : { viewport_w: 0, viewport_h: 0, dpr_x100: 100, captured_node_us: 0, nodes: [] };

  return {
    bundleName,
    manifest,
    consent,
    rustEvents: rustRaw.filter(isPlainObject) as unknown as RustDiagEvent[],
    feEvents: feRaw.filter(isPlainObject) as unknown as FeEventRecord[],
    feRects: rectRaw.filter(isPlainObject) as unknown as FeRectRecord[],
    skeleton,
    rawFiles: normalizedFiles,
    missingFiles,
    extraFiles,
    parseErrors,
    rawSkeleton: skeletonRaw,
  };
}

export function detectLayoutShifts(rects: readonly FeRectRecord[], thresholdPx = 2): LayoutShiftFinding[] {
  const sorted = [...rects].sort((a, b) => a.node_us - b.node_us);
  const lastByTarget = new Map<WatchTarget, FeRectRecord>();
  const findings: LayoutShiftFinding[] = [];

  for (const r of sorted) {
    const prev = lastByTarget.get(r.target);
    lastByTarget.set(r.target, r);
    if (!r.visible) continue;

    if (!prev) {
      if (r.shifted) {
        const mag = Math.max(Math.abs(r.dx), Math.abs(r.dy));
        if (mag > thresholdPx) {
          findings.push({
            kind: "layout_shift",
            node_us: r.node_us,
            target: r.target,
            dx: r.dx,
            dy: r.dy,
            dw: 0,
            dh: 0,
            magnitudePx: Math.round(mag * 10) / 10,
            before: { x: Math.round((r.x - r.dx) * 10) / 10, y: Math.round((r.y - r.dy) * 10) / 10, w: r.w, h: r.h },
            after: { x: r.x, y: r.y, w: r.w, h: r.h },
          });
        }
      }
      continue;
    }

    if (!prev.visible) continue;
    const dx = Math.round((r.x - prev.x) * 10) / 10;
    const dy = Math.round((r.y - prev.y) * 10) / 10;
    const dw = Math.round((r.w - prev.w) * 10) / 10;
    const dh = Math.round((r.h - prev.h) * 10) / 10;
    const magnitudePx = Math.max(Math.abs(dx), Math.abs(dy), Math.abs(dw), Math.abs(dh));
    if (magnitudePx > thresholdPx) {
      findings.push({
        kind: "layout_shift",
        node_us: r.node_us,
        target: r.target,
        dx,
        dy,
        dw,
        dh,
        magnitudePx,
        before: { x: prev.x, y: prev.y, w: prev.w, h: prev.h },
        after: { x: r.x, y: r.y, w: r.w, h: r.h },
      });
    }
  }
  return findings;
}

export function detectRulerJolts(feEvents: readonly FeEventRecord[]): RulerJoltFinding[] {
  const strips = feEvents
    .filter(e => e.kind === "strip_frame")
    .sort((a, b) => a.node_us - b.node_us);
  const findings: RulerJoltFinding[] = [];
  let prev: FeEventRecord | undefined;
  let lastSign = 0;
  let reversals = 0;

  for (const ev of strips) {
    if (prev) {
      const wallDeltaMs = Math.round((ev.a - prev.a) * 10) / 10;
      const wallPxDelta = Math.round((ev.d - prev.d) * 10) / 10;
      const dtMs = Math.max(1, (ev.node_us - prev.node_us) / 1000);
      const expectedMaxMs = Math.max(250, dtMs * 2.5);

      if (wallDeltaMs < -1) {
        findings.push({
          kind: "ruler_jolt",
          node_us: ev.node_us,
          subtype: "backward_step",
          deltaMs: wallDeltaMs,
          wallPxDelta,
          wallMs: ev.a,
          cursorMs: ev.b,
        });
      } else if (wallDeltaMs > expectedMaxMs) {
        findings.push({
          kind: "ruler_jolt",
          node_us: ev.node_us,
          subtype: "forward_leap",
          deltaMs: wallDeltaMs,
          wallPxDelta,
          wallMs: ev.a,
          cursorMs: ev.b,
        });
      }

      const agePrev = prev.a - prev.b;
      const ageNow = ev.a - ev.b;
      const ageDiff = ageNow - agePrev;
      const sign = Math.abs(ageDiff) > 25 ? Math.sign(ageDiff) : 0;
      if (sign !== 0) {
        if (lastSign !== 0 && sign !== lastSign) {
          reversals += 1;
          if (reversals >= 2) {
            findings.push({
              kind: "ruler_jolt",
              node_us: ev.node_us,
              subtype: "sawtooth_run",
              deltaMs: Math.round(ageDiff * 10) / 10,
              wallPxDelta,
              wallMs: ev.a,
              cursorMs: ev.b,
            });
          }
        } else {
          reversals = 0;
        }
        lastSign = sign;
      }
    }
    prev = ev;
  }
  return findings;
}

function checkUnknownKeys(
  obj: Record<string, unknown>,
  allowed: ReadonlySet<string>,
  file: string,
  location: string,
  findings: PrivacyLeakFinding[],
) {
  for (const key of Object.keys(obj)) {
    if (!allowed.has(key)) {
      findings.push({ file, rule: "unknown_field", location: `${location}.${key}` });
    }
  }
}

function scanDecodedStrings(value: unknown, file: string, location: string, findings: PrivacyLeakFinding[]) {
  const patterns: { rule: string; re: RegExp }[] = [
    { rule: "unix_home_path", re: /\/(?:home|Users)\/[A-Za-z0-9._-]+/ },
    { rule: "windows_user_path", re: /[A-Za-z]:\\Users\\[^\s"']+/ },
    { rule: "ipv4_address", re: /\b(?:\d{1,3}\.){3}\d{1,3}\b/ },
    { rule: "email_address", re: /[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/ },
    { rule: "forbidden_media_data_uri", re: /data:(?:image|video|audio)\//i },
  ];

  if (typeof value === "string") {
    for (const { rule, re } of patterns) {
      if (re.test(value)) {
        findings.push({ file, rule, location });
      }
    }
    return;
  }
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i++) {
      scanDecodedStrings(value[i], file, `${location}[${i}]`, findings);
    }
    return;
  }
  if (isPlainObject(value)) {
    for (const [k, v] of Object.entries(value)) {
      scanDecodedStrings(v, file, `${location}.${k}`, findings);
    }
  }
}

export function scanBundleForPrivacyLeaks(bundle: ParsedRfbugBundle): PrivacyLeakFinding[] {
  const findings: PrivacyLeakFinding[] = [];

  for (const missing of bundle.missingFiles) {
    findings.push({ file: missing, rule: "missing_required_file", location: "bundle_root" });
  }
  for (const extra of bundle.extraFiles) {
    findings.push({ file: extra, rule: "unexpected_extra_file", location: "bundle_root" });
  }
  for (const err of bundle.parseErrors) {
    findings.push({ file: err.file, rule: err.rule, location: "parse" });
  }

  // Strict manifest validation.
  const m = bundle.manifest;
  checkUnknownKeys(m, MANIFEST_KEYS, "manifest.json", "manifest", findings);
  if (m.schema_version !== 1) findings.push({ file: "manifest.json", rule: "invalid_schema_version", location: "manifest.schema_version" });
  if (m.format !== "retakeforge.rfbug.v1") findings.push({ file: "manifest.json", rule: "invalid_format", location: "manifest.format" });
  if (typeof m.app_version !== "string" || !/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(m.app_version)) {
    findings.push({ file: "manifest.json", rule: "invalid_app_version", location: "manifest.app_version" });
  }
  if (!ALLOWED_LAUNCHERS.has(String(m.launcher))) findings.push({ file: "manifest.json", rule: "invalid_launcher", location: "manifest.launcher" });
  if (!ALLOWED_PLATFORMS.has(String(m.platform))) findings.push({ file: "manifest.json", rule: "invalid_platform", location: "manifest.platform" });
  if (!ALLOWED_ARCHS.has(String(m.arch))) findings.push({ file: "manifest.json", rule: "invalid_arch", location: "manifest.arch" });
  if (typeof m.captured_day !== "string" || !/^\d{4}-\d{2}-\d{2}$/.test(m.captured_day)) {
    findings.push({ file: "manifest.json", rule: "invalid_captured_day_granularity", location: "manifest.captured_day" });
  }
  if (m.personal_files !== 0) findings.push({ file: "manifest.json", rule: "personal_files_nonzero", location: "manifest.personal_files" });
  if (m.video_frames !== 0) findings.push({ file: "manifest.json", rule: "video_frames_nonzero", location: "manifest.video_frames" });
  if (m.audio_samples !== 0) findings.push({ file: "manifest.json", rule: "audio_samples_nonzero", location: "manifest.audio_samples" });
  if (m.screenshots !== 0) findings.push({ file: "manifest.json", rule: "screenshots_nonzero", location: "manifest.screenshots" });
  if (!Array.isArray(m.symptoms) || m.symptoms.some(s => !ALLOWED_SYMPTOMS.has(String(s)))) {
    findings.push({ file: "manifest.json", rule: "invalid_symptom_enum", location: "manifest.symptoms" });
  }
  if (isPlainObject(m.clock_sync)) {
    checkUnknownKeys(m.clock_sync, CLOCK_SYNC_KEYS, "manifest.json", "manifest.clock_sync", findings);
    if (!ALLOWED_CLOCK_MODES.has(String(m.clock_sync.mode))) {
      findings.push({ file: "manifest.json", rule: "invalid_clock_sync_mode", location: "manifest.clock_sync.mode" });
    }
    if (
      !isFiniteNumber(m.clock_sync.offset_us) ||
      !isFiniteNumber(m.clock_sync.min_rtt_us) ||
      !isFiniteNumber(m.clock_sync.sample_count)
    ) {
      findings.push({ file: "manifest.json", rule: "invalid_clock_sync_numbers", location: "manifest.clock_sync" });
    }
  } else {
    findings.push({ file: "manifest.json", rule: "missing_clock_sync", location: "manifest.clock_sync" });
  }
  if (isPlainObject(m.counts)) {
    checkUnknownKeys(m.counts, COUNTS_KEYS, "manifest.json", "manifest.counts", findings);
    for (const [k, v] of Object.entries(m.counts)) {
      if (!isFiniteNumber(v) || v < 0) {
        findings.push({ file: "manifest.json", rule: "invalid_count_value", location: `manifest.counts.${k}` });
      }
    }
  }
  if (isPlainObject(m.bytes)) {
    checkUnknownKeys(m.bytes, BYTES_KEYS, "manifest.json", "manifest.bytes", findings);
    for (const [k, v] of Object.entries(m.bytes)) {
      if (!isFiniteNumber(v) || v < 0) {
        findings.push({ file: "manifest.json", rule: "invalid_bytes_value", location: `manifest.bytes.${k}` });
      }
    }
  }
  if (isPlainObject(m.dropped_by_category)) {
    for (const [cat, val] of Object.entries(m.dropped_by_category)) {
      if (!ALLOWED_RUST_CATEGORIES.has(cat) || !isFiniteNumber(val) || val < 0) {
        findings.push({ file: "manifest.json", rule: "invalid_dropped_category", location: "manifest.dropped_by_category" });
      }
    }
  }
  scanDecodedStrings(m, "manifest.json", "manifest", findings);

  // Strict consent validation.
  const c = bundle.consent;
  checkUnknownKeys(c, CONSENT_KEYS, "consent.json", "consent", findings);
  if (c.tier !== 2) findings.push({ file: "consent.json", rule: "invalid_tier", location: "consent.tier" });
  if (c.local_only !== true) findings.push({ file: "consent.json", rule: "must_be_local_only", location: "consent.local_only" });
  if (c.release_granted !== false) findings.push({ file: "consent.json", rule: "release_must_be_false", location: "consent.release_granted" });
  if (c.raw_logs_excluded !== true) findings.push({ file: "consent.json", rule: "raw_logs_must_be_excluded", location: "consent.raw_logs_excluded" });
  if (c.media_excluded !== true) findings.push({ file: "consent.json", rule: "media_must_be_excluded", location: "consent.media_excluded" });
  if (!Array.isArray(c.included_classes) || c.included_classes.length !== 1 || c.included_classes[0] !== "C0") {
    findings.push({ file: "consent.json", rule: "included_classes_must_be_c0_only", location: "consent.included_classes" });
  }
  if (!Array.isArray(c.symptoms) || c.symptoms.some(s => !ALLOWED_SYMPTOMS.has(String(s)))) {
    findings.push({ file: "consent.json", rule: "invalid_symptom_enum", location: "consent.symptoms" });
  }
  scanDecodedStrings(c, "consent.json", "consent", findings);

  // Strict timeline/rust.ndjson validation.
  bundle.rustEvents.forEach((ev, i) => {
    const rec = ev as unknown as Record<string, unknown>;
    const loc = `rust[${i}]`;
    checkUnknownKeys(rec, RUST_EVENT_KEYS, "timeline/rust.ndjson", loc, findings);
    if (!isFiniteNumber(rec.node_us) || !ALLOWED_LANES.has(String(rec.lane))) {
      findings.push({ file: "timeline/rust.ndjson", rule: "invalid_rust_event_header", location: loc });
    }
    if (!ALLOWED_RUST_CATEGORIES.has(String(rec.category)) || !ALLOWED_RUST_KINDS.has(String(rec.kind))) {
      findings.push({ file: "timeline/rust.ndjson", rule: "invalid_rust_event_enum", location: loc });
    }
    if (!ALLOWED_OUTCOMES.has(String(rec.outcome))) {
      findings.push({ file: "timeline/rust.ndjson", rule: "invalid_rust_outcome", location: loc });
    }
    if (rec.entity_domain !== undefined && !ALLOWED_ENTITY_DOMAINS.has(String(rec.entity_domain))) {
      findings.push({ file: "timeline/rust.ndjson", rule: "invalid_entity_domain", location: loc });
    }
    if (rec.entity_hmac !== undefined && (typeof rec.entity_hmac !== "string" || !/^[0-9a-f]{24}$/.test(rec.entity_hmac))) {
      findings.push({ file: "timeline/rust.ndjson", rule: "invalid_entity_hmac", location: loc });
    }
    if (!isFiniteNumber(rec.metric_a) || !isFiniteNumber(rec.metric_b) || !isFiniteNumber(rec.metric_c) || !isFiniteNumber(rec.flags)) {
      findings.push({ file: "timeline/rust.ndjson", rule: "non_numeric_metric", location: loc });
    }
    scanDecodedStrings(rec, "timeline/rust.ndjson", loc, findings);
  });

  // Strict timeline/fe.ndjson validation.
  bundle.feEvents.forEach((ev, i) => {
    const rec = ev as unknown as Record<string, unknown>;
    const loc = `fe[${i}]`;
    checkUnknownKeys(rec, FE_EVENT_KEYS, "timeline/fe.ndjson", loc, findings);
    if (!isFiniteNumber(rec.node_us) || !ALLOWED_LANES.has(String(rec.lane))) {
      findings.push({ file: "timeline/fe.ndjson", rule: "invalid_fe_event_header", location: loc });
    }
    if (!ALLOWED_FE_CATEGORIES.has(String(rec.category)) || !ALLOWED_FE_KINDS.has(String(rec.kind))) {
      findings.push({ file: "timeline/fe.ndjson", rule: "invalid_fe_event_enum", location: loc });
    }
    if (!isFiniteNumber(rec.a) || !isFiniteNumber(rec.b) || !isFiniteNumber(rec.c) || !isFiniteNumber(rec.d) || !isFiniteNumber(rec.flags)) {
      findings.push({ file: "timeline/fe.ndjson", rule: "non_numeric_fe_field", location: loc });
    }
    scanDecodedStrings(rec, "timeline/fe.ndjson", loc, findings);
  });

  // Strict timeline/fe_rects.ndjson validation.
  bundle.feRects.forEach((rect, i) => {
    const rec = rect as unknown as Record<string, unknown>;
    const loc = `rect[${i}]`;
    checkUnknownKeys(rec, FE_RECT_KEYS, "timeline/fe_rects.ndjson", loc, findings);
    if (!ALLOWED_TARGETS.has(String(rec.target))) {
      findings.push({ file: "timeline/fe_rects.ndjson", rule: "invalid_watch_target", location: loc });
    }
    if (
      !isFiniteNumber(rec.node_us) ||
      !isFiniteNumber(rec.x) ||
      !isFiniteNumber(rec.y) ||
      !isFiniteNumber(rec.w) ||
      !isFiniteNumber(rec.h) ||
      !isFiniteNumber(rec.dx) ||
      !isFiniteNumber(rec.dy) ||
      !isFiniteNumber(rec.dpr_x100) ||
      typeof rec.visible !== "boolean" ||
      typeof rec.inert !== "boolean" ||
      typeof rec.shifted !== "boolean"
    ) {
      findings.push({ file: "timeline/fe_rects.ndjson", rule: "invalid_rect_types", location: loc });
    }
    scanDecodedStrings(rec, "timeline/fe_rects.ndjson", loc, findings);
  });

  // Strict dom/skeleton.json validation against the raw parsed object.
  if (!isPlainObject(bundle.rawSkeleton)) {
    findings.push({ file: "dom/skeleton.json", rule: "invalid_skeleton_object", location: "skeleton" });
  } else {
    checkUnknownKeys(bundle.rawSkeleton, SKELETON_KEYS, "dom/skeleton.json", "skeleton", findings);
    if (
      !isFiniteNumber(bundle.rawSkeleton.viewport_w) ||
      !isFiniteNumber(bundle.rawSkeleton.viewport_h) ||
      !isFiniteNumber(bundle.rawSkeleton.dpr_x100) ||
      !isFiniteNumber(bundle.rawSkeleton.captured_node_us) ||
      !Array.isArray(bundle.rawSkeleton.nodes)
    ) {
      findings.push({ file: "dom/skeleton.json", rule: "invalid_skeleton_structure", location: "skeleton" });
    }
    scanDecodedStrings(bundle.rawSkeleton, "dom/skeleton.json", "skeleton", findings);
  }
  if (Array.isArray(bundle.skeleton.nodes)) {
    if (bundle.skeleton.nodes.length > 16) {
      findings.push({ file: "dom/skeleton.json", rule: "skeleton_exceeds_16_limit", location: "skeleton.nodes" });
    }
    bundle.skeleton.nodes.forEach((node, i) => {
      if (!isPlainObject(node)) {
        findings.push({ file: "dom/skeleton.json", rule: "invalid_skeleton_node", location: `skeleton.nodes[${i}]` });
        return;
      }
      const rec = node as unknown as Record<string, unknown>;
      const loc = `skeleton.nodes[${i}]`;
      checkUnknownKeys(rec, SKELETON_NODE_KEYS, "dom/skeleton.json", loc, findings);
      if (!ALLOWED_TARGETS.has(String(rec.target)) || !ALLOWED_ROLES.has(String(rec.role))) {
        findings.push({ file: "dom/skeleton.json", rule: "invalid_skeleton_enum", location: loc });
      }
      scanDecodedStrings(rec, "dom/skeleton.json", loc, findings);
    });
  }

  return findings;
}

export function analyzeRfbugBundle(bundle: ParsedRfbugBundle): RfbugAnalysisReport {
  const allTimes: number[] = [];
  for (const e of bundle.rustEvents) allTimes.push(e.node_us);
  for (const e of bundle.feEvents) allTimes.push(e.node_us);
  for (const r of bundle.feRects) allTimes.push(r.node_us);
  if (bundle.skeleton.captured_node_us > 0) allTimes.push(bundle.skeleton.captured_node_us);

  const minNodeUs = allTimes.length ? Math.min(...allTimes) : 0;
  const maxNodeUs = allTimes.length ? Math.max(...allTimes) : 0;

  const backendAnomalies: BackendAnomalyFinding[] = [];
  for (const ev of bundle.rustEvents) {
    if (
      ev.outcome === "error" ||
      ev.outcome === "rejected" ||
      ev.kind === "delay_underrun" ||
      ev.kind === "gop_lag" ||
      ev.kind === "save_failed" ||
      ev.kind === "save_retry" ||
      (ev.kind === "ipc_step" && ev.metric_a > 50_000)
    ) {
      backendAnomalies.push({
        kind: "backend_anomaly",
        node_us: ev.node_us,
        category: ev.category,
        eventKind: ev.kind,
        outcome: ev.outcome,
        metricA: ev.metric_a,
      });
    }
  }

  const droppedRaw = bundle.manifest.dropped_by_category;
  const droppedByCategory: Record<string, number> =
    droppedRaw && typeof droppedRaw === "object"
      ? (Object.fromEntries(
          Object.entries(droppedRaw as Record<string, unknown>).filter(([, v]) => typeof v === "number"),
        ) as Record<string, number>)
      : {};

  const symptomsRaw = bundle.manifest.symptoms;
  const symptoms = Array.isArray(symptomsRaw)
    ? (symptomsRaw.filter(s => typeof s === "string" && ALLOWED_SYMPTOMS.has(s)) as SymptomTag[])
    : [];

  return {
    bundleName: bundle.bundleName,
    launcher: String(bundle.manifest.launcher ?? "unknown"),
    capturedDay: String(bundle.manifest.captured_day ?? "unknown"),
    windowMs: Number(bundle.manifest.window_ms ?? 60_000),
    minNodeUs,
    maxNodeUs,
    counts: {
      rustEvents: bundle.rustEvents.length,
      feEvents: bundle.feEvents.length,
      feRects: bundle.feRects.length,
      skeletonNodes: bundle.skeleton.nodes.length,
      totalEvents: bundle.rustEvents.length + bundle.feEvents.length + bundle.feRects.length,
    },
    droppedByCategory,
    symptoms,
    layoutShifts: detectLayoutShifts(bundle.feRects),
    rulerJolts: detectRulerJolts(bundle.feEvents),
    backendAnomalies,
    privacyFindings: scanBundleForPrivacyLeaks(bundle),
  };
}

export function createSampleRfbugBundle(): RfbugLocalArchive {
  const baseUs = 10_000_000;
  const feEvents: FeEventRecord[] = [];
  const feRects: FeRectRecord[] = [];

  for (let i = 0; i < 60; i++) {
    const tUs = baseUs + i * 250_000;
    const cursorMs = 20_000 + i * 250;
    let wallMs = 32_000 + i * 250;
    let wallPx = 720 + (wallMs - cursorMs) * 0.04;
    if (i === 22) {
      wallMs -= 180;
      wallPx -= 9;
    } else if (i === 23) {
      wallMs += 260;
      wallPx += 13;
    } else if (i === 24) {
      wallMs -= 140;
      wallPx -= 7;
    }
    feEvents.push({
      node_us: tUs,
      lane: "stream",
      category: "frame_strip",
      kind: "strip_frame",
      a: wallMs,
      b: cursorMs,
      c: cursorMs,
      d: Math.round(wallPx * 10) / 10,
      flags: 420,
    });
  }

  feRects.push(
    {
      node_us: baseUs,
      target: "lb-badge",
      x: 24,
      y: 24,
      w: 168,
      h: 34,
      dx: 0,
      dy: 0,
      dpr_x100: 100,
      visible: true,
      inert: false,
      shifted: false,
    },
    {
      node_us: baseUs,
      target: "strip-canvas",
      x: 120,
      y: 710,
      w: 1200,
      h: 92,
      dx: 0,
      dy: 0,
      dpr_x100: 100,
      visible: true,
      inert: false,
      shifted: false,
    },
    {
      node_us: baseUs,
      target: "lb-dock",
      x: 420,
      y: 818,
      w: 600,
      h: 52,
      dx: 0,
      dy: 0,
      dpr_x100: 100,
      visible: true,
      inert: false,
      shifted: false,
    },
    {
      node_us: baseUs,
      target: "lb-save",
      x: 910,
      y: 826,
      w: 96,
      h: 36,
      dx: 0,
      dy: 0,
      dpr_x100: 100,
      visible: true,
      inert: false,
      shifted: false,
    },
    {
      node_us: baseUs,
      target: "rf-live-inset",
      x: 1180,
      y: 24,
      w: 236,
      h: 152,
      dx: 0,
      dy: 0,
      dpr_x100: 100,
      visible: true,
      inert: false,
      shifted: false,
    },
    {
      node_us: baseUs + 4_500_000,
      target: "lb-save",
      x: 896,
      y: 826,
      w: 124,
      h: 36,
      dx: -14,
      dy: 0,
      dpr_x100: 100,
      visible: true,
      inert: false,
      shifted: true,
    },
    {
      node_us: baseUs + 4_500_000,
      target: "lb-dock",
      x: 406,
      y: 818,
      w: 628,
      h: 52,
      dx: -14,
      dy: 0,
      dpr_x100: 100,
      visible: true,
      inert: false,
      shifted: true,
    },
    {
      node_us: baseUs + 9_000_000,
      target: "lb-dock",
      x: 420,
      y: 818,
      w: 600,
      h: 52,
      dx: 14,
      dy: 0,
      dpr_x100: 100,
      visible: true,
      inert: false,
      shifted: true,
    },
  );

  const rustLines = [
    {
      node_us: baseUs + 1_000_000,
      lane: "stream",
      category: "rs/gop",
      kind: "gop_pushed",
      outcome: "ok",
      metric_a: 101,
      metric_b: 1000,
      metric_c: 512000,
      flags: 1,
    },
    {
      node_us: baseUs + 5_500_000,
      lane: "stream",
      category: "ipc/delay",
      kind: "ipc_step",
      outcome: "ok",
      metric_a: 62000,
      metric_b: 0,
      metric_c: 0,
      flags: 0,
    },
    {
      node_us: baseUs + 8_200_000,
      lane: "sticky",
      category: "rs/save",
      kind: "save_committed",
      outcome: "ok",
      metric_a: 6000,
      metric_b: 0,
      metric_c: 0,
      flags: 0,
    },
  ];

  return buildLocalRfbugBundle(
    {
      clock_sync: {
        mode: "tauri_min_rtt",
        offset_us: 140,
        min_rtt_us: 410,
        sample_count: 5,
      },
      events: feEvents,
      rects: feRects,
      skeleton: {
        viewport_w: 1440,
        viewport_h: 900,
        dpr_x100: 100,
        captured_node_us: baseUs + 15_000_000,
        nodes: [
          { target: "lb-badge", role: "status", x: 24, y: 24, w: 168, h: 34, visible: true, inert: false, clipped: false },
          { target: "rf-live-inset", role: "aside", x: 1180, y: 24, w: 236, h: 152, visible: true, inert: false, clipped: false },
          { target: "strip-canvas", role: "canvas", x: 120, y: 710, w: 1200, h: 92, visible: true, inert: false, clipped: false },
          { target: "lb-dock", role: "group", x: 420, y: 818, w: 600, h: 52, visible: true, inert: false, clipped: false },
          { target: "lb-save", role: "button", x: 910, y: 826, w: 96, h: 36, visible: true, inert: false, clipped: false },
        ],
      },
      symptoms: ["dock_shift", "ruler_jolt"],
      dropped: {
        frame_strip: 0,
        layout_rect: 0,
        input_pointer: 0,
        ui_action: 0,
        state_transition: 0,
        ipc_delay: 0,
        diag_meta: 0,
      },
    },
    {
      launcher: "replay",
      rustEventsNdjson: rustLines.map(r => JSON.stringify(r)).join("\n") + "\n",
      rustEventCount: rustLines.length,
      rustStickyCount: 1,
      rustStreamCount: 2,
    },
  );
}
