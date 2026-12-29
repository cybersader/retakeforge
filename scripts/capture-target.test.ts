import { describe, expect, test } from "bun:test";
import { numberOf, resolveTakeOnPage, shownPosition } from "../src/lib/captureTarget";
import { demoProject, takeKey, takeTiles } from "../src/demo/sampleProject";

/** Three parts, and the third is being recorded. */
const project = {
  id: 7,
  recordingTakeId: 13,
  segments: [
    { id: 1, takes: [{ id: 11 }] },
    { id: 2, takes: [{ id: 12 }] },
    { id: 3, takes: [{ id: 13 }] },
  ],
};

describe("the position in an opened Take", () => {
  test("stays at the end when the player falls back to 0 after its last picture", () => {
    expect(shownPosition(8_967, 0, 9_000)).toBe(9_000);
    expect(shownPosition(9_000, 0, 9_000)).toBe(9_000);
  });

  test("follows the player everywhere else", () => {
    expect(shownPosition(4_000, 4_033, 9_000)).toBe(4_033);
    // A new start after the end, and a jump back to the beginning, which sets the position first.
    expect(shownPosition(9_000, 133, 9_000)).toBe(133);
    expect(shownPosition(0, 0, 9_000)).toBe(0);
  });
});

describe("the Take on the page", () => {
  test("is the one that records, as long as the person opened none", () => {
    expect(resolveTakeOnPage({ project, recording: true })).toEqual({ kind: "recording", segmentId: 3, takeId: 13 });
  });

  test("is the opened one, in whatever Segment it is", () => {
    const opened = resolveTakeOnPage({ project, openedTakeId: 11, openedProjectId: 7, recording: true });
    expect(opened).toEqual({ kind: "opened", segmentId: 1, takeId: 11 });
  });

  test("is none when nothing records and nothing is open", () => {
    // The number of the last recording can still be in the project.
    expect(resolveTakeOnPage({ project, recording: false })).toEqual({ kind: "none" });
  });

  test("is none between a new Segment and its first pictures", () => {
    const gap = { ...project, recordingTakeId: undefined };
    expect(resolveTakeOnPage({ project: gap, recording: true })).toEqual({ kind: "none" });
  });

  test("is not replaced after the opened one was deleted", () => {
    const deleted = resolveTakeOnPage({ project, openedTakeId: 99, openedProjectId: 7, recording: true });
    expect(deleted).toEqual({ kind: "deleted" });
  });

  test("stays the same Take when Undo gives its number to another", () => {
    const take = (id: number, owner: string) => ({ ...demoProject.segments[0].takes[0], id, takeOwnershipId: owner });
    const version = (...takes: ReturnType<typeof take>[]) => ({ ...demoProject, segments: [{ ...demoProject.segments[0], takes }] });
    const before = version(take(1, "aa"), take(2, "bb"));
    const after = version(take(1, "aa"), take(3, "bb"), take(2, "cc"));
    const opened = takeKey(before.segments[0].takes[1]);
    expect(numberOf(before, opened)).toBe(2);
    expect(numberOf(after, opened)).toBe(3);
    // The rows of the list, and with them "Delete?", follow in the same way.
    const rows = (p: typeof before) => takeTiles(p, p.segments[0].id).map((t) => t.key);
    expect(rows(before)).toEqual(["aa", "bb"]);
    expect(rows(after)).toEqual(["aa", "bb", "cc"]);
    const gone = numberOf(version(take(2, "cc")), opened);
    const input = { project: version(take(2, "cc")), openedTakeId: gone, openedProjectId: demoProject.id };
    expect(resolveTakeOnPage({ ...input, recording: true })).toEqual({ kind: "deleted" });
  });

  test("never comes from another project with the same number", () => {
    const input = { project, openedTakeId: 11, openedProjectId: 6 };
    expect(resolveTakeOnPage({ ...input, recording: true })).toEqual({ kind: "recording", segmentId: 3, takeId: 13 });
    expect(resolveTakeOnPage({ ...input, recording: false })).toEqual({ kind: "none" });
  });
});
