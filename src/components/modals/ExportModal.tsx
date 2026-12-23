/**
 * ExportModal: tabbed export modal (Quick Export, Export to Editor, Advanced).
 *
 * Opens when the user clicks "Export..." in the Export Bar dropdown or File > Export...
 */

import { createSignal, Show, For, Switch, Match } from "solid-js";
import type { JSX } from "solid-js";
import { save } from "@tauri-apps/plugin-dialog";
import { useAppState } from "../../context/AppStateProvider";
import { formatDuration } from "../../utils/formatDuration";
import { log } from "../../logger";

type ExportTab = "quick" | "editor";
type ExportFormat = "mp4" | "mkv" | "mov";
type ExportMode = "copy" | "reencode";
type EditorFormat = "fcpxml" | "edl" | "aaf" | "premiere";

interface Props {
  open: boolean;
  onClose: () => void;
}

export function ExportModal(props: Props): JSX.Element {
  const app = useAppState();

  // --- Local state ---
  const [exportTab, setExportTab] = createSignal<ExportTab>("quick");
  const [exportFormat, setExportFormat] = createSignal<ExportFormat>("mp4");
  const [exportMode, setExportMode] = createSignal<ExportMode>("copy");
  const [chaptersOpen, setChaptersOpen] = createSignal(false);
  const [editorFormat, setEditorFormat] = createSignal<EditorFormat>("fcpxml");
  const [includeAltTakes, setIncludeAltTakes] = createSignal(false);
  const [savePath, setSavePath] = createSignal("");
  const [exporting, setExporting] = createSignal(false);

  // --- Derived data ---
  const segmentCount = () => app.session.segments.length;

  const activeSegCount = () => {
    let count = 0;
    for (const seg of app.session.segments) {
      if (seg.takes.some((t) => t.state === "Active")) count++;
    }
    return count;
  };

  const totalDurationMs = () => {
    let total = 0;
    for (const seg of app.session.segments) {
      const active = seg.takes.find((t) => t.state === "Active");
      if (active && active.start_pts_ms !== null && active.end_pts_ms !== null) {
        total += active.end_pts_ms - active.start_pts_ms;
      }
    }
    return total;
  };

  const estimatedSizeMb = () => {
    // Rough estimate: bitrate * duration
    const kbps = app.stats().bitrate_kbps || 8000;
    const seconds = totalDurationMs() / 1000;
    return ((kbps * seconds) / 8 / 1024).toFixed(1);
  };

  const chapterSegments = () =>
    app.session.segments.filter((seg) =>
      seg.takes.some((t) => t.state === "Active"),
    );

  // --- Actions ---

  async function handleBrowse() {
    const filePath = await save({
      defaultPath: `retake-${Date.now()}.${exportFormat()}`,
      filters: [
        { name: "Video", extensions: [exportFormat()] },
      ],
    });
    if (filePath) {
      setSavePath(filePath);
    }
  }

  async function handleExport() {
    setExporting(true);
    try {
      log.action("export_modal", { tab: exportTab(), format: exportFormat(), mode: exportMode() });
      await app.exportRecording();
      props.onClose();
    } catch (e) {
      app.setFeedback(`Export error: ${e}`);
    } finally {
      setExporting(false);
    }
  }

  function handleCopyTimestamps() {
    const lines: string[] = [];
    let offset = 0;
    for (const seg of chapterSegments()) {
      const active = seg.takes.find((t) => t.state === "Active");
      if (!active) continue;
      const mins = Math.floor(offset / 60000);
      const secs = Math.floor((offset % 60000) / 1000);
      const timestamp = `${mins}:${secs.toString().padStart(2, "0")}`;
      const label = seg.label || `Segment ${seg.order + 1}`;
      lines.push(`${timestamp} ${label}`);
      if (active.start_pts_ms !== null && active.end_pts_ms !== null) {
        offset += active.end_pts_ms - active.start_pts_ms;
      }
    }
    navigator.clipboard.writeText(lines.join("\n")).catch(() => {});
    app.setFeedback("YouTube timestamps copied to clipboard");
  }

  function handleBackdropClick(e: MouseEvent) {
    if (e.target === e.currentTarget) {
      props.onClose();
    }
  }

  const tabs: { id: ExportTab; label: string }[] = [
    { id: "quick", label: "Quick Export" },
    { id: "editor", label: "Export to Editor" },
  ];

  const editorFormats: { id: EditorFormat; label: string; desc: string }[] = [
    { id: "fcpxml", label: "FCPXML", desc: "Final Cut Pro" },
    { id: "edl", label: "EDL", desc: "DaVinci Resolve" },
    { id: "aaf", label: "AAF", desc: "Avid Media Composer" },
    { id: "premiere", label: "Premiere XML", desc: "Adobe Premiere" },
  ];

  return (
    <Show when={props.open}>
      <div
        class="fixed inset-0 z-50 bg-black/50 flex items-center justify-center"
        onClick={handleBackdropClick}
      >
        <div class="bg-surface-raised border border-border rounded-xl shadow-2xl max-w-lg w-full mx-4 flex flex-col max-h-[85vh]">
          {/* Header */}
          <div class="flex items-center justify-between px-5 pt-4 pb-2 shrink-0">
            <h2 class="text-sm font-semibold text-text-primary">Export Session</h2>
            <button
              class="w-6 h-6 flex items-center justify-center rounded text-text-secondary hover:text-text-primary hover:bg-surface-inset transition-colors"
              onClick={() => props.onClose()}
            >
              ×
            </button>
          </div>

          {/* Tab bar */}
          <div class="flex gap-0 px-5 border-b border-border shrink-0">
            <For each={tabs}>
              {(tab) => (
                <button
                  class="px-3 py-2 text-xs font-medium border-b-2 transition-colors"
                  classList={{
                    "border-accent text-accent": exportTab() === tab.id,
                    "border-transparent text-text-secondary hover:text-text-primary": exportTab() !== tab.id,
                  }}
                  onClick={() => setExportTab(tab.id)}
                >
                  {tab.label}
                </button>
              )}
            </For>
          </div>

          {/* Tab content */}
          <div class="flex-1 overflow-y-auto px-5 py-4">
            <Switch>
              {/* ============ Quick Export ============ */}
              <Match when={exportTab() === "quick"}>
                <div class="space-y-4">
                  {/* Summary box */}
                  <div class="bg-surface-inset rounded-lg p-3 grid grid-cols-2 gap-x-4 gap-y-1 text-xs">
                    <span class="text-text-secondary">Segments</span>
                    <span class="text-text-primary text-right tabular-nums">{segmentCount()}</span>
                    <span class="text-text-secondary">Active takes</span>
                    <span class="text-text-primary text-right tabular-nums">{activeSegCount()}</span>
                    <span class="text-text-secondary">Total duration</span>
                    <span class="text-text-primary text-right tabular-nums">{formatDuration(totalDurationMs())}</span>
                    <span class="text-text-secondary">Estimated size</span>
                    <span class="text-text-primary text-right tabular-nums">{estimatedSizeMb()} MB</span>
                  </div>

                  {/* Format + Mode */}
                  <div class="grid grid-cols-2 gap-4">
                    {/* Format */}
                    <div>
                      <label class="block text-xs text-text-secondary mb-1.5">Format</label>
                      <div class="flex gap-1">
                        <For each={["mp4", "mkv", "mov"] as ExportFormat[]}>
                          {(fmt) => (
                            <button
                              class="px-2.5 py-1 text-xs rounded border transition-colors"
                              classList={{
                                "bg-accent text-accent-contrast border-accent": exportFormat() === fmt,
                                "bg-surface-inset text-text-primary border-border hover:border-accent/50": exportFormat() !== fmt,
                              }}
                              onClick={() => setExportFormat(fmt)}
                            >
                              {fmt.toUpperCase()}
                            </button>
                          )}
                        </For>
                      </div>
                    </div>

                    {/* Mode */}
                    <div>
                      <label class="block text-xs text-text-secondary mb-1.5">Mode</label>
                      <div class="flex gap-1">
                        <button
                          class="px-2.5 py-1 text-xs rounded border transition-colors"
                          classList={{
                            "bg-accent text-accent-contrast border-accent": exportMode() === "copy",
                            "bg-surface-inset text-text-primary border-border hover:border-accent/50": exportMode() !== "copy",
                          }}
                          onClick={() => setExportMode("copy")}
                        >
                          Codec Copy
                        </button>
                        <button
                          class="px-2.5 py-1 text-xs rounded border transition-colors"
                          classList={{
                            "bg-accent text-accent-contrast border-accent": exportMode() === "reencode",
                            "bg-surface-inset text-text-primary border-border hover:border-accent/50": exportMode() !== "reencode",
                          }}
                          onClick={() => setExportMode("reencode")}
                        >
                          Re-encode
                        </button>
                      </div>
                    </div>
                  </div>

                  {/* Save To */}
                  <div>
                    <label class="block text-xs text-text-secondary mb-1.5">Save To</label>
                    <div class="flex gap-2">
                      <input
                        type="text"
                        value={savePath()}
                        onInput={(e) => setSavePath(e.currentTarget.value)}
                        placeholder="Choose save location..."
                        class="flex-1 px-2.5 py-1.5 text-xs bg-surface-inset border border-border rounded text-text-primary placeholder:text-text-secondary/50 focus:outline-none focus:border-accent"
                      />
                      <button
                        class="px-3 py-1.5 text-xs font-medium rounded bg-surface-inset border border-border text-text-primary hover:bg-border transition-colors"
                        onClick={handleBrowse}
                      >
                        Browse
                      </button>
                    </div>
                  </div>

                  {/* Chapter Metadata (collapsible) */}
                  <div class="border border-border rounded-lg overflow-hidden">
                    <button
                      class="w-full flex items-center gap-2 px-3 py-2 text-xs hover:bg-surface-inset transition-colors"
                      onClick={() => setChaptersOpen(!chaptersOpen())}
                    >
                      <span
                        class="text-text-secondary transition-transform"
                        classList={{ "rotate-90": chaptersOpen() }}
                      >
                        ▸
                      </span>
                      <span class="text-text-primary font-medium">Chapter Metadata</span>
                      <span class="text-[10px] bg-accent/20 text-accent px-1.5 py-0.5 rounded-full tabular-nums">
                        {chapterSegments().length}
                      </span>
                      <div class="flex-1" />
                      <label
                        class="flex items-center gap-1.5 text-text-secondary"
                        onClick={(e) => e.stopPropagation()}
                      >
                        <input type="checkbox" checked class="accent-accent" />
                        <span>Include</span>
                      </label>
                    </button>

                    <Show when={chaptersOpen()}>
                      <div class="border-t border-border px-3 py-2 space-y-1.5">
                        <For each={chapterSegments()}>
                          {(seg) => {
                            const active = () => seg.takes.find((t) => t.state === "Active");
                            const startMs = () => active()?.start_pts_ms ?? 0;
                            return (
                              <div class="flex items-center gap-2 text-xs">
                                <span class="text-text-secondary tabular-nums w-12 shrink-0">
                                  {formatDuration(startMs())}
                                </span>
                                <input
                                  type="text"
                                  value={seg.label || `Segment ${seg.order + 1}`}
                                  class="flex-1 px-2 py-1 bg-surface-inset border border-border rounded text-text-primary text-xs focus:outline-none focus:border-accent"
                                />
                              </div>
                            );
                          }}
                        </For>
                        <button
                          class="text-[10px] text-accent hover:text-accent-hover transition-colors"
                          onClick={handleCopyTimestamps}
                        >
                          Copy YouTube Timestamps
                        </button>
                      </div>
                    </Show>
                  </div>
                </div>
              </Match>

              {/* ============ Export to Editor ============ */}
              <Match when={exportTab() === "editor"}>
                <div class="space-y-4">
                  {/* Format cards grid */}
                  <div class="grid grid-cols-2 gap-2">
                    <For each={editorFormats}>
                      {(fmt) => (
                        <button
                          class="p-3 rounded-lg border text-left transition-colors"
                          classList={{
                            "border-accent bg-accent/10": editorFormat() === fmt.id,
                            "border-border bg-surface-inset hover:border-accent/50": editorFormat() !== fmt.id,
                          }}
                          onClick={() => setEditorFormat(fmt.id)}
                        >
                          <div class="text-xs font-medium text-text-primary">{fmt.label}</div>
                          <div class="text-[10px] text-text-secondary mt-0.5">{fmt.desc}</div>
                        </button>
                      )}
                    </For>
                  </div>

                  {/* Includes info box */}
                  <div class="bg-surface-inset rounded-lg p-3 text-xs text-text-secondary space-y-1">
                    <div class="font-medium text-text-primary mb-1">Includes:</div>
                    <div>- Segment boundaries and labels</div>
                    <div>- Active take timecodes</div>
                    <div>- Chapter markers</div>
                    <div>- Source media reference</div>
                  </div>

                  {/* Alt takes checkbox */}
                  <label class="flex items-center gap-2 cursor-pointer">
                    <input
                      type="checkbox"
                      checked={includeAltTakes()}
                      onChange={(e) => setIncludeAltTakes(e.currentTarget.checked)}
                      class="accent-accent"
                    />
                    <span class="text-xs text-text-primary">
                      Include alternative takes as disabled clips
                    </span>
                  </label>
                </div>
              </Match>

            </Switch>
          </div>

          {/* Footer */}
          <div class="flex gap-2 justify-end px-5 py-3 border-t border-border shrink-0">
            <button
              class="px-3 py-1.5 text-xs font-medium rounded-md bg-surface-inset text-text-primary border border-border hover:bg-border transition-colors"
              onClick={() => props.onClose()}
            >
              Cancel
            </button>
            <button
              class="px-4 py-1.5 text-xs font-medium rounded-md bg-success text-white hover:bg-success-hover disabled:opacity-40 disabled:cursor-not-allowed transition-colors"
              disabled={exporting() || app.stats().gop_count === 0}
              onClick={handleExport}
            >
              {exporting() ? "Exporting..." : "Export"}
            </button>
          </div>
        </div>
      </div>
    </Show>
  );
}
