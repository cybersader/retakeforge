import { describe, expect, test } from "bun:test";
import { resolveTakeOnPage } from "../src/lib/captureTarget";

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

  test("never comes from another project with the same number", () => {
    const input = { project, openedTakeId: 11, openedProjectId: 6 };
    expect(resolveTakeOnPage({ ...input, recording: true })).toEqual({ kind: "recording", segmentId: 3, takeId: 13 });
    expect(resolveTakeOnPage({ ...input, recording: false })).toEqual({ kind: "none" });
  });
});
