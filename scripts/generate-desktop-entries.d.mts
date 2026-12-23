export const STUDIO_DESKTOP_ID: "com.retakeforge.app.desktop";
export const REPLAY_DESKTOP_ID: "com.retakeforge.replay.desktop";

export interface DesktopEntryOptions {
  execPath: string;
  icon?: string;
  includeRebuildAction?: boolean;
}

export interface GeneratedDesktopEntry {
  filename: string;
  name: string;
  content: string;
}

export function sanitizeDesktopValue(value: string, label?: string): string;
export function formatDesktopExecArg(arg: string): string;
export function formatDesktopExec(execPath: string, args?: string[]): string;
export function renderStudioDesktopEntry(options: DesktopEntryOptions): string;
export function renderReplayDesktopEntry(options: DesktopEntryOptions): string;
export function generateDesktopEntries(
  options: DesktopEntryOptions & { outDir: string; dryRun?: boolean },
): GeneratedDesktopEntry[];
