/**
 * What the page may say about recording. The backend decides whether footage is being saved; these
 * functions turn its answer into the label on the picture and into one short message.
 * Free of SolidJS so the words can be tested directly.
 */

/** Mirrors `recording::RecordingStop` in Rust. A cause this page does not know reads as a failed save. */
export interface RecordingStop {
  /** A new number for every message. */
  id?: number;
  cause: "disk_full" | "write_failed" | "source_changed" | "too_slow" | "stream_ended" | "unknown" | (string & {});
  /** How much of the last Take is on the disk, or nothing. */
  saved_ms?: number | null;
  /** The answer to a press on Start Recording that began nothing. */
  refused?: boolean;
}

/** Warn when less footage than this still fits on the disk. */
export const LOW_SPACE_SECONDS = 10 * 60;

/** Footage could not be saved. The end of the stream is not a failure. */
export const saveFailed = (stop: RecordingStop | null | undefined): boolean => !!stop && stop.cause !== "stream_ended";

/** Rounded like the running time, so that both show the same number. */
function clock(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000));
  const two = (n: number) => String(n).padStart(2, "0");
  const minutes = Math.floor(s / 60);
  return minutes < 60 ? `${minutes}:${two(s % 60)}` : `${Math.floor(minutes / 60)}:${two(minutes % 60)}:${two(s % 60)}`;
}

const WHY: Record<string, [reason: string, next: string]> = {
  disk_full: ["the disk is full", "Make room, then press Start Recording."],
  write_failed: ["writing to the disk failed", "Check the disk, then press Start Recording."],
  source_changed: ["the video comes from a new source", "Press Start Recording to go on."],
  too_slow: ["the computer could not keep up", "Press Start Recording to go on."],
};

export function stopMessage(stop: RecordingStop): string {
  const [reason, next] = WHY[stop.cause] ?? ["saving failed", "Press Start Recording to try again."];
  if (stop.refused) return `Recording did not start because ${reason}. ${next}`;
  if (!stop.saved_ms) return `Nothing is being recorded because ${reason}. ${next}`;
  // Less than half a second would read as "0:00", which says that nothing was saved.
  const saved = stop.saved_ms < 500 ? "Less than a second is saved." : `Saved up to ${clock(stop.saved_ms)}.`;
  return `Recording stopped because ${reason}. ${saved} ${next}`;
}

export function missingMessage(takes: number): string {
  return `Footage of ${takes} ${takes === 1 ? "Take" : "Takes"} in this project is missing or damaged on the disk.`;
}

export function spaceMessage(seconds: number): string {
  const minutes = Math.floor(seconds / 60);
  if (minutes < 1) return "The disk has room for less than a minute of recording.";
  return `The disk has room for about ${minutes} more ${minutes === 1 ? "minute" : "minutes"} of recording.`;
}

/**
 * The page can miss an update of the project. Two answers in a row that contradict it mean that it has
 * to be read again; one can be a press that is still on its way.
 */
export function createProjectCheck(): (armed: boolean | undefined, projectSaysRecording: boolean) => boolean {
  let contradictions = 0;
  return (armed, projectSaysRecording) => {
    contradictions = armed === undefined || armed === projectSaysRecording ? 0 : contradictions + 1;
    if (contradictions < 2) return false;
    contradictions = 0;
    return true;
  };
}

/**
 * Start Recording has answered with a project that records, and the next report about the stream is up to a
 * second away. Until then the older report must not make the keys of a recording useless. Only a change in
 * the open project counts. A project that merely says so when it is opened proves nothing.
 */
export function createJustStarted(): {
  project: (id: number, recording: boolean) => boolean;
  report: (armed: boolean | undefined) => boolean;
} {
  let before: { id: number; recording: boolean } | undefined;
  let reportsLeft = 0;
  return {
    project(id, recording) {
      if (!recording) reportsLeft = 0;
      // The first report after the press can have been on its way already.
      else if (before?.id === id && !before.recording) reportsLeft = 2;
      before = { id, recording };
      return reportsLeft > 0;
    },
    report(armed) {
      reportsLeft = armed ? 0 : Math.max(0, reportsLeft - 1);
      return reportsLeft > 0;
    },
  };
}

export type MonitorState = "preview" | "no-video" | "paused" | "recording" | "live";

/** The label on the picture. Without arriving video nothing is live, paused or being recorded. */
export function monitorState(now: { preview: boolean; video: boolean; paused: boolean; recording: boolean }): MonitorState {
  if (now.preview) return "preview";
  if (!now.video) return "no-video";
  if (now.paused) return "paused";
  return now.recording ? "recording" : "live";
}
