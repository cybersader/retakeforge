import { describe, expect, test } from "bun:test";
import { nearestBox } from "../src/components/delay/stageKeys";

const box = (left: number, top: number, width = 100, height = 40) => ({ left, top, right: left + width, bottom: top + height });

describe("moving the selection with arrows", () => {
  const start = box(400, 300, 200, 60);
  const review = box(420, 400, 160), camera = box(250, 100, 180), check = box(450, 200, 200), more = box(950, 10, 40);
  const all = [review, camera, check, more];

  test("up and down go to the next row, not to the farthest one", () => {
    expect(nearestBox(start, all, "down")).toBe(0);
    expect(nearestBox(start, all, "up")).toBe(2);
    expect(nearestBox(check, all, "up")).toBe(1);
  });
  test("left and right stay in the same row", () => {
    expect(nearestBox(start, all, "right")).toBe(-1);
    expect(nearestBox(box(100, 10), [more, start], "right")).toBe(0);
  });
  test("a wide line further down does not win from a small button in the next row", () => {
    const close = box(860, 60, 50), turnOn = box(370, 150, 180), choice = box(382, 230, 14, 14), wide = box(370, 430, 540);
    expect(nearestBox(close, [turnOn, choice, wide], "down")).toBe(0);
    expect(nearestBox(turnOn, [close, choice, wide], "down")).toBe(1);
  });
  test("nothing lies beyond the edge", () => {
    expect(nearestBox(review, [start, camera], "down")).toBe(-1);
    expect(nearestBox(start, [], "up")).toBe(-1);
  });
});
