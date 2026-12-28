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
}
export function logScreen(from: StartScreen, to: StartScreen, delayMs = 0) {
  if (from !== to) flightRecorder.recordTransition("mode_transition", screens[from], screens[to], Math.round(delayMs));
}
