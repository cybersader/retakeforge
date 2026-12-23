import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import type { FeRectRecord, WatchTarget } from "../ipc/diag";
import { LAST_BUNDLE_STORAGE_KEY, type RfbugBundleFiles, type RfbugLocalArchive } from "../lib/flightRecorder";
import {
  analyzeRfbugBundle,
  createSampleRfbugBundle,
  parseRfbugFiles,
  REQUIRED_BUNDLE_FILES,
  type ParsedRfbugBundle,
} from "../lib/rfbugAnalysis";

function loadSessionBundle(): RfbugLocalArchive | null {
  try {
    if (typeof sessionStorage === "undefined") return null;
    const raw = sessionStorage.getItem(LAST_BUNDLE_STORAGE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<RfbugLocalArchive>;
    if (parsed.format === "retakeforge.rfbug.v1" && parsed.files) {
      return parsed as RfbugLocalArchive;
    }
  } catch {
    return null;
  }
  return null;
}

function formatRelSec(nodeUs: number, minUs: number): string {
  return `${Math.max(0, (nodeUs - minUs) / 1_000_000).toFixed(2)}s`;
}

export function RfbugReplayFixture() {
  const initialSession = loadSessionBundle();
  const [archive, setArchive] = createSignal<RfbugLocalArchive>(initialSession ?? createSampleRfbugBundle());
  const [sourceLabel, setSourceLabel] = createSignal<string>(initialSession ? "Last browser export" : "Built-in sample");
  const [loadError, setLoadError] = createSignal<string | null>(null);
  const [playing, setPlaying] = createSignal(false);
  const [speed, setSpeed] = createSignal<1 | 0.25>(1);

  const parsed = createMemo<ParsedRfbugBundle>(() => parseRfbugFiles(archive().bundle_name, archive().files));
  const report = createMemo(() => analyzeRfbugBundle(parsed()));

  const minUs = () => report().minNodeUs;
  const maxUs = () => Math.max(report().minNodeUs + 1_000_000, report().maxNodeUs);
  const spanUs = () => Math.max(1, maxUs() - minUs());

  const [cursorUs, setCursorUs] = createSignal<number>(minUs());

  createEffect(() => {
    setCursorUs(minUs());
    setPlaying(false);
  });

  createEffect(() => {
    if (!playing()) return;
    let raf = 0;
    let last = performance.now();
    const tick = (now: number) => {
      const dtUs = (now - last) * 1000 * speed();
      last = now;
      const next = cursorUs() + dtUs;
      if (next >= maxUs()) {
        setCursorUs(maxUs());
        setPlaying(false);
        return;
      }
      setCursorUs(next);
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    onCleanup(() => cancelAnimationFrame(raf));
  });

  const viewportSize = createMemo(() => ({
    w: Math.max(320, parsed().skeleton.viewport_w || 1440),
    h: Math.max(180, parsed().skeleton.viewport_h || 900),
  }));

  const wireframeBoxes = createMemo(() => {
    const t = cursorUs();
    const sortedRects = [...parsed().feRects].sort((a, b) => a.node_us - b.node_us);
    const state = new Map<
      WatchTarget,
      { target: WatchTarget; x: number; y: number; w: number; h: number; visible: boolean; recentShift?: FeRectRecord }
    >();

    // Seed each watched target from its earliest known pre-shift baseline rather than the final skeleton.
    const firstRectByTarget = new Map<WatchTarget, FeRectRecord>();
    for (const r of sortedRects) {
      if (!firstRectByTarget.has(r.target)) firstRectByTarget.set(r.target, r);
    }
    for (const node of parsed().skeleton.nodes) {
      const first = firstRectByTarget.get(node.target);
      if (first) {
        state.set(node.target, {
          target: node.target,
          x: first.shifted ? first.x - first.dx : first.x,
          y: first.shifted ? first.y - first.dy : first.y,
          w: first.w,
          h: first.h,
          visible: first.visible,
        });
      } else {
        state.set(node.target, {
          target: node.target,
          x: node.x,
          y: node.y,
          w: node.w,
          h: node.h,
          visible: node.visible,
        });
      }
    }

    for (const r of sortedRects) {
      if (r.node_us > t) break;
      const prev = state.get(r.target);
      const isRecentShift = r.shifted && t - r.node_us <= 600_000;
      state.set(r.target, {
        target: r.target,
        x: r.x,
        y: r.y,
        w: r.w,
        h: r.h,
        visible: r.visible,
        recentShift: isRecentShift ? r : prev?.recentShift && t - prev.recentShift.node_us <= 600_000 ? prev.recentShift : undefined,
      });
    }

    return Array.from(state.values()).filter(item => item.visible && item.w > 0 && item.h > 0);
  });

  const rulerSeries = createMemo(() => {
    const strips = parsed()
      .feEvents.filter(e => e.kind === "strip_frame")
      .sort((a, b) => a.node_us - b.node_us);
    if (strips.length < 2) return { points: "", minAge: 0, maxAge: 1, dots: [] as { cx: number; cy: number }[] };
    const ages = strips.map(e => (e.a - e.b) / 1000);
    const minAge = Math.min(...ages) - 0.1;
    const maxAge = Math.max(...ages) + 0.1;
    const ageSpan = Math.max(0.05, maxAge - minAge);
    const pts = strips.map((e, i) => {
      const x = ((e.node_us - minUs()) / spanUs()) * 600;
      const y = 76 - ((ages[i] - minAge) / ageSpan) * 64;
      return `${x.toFixed(1)},${y.toFixed(1)}`;
    });
    const dots = report().rulerJolts.map(j => {
      const age = (j.wallMs - j.cursorMs) / 1000;
      return {
        cx: ((j.node_us - minUs()) / spanUs()) * 600,
        cy: 76 - ((age - minAge) / ageSpan) * 64,
      };
    });
    return { points: pts.join(" "), minAge, maxAge, dots };
  });

  const mergedTimeline = createMemo(() => {
    const t = cursorUs();
    const rows: { node_us: number; source: string; category: string; summary: string }[] = [];
    for (const r of parsed().rustEvents) {
      rows.push({
        node_us: r.node_us,
        source: "rust",
        category: r.category,
        summary: `${r.kind} (${r.outcome}) a=${r.metric_a}`,
      });
    }
    for (const e of parsed().feEvents) {
      if (e.kind === "strip_frame") continue;
      rows.push({
        node_us: e.node_us,
        source: "fe",
        category: e.category,
        summary: `${e.kind} a=${Math.round(e.a)} b=${Math.round(e.b)}`,
      });
    }
    for (const rect of parsed().feRects) {
      rows.push({
        node_us: rect.node_us,
        source: "rect",
        category: "layout/rect",
        summary: `${rect.target} x=${rect.x} y=${rect.y} dx=${rect.dx} dy=${rect.dy}${rect.shifted ? " SHIFT" : ""}`,
      });
    }
    rows.sort((a, b) => a.node_us - b.node_us);
    return rows.filter(row => Math.abs(row.node_us - t) <= 8_000_000).slice(0, 40);
  });

  async function onDirectorySelected(event: Event) {
    const input = event.currentTarget as HTMLInputElement;
    const list = input.files;
    if (!list || list.length === 0) return;
    setLoadError(null);
    try {
      const filesMap: Partial<RfbugBundleFiles> = {};
      const extra: string[] = [];
      let dirName = "native.rfbug";
      for (const file of Array.from(list)) {
        const relRaw = (file as File & { webkitRelativePath?: string }).webkitRelativePath || file.name;
        const parts = relRaw.replace(/\\/g, "/").split("/");
        if (parts.length > 1) dirName = parts[0] || dirName;
        const rel = parts.length > 1 ? parts.slice(1).join("/") : parts[0];
        if ((REQUIRED_BUNDLE_FILES as readonly string[]).includes(rel)) {
          filesMap[rel as keyof RfbugBundleFiles] = await file.text();
        } else {
          extra.push(rel);
        }
      }
      const missing = REQUIRED_BUNDLE_FILES.filter(req => filesMap[req] === undefined);
      if (missing.length > 0 || extra.length > 0) {
        setLoadError(
          missing.length > 0
            ? `Incomplete .rfbug directory (missing ${missing.join(", ")}).`
            : `Rejected unexpected files in .rfbug directory (${extra.length}).`,
        );
        return;
      }
      const complete = filesMap as RfbugBundleFiles;
      const checked = parseRfbugFiles(dirName, complete, extra);
      const reportCheck = analyzeRfbugBundle(checked);
      if (reportCheck.privacyFindings.length > 0) {
        setLoadError(`Rejected bundle: ${reportCheck.privacyFindings.length} strict C0 validation finding(s).`);
        return;
      }
      setArchive({
        format: "retakeforge.rfbug.v1",
        bundle_name: dirName,
        files: complete,
        total_events: reportCheck.counts.totalEvents,
        total_bytes: Object.values(complete).reduce((acc, v) => acc + v.length, 0),
      });
      setSourceLabel(`Loaded native folder (${dirName})`);
    } catch {
      setLoadError("Could not read .rfbug directory.");
    }
  }

  async function onFileSelected(event: Event) {
    const input = event.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    if (!file) return;
    setLoadError(null);
    try {
      const text = await file.text();
      const loaded = JSON.parse(text) as Partial<RfbugLocalArchive>;
      if (!loaded.files || typeof loaded.files !== "object") {
        setLoadError("File is not a valid .rfbug.json archive.");
        return;
      }
      const allowed = new Set<string>(REQUIRED_BUNDLE_FILES);
      const rawFiles = loaded.files as unknown as Record<string, unknown>;
      const missing = REQUIRED_BUNDLE_FILES.filter(req => typeof rawFiles[req] !== "string");
      const extra = Object.keys(rawFiles).filter(k => !allowed.has(k));
      const checked = parseRfbugFiles(loaded.bundle_name ?? file.name, loaded.files, extra, missing);
      const reportCheck = analyzeRfbugBundle(checked);
      if (reportCheck.privacyFindings.length > 0) {
        setLoadError(`Rejected archive: ${reportCheck.privacyFindings.length} strict C0 validation finding(s).`);
        return;
      }
      setArchive({
        format: "retakeforge.rfbug.v1",
        bundle_name: loaded.bundle_name ?? file.name,
        files: checked.rawFiles,
        total_events: reportCheck.counts.totalEvents,
        total_bytes: loaded.total_bytes ?? text.length,
      });
      setSourceLabel(`Loaded file (${file.name})`);
    } catch {
      setLoadError("Could not parse .rfbug.json file.");
    }
  }

  const cursorPct = () => Math.max(0, Math.min(100, ((cursorUs() - minUs()) / spanUs()) * 100));

  return (
    <main
      class="flex h-dvh w-screen flex-col overflow-hidden bg-[var(--token-surface)] text-[var(--token-text-primary)]"
      data-rf-replay-viewer="true"
    >
      <header class="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--token-hairline)] bg-[var(--token-surface-raised)] px-5 py-3">
        <div class="min-w-0 space-y-0.5">
          <h1 class="text-sm font-semibold tracking-tight text-[var(--token-text-primary)]">
            RetakeForge Offline .rfbug Replay Inspector
          </h1>
          <p class="rf-num text-xs text-[var(--token-text-secondary)]">
            {`${sourceLabel()}, ${report().bundleName}, ${report().counts.totalEvents} events, 0 video frames`}
          </p>
        </div>
        <div class="flex flex-wrap items-center gap-2">
          <button
            type="button"
            onClick={() => {
              setArchive(createSampleRfbugBundle());
              setSourceLabel("Built-in sample");
              setLoadError(null);
            }}
            class="inline-flex h-8 items-center rounded-lg bg-[var(--token-surface-subtle)] px-3 text-xs font-medium text-[var(--token-text-primary)] hover:bg-[var(--token-surface-hover)]"
          >
            Load sample
          </button>
          <Show when={loadSessionBundle()}>
            <button
              type="button"
              onClick={() => {
                const latest = loadSessionBundle();
                if (!latest) return;
                setArchive(latest);
                setSourceLabel("Last browser export");
                setLoadError(null);
              }}
              class="inline-flex h-8 items-center rounded-lg bg-[var(--token-surface-subtle)] px-3 text-xs font-medium text-[var(--token-text-primary)] hover:bg-[var(--token-surface-hover)]"
            >
              Load last export
            </button>
          </Show>
          <label class="inline-flex h-8 cursor-pointer items-center rounded-lg bg-[var(--token-surface-subtle)] px-3 text-xs font-medium text-[var(--token-text-primary)] hover:bg-[var(--token-surface-hover)]">
            <span>Open .rfbug folder</span>
            <input
              type="file"
              multiple
              // @ts-expect-error webkitdirectory is supported in Chromium/WebKit for local folder import
              webkitdirectory=""
              class="sr-only"
              onChange={e => void onDirectorySelected(e)}
            />
          </label>
          <label class="inline-flex h-8 cursor-pointer items-center rounded-lg bg-[var(--token-accent)] px-3 text-xs font-semibold text-[var(--token-accent-contrast)] hover:bg-[var(--token-accent-hover)]">
            <span>Open .rfbug.json</span>
            <input type="file" accept=".json" class="sr-only" onChange={e => void onFileSelected(e)} />
          </label>
        </div>
      </header>

      <Show when={loadError()}>
        {msg => (
          <div role="alert" class="border-b border-[var(--token-hairline)] bg-[var(--token-accent-soft)] px-5 py-2 text-xs text-[var(--token-accent-text)]">
            {msg()}
          </div>
        )}
      </Show>

      <div class="grid min-h-0 flex-1 grid-cols-1 lg:grid-cols-[1fr_340px]">
        <section class="flex min-h-0 flex-col gap-4 overflow-y-auto p-5">
          <div class="space-y-2">
            <div class="flex items-center justify-between text-xs text-[var(--token-text-secondary)]">
              <span>Wireframe viewport (synthetic tiles only, zero camera pixels)</span>
              <span class="rf-num">{`${viewportSize().w}x${viewportSize().h}, t=${formatRelSec(cursorUs(), minUs())}`}</span>
            </div>
            <div
              class="relative w-full overflow-hidden rounded-lg border border-[var(--token-hairline-strong)] bg-[var(--token-surface-raised)]"
              style={{ "aspect-ratio": `${viewportSize().w} / ${viewportSize().h}` }}
              data-rf-wireframe-stage="true"
            >
              <For each={wireframeBoxes()}>
                {box => {
                  const leftPct = () => (box.x / viewportSize().w) * 100;
                  const topPct = () => (box.y / viewportSize().h) * 100;
                  const widthPct = () => (box.w / viewportSize().w) * 100;
                  const heightPct = () => (box.h / viewportSize().h) * 100;
                  const isStrip = () => box.target === "strip-canvas";
                  return (
                    <div
                      data-rf-wireframe-node={box.target}
                      class={
                        "absolute flex items-center justify-between overflow-hidden rounded px-1.5 text-[10px] font-medium " +
                        (box.recentShift
                          ? "bg-[var(--token-accent-soft)] text-[var(--token-accent-text)] ring-1 ring-inset ring-[var(--token-accent)]"
                          : "bg-[var(--token-surface-subtle)] text-[var(--token-text-secondary)] ring-1 ring-inset ring-[var(--token-hairline-strong)]")
                      }
                      style={{
                        left: `${leftPct()}%`,
                        top: `${topPct()}%`,
                        width: `${widthPct()}%`,
                        height: `${heightPct()}%`,
                      }}
                    >
                      <Show when={isStrip()}>
                        <div class="pointer-events-none absolute inset-0 grid grid-cols-8 gap-px opacity-30">
                          <For each={[0, 1, 2, 3, 4, 5, 6, 7]}>
                            {() => <div class="bg-[var(--token-surface-active)]" />}
                          </For>
                        </div>
                      </Show>
                      <span class="relative truncate">{box.target}</span>
                      <Show when={box.recentShift}>
                        {s => (
                          <span class="rf-num relative shrink-0 font-semibold">
                            {`dx ${s().dx} dy ${s().dy}`}
                          </span>
                        )}
                      </Show>
                    </div>
                  );
                }}
              </For>
            </div>
          </div>

          <div class="flex flex-wrap items-center gap-3 border-t border-[var(--token-hairline)] pt-4">
            <button
              type="button"
              onClick={() => setPlaying(p => !p)}
              class="inline-flex h-8 items-center rounded-lg bg-[var(--token-accent)] px-3 text-xs font-semibold text-[var(--token-accent-contrast)] hover:bg-[var(--token-accent-hover)]"
            >
              {playing() ? "Pause" : "Play"}
            </button>
            <button
              type="button"
              onClick={() => setSpeed(s => (s === 1 ? 0.25 : 1))}
              class="rf-num inline-flex h-8 items-center rounded-lg bg-[var(--token-surface-subtle)] px-2.5 text-xs font-medium text-[var(--token-text-primary)] hover:bg-[var(--token-surface-hover)]"
            >
              {`${speed()}x`}
            </button>
            <input
              type="range"
              aria-label="Replay timeline scrubber"
              min={minUs()}
              max={maxUs()}
              step={10_000}
              value={cursorUs()}
              onInput={e => {
                setPlaying(false);
                setCursorUs(Number(e.currentTarget.value));
              }}
              class="flex-1 accent-[var(--token-accent)]"
            />
            <span class="rf-num text-xs text-[var(--token-text-secondary)]">
              {`${formatRelSec(cursorUs(), minUs())} / ${formatRelSec(maxUs(), minUs())}`}
            </span>
          </div>

          <div class="space-y-2 border-t border-[var(--token-hairline)] pt-4">
            <div class="flex items-center justify-between text-xs text-[var(--token-text-secondary)]">
              <span>Ruler wall minus playhead age (s)</span>
              <span class="rf-num">{`${report().rulerJolts.length} jolt(s)`}</span>
            </div>
            <svg viewBox="0 0 600 84" class="h-24 w-full rounded-lg bg-[var(--token-surface-raised)]">
              <line x1="0" y1="76" x2="600" y2="76" stroke="var(--token-hairline)" stroke-width="1" />
              <Show when={rulerSeries().points}>
                <polyline
                  fill="none"
                  stroke="var(--token-text-secondary)"
                  stroke-width="1.6"
                  points={rulerSeries().points}
                />
              </Show>
              <For each={rulerSeries().dots}>
                {dot => <circle cx={dot.cx} cy={dot.cy} r="3.5" fill="var(--token-accent)" />}
              </For>
              <line
                x1={(cursorPct() / 100) * 600}
                y1="4"
                x2={(cursorPct() / 100) * 600}
                y2="80"
                stroke="var(--token-accent)"
                stroke-width="1.5"
              />
            </svg>
          </div>
        </section>

        <aside class="flex min-h-0 flex-col border-t border-[var(--token-hairline)] bg-[var(--token-surface-raised)] lg:border-l lg:border-t-0">
          <div class="space-y-3 overflow-y-auto p-4">
            <div class="space-y-1">
              <h2 class="text-xs font-semibold uppercase tracking-wide text-[var(--token-text-tertiary)]">
                Flagged anomalies
              </h2>
              <p class="rf-num text-xs text-[var(--token-text-secondary)]">
                {`${report().layoutShifts.length} layout shift(s), ${report().rulerJolts.length} ruler jolt(s), ${report().backendAnomalies.length} backend`}
              </p>
            </div>

            <div class="space-y-1.5" data-rf-replay-anomalies="true">
              <For each={report().layoutShifts}>
                {shift => (
                  <button
                    type="button"
                    data-rf-anomaly-item="layout_shift"
                    onClick={() => {
                      setPlaying(false);
                      setCursorUs(shift.node_us);
                    }}
                    class="flex w-full items-baseline justify-between gap-2 rounded-lg bg-[var(--token-surface-subtle)] px-2.5 py-2 text-left text-xs transition-colors hover:bg-[var(--token-surface-hover)]"
                  >
                    <span class="font-medium text-[var(--token-accent-text)]">
                      {`Shift ${shift.target} (${shift.magnitudePx}px)`}
                    </span>
                    <span class="rf-num shrink-0 text-[11px] text-[var(--token-text-tertiary)]">
                      {formatRelSec(shift.node_us, minUs())}
                    </span>
                  </button>
                )}
              </For>
              <For each={report().rulerJolts}>
                {jolt => (
                  <button
                    type="button"
                    data-rf-anomaly-item="ruler_jolt"
                    onClick={() => {
                      setPlaying(false);
                      setCursorUs(jolt.node_us);
                    }}
                    class="flex w-full items-baseline justify-between gap-2 rounded-lg bg-[var(--token-surface-subtle)] px-2.5 py-2 text-left text-xs transition-colors hover:bg-[var(--token-surface-hover)]"
                  >
                    <span class="font-medium text-[var(--token-text-primary)]">
                      {`Ruler ${jolt.subtype} (${jolt.deltaMs}ms)`}
                    </span>
                    <span class="rf-num shrink-0 text-[11px] text-[var(--token-text-tertiary)]">
                      {formatRelSec(jolt.node_us, minUs())}
                    </span>
                  </button>
                )}
              </For>
              <For each={report().backendAnomalies}>
                {b => (
                  <button
                    type="button"
                    data-rf-anomaly-item="backend"
                    onClick={() => {
                      setPlaying(false);
                      setCursorUs(b.node_us);
                    }}
                    class="flex w-full items-baseline justify-between gap-2 rounded-lg bg-[var(--token-surface-subtle)] px-2.5 py-2 text-left text-xs transition-colors hover:bg-[var(--token-surface-hover)]"
                  >
                    <span class="font-medium text-[var(--token-text-primary)]">
                      {`${b.category} ${b.eventKind}`}
                    </span>
                    <span class="rf-num shrink-0 text-[11px] text-[var(--token-text-tertiary)]">
                      {formatRelSec(b.node_us, minUs())}
                    </span>
                  </button>
                )}
              </For>
            </div>

            <div class="space-y-2 border-t border-[var(--token-hairline)] pt-3">
              <h2 class="text-xs font-semibold uppercase tracking-wide text-[var(--token-text-tertiary)]">
                Events near playhead
              </h2>
              <div class="space-y-1 font-mono text-[11px]">
                <For each={mergedTimeline()}>
                  {row => (
                    <div class="rf-num flex items-baseline justify-between gap-2 text-[var(--token-text-secondary)]">
                      <span class="truncate">{`[${row.source}] ${row.summary}`}</span>
                      <span class="shrink-0 text-[var(--token-text-tertiary)]">
                        {formatRelSec(row.node_us, minUs())}
                      </span>
                    </div>
                  )}
                </For>
              </div>
            </div>
          </div>
        </aside>
      </div>
    </main>
  );
}
