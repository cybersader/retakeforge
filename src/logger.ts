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

import { invoke } from "@tauri-apps/api/core";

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
  invoke("log_frontend", { level, message }).catch(() => {});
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
