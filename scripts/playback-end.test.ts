import { describe, expect, test } from "bun:test";
import { PlaybackEnd } from "../src/lib/playbackEnd";

const LENGTH = 10_000;
/** A Take that has been played up to here, without a pause. */
function playedTo(ms: number): PlaybackEnd {
  const end = new PlaybackEnd();
  end.playing();
  end.shown(ms);
  return end;
}
const stopped = { paused: true, ended: false };

describe("the end of a Take", () => {
  test("is not taken for a stop that has to be undone", () => {
    // The clock is already back at 0, and the element has not said that it ended.
    expect(playedTo(9_967).stopped(stopped, LENGTH)).toBe(true);
    expect(playedTo(9_967).stopped({ paused: false, ended: false }, LENGTH)).toBe(false);
    // The last picture that was shown can be a while ago if the computer is busy.
    expect(playedTo(6_000).stopped({ paused: true, ended: true }, LENGTH)).toBe(true);
    // In the middle, playback goes on as wanted.
    expect(playedTo(4_000).stopped(stopped, LENGTH)).toBe(false);
  });

  test("keeps its last picture and its position, wherever the clock goes", () => {
    const end = playedTo(9_967);
    expect(end.holds(9_999, LENGTH)).toBe(false);
    expect(end.holds(0, LENGTH)).toBe(true);
    end.ended();
    for (const clock of [0, 746, 1_005, 9_999]) expect(end.holds(clock, LENGTH)).toBe(true);
    // The element that plays on by itself is no reason to go along.
    end.playing();
    expect(end.holds(1_005, LENGTH)).toBe(true);
    expect(end.stopped(stopped, LENGTH)).toBe(true);
  });

  test("is over as soon as the person plays, jumps or pauses", () => {
    const end = playedTo(9_967);
    end.ended();
    end.asked();
    expect(end.holds(0, LENGTH)).toBe(false);
    expect(end.stopped(stopped, LENGTH)).toBe(false);
    end.playing();
    end.shown(33);
    expect(end.holds(66, LENGTH)).toBe(false);
  });

  test("also counts in a Take of one second", () => {
    expect(playedTo(900).stopped(stopped, 1_000)).toBe(true);
    expect(playedTo(300).stopped(stopped, 1_000)).toBe(false);
  });

  test("a pause near the end is a pause", () => {
    const end = playedTo(9_500);
    end.asked();
    expect(end.stopped(stopped, LENGTH)).toBe(false);
  });
});
