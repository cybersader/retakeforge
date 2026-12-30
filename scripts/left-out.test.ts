import { afterEach, beforeEach, describe, expect, jest, test } from "bun:test";
import { createLeftOutLine, LEFT_OUT_SHOWN_MS, leftOutText } from "../src/lib/leftOut";

describe("what the last Rewind left out", () => {
  let said: string[];
  let line: ReturnType<typeof createLeftOutLine>;
  const report = (press: number, seconds: number, settled = true) => line.report({ press, ms: seconds * 1000, settled });

  beforeEach(() => {
    jest.useFakeTimers();
    said = [];
    line = createLeftOutLine((text) => said.push(text));
    line.report(null);
  });
  afterEach(() => jest.useRealTimers());

  test("is said once, with the length that stays, and goes away", () => {
    report(1, 10, false);
    expect(said).toEqual([]);
    for (let i = 0; i < 5; i++) report(1, 11);
    expect(said).toEqual(["Left out: 11 seconds"]);
    jest.advanceTimersByTime(LEFT_OUT_SHOWN_MS);
    report(1, 11);
    expect(said).toEqual(["Left out: 11 seconds", ""]);
  });

  test("a second press replaces it and leaves no gap", () => {
    report(1, 11);
    jest.advanceTimersByTime(LEFT_OUT_SHOWN_MS - 100);
    report(2, 21, false);
    // The length takes a while, and the first line stays until then.
    jest.advanceTimersByTime(3_000);
    report(2, 21, false);
    report(2, 22);
    expect(said).toEqual(["Left out: 11 seconds", "Left out: 22 seconds"]);
    jest.advanceTimersByTime(LEFT_OUT_SHOWN_MS);
    expect(said.at(-1)).toBe("");
  });

  test("Undo and a new recording take it away", () => {
    report(1, 11);
    report(2, 6);
    report(1, 11);
    expect(said).toEqual(["Left out: 11 seconds", "Left out: 6 seconds", ""]);
    report(3, 4);
    line.report(null);
    expect(said.slice(-2)).toEqual(["Left out: 4 seconds", ""]);
  });

  test("a page that opens later does not repeat it", () => {
    const later = createLeftOutLine((text) => said.push(text));
    later.report({ press: 4, ms: 9_000, settled: true });
    expect(said).toEqual([]);
    later.report({ press: 5, ms: 6_000, settled: true });
    expect(said).toEqual(["Left out: 6 seconds"]);
  });

  test("uses the same seconds as the row, and says one and none right", () => {
    expect(leftOutText(1_000)).toBe("Left out: 1 second");
    expect(leftOutText(10_600)).toBe("Left out: 11 seconds");
    expect(leftOutText(300)).toBe("Left out: less than a second");
  });
});
