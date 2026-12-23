import { describe, expect, test } from "bun:test";
import { resolveCaptureTargetTake } from "../src/lib/captureTarget";

interface Tile {
  takeId?: number;
  current?: boolean;
  label: string;
}

const takes: Tile[] = [
  { takeId: 11, label: "take 1" },
  { takeId: 12, current: true, label: "take 2" },
];

describe("Capture-Edit target resolution", () => {
  test("an async project seed leaves the current take usable without a click", () => {
    // The mode opens against a placeholder project (id 1), the real project (id 7) arrives, and
    // the project-change effect clears both the explicit selection and its owning context. The
    // segment's current take belongs to the project on screen, so it is still a valid target.
    const resolved = resolveCaptureTargetTake({
      takes,
      explicitTakeId: undefined,
      explicitProjectId: undefined,
      projectId: 7,
      explicitExists: false,
    });
    expect(resolved).toEqual({ kind: "current", take: takes[1] });
  });

  test("an owned explicit selection wins over the current take", () => {
    const resolved = resolveCaptureTargetTake({
      takes,
      explicitTakeId: 11,
      explicitProjectId: 7,
      projectId: 7,
      explicitExists: true,
    });
    expect(resolved).toEqual({ kind: "explicit", take: takes[0] });
  });

  test("a reused id from the previous project never attaches after a switch", () => {
    // Take id 11 exists in the new project too. Matching by number would silently retarget it.
    const resolved = resolveCaptureTargetTake({
      takes,
      explicitTakeId: 11,
      explicitProjectId: 6,
      projectId: 7,
      explicitExists: true,
    });
    expect(resolved).toEqual({ kind: "current", take: takes[1] });
  });

  test("deleting the explicitly selected take refuses instead of retargeting", () => {
    const resolved = resolveCaptureTargetTake({
      takes,
      explicitTakeId: 99,
      explicitProjectId: 7,
      projectId: 7,
      explicitExists: false,
    });
    expect(resolved).toEqual({ kind: "deleted" });
  });

  test("browsing to another segment keeps the existing current-take fallback", () => {
    // The selection is still alive elsewhere in the project, so this is navigation, not deletion.
    const resolved = resolveCaptureTargetTake({
      takes,
      explicitTakeId: 41,
      explicitProjectId: 7,
      projectId: 7,
      explicitExists: true,
    });
    expect(resolved).toEqual({ kind: "current", take: takes[1] });
  });

  test("a segment with no current take and no selection resolves to nothing", () => {
    const resolved = resolveCaptureTargetTake({
      takes: [{ takeId: 11, label: "take 1" }],
      explicitTakeId: undefined,
      explicitProjectId: 7,
      projectId: 7,
      explicitExists: false,
    });
    expect(resolved).toEqual({ kind: "none" });
  });

  test("an unmounted or never-established context still resolves the current take", () => {
    const resolved = resolveCaptureTargetTake({
      takes,
      explicitTakeId: 12,
      explicitProjectId: undefined,
      projectId: 7,
      explicitExists: true,
    });
    expect(resolved).toEqual({ kind: "current", take: takes[1] });
  });
});
