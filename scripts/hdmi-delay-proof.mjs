#!/usr/bin/env node
/**
 * Offline, one cold run only: node scripts/hdmi-delay-proof.mjs witness.csv trace.jsonl
 * CSV (unquoted): run_id,frame,at_us,direct_ms,tv_ms. Number every witness frame
 * from first verified picture at 0. Leave BOTH clocks empty on illegible frames.
 * JSONL is the bench's normalized evidence, not captured media or IPC. First line:
 * {kind:"run",run_id,delay_ms,warmup_ms,source_fps,witness_fps,clock_hz,uncertainty_ms,setup,
 *  cold:true,offline:true,verified_start:true,manual_checks:true,creator_unchanged:true}.
 * source_fps is the measured Program cadence for the 30 fps CFR pilot.
 * setup has nonempty strings for each field below and numeric ambient_c. Then 3600
 * {kind:"second",run_id,second:0..3599,...} records: per-second counts (not cumulative),
 * peaks for bursts/freezes/caps, minimum thermal margins, machine-normalized CPU,
 * aggregate app-tree RSS (exclude OBS), separate OBS readings. flash_skew_ms is
 * signed or null, at least once each minute. No interpolation or pooling. A pass
 * is per offset only, not fault-run, setup or appliance certification.
 */
import { readFileSync, statSync } from "node:fs";
import { pathToFileURL } from "node:url";

const hour = 3600, million = 1_000_000, MiB = 1024 ** 2;
const setupFields = ["build", "os", "webview", "decoder", "cpu", "gpu", "ram", "sensors", "obs", "camera", "display"];
const zeroCounts = ["live_jumps", "uncommanded_seeks", "rebuilds", "ingest_gaps", "obs_losses", "throttles",
  "decode_saturations", "swap_pressure", "oom", "telemetry_loss", "queue_overflows", "clients", "creator_mutations", "persisted_media"];
const caps = { peak_pairs: 12, peak_span_ms: 12000, peak_resident_bytes: 24 * MiB, peak_pending_bytes: 5 * MiB,
  peak_queue: 4096, peak_gets: 1, peak_updates: 1 };
function check(ok, field) { if (!ok) throw new Error(`Missing or ambiguous evidence: ${field}`); }
function nonnegative(value, field) { check(Number.isFinite(value) && value >= 0, field); return value; }
function count(value, field) { check(Number.isSafeInteger(value), field); return nonnegative(value, field); }
function decimal(text, field) {
  check(/^(0|[1-9]\d*)(\.\d+)?$/.test(text), field);
  return nonnegative(Number(text), field);
}
function* lines(text) {
  for (let pos = 0; pos < text.length;) {
    const end = text.indexOf("\n", pos);
    yield text.slice(pos, end < 0 ? text.length : end).replace(/\r$/, "");
    pos = end < 0 ? text.length : end + 1;
  }
}
function rank(values, fraction) {
  check(values.length, "sample count");
  values.sort((a, b) => a - b);
  const index = Math.ceil(values.length * fraction) - 1;
  return fraction === 0.5 && values.length % 2 === 0 ? (values[index] + values[index + 1]) / 2 : values[index];
}
function weighted() {
  const weights = new Map();
  let total = 0;
  return {
    add(value, weight) {
      total += weight;
      weights.set(value, (weights.get(value) ?? 0) + weight);
    },
    rank(fraction) {
      check(total > 0, "legible interval");
      let left = Math.ceil(total * fraction);
      const sorted = [...weights].sort(([a], [b]) => a - b);
      for (let i = 0; i < sorted.length; i++) {
        const [value, weight] = sorted[i];
        left -= weight;
        if (fraction === 0.5 && total % 2 === 0 && left === 0) return (value + sorted[i + 1][0]) / 2;
        if (left <= 0) return value;
      }
      throw new Error("Invalid witness duration");
    },
  };
}
function witness(csv, run) {
  const input = lines(csv);
  check(input.next().value === "run_id,frame,at_us,direct_ms,tv_ms", "witness header");
  const signed = weighted(), absolute = weighted(), first = weighted(), last = weighted();
  let frames = 0, readable = 0, min = Infinity, max = -Infinity, freeze = 0, adjacentStalls = 0;
  let previousTv, previousDirect, previousTime, directOrigin, unreadableSince, heldSince = 0;
  // One clock tick of quantization, two uncertain endpoints and ms rounding.
  const progressionTolerance = 1000 / run.clock_hz + 2 * run.uncertainty_ms + 1;
  // Weight by measured intervals, not the number of times a value was read.
  let fields = input.next().value?.split(",");
  while (fields) {
    const [id, frame, time, direct, tv] = fields;
    const next = input.next().value?.split(",");
    const start = count(decimal(time, "frame time"), "frame time");
    const end = next ? decimal(next[2], "frame time") : hour * million;
    check(fields.length === 5 && id === run.run_id && frame === String(frames) && (frames || start === 0) &&
      start < end && end - start <= Math.ceil(million / 120) && end <= hour * million, `witness frame ${frames}`);
    fields = next;
    frames++;
    if (direct === "" && tv === "") {
      check(frames > 1, "first picture");
      unreadableSince ??= start;
      // The last visible value could have held through the entire gap, even
      // at the end of the run. A per-second counter cannot resolve that gap.
      check(end - heldSince < 250000, "unresolved witness freeze");
      continue;
    }
    const d = decimal(direct, "direct clock"), t = decimal(tv, "TV clock");
    check(previousDirect === undefined || (d >= previousDirect && t >= previousTv), "monotonic clocks");
    directOrigin ??= d;
    check(Math.abs(d - directOrigin - start / 1000) <= progressionTolerance, "direct clock progression");
    if (previousDirect !== undefined) {
      check(Math.abs(d - previousDirect - (start - previousTime) / 1000) <= progressionTolerance,
        "adjacent direct clock progression");
    }
    previousTime = start;
    if (t !== previousTv) heldSince = unreadableSince ?? start;
    unreadableSince = undefined;
    const held = (end - heldSince) / 1000;
    if (held > 50 && (start - heldSince) / 1000 <= 50) adjacentStalls++;
    freeze = Math.max(freeze, held);
    previousDirect = d; previousTv = t;
    const e = d - t - run.delay_ms;
    min = Math.min(min, e); max = Math.max(max, e);
    signed.add(e, end - start); absolute.add(Math.abs(e), end - start);
    if (start < 300 * million) first.add(e, Math.min(300 * million, end) - start);
    if (end > 3300 * million) last.add(e, end - Math.max(3300 * million, start));
    readable++;
  }
  check(frames === Math.round(hour * run.witness_fps), "continuous hour");
  return { frames, readable, min, max, median: signed.rank(0.5), p95: absolute.rank(0.95),
    firstMedian: first.rank(0.5), lastMedian: last.rank(0.5), witnessFreeze: freeze, adjacentStalls };
}

// Conservative one-sided limits, with the clock uncertainty at BOTH endpoints of drift.
export function failures(m) {
  const u = m.uncertainty;
  const limits = {
    uncertainty: u <= 50, legibility: m.readable * 1000 >= m.frames * 999,
    median: Math.abs(m.median) + u <= 300, p95: m.p95 + u <= 500, earliest: m.min - u >= -150,
    change: Math.abs(m.lastMedian - m.firstMedian) + 2 * u <= 100,
    freeze: Math.max(m.witnessFreeze, m.freeze) < 250, drops: m.drops * 1000 <= m.framesTotal,
    burst: m.burst <= 3, skew: m.skew <= 100, rssDelta: m.rssDelta <= 64, slope: m.slope <= 1,
    cpu: m.cpu < 80, thermal: m.thermal >= 10,
    ...Object.fromEntries(zeroCounts.map(field => [field, m[field] === 0])),
    ...Object.fromEntries(Object.entries(caps).map(([field, cap]) => [field, m[field] <= cap])),
  };
  return Object.keys(limits).filter(field => !limits[field]);
}

export function reduceProof(csv, jsonl) {
  check(Buffer.byteLength(jsonl) <= 256 * MiB, "trace size");
  const input = lines(jsonl);
  const run = JSON.parse(input.next().value);
  check(run.kind === "run" && typeof run.run_id === "string" && /^[\w-]+$/.test(run.run_id) &&
    [12000, 45000].includes(run.delay_ms) && run.cold === true && run.offline === true && run.verified_start === true &&
    run.manual_checks === true && run.creator_unchanged === true, "cold run checks");
  for (const key of setupFields) check(typeof run.setup?.[key] === "string" && run.setup[key].trim(), key);
  check(Number.isFinite(run.setup.ambient_c), "ambient");
  nonnegative(run.warmup_ms, "warm-up");
  check(nonnegative(run.witness_fps, "witness fps") >= 120 && nonnegative(run.clock_hz, "clock rate") >= 60, "cadence");
  const fps = nonnegative(run.source_fps, "source fps");
  check(Math.abs(fps - 30) <= 0.05, "30 fps Program cadence");
  const m = { uncertainty: nonnegative(run.uncertainty_ms, "uncertainty"), drops: 0, framesTotal: 0, burst: 0,
    freeze: 0, shortStalls: 0, skew: 0, thermal: Infinity };
  for (const key of [...zeroCounts, ...Object.keys(caps)]) m[key] = 0;
  const rss = [], cpu = [], obsCpu = [], obsRss = [], flashes = new Set();
  for (const line of input) {
    const s = JSON.parse(line);
    check(s.kind === "second" && s.run_id === run.run_id && s.second === rss.length && s.second < hour, "second sequence");
    for (const key of zeroCounts) m[key] += count(s[key], key);
    for (const key of Object.keys(caps)) m[key] = Math.max(m[key], count(s[key], key));
    check(count(s.frames_total, "frames_total") > 0 && count(s.drops, "drops") <= s.frames_total, "frame counts");
    // Include dropped frames. Allow the player's 5% rate correction and one
    // boundary frame, never cumulative totals or the witness camera cadence.
    check(Math.abs(s.frames_total - fps) <= fps * 0.05 + 1, "per-second frames_total");
    m.framesTotal += s.frames_total; m.drops += s.drops;
    m.burst = Math.max(m.burst, count(s.drop_burst, "drop_burst"));
    m.shortStalls += count(s.short_stalls, "short_stalls");
    m.freeze = Math.max(m.freeze, nonnegative(s.freeze_ms, "freeze"));
    if (s.flash_skew_ms !== null) {
      check(Number.isFinite(s.flash_skew_ms), "flash skew");
      flashes.add(Math.floor(s.second / 60));
      m.skew = Math.max(m.skew, Math.abs(s.flash_skew_ms));
    }
    check(Number.isFinite(s.cpu_margin_c) && Number.isFinite(s.gpu_margin_c), "throttle margins");
    m.thermal = Math.min(m.thermal, s.cpu_margin_c, s.gpu_margin_c);
    rss.push(nonnegative(s.rss_mib, "tree RSS")); cpu.push(nonnegative(s.cpu_pct, "CPU"));
    obsRss.push(nonnegative(s.obs_rss_mib, "OBS RSS")); obsCpu.push(nonnegative(s.obs_cpu_pct, "OBS CPU"));
  }
  check(rss.length === hour && flashes.size === 60, "one hour of counters and flashes");
  // At most 2s of Stage drift at either endpoint, not 5% for the entire hour.
  check(Math.abs(m.framesTotal - hour * fps) <= 4 * fps + 1, "hourly frames_total");
  // Compensate summation so a linear 1 MiB/min fixture stays on the inclusive limit.
  let xy = 0, xx = 0, compensation = 0;
  for (let i = 600; i < hour; i++) {
    const x = i - (600 + hour - 1) / 2;
    const product = x * (rss[i] - rss[600]) - compensation;
    const sum = xy + product;
    compensation = (sum - xy) - product;
    xy = sum; xx += x * x;
  }
  m.slope = 60 * xy / xx;
  m.rssDelta = rank(rss.slice(-300), 0.5) - rank(rss.slice(600, 900), 0.5);
  m.cpu = rank(cpu, 0.95);
  Object.assign(m, witness(csv, run));
  const failed = failures(m);
  return { pass: !failed.length, failed, run, metrics: m, obs: { p95Cpu: rank(obsCpu, 0.95), peakRss: Math.max(...obsRss) } };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    const [, , csv, trace] = process.argv;
    check(process.argv.length === 4, "usage: hdmi-delay-proof.mjs witness.csv trace.jsonl");
    check(statSync(trace).size <= 256 * MiB, "trace size");
    const report = reduceProof(readFileSync(csv, "utf8"), readFileSync(trace, "utf8"));
    console.log(JSON.stringify(report, null, 2));
    if (!report.pass) process.exitCode = 1;
  } catch (error) {
    console.error(`Unqualified: ${error.message}`);
    process.exitCode = 2;
  }
}
