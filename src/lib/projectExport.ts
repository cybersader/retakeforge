import { createEffect, createSignal, onCleanup } from "solid-js";
import { log } from "../logger";
import { hasTauri } from "./globalKeymap";
import { stateLabel } from "./takeStates";
import { fmtChapter } from "../demo/sampleProject";

const projectChanged = "Project changed during export setup. Check the project and retry.";
type ExportResult = { success: boolean; error?: string; warning?: string; output_path?: string; gops_exported?: number };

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
      setStatus("Exporting…");
      const lengthMs = totalOutputMs();
      const result = await invoke<ExportResult>("export_project", { outputPath });
      log.info("action", `export_project result: ${JSON.stringify(result)}`);
      const saved = exportedText(result.output_path ?? outputPath, lengthMs);
      setStatus(result.success ? saved : "");
      setWarning(result.success ? result.warning ?? "" : result.error ?? "Could not save the video.");
    } catch (error) {
      log.error("action", `export failed: ${error}`);
      setStatus("");
      // ProjectExport::capture rejects before the backend can return an ExportResult.
      setWarning(error === projectChanged ? projectChanged : "Could not export the video. Check the log for details.");
    }
  };
  const showAction = (message: string) => {
    setWarning("");
    setStatus(message);
  };
  return { run, status, warning, showAction };
}
