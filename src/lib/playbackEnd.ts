/**
 * What the video element on Linux does at the end of a Take, and what the player makes of it.
 *
 * WebKitGTK stops the element, sets its clock back to 0 and reports a new time, all before it says
 * "ended". Whoever then sees a stopped element that should be playing starts it again: from the
 * beginning, for about a second, until "ended" arrives. The picture and the clock stood there afterwards,
 * and a mark went there too.
 */

/** The last part of a Take in which a stop is taken for its end. */
const NEAR_END_MS = 1_000;
/** The clock does not go back this far while a Take plays. */
const BACK_MS = 250;

export class PlaybackEnd {
  private plays = false;
  private over = false;
  private shownMs = 0;

  /** The element plays, as the person wanted. */
  playing(): void {
    if (!this.over) this.plays = true;
  }

  /** Pause, a jump or a new session: what the element does now is what the person asked for. */
  asked(): void {
    this.plays = false;
    this.over = false;
    this.shownMs = 0;
  }

  /** This position was shown. */
  shown(ms: number): void {
    this.shownMs = ms;
  }

  /** The element said that it has played to the end. */
  ended(): void {
    this.over = true;
    this.plays = false;
  }

  /** The element stopped by itself because the Take is over. It must not be started again. */
  stopped(element: { paused: boolean; ended: boolean }, lengthMs: number): boolean {
    return this.over || (this.plays && element.paused && (element.ended || this.nearEnd(lengthMs)));
  }

  /** The last picture and the end of the Take stay, whatever the clock of the element says. */
  holds(nowMs: number, lengthMs: number): boolean {
    return this.over || (this.plays && this.nearEnd(lengthMs) && nowMs < this.shownMs - BACK_MS);
  }

  private nearEnd(lengthMs: number): boolean {
    return this.shownMs > 0 && this.shownMs >= lengthMs - Math.min(NEAR_END_MS, lengthMs / 2);
  }
}
