import { pageEvent } from "../logger";
import { flightRecorder } from "./flightRecorder";

/** What a person did on the way to Live Delay and back. The numbers stand in a problem report, so never reuse one. */
const presses = { start: 1, play: 2, same: 3, stop: 4, undo: 5, back_to_live: 6 } as const;
const sources = { itself: 0, pointer: 1, keys: 2, phone: 3 } as const;
const screens = { live: 1, held: 2, playing: 3, look_back: 4, other: 5 } as const;
/** Why a press changed nothing. */
const refusals = { none: 0, not_ready: 1, too_early: 2, gone: 3, camera: 4, screen: 5 } as const;
export type Press = keyof typeof presses;
export type PressSource = keyof typeof sources;
export type StartScreen = keyof typeof screens;

/** A click from Enter or a remote has no pointer. */
export const sourceOf = (event?: Event): PressSource => event instanceof MouseEvent && event.detail > 0 ? "pointer" : "keys";
/** No names, no paths and no pictures: only which button, from where, on which screen and how late. */
export function logPress(press: Press, source: PressSource, before: StartScreen, delayMs = 0, refused: keyof typeof refusals = "none") {
  flightRecorder.recordAction("ui_click", presses[press] * 10 + sources[source], Math.round(delayMs), screens[before] * 10 + refusals[refused]);
  if (press === "undo") return;
  if (refused === "none" || refused === "too_early") pageEvent(`press_${press}`, false, undefined, undefined, Math.round(delayMs));
  else pageEvent("press_refused");
}
export function logScreen(from: StartScreen, to: StartScreen, delayMs = 0) {
  if (from === to) return;
  flightRecorder.recordTransition("mode_transition", screens[from], screens[to], Math.round(delayMs));
  if (to === "held") pageEvent("moment_held");
}
/** What was on the screen at the press on Undo, and what comes back. */
export function logUndo(from: StartScreen, to: StartScreen) {
  pageEvent(`undo_from_${from}`);
  pageEvent(`undo_to_${to}`);
}
/** The person reads that it did not work: the moment is gone and a new one is held, or the camera is gone. */
export function logUndoFailed(why: "gone" | "camera") {
  const gone = why === "gone";
  pageEvent(gone ? "undo_moment_gone" : "undo_no_camera", true);
}
/** The delayed video began after a held moment, with the delay that it really has. */
export function logBegan(pressed: boolean, delayMs = 0) {
  pageEvent(pressed ? "delay_playing" : "delay_by_itself", false, undefined, undefined, Math.round(delayMs));
}
/** Why the live picture left. It only ever comes up on a private screen. */
export type LiveOff = "shared" | "hidden" | "setting" | "time" | "recovery" | "camera" | "clips" | "unsupported" | "ended";
export function logLive(off?: LiveOff) {
  if (off) pageEvent(`live_off_${off}`);
  else pageEvent("live_on");
}
