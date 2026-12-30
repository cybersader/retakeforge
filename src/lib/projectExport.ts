import { createEffect, createSignal, onCleanup } from "solid-js";
import { log } from "../logger";
import { sanitizeLogError } from "./failureMessages";
import { hasTauri } from "./globalKeymap";
import { stateLabel } from "./takeStates";
import { fmtChapter } from "../demo/sampleProject";

const projectChanged = "Project changed during export setup. Check the project and retry.";
type ExportResult = { success: boolean; error?: string; warning?: string; output_path?: string; gops_exported?: number };

export interface NormalizedExportPath {
  path: string;
  /** True when normalization changed the dialog's returned path, so the Save dialog did not confirm overwriting `path`. */
  changed: boolean;
}

/**
 * Ensure the chosen MP4 export path ends with exactly one `.mp4` (case-insensitive) without
 * altering parent directories. Collapses repeated `.mp4` endings (for example GTK leaving the
 * default `.mp4` suffix behind) and appends `.mp4` when absent or after another ending.
 */
export function normalizeExportPath(rawPath: string): NormalizedExportPath {
  const sep = Math.max(rawPath.lastIndexOf("/"), rawPath.lastIndexOf("\\"));
  const dir = sep >= 0 ? rawPath.slice(0, sep + 1) : "";
  let name = sep >= 0 ? rawPath.slice(sep + 1) : rawPath;
  if (!name) return { path: rawPath, changed: false };
  while (/^.+\.mp4\.mp4$/i.test(name)) {
    name = name.slice(0, -4);
  }
  if (!/\.mp4$/i.test(name)) {
    name = `${name}.mp4`;
  }
  const path = `${dir}${name}`;
  return { path, changed: path !== rawPath };
}

/** The name of the file and the length of the video. The number of its groups is in the log. */
export function exportedText(path: string, lengthMs: number): string {
  return `Exported ${path.split(/[\\/]/).pop()} (${fmtChapter(lengthMs)})`;
}

/** Both views have a short progress line and a wrapping banner for anything requiring attention. */
export function createProjectExport(totalOutputMs: () => number, quick = false) {
  const [status, setStatus] = createSignal("");
  const [warning, setWarning] = createSignal("");
  createEffect(() => {
    if (!status() || status() === "Exporting…") return;
    const timer = setTimeout(() => setStatus(""), 8000);
    onCleanup(() => clearTimeout(timer));
  });

  const run = async () => {
    setStatus("");
    setWarning("");
    if (totalOutputMs() <= 0) {
      setWarning(`Nothing to export. Record a Take or mark one ${stateLabel("active")}.`);
      return;
    }
    if (!hasTauri()) {
      setWarning("Export needs the desktop app.");
      return;
    }
    try {
      const { save } = await import("@tauri-apps/plugin-dialog");
      const { invoke } = await import("@tauri-apps/api/core");
      const outputPath = await save({
        title: quick ? "Quick export MP4" : "Export MP4",
        defaultPath: "retake-export.mp4",
        filters: [{ name: "MP4 video", extensions: ["mp4"] }],
      });
      if (!outputPath) return;
      const target = normalizeExportPath(outputPath);
      setStatus("Exporting…");
      const lengthMs = totalOutputMs();
      const result = await invoke<ExportResult>("export_project", {
        outputPath: target.path,
        allowOverwrite: !target.changed,
      });
      if (result.success) {
        log.info("action", "Export finished", {
          command: "export_project",
          gops: result.gops_exported ?? 0,
          has_warning: Boolean(result.warning),
        });
      } else {
        log.warn("action", "Video not exported", {
          command: "export_project",
          error: sanitizeLogError(result.error ?? "unknown"),
        });
      }
      const saved = exportedText(result.output_path ?? target.path, lengthMs);
      setStatus(result.success ? saved : "");
      setWarning(result.success ? result.warning ?? "" : result.error ?? "Could not save the video. Choose another folder and try again.");
    } catch (error) {
      log.error("action", "Video not exported", {
        command: "export_project",
        error: sanitizeLogError(error),
      });
      setStatus("");
      // ProjectExport::capture rejects before the backend can return an ExportResult.
      setWarning(error === projectChanged ? projectChanged : "Could not export the video. Check disk space or folder permissions and try again.");
    }
  };
  const showAction = (message: string) => {
    setWarning("");
    setStatus(message);
  };
  return { run, status, warning, showAction };
}
