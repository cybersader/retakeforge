import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { takeRowStatusLayout } from "../src/components/shared/takeState";

/**
 * Take-row keep-status placement. The mark and its label are ONE indicator and must render
 * together on the side `badge-side` picks (live feedback 2026-09-14: a glyph on the far left
 * and GOOD/ALT on the far right read as two unrelated marks). The `recording-tag` axis is
 * orthogonal and keeps its existing meaning: REC/PAUSE is transient, never a keep-status.
 */
const SRC = readFileSync(join(import.meta.dir, "../src/components/shared/SegmentBrowser.tsx"), "utf8");

const layout = (badgeSide: string, recordingTag: string, recording: boolean) =>
  takeRowStatusLayout({ badgeSide, recordingTag, recording });

describe("take-row keep-status placement", () => {
  test("defaults (badge-side=right, rec-front) group the status on the right, once", () => {
    const l = layout("right", "rec-front", false);
    expect(l.trailingStatus).toBe(true);
    expect(l.leading).toBe("empty");
    expect(l.trailingRecording).toBe(false);
    // The leading column is still reserved so a recording row's REC chip cannot shift the row.
    expect(l.leadingSlot).toBe(true);
  });

  test("badge-side=left groups the status in the leading column, once", () => {
    const l = layout("left", "rec-front", false);
    expect(l.leadingSlot).toBe(true);
    expect(l.leading).toBe("status");
    expect(l.trailingStatus).toBe(false);
  });

  test("status renders on exactly one side in every configuration", () => {
    for (const badgeSide of ["right", "left"]) {
      for (const recordingTag of ["rec-front", "good-and-rec"]) {
        for (const recording of [false, true]) {
          const l = layout(badgeSide, recordingTag, recording);
          const shown = (l.leading === "status" ? 1 : 0) + (l.trailingStatus ? 1 : 0);
          const recFront = recording && recordingTag === "rec-front";
          // rec-front hides keep-status while recording (labeled after the fact); otherwise
          // it shows exactly once.
          expect(shown).toBe(recFront ? 0 : 1);
        }
      }
    }
  });

  test("rec-front puts REC in the leading column and suppresses keep-status while recording", () => {
    const l = layout("right", "rec-front", true);
    expect(l.leading).toBe("recording");
    expect(l.trailingStatus).toBe(false);
    expect(l.trailingRecording).toBe(false);
    const left = layout("left", "rec-front", true);
    expect(left.leading).toBe("recording");
    expect(left.trailingStatus).toBe(false);
  });

  test("good-and-rec keeps keep-status where it is and adds a separate REC chip", () => {
    const right = layout("right", "good-and-rec", true);
    expect(right.trailingStatus).toBe(true);
    expect(right.trailingRecording).toBe(true);
    expect(right.leading).toBe("empty");
    // Nothing can land in the leading column under this tag, so no column is reserved.
    expect(right.leadingSlot).toBe(false);
    const left = layout("left", "good-and-rec", true);
    expect(left.leading).toBe("status");
    expect(left.trailingRecording).toBe(true);
  });

  test("REC never counts as a keep-status", () => {
    for (const badgeSide of ["right", "left"]) {
      const l = layout(badgeSide, "rec-front", true);
      expect(l.leading === "recording" || l.trailingRecording).toBe(true);
      expect(l.trailingStatus).toBe(false);
    }
  });

  test("the leading column is reserved whenever any row could fill it", () => {
    expect(layout("right", "rec-front", false).leadingSlot).toBe(true); // a sibling row may record
    expect(layout("right", "good-and-rec", false).leadingSlot).toBe(false);
    expect(layout("left", "good-and-rec", false).leadingSlot).toBe(true);
  });
});

describe("take-row wiring", () => {
  // The row is a SolidJS component and mounting it would need a new browser harness, so the
  // wiring is pinned by source: both placements must go through the one grouped indicator.
  test("SegmentBrowser routes both placements through takeRowStatusLayout", () => {
    expect(SRC).toContain("takeRowStatusLayout({");
    expect(SRC).toContain('<Show when={layout().leading === "status"}>{keepStatus("")}</Show>');
    expect(SRC).toContain('<Show when={layout().trailingStatus}>');
  });

  test("the state mark is only ever rendered inside the grouped indicator", () => {
    const marks = SRC.match(/<StateMark\b/g) ?? [];
    expect(marks.length).toBe(1);
    const grouped = SRC.slice(SRC.indexOf("const keepStatus"), SRC.indexOf("const pct"));
    expect(grouped).toContain("<StateMark state={props.take.state} />");
    expect(grouped).toContain("{st().label}");
  });

  test("no take row renders a bare keep-status label outside the group", () => {
    // The old split rendering used a label-only badge span; it must be gone.
    expect(SRC).not.toContain('class={`min-w-0 truncate text-[9px] font-semibold uppercase');
    expect(SRC).not.toContain('class={`w-9 shrink-0 truncate text-right text-[9px]');
  });
});
