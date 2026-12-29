import { createStore } from "solid-js/store";
import { createSignal, createMemo, createEffect, on, onCleanup, For, Show } from "solid-js";
import { Icon } from "../shared/Icon";
import { ModuleName } from "../shared/ModuleName";
import { ViewportControls, type ViewportControlsValue } from "../shared/ViewportControls";
import { OverflowBar, type OverflowItem } from "../shared/OverflowBar";
import { fmtChapter, type LaneView } from "../../demo/sampleProject";
import { useProject } from "../../state/projectStore";
import { useCommands } from "../../lib/commands";
import { useModePlayback } from "../../context/CaptureCommandProvider";
import { shipsToOutput, stateLabel } from "../../lib/takeStates";
import { TakePlayer, type TakePlayerApi, type PreviewState } from "../modules/Viewport/TakePlayer";
import { hasTauri } from "../../lib/globalKeymap";
import { tauriThumb } from "../../lib/thumbScheduler";
import { log } from "../../logger";

/**
 * ExportPrep assembles the final output and chapter list in a vertical-lane layout:
 *   ┌───────────────────────────┐
 *   │   preview band            │
 *   ├──────────────┬────────────┤
 *   │  segment     │  output    │  lanes: one per active segment; markers can be
 *   │  lanes       │  summary   │  promoted to chapters in output-relative time
 *   ├──────────────┴────────────┤
 *   │  export action bar        │
 *   └───────────────────────────┘
 * The EDL and chapter shape mirror `src-tauri/src/edl.rs`.
 * Reuses shared <ViewportControls> and <OverflowBar>.
 */

// Decorative per-segment color chips are intentionally omitted.

function ChapterInput(props: { value: string; warn?: boolean; onCommit?: (v: string) => void }) {
  // Commit on blur/Enter (not per keystroke — every commit syncs to the backend + autosaves).
  return (
    <input
      type="text"
      aria-label="Chapter title"
      value={props.value}
      onChange={(e) => props.onCommit?.(e.currentTarget.value)}
      onKeyDown={(e) => { if (e.key === "Enter") e.currentTarget.blur(); }}
      class={
        "min-w-0 flex-1 rounded border bg-surface-inset px-2 py-1 text-sm text-text-primary outline-none " +
        (props.warn ? "border-warn/40 focus:border-warn" : "border-border focus:border-accent")
      }
    />
  );
}

// Highlight a newly included Alternative take in the assembled timeline strip.
// Module-scope signal bridges LaneCard clicks and the strip above it.
const [justIncluded, setJustIncluded] = createSignal<number | undefined>();
let includeTimer: ReturnType<typeof setTimeout> | undefined;
const flashIncluded = (takeId: number) => {
  setJustIncluded(takeId);
  clearTimeout(includeTimer);
  includeTimer = setTimeout(() => setJustIncluded(undefined), 2500);
};

function LaneCard(props: {
  lane: LaneView;
  focusedMarkerId?: number;
  playingTakeId?: number;
  onFocusMarker?: (id: number) => void;
}) {
  const proj = useProject();
  const l = props.lane;
  return (
    <div class="overflow-hidden rounded-md border border-border bg-surface-inset">
      <div class="flex items-center gap-2 p-2">

        <span class="min-w-20 text-sm font-semibold text-text-primary">{l.name}</span>
        <span class="shrink-0 font-mono text-[10px] text-accent">{l.start}</span>
        {/* The chapter name IS the segment label (exportLanes derives it) — editing here
            renames the segment, same persisted path as the browser's inline rename. */}
        <ChapterInput value={l.chapter} onCommit={(v) => proj.actions.renameSegment(l.segmentId, v)} />
        <span class="shrink-0 rounded bg-surface-overlay px-1.5 text-[9px] font-bold text-text-secondary">SEG</span>
        <span class="shrink-0 font-mono text-[10px] text-text-secondary">{l.dur}</span>
      </div>
      {/* Parts strip: renders the segment as an ordered sequence of takes so export
          inclusion is explicit. Solid chips ship in order; ghost chips are kept Alternatives
          sitting in their timeline position that can be included with one click. */}
      <Show when={l.parts.length}>
        <div class="flex flex-wrap items-center gap-1.5 border-t border-dashed border-border px-2.5 py-1.5">
          <For each={l.parts}>
            {(pt) => (
              <Show
                when={pt.ships}
                fallback={
                  <button
                    onClick={() => { proj.actions.setTakeState(pt.segmentId, pt.takeId, "active"); flashIncluded(pt.takeId); }}
                    title="Kept as an Alternative (not in the cut). Click to include it in the export, right here in the sequence."
                    class="flex items-center gap-1 rounded border border-dashed border-take-alternative/60 px-1.5 py-0.5 text-[10px] text-text-secondary hover:border-take-alternative hover:bg-take-alternative/10 hover:text-text-primary"
                  >
                    <span class="text-take-alternative">○</span>
                    Take {pt.n} · {pt.dur}
                    <span class="text-take-alternative">+ include</span>
                  </button>
                }
              >
                <span
                  title={props.playingTakeId === pt.takeId ? `Take ${pt.n} · now playing in the assembled preview` : `Take ${pt.n} ships in the cut (Good)`}
                  class={
                    "flex items-center gap-1 rounded border px-1.5 py-0.5 text-[10px] text-text-primary " +
                    (props.playingTakeId === pt.takeId
                      ? "border-accent bg-accent-soft ring-1 ring-accent"
                      : "border-border bg-surface")
                  }
                >
                  <Show when={props.playingTakeId === pt.takeId} fallback={<span class="text-take-active">●</span>}>
                    <Icon name="play" size={9} class="text-accent" />
                  </Show>
                  Take {pt.n} · {pt.dur}
                </span>
              </Show>
            )}
          </For>
        </div>
      </Show>
      <Show when={l.markers.length}>
        <div class="flex flex-col border-t border-dashed border-border">
          <For each={l.markers}>
            {(m) => (
              <div
                onClick={() => props.onFocusMarker?.(m.markerId)}
                class={
                  "ml-4 flex items-center gap-2 border-l-2 py-1.5 pl-3 pr-2.5 text-sm " +
                  (m.promoted ? "border-warn/50 bg-warn/10 " : "border-border ") +
                  (m.markerId === props.focusedMarkerId ? "ring-1 ring-inset ring-accent" : "")
                }
              >
                <Icon
                  name={m.icon === "star" ? "star" : "flag"}
                  size={12}
                  class={"shrink-0 " + (m.icon === "star" ? "text-warn" : "text-text-secondary")}
                />
                <span class="shrink-0 font-mono text-[10px] text-text-secondary">{m.time}</span>
                <Show
                  when={m.promoted}
                  fallback={
                    <button
                      onClick={() => proj.actions.togglePromote(m.segmentId, m.takeId, m.markerId)}
                      class="flex flex-1 items-center gap-1.5 rounded border border-dashed border-border px-2 py-1 text-left text-[11px] text-text-secondary hover:border-warn hover:bg-warn/10 hover:text-warn"
                    >
                      <Icon name="plus" size={11} /> promote “{m.label}” to chapter
                    </button>
                  }
                >
                  <ChapterInput
                    value={m.chapter ?? m.label}
                    warn
                    onCommit={(v) => proj.actions.setMarkerLabel(m.segmentId, m.takeId, m.markerId, v)}
                  />
                  <span class="shrink-0 rounded bg-warn/20 px-1.5 text-[9px] font-bold text-warn">MARK</span>
                  <button
                    onClick={() => proj.actions.togglePromote(m.segmentId, m.takeId, m.markerId)}
                    class="flex shrink-0 cursor-pointer items-center px-0.5 text-text-secondary hover:text-danger"
                    title="Unpromote"
                  >
                    <Icon name="x" size={12} />
                  </button>
                </Show>
              </div>
            )}
          </For>
        </div>
      </Show>
    </div>
  );
}

function OutputRail() {
  const proj = useProject();
  return (
    <div class="grid-cell-flex relative gap-3 overflow-y-auto bg-surface-raised p-3" style={{ "grid-area": "rail" }}>
      <ModuleName name="Output Rail" pos="right-2 top-2" />
      <div class="text-xs font-semibold uppercase tracking-wide text-text-secondary">Output</div>
      {/* Lead with duration and chapter count as stat tiles, followed by icon-led format lines. */}
      <div class="grid grid-cols-2 gap-2">
        <div class="flex flex-col gap-0.5 rounded-md border border-border bg-surface-inset p-2.5">
          <span class="flex items-center gap-1.5 text-[10px] uppercase tracking-wide text-text-secondary">
            <Icon name="clock" size={11} /> Duration
          </span>
          <span class="font-mono text-lg font-semibold text-text-primary">{fmtChapter(proj.totalOutputMs())}</span>
        </div>
        <div class="flex flex-col gap-0.5 rounded-md border border-border bg-surface-inset p-2.5">
          <span class="flex items-center gap-1.5 text-[10px] uppercase tracking-wide text-text-secondary">
            <Icon name="bookmark" size={11} /> Chapters
          </span>
          <span class="font-mono text-lg font-semibold text-text-primary">{proj.chapterCount()}</span>
        </div>
      </div>
      <div class="flex flex-col gap-1.5 text-xs text-text-secondary">
        <span class="flex items-center gap-2"><Icon name="film" size={12} /> MP4, codec copy</span>
      </div>
      <div class="rounded-md border border-border bg-surface-inset p-2 text-xs text-text-secondary">
        No re-encode: lossless and fast. Chapters embed as metadata
        (DaVinci-compatible).
      </div>
    </div>
  );
}

export function ExportPrep() {
  const proj = useProject();
  // flat marker list (across lanes) for keyboard focus + promote.
  const markers = createMemo(() => proj.exportLanes().flatMap((l) => l.markers));
  const [focusedMarkerId, setFocusedMarkerId] = createSignal<number | undefined>();
  const focused = () => focusedMarkerId() ?? markers()[0]?.markerId;
  const moveFocus = (d: number) => {
    const list = markers();
    const i = Math.max(0, list.findIndex((m) => m.markerId === focused()));
    const next = list[(i + d + list.length) % list.length];
    if (next) setFocusedMarkerId(next.markerId);
  };
  const togglePromoteFocused = () => {
    const m = markers().find((x) => x.markerId === focused());
    if (m) proj.actions.togglePromote(m.segmentId, m.takeId, m.markerId);
  };

  // Assembled-cut preview: plays every shipping take back-to-back on a virtual timeline.
  // The plan maps each GOP to (seq, baseMs) in output order using backend durations; desktop-only,
  // and keyed remount on plan change cancels any prior session.
  const [assembled, setAssembled] = createSignal<Array<{ seq: number; baseMs: number }> | undefined>();
  const [assembledState, setAssembledState] = createSignal<PreviewState | undefined>();
  const [assembledApi, setAssembledApi] = createSignal<TakePlayerApi | undefined>();
  const [assembledBusy, setAssembledBusy] = createSignal(false);
  // Current position in the assembled cut (ms), driving the timeline strip playhead.
  const [assembledMs, setAssembledMs] = createSignal<number | undefined>();
  // Currently playing shipping take, computed with the same ordered accumulation as the
  // playhead and timeline blocks so the highlighted chip matches the frame on screen.
  const playingTakeId = createMemo<number | undefined>(() => {
    if (!assembled() || assembledMs() == null) return undefined;
    const ms = assembledMs()!;
    let off = 0;
    for (const l of proj.exportLanes()) {
      for (const pt of l.parts.filter((q) => q.ships)) {
        if (ms < off + pt.durMs) return pt.takeId;
        off += pt.durMs;
      }
    }
    return undefined;
  });
  // Trick-play hover preview on the timeline strip and theater scrubber. Fetches 160x90 JPEG
  // GOP keyframes via tauriThumb (protocol or invoke transport), cached per seq with one
  // request in flight; in demo/sim mode the popup shows the hover timestamp only.
  const [hoverThumb, setHoverThumb] = createSignal<{ cx: number; cy: number; t: number; uri?: string } | undefined>();
  // Local per-component cache — separate from thumbScheduler's shared cache (see the matching
  // comment in CaptureEdit.tsx). Values can be blob: object URLs under the protocol transport
  // (tauriThumb), so revoke them on unmount or they leak for the rest of the app's process life.
  const thumbCache = new Map<number, string | null>();
  onCleanup(() => { for (const v of thumbCache.values()) if (v?.startsWith("blob:")) URL.revokeObjectURL(v); });
  let thumbInflight = false;
  const requestThumb = (seq: number | undefined, cx: number, cy: number, t: number) => {
    const cached = seq != null ? thumbCache.get(seq) : undefined;
    setHoverThumb({ cx, cy, t, uri: cached ?? undefined });
    if (seq == null || thumbCache.has(seq) || thumbInflight || !hasTauri()) return;
    thumbInflight = true;
    void tauriThumb(seq)
      .then((uri) => {
        thumbCache.set(seq, uri);
        setHoverThumb((h) => (h ? { ...h, uri: uri ?? h.uri } : h));
      })
      .catch(() => thumbCache.set(seq, null))
      .finally(() => { thumbInflight = false; });
  };
  /** Output-ms → absolute GOP seq: exact via the assembled plan when open, else
   *  proportional inside the take that owns this span (good enough for trick-play). */
  const seqAtMs = (ms: number): number | undefined => {
    const plan = assembled();
    if (plan?.length) {
      let cur = plan[0];
      for (const p of plan) { if (p.baseMs <= ms) cur = p; else break; }
      return cur.seq;
    }
    let off = 0;
    for (const l of proj.exportLanes()) {
      for (const pt of l.parts.filter((q) => q.ships)) {
        if (ms < off + pt.durMs) {
          for (const s of proj.project.segments) {
            const t = s.takes.find((tk) => tk.id === pt.takeId);
            if (t) {
              const span = Math.max(0, t.bufferRange.lastGopIndex - t.bufferRange.firstGopIndex);
              return t.bufferRange.firstGopIndex + Math.round(((ms - off) / Math.max(1, pt.durMs)) * span);
            }
          }
          return undefined;
        }
        off += pt.durMs;
      }
    }
    return undefined;
  };
  const hoverScrub = (e: PointerEvent & { currentTarget: HTMLElement }) => {
    const r = e.currentTarget.getBoundingClientRect();
    const d = proj.totalOutputMs();
    if (!d || !r.width) return;
    const ms = Math.max(0, Math.min(d, ((e.clientX - r.left) / r.width) * d));
    requestThumb(seqAtMs(ms), e.clientX, r.top, ms);
  };
  const closeAssembled = () => { setAssembled(undefined); setAssembledState(undefined); setAssembledApi(undefined); setAssembledMs(undefined); };
  // Stale-plan guard: the plan snapshots shipping takes' GOP ranges, so structural changes
  // (delete, discard, undo/redo, or switching projects) while previewing would leave the
  // player on removed media. Close the preview on id or keep-state changes while ignoring
  // durationMs/bufferRange updates so ongoing recording growth does not disrupt playback.
  createEffect(on(
    () => JSON.stringify(proj.project.segments.map((s) => [s.id, s.takes.map((t) => [t.id, t.state])])),
    () => {
      if (assembled()) {
        log.info("preview", "assembled preview closed: segments/takes changed since it opened");
        closeAssembled();
      }
    },
    { defer: true },
  ));
  // Space/Pause controls the assembled preview whenever a shippable cut exists, including
  // from the placeholder play button, so pressing Space does not fall through to capture
  // pause. While loading, toggle is a no-op until the player reports ready; when nothing is
  // shippable, Space falls through to capture pause.
  useModePlayback(() => ({
    ownsPauseCommand: !!assembled() || proj.totalOutputMs() > 0,
    toggle: () => {
      if (assembled()) assembledApi()?.toggle();
      else void playAssembled();
    },
  }));
  const playAssembled = async () => {
    if (assembled()) { closeAssembled(); return; } // toggle off → back to placeholder
    if (!hasTauri()) { setExportStatus("Assembled preview needs the desktop app (not available in demo/sim)."); return; }
    if (assembledBusy()) return;
    setAssembledBusy(true);
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      const plan: Array<{ seq: number; baseMs: number }> = [];
      let base = 0;
      let skipped = 0; // shipping takes whose footage is gone (pre-spool runs, swept spools)
      for (const seg of proj.project.segments) {
        for (const t of seg.takes) {
          if (!shipsToOutput(t.state)) continue;
          const durs = await invoke<Array<[number, number]>>("get_gop_durations", {
            firstSeq: t.bufferRange.firstGopIndex,
            lastSeq: t.bufferRange.lastGopIndex,
          });
          if (!durs.length) { skipped++; continue; }
          for (const [seq, durMs] of durs) {
            plan.push({ seq, baseMs: base });
            base += durMs;
          }
        }
      }
      if (!plan.length) {
        setExportStatus("Nothing to preview: no shipping takes have available footage.");
        return;
      }
      // Report skipped takes explicitly so missing on-disk footage is never hidden silently.
      setExportStatus(skipped > 0 ? `Previewing without ${skipped} take${skipped === 1 ? "" : "s"} · footage no longer on disk` : "");
      log.info("action", `assembled preview: ${plan.length} GOP(s), ~${Math.round(base / 1000)}s${skipped ? `, ${skipped} take(s) skipped (no footage)` : ""}`);
      setAssembled(plan);
    } catch (e) {
      log.error("action", `assembled preview failed: ${e}`);
      setExportStatus(`Preview failed: ${e}`);
    } finally {
      setAssembledBusy(false);
    }
  };

  // Export status line (no toast system) — surfaces save-dialog/export progress + result.
  const [exportStatus, setExportStatus] = createSignal("");
  const [exportWarning, setExportWarning] = createSignal("");
  createEffect(() => {
    const status = exportStatus();
    if (!status || status === "Exporting…") return;
    const timer = setTimeout(() => setExportStatus(""), 8000);
    onCleanup(() => clearTimeout(timer));
  });
  // Export MP4 via native save dialog and backend `export_project`: walks the derived EDL
  // in segment order, concatenates every shipping take, and embeds chapter metadata from
  // segment starts and promoted markers.
  const doExport = async () => {
    if (proj.totalOutputMs() <= 0) {
      setExportWarning("");
      setExportStatus(`Nothing to export. Record a Take or mark one ${stateLabel("active")}.`);
      return;
    }
    log.info("action", "export project → save dialog");
    if (!hasTauri()) { setExportStatus("Export needs the desktop app (not available in demo/sim)."); return; }
    try {
      const { save } = await import("@tauri-apps/plugin-dialog");
      const { invoke } = await import("@tauri-apps/api/core");
      const path = await save({ title: "Export MP4", defaultPath: "retake-export.mp4", filters: [{ name: "MP4 video", extensions: ["mp4"] }] });
      if (!path) { setExportStatus(""); return; } // cancelled
      setExportWarning("");
      setExportStatus("Exporting…");
      const res = await invoke<{ success: boolean; output_path?: string; error?: string; warning?: string; gops_exported: number }>(
        "export_project", { outputPath: path },
      );
      log.info("action", `export_project result: ${JSON.stringify(res)}`);
      setExportStatus(res?.success ? `Exported ${res.gops_exported} GOPs → ${res.output_path}` : res?.error ?? "Could not save the video.");
      if (res?.success) setExportWarning(res.warning ?? "");
    } catch (e) {
      log.error("action", `export failed: ${e}`);
      setExportStatus("Could not export the video. Check the log for details.");
    }
  };
  const copyChapters = async () => {
    log.info("action", "copy chapters");
    const text = proj.exportLanes().map((l) => l.chapter).filter(Boolean).join("\n");
    try { await navigator.clipboard.writeText(text); setExportStatus(`Copied ${proj.chapterCount()} chapters`); }
    catch { setExportStatus("Couldn't copy to clipboard"); }
  };
  const exportActions = (): OverflowItem[] => [
    { id: "export", label: "Export MP4", icon: <Icon name="export" size={13} />, variant: "primary", title: "Export the recording to an MP4 (E)", onClick: doExport },
    { id: "copy", label: "Copy chapters", icon: <Icon name="copy" size={13} />, title: "Copy the chapter list to the clipboard", onClick: copyChapters },
    { id: "settings", label: "Output settings", icon: <Icon name="settings" size={13} />, title: "Output settings (coming soon)", onClick: () => { setExportStatus("Output settings coming soon"); log.info("action", "output-settings: not implemented"); } },
  ];

  useCommands([
    { id: "export.run", title: "Export MP4", group: "Export-Prep", keys: ["e"], run: doExport },
    { id: "export.marker.next", title: "Next marker", group: "Export-Prep", keys: ["j", "arrowdown"], run: () => moveFocus(1) },
    { id: "export.marker.prev", title: "Previous marker", group: "Export-Prep", keys: ["k", "arrowup"], run: () => moveFocus(-1) },
    { id: "export.promote", title: "Promote/unpromote focused marker", group: "Export-Prep", keys: ["p"], run: togglePromoteFocused },
  ]);
  const [vp, setVp] = createStore<ViewportControlsValue>({
    size: "m", forceAspect: "auto", statsOverlay: false, force2Col: false,
  });
  // The assembled-preview viewport follows the SAME conventions as the other modules
  // (aspect-BOUND box + ⋯ Size/Aspect controls, mirroring CaptureEdit): the preview band's
  // height comes from the Size preset, and the video box is centered with a real
  // CSS aspect-ratio instead of stretch-to-fill.
  const ASPECT_CSS: Record<ViewportControlsValue["forceAspect"], string> = {
    auto: "16 / 9",
    "16-9": "16 / 9",
    "9-16": "9 / 16",
    "1-1": "1 / 1",
  };
  const SIZE_H: Record<ViewportControlsValue["size"], number> = { s: 150, m: 210, l: 300 };
  // Manual resize (vertical): the ⋯ "Manual resize" enters resize mode; a row-resize divider
  // under the preview drags its height, CLAMPED so the lanes below always keep room (the
  // vertical split means height is the contested axis). Size presets reset the fine-tune.
  const [previewH, setPreviewH] = createSignal<number | undefined>(undefined);
  const [resizeMode, setResizeMode] = createSignal(false);
  const bandH = () => previewH() ?? SIZE_H[vp.size];
  // Theater mode expands the preview band in place without reparenting the MSE player.
  // Esc or the close button exits.
  const [theater, setTheater] = createSignal(false);
  createEffect(() => {
    if (!theater()) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        setTheater(false);
      }
    };
    window.addEventListener("keydown", onKey, { capture: true });
    onCleanup(() => window.removeEventListener("keydown", onKey, { capture: true }));
  });
  const MIN_H = 110;
  const maxH = () => Math.max(MIN_H, Math.round(window.innerHeight * 0.55));
  const startResize = (e: PointerEvent) => {
    e.preventDefault();
    const startY = e.clientY;
    const startH = bandH();
    const move = (ev: PointerEvent) =>
      setPreviewH(Math.min(maxH(), Math.max(MIN_H, startH + (ev.clientY - startY))));
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      setResizeMode(false); // auto-exit on release (mirrors Capture-Edit)
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };
  return (
    <div class="flex min-h-0 flex-1 flex-col bg-surface text-text-primary">
      {/* Trick-play popup uses fixed positioning so the strip's overflow-hidden cannot
          clip it; displays the hover frame or timestamp while loading or in sim mode. */}
      <Show when={hoverThumb()}>
        {(h) => (
          <div
            data-rf-name="Trick-play thumb"
            class="pointer-events-none fixed z-[95] -translate-x-1/2 overflow-hidden rounded border border-white/30 bg-black shadow-xl"
            style={{ left: `${h().cx}px`, top: `${Math.max(4, h().cy - 112)}px` }}
          >
            <Show
              when={h().uri}
              fallback={<div class="flex h-[90px] w-[160px] items-center justify-center text-[10px] text-text-secondary">·</div>}
            >
              <img src={h().uri} alt="" class="block h-[90px] w-[160px] object-cover" />
            </Show>
            <div class="bg-black/80 px-1 py-px text-center font-mono text-[9px] text-white">{fmtChapter(h().t)}</div>
          </div>
        )}
      </Show>
      <div class="flex shrink-0 items-center gap-3 border-b border-border px-3 py-1.5">
        <span class="text-xs text-text-secondary">{proj.chapterCount()} chapters · {fmtChapter(proj.totalOutputMs())} output</span>
      </div>

      <Show when={exportWarning()}>
        {(warning) => (
          <p role="status" class="shrink-0 whitespace-normal break-words border-b border-warn/30 bg-surface-raised px-3 py-2 text-xs text-warn">
            {warning()}
          </p>
        )}
      </Show>
      <div
        class="grid min-h-0 flex-1 gap-1 bg-border p-1
          [grid-template-columns:minmax(0,1fr)] [grid-template-rows:auto_minmax(0,1fr)_auto_56px]
          [grid-template-areas:'preview'_'lanes'_'rail'_'actionbar']
          narrow:[grid-template-columns:minmax(0,1fr)_300px] narrow:[grid-template-rows:auto_minmax(0,1fr)_56px]
          narrow:[grid-template-areas:'preview_preview'_'lanes_rail'_'actionbar_actionbar']"
      >
        {/* preview band — same viewport conventions as the other modules: the band height
            follows the Size preset and the video box is aspect-BOUND + centered (not
            stretch-to-fill), with the ⋯ Size/Aspect controls in the module corner. */}
        <div class="grid-cell-flex relative" style={{ "grid-area": "preview" }}>
          <Show when={!theater()}><ModuleName name="Assembled Preview" pos="left-1/2 top-2 -translate-x-1/2" /></Show>
          <div
            class={
              "relative flex items-center justify-center overflow-hidden bg-surface-raised" +
              (theater() ? " !fixed !inset-0 !z-[90] bg-black p-4" : "")
            }
            style={{ height: theater() ? undefined : `${bandH()}px` }}
          >
            <Show when={theater()}>
              {/* click the video area to play/pause the assembled cut (standard behavior). */}
              <Show when={assembled()}>
                <div class="absolute inset-0 z-[6] cursor-pointer" onClick={() => assembledApi()?.toggle()} />
              </Show>
              <button
                onClick={() => setTheater(false)}
                title="Exit theater (Esc)"
                class="absolute right-3 top-3 z-30 flex h-9 w-9 items-center justify-center rounded-full border border-white/40 bg-black/60 text-white shadow-lg backdrop-blur-sm hover:bg-black/80"
              >
                <Icon name="x" size={15} />
              </button>
              {/* Theater scrubber for the assembled cut: click-to-seek across the full output
                  with segment boundaries marked as ticks. */}
              <Show when={assembled()}>
                <div class="absolute inset-x-6 bottom-4 z-30 flex items-center gap-3 rounded-lg bg-black/60 px-3 py-2 backdrop-blur-sm">
                  <button
                    onClick={() => assembledApi()?.toggle()}
                    title={assembledState() === "playing" ? "Pause" : "Play"}
                    class="flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-white/15 text-white hover:bg-accent"
                  >
                    <Icon name={assembledState() === "playing" ? "pause" : assembledState() === "ended" ? "replay" : "play"} size={13} />
                  </button>
                  <div
                    data-rf-name="Theater scrubber"
                    class="relative h-2 min-w-0 flex-1 cursor-pointer rounded-full bg-white/20"
                    onPointerMove={hoverScrub}
                    onPointerLeave={() => setHoverThumb(undefined)}
                    onPointerDown={(e) => {
                      const r = e.currentTarget.getBoundingClientRect();
                      const d = proj.totalOutputMs();
                      if (!d || !r.width) return;
                      assembledApi()?.seekMs(Math.max(0, Math.min(d, ((e.clientX - r.left) / r.width) * d)));
                    }}
                  >
                    <div
                      class="absolute inset-y-0 left-0 rounded-full bg-accent"
                      style={{ width: `${Math.min(100, ((assembledMs() ?? 0) / Math.max(1, proj.totalOutputMs())) * 100)}%` }}
                    />
                    {/* segment boundaries */}
                    <For each={proj.exportLanes().slice(0, -1)}>
                      {(l) => {
                        const endPct = () => {
                          let off = 0;
                          for (const x of proj.exportLanes()) {
                            off += x.parts.filter((pt) => pt.ships).reduce((a, pt) => a + pt.durMs, 0);
                            if (x.segmentId === l.segmentId) break;
                          }
                          return (off / Math.max(1, proj.totalOutputMs())) * 100;
                        };
                        return <span title={l.name} class="absolute top-1/2 h-3 w-px -translate-y-1/2 bg-white/70" style={{ left: `${endPct()}%` }} />;
                      }}
                    </For>
                  </div>
                  <span class="shrink-0 font-mono text-xs text-white">
                    {fmtChapter(assembledMs() ?? 0)} / {fmtChapter(proj.totalOutputMs())}
                  </span>
                </div>
              </Show>
            </Show>
            <div
              class={
                "relative flex h-full max-w-full items-center justify-center overflow-hidden bg-black text-4xl text-text-secondary" +
                // Faint ring so the frame stays visible against the black theater backdrop.
                (theater() ? " ring-1 ring-white/15 shadow-[0_0_60px_rgba(0,0,0,0.7)]" : "")
              }
              style={{ "aspect-ratio": ASPECT_CSS[vp.forceAspect] }}
            >
              <div class="absolute left-1.5 top-1.5 z-10 rounded bg-black/55 px-2 py-0.5 text-xs text-white backdrop-blur-sm">
                Assembled preview · {fmtChapter(proj.totalOutputMs())}
                <Show when={assembled()}>
                  <button onClick={closeAssembled} title="Close preview (back to placeholder)" class="ml-2 text-white/70 hover:text-white">✕</button>
                </Show>
              </div>
              <Show
                when={assembled()}
                fallback={
                  <button
                    data-rf-name="Play assembled preview"
                    onClick={() => void playAssembled()}
                    title="Play the assembled cut: every shipping take, in order"
                    class="flex h-16 w-16 items-center justify-center rounded-full bg-white/10 text-text-primary transition-colors hover:bg-accent hover:text-accent-contrast"
                  >
                    <Show when={!assembledBusy()} fallback={<span class="text-sm">…</span>}>
                      <Icon name="play" size={26} />
                    </Show>
                  </button>
                }
              >
                {(plan) => (
                  <TakePlayer
                    firstSeq={0}
                    lastSeq={0}
                    plan={plan()}
                    durationMs={proj.totalOutputMs()}
                    takeName="Assembled cut"
                    onState={setAssembledState}
                    onTime={setAssembledMs}
                    ready={setAssembledApi}
                    onCancel={closeAssembled}
                  />
                )}
              </Show>
            </div>
            {/* simple transport: click video region toggles; state chip bottom-left */}
            <Show when={assembled() && assembledState()}>
              <button
                onClick={() => assembledApi()?.toggle()}
                class="absolute bottom-1.5 left-1.5 z-10 rounded bg-black/55 px-2 py-0.5 text-xs text-white backdrop-blur-sm hover:bg-black/75"
              >
                <Icon name={assembledState() === "playing" ? "pause" : assembledState() === "ended" ? "replay" : "play"} size={11} />
              </button>
            </Show>
            {/* Hide viewport controls in theater mode so only the exit button appears. */}
            <Show when={!theater()}>
              <ViewportControls
                value={vp}
                onChange={(k, val) => {
                  setVp(k as keyof ViewportControlsValue, val as never);
                  if (k === "size") setPreviewH(undefined); // preset resets the manual fine-tune
                }}
                onManualResize={() => setResizeMode(true)}
                onFullscreen={() => setTheater((v) => !v)}
                show={{ force2Col: false }}
              />
            </Show>
            {/* Manual-resize divider for preview band height, hidden in theater mode. */}
            <Show when={resizeMode() && !theater()}>
              <div
                onPointerDown={startResize}
                title="Drag to resize the preview · release to exit"
                class="absolute inset-x-0 bottom-0 z-20 h-2 cursor-row-resize bg-accent/60 hover:bg-accent"
              />
            </Show>
          </div>
          {/* Assembled-cut timeline strip: renders every shipping take left-to-right in output
              order with width proportional to duration, grouped per segment. Clicking a block
              seeks the open assembled preview or starts it. */}
          <Show when={proj.totalOutputMs() > 0}>
            <div
              data-rf-name="Assembled timeline"
              class="flex h-12 shrink-0 items-stretch overflow-hidden border-t border-border bg-surface px-1 py-1.5"
            >
              <div
                class="relative flex min-w-0 flex-1 items-stretch gap-px"
                onPointerMove={hoverScrub}
                onPointerLeave={() => setHoverThumb(undefined)}
              >
                <For each={proj.exportLanes()}>
                  {(l) => {
                    // cumulative ms offset of this lane's start (lane.start is formatted; recompute)
                    const laneOffsetMs = () => {
                      let off = 0;
                      for (const x of proj.exportLanes()) {
                        if (x.segmentId === l.segmentId) break;
                        off += x.parts.filter((pt) => pt.ships).reduce((a, pt) => a + pt.durMs, 0);
                      }
                      return off;
                    };
                    return (
                      <div
                        class="flex min-w-0 flex-col gap-0.5 border-r border-border/60 pr-px last:border-r-0"
                        style={{ "flex-grow": String(Math.max(1, l.parts.filter((pt) => pt.ships).reduce((a, pt) => a + pt.durMs, 0))), "flex-basis": "0" }}
                        title={`${l.name} · starts ${l.start}`}
                      >
                        {/* Chapter flag tick and label positioned above the segment start. */}
                        <div class="flex min-w-0 items-center gap-1 overflow-hidden">
                          <span class="h-2 w-px shrink-0 bg-accent/70" />
                          <span class="truncate text-[8px] leading-none text-text-secondary">{l.chapter}</span>
                        </div>
                        <div class="flex min-h-0 flex-1 items-stretch gap-px">
                          <For each={l.parts.filter((pt) => pt.ships)}>
                            {(pt) => {
                              const blockOffsetMs = () => {
                                let off = laneOffsetMs();
                                for (const x of l.parts.filter((q) => q.ships)) {
                                  if (x.takeId === pt.takeId) break;
                                  off += x.durMs;
                                }
                                return off;
                              };
                              return (
                                <button
                                  onClick={() => {
                                    // Seek slightly past the take boundary (+40ms, about 1 frame)
                                    // so seeking to an exact boundary does not resolve to the
                                    // preceding keyframe from the previous take.
                                    if (assembledApi()) assembledApi()!.seekMs(blockOffsetMs() + 40);
                                    else void playAssembled();
                                  }}
                                  title={`${l.name} · Take ${pt.n} · ${pt.dur} · click to ${assembledApi() ? "seek here" : "play the cut"}`}
                                  class={
                                    "min-w-[6px] rounded-[3px] transition-colors " +
                                    (playingTakeId() === pt.takeId
                                      ? "bg-take-active ring-1 ring-inset ring-accent"
                                      : justIncluded() === pt.takeId
                                        ? "animate-pulse bg-take-active ring-1 ring-accent"
                                        : "bg-take-active/70 hover:bg-take-active")
                                  }
                                  style={{ "flex-grow": String(Math.max(1, pt.durMs)), "flex-basis": "0" }}
                                />
                              );
                            }}
                          </For>
                        </div>
                      </div>
                    );
                  }}
                </For>
                {/* playhead — fed by the assembled player's onTime; the strip IS the scrubber's map */}
                <Show when={assembled() && assembledMs() != null}>
                  <div
                    data-rf-name="Timeline playhead"
                    class="pointer-events-none absolute inset-y-0 z-10 w-px bg-accent shadow-[0_0_3px_var(--token-accent)]"
                    style={{ left: `${Math.min(100, (assembledMs()! / Math.max(1, proj.totalOutputMs())) * 100)}%` }}
                  />
                </Show>
              </div>
              <span class="ml-1.5 flex shrink-0 items-center font-mono text-[10px] text-text-secondary">
                <Show when={assembled() && assembledMs() != null} fallback={fmtChapter(proj.totalOutputMs())}>
                  {fmtChapter(assembledMs()!)} / {fmtChapter(proj.totalOutputMs())}
                </Show>
              </span>
            </div>
          </Show>
        </div>

        {/* segment lanes */}
        <div class="grid-cell-flex relative bg-surface-raised" style={{ "grid-area": "lanes" }}>
          <ModuleName name="Segment Lanes" pos="right-2 top-1.5" />
          <div class="flex items-center justify-between border-b border-border px-3 py-2 text-[10px] font-semibold uppercase tracking-wide text-text-secondary">
            <span>Segments &amp; chapters</span>
            <span>{proj.exportLanes().length} segment{proj.exportLanes().length === 1 ? "" : "s"}</span>
          </div>
          <div class="module-content gap-2 overflow-y-auto p-3">
            {/* Inclusion legend explaining the chip indicators below: Good takes ship
                automatically in order, while Alternatives stay out of the cut until included. */}
            <Show when={proj.exportLanes().length}>
              <div class="flex flex-wrap items-center gap-x-3 gap-y-1 rounded-md border border-border bg-surface-inset px-2.5 py-1.5 text-[11px] text-text-secondary">
                <span class="flex items-center gap-1"><span class="text-take-active">●</span> In the cut · ships automatically</span>
                <span class="flex items-center gap-1"><span class="text-take-alternative">○</span> Kept · not in the cut</span>
                <span class="text-text-secondary/70">Good takes ship in order. You don't select them.</span>
              </div>
            </Show>
            <For each={proj.exportLanes()}>
              {(l) => (
                <LaneCard lane={l} focusedMarkerId={focused()} playingTakeId={playingTakeId()} onFocusMarker={setFocusedMarkerId} />
              )}
            </For>
          </div>
        </div>

        <OutputRail />

        <div class="flex min-w-0 items-center gap-3 bg-surface-raised px-3" style={{ "grid-area": "actionbar" }}>
          <OverflowBar items={exportActions()} class="flex-1" />
          <span role="status" class="min-w-0 max-w-[60%] truncate text-xs text-text-secondary" title={exportStatus()}>
            {exportStatus() || `${proj.chapterCount()} chapters`}
          </span>
        </div>
      </div>
    </div>
  );
}
