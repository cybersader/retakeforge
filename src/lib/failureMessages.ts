/**
 * Shared failure messages, path-free log sanitizers, and poll-failure deduplication
 * for Creator Mode. Kept pure and framework-free so every rule is unit-testable.
 */

const UNIX_PATH_RE = /(?:^|[\s("'`])(\/(?:[^\s"'`<>|:,;)]+\/)+[^\s"'`<>|:,;)]*)/g;
const WIN_PATH_RE = /\b[A-Za-z]:\\(?:[^\s"'`<>|:,;)]+\\)*[^\s"'`<>|:,;)]*/g;

function hintFromPathToken(raw: string): string {
  const normalized = raw.replace(/\\/g, "/");
  const base = normalized.slice(normalized.lastIndexOf("/") + 1);
  if (/^project-\d+/.test(base) || /^spool-/.test(base) || base.endsWith(".gopspool")) return base;
  const dot = base.lastIndexOf(".");
  if (dot > 0 && dot < base.length - 1) {
    const ext = base.slice(dot).toLowerCase();
    if (/^\.[a-z0-9]{1,12}$/.test(ext)) return ext;
  }
  return "file";
}

/** Remove full filesystem paths, em dashes, and newlines before writing an error to the log. */
export function sanitizeLogError(error: unknown): string {
  const raw =
    typeof error === "string"
      ? error
      : error &&
          typeof error === "object" &&
          "message" in error &&
          typeof (error as { message?: unknown }).message === "string"
        ? (error as { message: string }).message
        : String(error ?? "unknown error");
  return raw
    .replace(WIN_PATH_RE, (match) => hintFromPathToken(match))
    .replace(UNIX_PATH_RE, (match, pathPart: string) => match.slice(0, match.length - pathPart.length) + hintFromPathToken(pathPart))
    .replace(/\s*—\s*/g, ": ")
    .replace(/[\r\n]+/g, " ")
    .trim()
    .slice(0, 240);
}

export function isRecordingGuardError(error: unknown): boolean {
  const text = sanitizeLogError(error).toLowerCase();
  return text.includes("stop recording before");
}

export function isPermissionError(error: unknown): boolean {
  const text = sanitizeLogError(error).toLowerCase();
  return (
    text.includes("permission denied") ||
    text.includes("read-only") ||
    text.includes("not writable") ||
    text.includes("permissiondenied") ||
    text.includes("access is denied")
  );
}

export function isDiskFullError(error: unknown): boolean {
  const text = sanitizeLogError(error).toLowerCase();
  return (
    text.includes("no space left") ||
    text.includes("storagefull") ||
    text.includes("disk full") ||
    text.includes("drive is full") ||
    text.includes("quota")
  );
}

export function isDamagedFileError(error: unknown): boolean {
  const text = sanitizeLogError(error).toLowerCase();
  return text.includes("damaged") || text.includes("serde(") || text.includes("invalidjson");
}

export function isObsDisconnectedError(error: unknown): boolean {
  const text = sanitizeLogError(error).toLowerCase();
  return (
    text.includes("not connected") ||
    text.includes("connection refused") ||
    text.includes("connection reset") ||
    text.includes("broken pipe") ||
    text.includes("closed") ||
    text.includes("eof") ||
    text.includes("did not confirm") ||
    text.includes("could not reach") ||
    text.includes("timed out")
  );
}

export type WorkspaceAction =
  | "list"
  | "list-archived"
  | "create"
  | "open"
  | "rename"
  | "delete"
  | "restore"
  | "delete-archived";

/** One short sentence for every project-list failure: what did not happen, then what to do. */
export function workspaceActionError(action: WorkspaceAction, error: unknown): string {
  if (isRecordingGuardError(error)) {
    switch (action) {
      case "create":
        return "Could not create a project while recording. Stop recording and try again.";
      case "open":
        return "Could not open that project while recording. Stop recording and try again.";
      case "delete":
        return "Could not archive that project while recording. Stop recording and try again.";
      case "restore":
        return "Could not restore that project while recording. Stop recording and try again.";
      default:
        return "Stop recording and try again.";
    }
  }
  if (isDamagedFileError(error)) {
    if (action === "open") {
      return "Could not open that project because its file is damaged. Check the backup file or open another project.";
    }
    return "Could not read that project because its file is damaged. Check the backup file or try another project.";
  }
  if (isDiskFullError(error)) {
    switch (action) {
      case "create":
        return "Could not create the project because the drive is full. Free disk space and try again.";
      case "rename":
        return "Could not rename the project because the drive is full. Free disk space and try again.";
      default:
        return "Could not save the project change because the drive is full. Free disk space and try again.";
    }
  }
  if (isPermissionError(error)) {
    switch (action) {
      case "list":
      case "list-archived":
        return "Could not read the projects folder. Check folder permissions and reload.";
      case "create":
        return "Could not create the project because the folder is not writable. Check folder permissions and try again.";
      case "open":
        return "Could not open that project because the folder is not readable. Check folder permissions and try again.";
      case "rename":
        return "Could not rename the project because the folder is not writable. Check folder permissions and try again.";
      case "delete":
        return "Could not archive the project because the folder is not writable. Check folder permissions and try again.";
      case "restore":
        return "Could not restore the project because the folder is not writable. Check folder permissions and try again.";
      case "delete-archived":
        return "Could not delete the archived project because the folder is not writable. Check folder permissions and try again.";
    }
  }
  switch (action) {
    case "list":
      return "Could not load your projects. Check the projects folder and reload.";
    case "list-archived":
      return "Could not load archived projects. Check the projects folder and reload.";
    case "create":
      return "Could not create the project. Check folder permissions or free disk space and try again.";
    case "open":
      return "Could not open that project. Check the project file and try again.";
    case "rename":
      return "Could not rename the project. Check folder permissions and try again.";
    case "delete":
      return "Could not archive the project. Check folder permissions and try again.";
    case "restore":
      return "Could not restore the project. Check folder permissions and try again.";
    case "delete-archived":
      return "Could not delete the archived project. Check folder permissions and try again.";
  }
}

export interface UnreadableProjectSummary {
  id: number;
  reason: string;
}

export function unreadableProjectsNotice(
  items: readonly UnreadableProjectSummary[],
): string | undefined {
  if (items.length === 0) return undefined;
  if (items.length === 1) {
    return `Project ${items[0].id} could not be read because its file is damaged. Check the backup file or open another project.`;
  }
  return `${items.length} projects could not be read because their files are damaged. Check their backup files or open another project.`;
}

export const AUTOSAVE_FAILED_BANNER =
  "Changes could not be saved to disk. Free disk space or check folder permissions before closing.";

export const NOTE_NOT_SAVED_HINT =
  "Note not saved to disk. Free disk space or check folder permissions before closing.";

export const ISSUE_SHEET_UNAVAILABLE =
  "Could not open Report issue. Try again in a moment.";

export function settingsActionError(
  action: "load" | "save" | "shortcuts",
  error?: unknown,
): string {
  if (action === "load") {
    return "Could not load settings. Close and reopen Settings to try again.";
  }
  if (action === "shortcuts") {
    return "Could not open desktop shortcut settings. Open your system keyboard settings to edit global shortcuts.";
  }
  if (error && isDiskFullError(error)) {
    return "Could not save that setting because the drive is full. Free disk space and try again.";
  }
  if (error && isPermissionError(error)) {
    return "Could not save that setting because the settings folder is not writable. Check folder permissions and try again.";
  }
  return "Could not save that setting. Check disk space or permissions and try again.";
}

export function captureActionError(commandId: string): string {
  if (commandId === "capture.start") {
    return "Could not start recording. Check OBS and try again.";
  }
  if (commandId === "capture.pause") {
    return "Could not pause or resume capture. Try again or check OBS.";
  }
  return "Could not complete that capture action. Check OBS and try again.";
}

export function projectSyncError(error: unknown): string {
  if (isDiskFullError(error)) {
    return "Could not save that change because the drive is full. Free disk space and try again.";
  }
  if (isPermissionError(error)) {
    return "Could not save that change because the project folder is not writable. Check folder permissions and try again.";
  }
  if (isRecordingGuardError(error)) {
    return "Stop recording before making that change.";
  }
  return "Could not sync the last change with the app backend. Check OBS or disk space and try again.";
}

export interface PollFailureTracker {
  recordFailure: (key: string, onFirst: (key: string) => void) => void;
  recordSuccess: (onRecovered?: (key: string, repeats: number) => void) => void;
  currentRepeats: () => number;
}

/** Count repeated failures from a periodic poll so the log writes once per failure streak. */
export function createPollFailureTracker(): PollFailureTracker {
  let activeKey: string | undefined;
  let count = 0;
  return {
    recordFailure(key, onFirst) {
      if (activeKey === key) {
        count += 1;
        return;
      }
      activeKey = key;
      count = 1;
      onFirst(key);
    },
    recordSuccess(onRecovered) {
      if (activeKey === undefined) return;
      const prevKey = activeKey;
      const repeats = Math.max(0, count - 1);
      activeKey = undefined;
      count = 0;
      onRecovered?.(prevKey, repeats);
    },
    currentRepeats() {
      return Math.max(0, count - 1);
    },
  };
}
