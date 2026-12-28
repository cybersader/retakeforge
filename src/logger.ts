/**
 * Frontend logger that pipes all messages to the Rust backend via Tauri invoke.
 * Logs appear in the same log file as backend logs (logs/retakeforge.log).
 *
 * Usage:
 *   import { log } from "./logger";
 *   log.info("action", "Pause clicked");
 *   log.action("rewind", { seconds: 5 });
 *   log.poll({ buffer_duration_seconds: 8.3, gop_count: 2 });
 */

import { invoke as native } from "@tauri-apps/api/core";

type LogLevel = "info" | "warn" | "error" | "debug";

/** Fire-and-forget send to backend. Never throws, never blocks UI. */
function send(level: LogLevel, message: string) {
  // Also emit to browser console for dev tools
  const prefix = `[fe:${level}]`;
  if (level === "error") console.error(prefix, message);
  else if (level === "warn") console.warn(prefix, message);
  else if (level === "debug") console.debug(prefix, message);
  else console.log(prefix, message);

  // Pipe to Rust — fire and forget, never await
  native("log_frontend", { level, message }).catch(() => {});
}

function fmt(category: string, msg: string, data?: Record<string, unknown>): string {
  const parts = [`[${category}] ${msg}`];
  if (data) {
    const compact = Object.entries(data)
      .map(([k, v]) => `${k}=${typeof v === "number" ? (Number.isInteger(v) ? v : (v as number).toFixed(2)) : v}`)
      .join(" ");
    parts.push(compact);
  }
  return parts.join(" | ");
}

// --- Previous poll state for diff logging ---
let prevPoll: Record<string, unknown> | null = null;
let lastPollLogTime = 0;
const POLL_LOG_MIN_INTERVAL_MS = 5000; // Log poll diffs at most once per 5 seconds

export const log = {
  info(category: string, msg: string, data?: Record<string, unknown>) {
    send("info", fmt(category, msg, data));
  },

  warn(category: string, msg: string, data?: Record<string, unknown>) {
    send("warn", fmt(category, msg, data));
  },

  error(category: string, msg: string, data?: Record<string, unknown>) {
    send("error", fmt(category, msg, data));
  },

  debug(category: string, msg: string, data?: Record<string, unknown>) {
    send("debug", fmt(category, msg, data));
  },

  /** Log a user action (button click, hotkey, etc.) */
  action(name: string, data?: Record<string, unknown>) {
    send("info", fmt("action", name, data));
  },

  /** Log an invoke call start */
  invokeStart(command: string, args?: Record<string, unknown>) {
    send("debug", fmt("invoke", `${command} →`, args));
  },

  /** Log an invoke call result */
  invokeEnd(command: string, durationMs: number, result?: Record<string, unknown>) {
    send("debug", fmt("invoke", `${command} ← ${durationMs}ms`, result));
  },

  /** Log poll results — only logs fields that changed since last poll */
  poll(stats: Record<string, unknown>) {
    if (!prevPoll) {
      send("info", fmt("poll", "initial", stats));
      prevPoll = { ...stats };
      return;
    }

    const changed: Record<string, unknown> = {};
    let hasChanges = false;
    for (const [k, v] of Object.entries(stats)) {
      if (prevPoll[k] !== v) {
        changed[k] = v;
        hasChanges = true;
      }
    }

    if (hasChanges) {
      prevPoll = { ...stats };
      // Rate-limit poll logging to avoid log spam (500ms poll × debug = massive files)
      const now = Date.now();
      if (now - lastPollLogTime >= POLL_LOG_MIN_INTERVAL_MS) {
        send("debug", fmt("poll", "changed", changed));
        lastPollLogTime = now;
      }
    }
  },
};

// The page never forwards exception text, arguments, URLs or stack traces.
const recent = new Map<string, number>();
let host: Window | undefined;
export function pageEvent(message: string, fault = false, line?: number, operation?: string, ms?: number) {
  if (!host || typeof window === "undefined" || host !== window) return;
  const now = performance.now();
  // Every failed Undo is an answer to a press, and the desktop side ends its session with it.
  if (fault && !operation && !/^(playback|undo)_/.test(message)) {
    if (now - (recent.get(message) ?? -Infinity) < 5000) return;
    recent.set(message, now);
  }
  void native("log_frontend", { level: fault ? "fault" : "event", message, line, operation, ms }).catch(() => {});
}

export function watchPage() {
  if (host === window || !("__TAURI_INTERNALS__" in window) || !window.addEventListener) return;
  host = window;
  window.addEventListener("error", e => pageEvent("page_error", true, e.lineno));
  window.addEventListener("unhandledrejection", () => pageEvent("unhandled_rejection", true));
}

/** Preserve the native rejection and never recursively report bridge failures. */
export async function invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  const update = command.startsWith("updater_") && command !== "updater_status";
  if (update) pageEvent(command);
  try {
    const reply = await native<T>(command, args);
    if (update) {
      const kind = (reply as { kind?: string })?.kind ?? "done";
      pageEvent(`update_${kind}`, ["error", "download_unusable", "refused_downgrade"].includes(kind));
    }
    return reply;
  } catch (error) {
    pageEvent(command, true);
    throw error;
  }
}

/** Map the camera prompts that have no native rejection. Never send the prompt. */
export function cameraMessage(write: (message: string) => void, reasons: Record<string, string>) {
  const prefixes: Record<string, string> = {
    "The cameras do not answer": "list_busy", "The cameras could not": "list_failed",
    "It is not certain": "probe_cancel", "Could not confirm": "stop_failed",
    "The camera test ended": "probe_empty", "The camera test could": "probe_timeout",
    "The camera stopped": "preview_lost", "Video stopped": "stream_stopped",
    "The camera did not open": "open_failed", "Video disconnected": "disconnected",
    "Could not check": "status_failed",
  };
  return (message: string) => {
    if (message) {
      const code = Object.keys(reasons).find(key => reasons[key] === message)
        ?? Object.entries(prefixes).find(([prefix]) => message.startsWith(prefix))?.[1];
      pageEvent(`camera_${code ?? "unavailable"}`, true);
    }
    write(message);
  };
}
