/**
 * Shared failure messages, path-free log sanitizers, and poll-failure deduplication
 * for Creator Mode. Kept pure and framework-free so every rule is unit-testable.
 */

const UNIX_PATH_RE = /(?:^|[\s("'`])(\/(?:[^\s"'`<>|:,;)]+\/)+[^\s"'`<>|:,;)]*)/g;
const WIN_PATH_RE = /\b[A-Za-z]:\\(?:[^\s"'`<>|:,;)]+\\)*[^\s"'`<>|:,;)]*/g;
const RAW_RUST_DEBUG_RE = /\b(?:Io|Serde)\s*\(|Os\s*\{/;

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
  const raw = rawErrorText(error);
  return raw
    .replace(WIN_PATH_RE, (match) => hintFromPathToken(match))
    .replace(UNIX_PATH_RE, (match, pathPart: string) => match.slice(0, match.length - pathPart.length) + hintFromPathToken(pathPart))
    .replace(/\s*—\s*/g, ": ")
    .replace(/[\r\n]+/g, " ")
    .trim()
    .slice(0, 240);
}

function rawErrorText(error: unknown): string {
  if (typeof error === "string") return error;
  if (
    error &&
    typeof error === "object" &&
    "message" in error &&
    typeof (error as { message?: unknown }).message === "string"
  ) {
    return (error as { message: string }).message;
  }
  return String(error ?? "");
}

/**
 * Known human-facing sentences returned by our own Rust backend (`project_commands.rs`,
 * `history.rs`, `storage.rs`, `stitcher/remux.rs`). Checked against the Rust sources by
 * `scripts/failures-that-say-so.test.ts` so changes on either side cannot drift silently.
 */
export const KNOWN_BACKEND_USER_MESSAGES: readonly string[] = [
  // src-tauri/src/project_commands.rs
  "Stop recording before creating a project",
  "Stop recording before switching projects",
  "Stop recording before deleting a project",
  "Stop recording before restoring a project",
  "Stop recording before starting a new project",
  "Could not save the current project before switching",
  "Still saving the last seconds before pausing. Wait a moment and try again.",
  "the take being recorded can't be moved",
  "the take being recorded can't be deleted",
  "only a segment with no takes can be deleted",
  "this segment is anchored for recording, anchor another segment or stop recording first",
  "Project or take changed while delete was waiting",
  "Could not archive the project. Check folder permissions and try again.",
  "Refusing to delete outside the archive folder",
  // src-tauri/src/history.rs
  "Can't undo/redo while recording: it would remove the take currently in progress. Stop recording first.",
  // src-tauri/src/storage.rs
  "The project file is damaged.",
  "You do not have permission to read the project file. Check folder permissions and try again.",
  "The project file is missing.",
  "Could not read the project file. Try again, or check retakeforge.log.",
  "The project folder is not writable. Check folder permissions and try again.",
  "The drive is full. Free disk space and try again.",
  "The project file could not be found.",
  "Could not save the project file. Nothing was changed. Try again, or check retakeforge.log.",
  // src-tauri/src/stitcher/remux.rs
  "The drive with your recordings is full. Make room there and try again.",
  "Could not prepare the video for export. Check the log for details.",
  "The drive is full. Choose another drive.",
  "Could not write to that folder. Choose another folder or check permissions.",
  "The destination is gone. Choose another location.",
  "FFmpeg could not find a file it needed. Try exporting again.",
  "Could not save the video. Check the log for details.",
  "The video is open in another program.",
];

function normalizeForCompare(s: string): string {
  return s
    .replace(/^Error:\s*/i, "")
    .replace(/\s*—\s*/g, ": ")
    .replace(/\s+/g, " ")
    .trim();
}

function polishUserSentence(s: string): string {
  const cleaned = normalizeForCompare(s);
  if (!cleaned) return cleaned;
  const capitalized = cleaned[0].toUpperCase() + cleaned.slice(1);
  return /[.!?]$/.test(capitalized) ? capitalized : `${capitalized}.`;
}

/**
 * If `error` is a known sentence written by our own Rust backend for people, return it as it is
 * (with em dashes replaced and punctuation normalized). Unknown technical errors return undefined
 * so callers show an honest fallback that names no guessed cause.
 */
export function backendUserMessage(error: unknown): string | undefined {
  if (error == null) return undefined;
  const raw = rawErrorText(error);
  if (!raw.trim()) return undefined;
  if (WIN_PATH_RE.test(raw) || UNIX_PATH_RE.test(raw) || RAW_RUST_DEBUG_RE.test(raw)) {
    // Reset regex lastIndex since they have the /g flag.
    WIN_PATH_RE.lastIndex = 0;
    UNIX_PATH_RE.lastIndex = 0;
    return undefined;
  }
  WIN_PATH_RE.lastIndex = 0;
  UNIX_PATH_RE.lastIndex = 0;

  const normalized = normalizeForCompare(raw);
  const lower = normalized.toLowerCase();
  for (const known of KNOWN_BACKEND_USER_MESSAGES) {
    const knownLower = normalizeForCompare(known).toLowerCase();
    if (lower === knownLower || lower.startsWith(`${knownLower}:`) || lower.startsWith(`${knownLower}.`)) {
      return polishUserSentence(normalized);
    }
  }
  return undefined;
}

/**
 * True only for narrow lost-connection errors (Rust `ConnectFailure::Unreachable`,
 * `OBS WebSocket is not connected`, or a broken/refused/reset socket). Never treats a
 * timeout or an unconfirmed state change as "OBS closed".
 */
export function isObsDisconnectedError(error: unknown): boolean {
  const text = sanitizeLogError(error).toLowerCase();
  if (!text) return false;
  if (
    text.includes("timed out") ||
    text.includes("did not answer") ||
    text.includes("did not confirm") ||
    text.includes("did not reach")
  ) {
    return false;
  }
  return (
    text.includes("could not reach obs websocket") ||
    text.includes("obs websocket is not connected") ||
    text.includes("connection refused") ||
    text.includes("connection reset") ||
    text.includes("broken pipe") ||
    text.includes("connection closed") ||
    text.includes("websocket closed")
  );
}

export type WorkspaceAction =
  | "list"
  | "list-archived"
  | "create"
  | "open"
  | "open-backup"
  | "rename"
  | "delete"
  | "restore"
  | "delete-archived";

/** True when a project switch was refused because the current project could not be saved first. */
export function isSaveBeforeSwitchFailure(error: unknown): boolean {
  const msg = typeof error === "string" ? error : sanitizeLogError(error);
  return msg.toLowerCase().includes("could not save the current project before switching");
}

/** One short sentence for every project-list failure: preserves known backend sentences; never guesses causes. */
export function workspaceActionError(action: WorkspaceAction, error: unknown): string {
  const known = backendUserMessage(error);
  if (known) return known;
  switch (action) {
    case "list":
      return "Could not load your projects. Try again, or check retakeforge.log.";
    case "list-archived":
      return "Could not load archived projects. Try again, or check retakeforge.log.";
    case "create":
      return "Could not create the project. Nothing was changed. Try again, or check retakeforge.log.";
    case "open":
      return "Could not open that project. Nothing was changed. Try again, or check retakeforge.log.";
    case "open-backup":
      return "Could not open the backup copy. Nothing was changed. Try again, or check retakeforge.log.";
    case "rename":
      return "Could not rename the project. Nothing was changed. Try again, or check retakeforge.log.";
    case "delete":
      return "Could not archive the project. Nothing was changed. Try again, or check retakeforge.log.";
    case "restore":
      return "Could not restore the project. Nothing was changed. Try again, or check retakeforge.log.";
    case "delete-archived":
      return "Could not delete the archived project. Nothing was changed. Try again, or check retakeforge.log.";
  }
}

export type UnreadableReasonKind = "damaged" | "permission" | "notFound" | "io";

export interface UnreadableProjectSummary {
  id: number;
  kind?: UnreadableReasonKind;
  reason: string;
  backupModifiedAt?: string | null;
  folderName?: string;
}

function resolveUnreadableKind(item: UnreadableProjectSummary): UnreadableReasonKind {
  if (item.kind) return item.kind;
  const lower = item.reason.toLowerCase();
  if (lower.includes("permission")) return "permission";
  if (lower.includes("missing") || lower.includes("not found")) return "notFound";
  if (lower.includes("damaged")) return "damaged";
  return "io";
}

export function unreadableProjectsNotice(
  items: readonly UnreadableProjectSummary[],
): string | undefined {
  if (items.length === 0) return undefined;
  if (items.length === 1) {
    const item = items[0];
    const kind = resolveUnreadableKind(item);
    switch (kind) {
      case "damaged":
        return `Project ${item.id} could not be read because its file is damaged.`;
      case "permission":
        return `Project ${item.id} could not be read because you do not have permission to read it.`;
      case "notFound":
        return `Project ${item.id} could not be read because its project file is missing.`;
      case "io":
        return `Project ${item.id} could not be read.`;
    }
  }
  const kinds = new Set(items.map(resolveUnreadableKind));
  if (kinds.size === 1) {
    const only = items.length;
    const [kind] = kinds;
    switch (kind) {
      case "damaged":
        return `${only} projects could not be read because their files are damaged.`;
      case "permission":
        return `${only} projects could not be read because you do not have permission to read them.`;
      case "notFound":
        return `${only} projects could not be read because their project files are missing.`;
      case "io":
        return `${only} projects could not be read.`;
    }
  }
  return `${items.length} projects could not be read.`;
}

export function formatBackupCopyTime(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso.trim() || "earlier";
  try {
    return date.toLocaleString(undefined, {
      month: "short",
      day: "numeric",
      hour: "numeric",
      minute: "2-digit",
    });
  } catch {
    return iso;
  }
}

export interface UnreadableProjectCardCopy {
  summary: string;
  detail: string;
  actionLabel?: string;
}

export function unreadableProjectCardCopy(item: UnreadableProjectSummary): UnreadableProjectCardCopy {
  const kind = resolveUnreadableKind(item);
  const folder = item.folderName || `project-${item.id}`;
  if (kind === "damaged") {
    if (item.backupModifiedAt && item.backupModifiedAt.trim()) {
      return {
        summary: "Project file is damaged.",
        detail: "The damaged file will be kept beside it.",
        actionLabel: `Open the copy from ${formatBackupCopyTime(item.backupModifiedAt)}`,
      };
    }
    return {
      summary: "Project file is damaged.",
      detail: `No readable backup copy was found. Your footage is still on disk in folder ${folder}.`,
    };
  }
  if (kind === "permission") {
    return {
      summary: "No permission to read this project.",
      detail: `Check folder permissions on ${folder}.`,
    };
  }
  if (kind === "notFound") {
    return {
      summary: "Project file is missing.",
      detail: `Your footage may still be on disk in folder ${folder}.`,
    };
  }
  return {
    summary: "Project file could not be read.",
    detail: `Check folder ${folder} or see retakeforge.log.`,
  };
}

export function openedBackupNotice(backupModifiedAt: string): string {
  return `Opened the backup copy from ${formatBackupCopyTime(backupModifiedAt)}. The damaged file was kept beside it.`;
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
  const known = backendUserMessage(error);
  if (known) return known;
  if (action === "load") {
    return "Could not load settings. Close and reopen Settings to try again.";
  }
  if (action === "shortcuts") {
    return "Could not open desktop shortcut settings. Open your system keyboard settings to edit global shortcuts.";
  }
  return "Could not save that setting. Nothing was changed. Try again, or check retakeforge.log.";
}

export function captureActionError(commandId: string, error?: unknown): string {
  const known = backendUserMessage(error);
  if (known) return known;
  if (commandId === "capture.start") {
    return "Could not start recording. Nothing was changed. Try again, or check retakeforge.log.";
  }
  if (commandId === "capture.pause") {
    return "Could not change capture pause state. Nothing was changed. Try again, or check retakeforge.log.";
  }
  return "Could not complete that action. Nothing was changed. Try again, or check retakeforge.log.";
}

export function projectSyncError(error: unknown, isLoad = false): string {
  const known = backendUserMessage(error);
  if (known) return known;
  if (isLoad) {
    return "Could not load the project. Try again, or check retakeforge.log.";
  }
  return "Your last change was not saved. Try again, or check retakeforge.log.";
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
