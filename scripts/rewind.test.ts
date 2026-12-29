import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { demoProject, exportLanes, takeTiles, totalOutputMs } from "../src/demo/sampleProject";
import { makeSimSource } from "../src/ipc/simSource";
import { projectIpc } from "../src/ipc/project";
import { ACTION_CATALOG } from "../src/lib/actionCatalog";
import { ACTION_DEFS, keepUnchanged } from "../src/lib/actions";
import { CaptureCommandController } from "../src/lib/captureCommands";
import { noteRewindSeconds, rewindChoices, rewindHint, rewindLabel, rewindSeconds } from "../src/lib/rewindSeconds";
import { followRange } from "../src/lib/previewRange";
import { isHeldKey, pressAge } from "../src/lib/commands";
import { stateLabel, stateMeta, shipsToOutput } from "../src/lib/takeStates";
import { makeProjectStore } from "../src/state/projectStore";

describe("Rewind", () => {
  test("the words name the seconds of the setting and promise no exact cut", () => {
    noteRewindSeconds({ default_rewind_seconds: 5 });
    expect(rewindLabel(rewindSeconds())).toBe("Rewind 5 s");
    expect(rewindHint(rewindSeconds())).toBe("Leave out the last 5 seconds, or a little more, and go on recording");
    expect(rewindHint(1)).toBe("Leave out the last 1 second, or a little more, and go on recording");
    noteRewindSeconds(undefined);
    expect(rewindSeconds()).toBe(5);
    // The desktop side treats them as 10 as well.
    for (const bad of [{}, { default_rewind_seconds: 0 }, { default_rewind_seconds: -3 }, { default_rewind_seconds: "x" }]) {
      noteRewindSeconds({ default_rewind_seconds: 5 });
      noteRewindSeconds(bad);
      expect(rewindSeconds()).toBe(10);
    }
    expect(rewindChoices(10)).toEqual([5, 10, 15, 30]);
    expect(rewindChoices(8)).toEqual([5, 8, 10, 15, 30]);
    const words = [ACTION_DEFS.find((d) => d.id === "rewind")!.title, ACTION_CATALOG.find((e) => e.key === "rewind")!.label];
    for (const text of words) {
      expect(text).toContain("last seconds");
      expect(text).not.toMatch(/scrap|start fresh|coming/i);
    }
    expect(ACTION_CATALOG.find((e) => e.key === "rewind")!.defaultKeys).toEqual(["shift+r", "mod+shift+r"]);
  });

  test("the settings offer nothing that Rewind does not do", () => {
    const settings = readFileSync("src/components/ForgeSettings.tsx", "utf8");
    expect(settings).toContain("Default rewind jump");
    expect(settings).not.toContain("rewind_mode");
  });

  test("the part before stays, the seconds are out, and a new take goes on", async () => {
    noteRewindSeconds({ default_rewind_seconds: 5 });
    const short = makeSimSource(1000);
    try {
      await short.startRecording?.();
      for (let i = 0; i < 20; i++) short.tick();
      let project = await short.load();
      const id = project.segments[0].id;
      const first = project.segments[0].takes[0];
      expect(first.durationMs).toBe(19_000);
      await short.addMarker(id, first.id, 3_000, "kept");
      await short.addMarker(id, first.id, 16_000, "out");
      project = await short.rewind();
      for (let i = 0; i < 6; i++) short.tick();
      project = await short.load();
      const takes = project.segments[0].takes;
      expect(takes.map((t) => [t.state, t.durationMs])).toEqual([["active", 14_000], ["abandoned", 5_000], ["active", 6_000]]);
      expect(takes.map((t) => t.markers.map((m) => [m.label, m.positionMs]))).toEqual([[["kept", 3_000]], [["out", 2_000]], []]);
      expect(totalOutputMs(project)).toBe(20_000);
      const groups = takes.flatMap(({ bufferRange: r }) => Array.from({ length: r.lastGopIndex - r.firstGopIndex + 1 }, (_, i) => r.firstGopIndex + i));
      expect(groups).toEqual(Array.from({ length: 26 }, (_, i) => i + 1));
      const [lane] = exportLanes(project);
      expect(lane.parts.map((part) => part.durMs)).toEqual([14_000, 6_000]);
      expect(lane.markers.map((m) => m.label)).toEqual(["kept"]);
      const rows = takeTiles(project, id);
      expect(rows.map((row) => [stateMeta(row.state).short, row.dur, !!row.recording])).toEqual([
        ["GOOD", "00:14", false], ["OUT", "00:05", false], ["GOOD", "00:06", true],
      ]);

      // The new part is shorter than ten seconds, so it begins again, and the part before stays.
      noteRewindSeconds({ default_rewind_seconds: 10 });
      project = await short.rewind();
      const waiting = takeTiles(project, id).at(-1)!;
      expect([waiting.dur, waiting.firstSeq, waiting.lastSeq]).toEqual(["00:00", undefined, undefined]);
      expect(project.segments[0].takes.map((t) => t.state)).toEqual(["active", "abandoned", "abandoned", "active"]);
      expect(project.segments[0].takes[0].durationMs).toBe(14_000);
    } finally {
      short.dispose();
    }
  });

  test("the third part records and no older take was opened: only the running take changes", async () => {
    noteRewindSeconds({ default_rewind_seconds: 5 });
    const source = makeSimSource(1000);
    try {
      await source.startRecording?.();
      for (let part = 0; part < 3; part++) {
        if (part) await source.createSegment();
        for (let i = 0; i < 13; i++) source.tick();
      }
      const project = await source.load();
      const before = structuredClone(project.segments);
      const running = project.recordingTakeId!;
      let answer = project;
      // The page falls back to the second part when nothing was opened.
      const shown = before[1].takes[0];
      const controller = new CaptureCommandController({
        state: {
          project: () => project, sourceStatus: () => "live", streaming: () => true, paused: () => false,
          preview: () => ({ projectId: project.id, stateTarget: { segmentId: before[1].id, takeId: shown.id } }),
        },
        actions: { rewind: async () => { answer = await source.rewind(); } } as never,
        pause: { set: async () => {}, toggle: async () => {} },
      });
      for (const from of ["ui", "local", "global"] as const) {
        expect(controller.status("capture.rewind", { source: from }).available).toBe(true);
      }
      await controller.run("capture.rewind", { source: "local" });
      await Promise.resolve();
      expect(answer.segments.slice(0, 2)).toEqual(before.slice(0, 2));
      expect(answer.segments[2].takes.map((t) => t.state)).toEqual(["active", "abandoned", "active"]);
      expect(answer.segments[2].takes[0].id).toBe(running);
    } finally {
      source.dispose();
    }
  });

  test("an update during a press does not replace the button", () => {
    const items = (label: string) => [
      { id: "rewind", label, disabled: false, onClick: () => {} },
      { id: "pause", label: "Pause", disabled: false, onClick: () => {} },
    ];
    const first = keepUnchanged([], items("Rewind 5 s"));
    const same = keepUnchanged(first, items("Rewind 5 s"));
    expect(same[0]).toBe(first[0]);
    expect(same[1]).toBe(first[1]);
    const changed = keepUnchanged(same, items("Rewind 10 s"));
    expect(changed[0]).not.toBe(first[0]);
    expect(changed[0].label).toBe("Rewind 10 s");
    expect(changed[1]).toBe(first[1]);
  });

  test("a held key is one press, and the press keeps its own time", async () => {
    const provider = readFileSync("src/context/CaptureCommandProvider.tsx", "utf8");
    expect(provider).toContain("oncePerPress: true");
    expect(isHeldKey({ oncePerPress: true }, { repeat: true })).toBe(true);
    expect(isHeldKey({ oncePerPress: true }, { repeat: false })).toBe(false);
    // Moving through the list goes on while the key is held.
    expect(isHeldKey({}, { repeat: true })).toBe(false);
    expect(pressAge({ timeStamp: 1_000 }, 1_450)).toBe(450);
    expect(pressAge({ timeStamp: 1_500 }, 1_450)).toBe(0);
    expect(pressAge({ timeStamp: Number.NaN }, 1_450)).toBe(0);
    const ages: unknown[] = [];
    const project = structuredClone(demoProject);
    project.status = "recording";
    const controller = new CaptureCommandController({
      state: { project: () => project, sourceStatus: () => "live", streaming: () => true, paused: () => false, preview: () => undefined },
      actions: { rewind: (age?: number) => { ages.push(age); } } as never,
      pause: { set: async () => {}, toggle: async () => {} },
    });
    await controller.run("capture.rewind", { source: "local", ageMs: 3_000 });
    expect(ages).toEqual([3_000]);
  });

  test("an opened take gets a new player when its footage changes, and not because it grows", () => {
    const follow = followRange<{ take: string; first: number; last: number; growing: boolean }>();
    const at = (first: number, last: number, growing = false, take = "a") => ({ take, first, last, growing });
    const opened = follow(undefined, at(0, 3, true));
    expect(follow(opened, at(0, 4, true))).toBe(opened);
    expect(follow(opened, at(0, 18, true))).toBe(opened);
    // Its last group arrives together with the end of the recording.
    expect(follow(opened, at(0, 19))).toBe(opened);
    expect(follow(opened, at(0, 19))).toBe(opened);
    const rewound = follow(opened, at(0, 13));
    expect(rewound).not.toBe(opened);
    expect(rewound!.key).not.toBe(opened!.key);
    const undone = follow(rewound, at(0, 19));
    expect(undone!.last).toBe(19);
    // The part that was left out grows to the front.
    expect(follow(undone, at(9, 19))).not.toBe(undone);
    const other = follow(undone, at(0, 19, false, "b"));
    expect(other).not.toBe(undone);
    expect(follow(other, undefined)).toBeUndefined();
  });

  test("a row that Rewind made says so and does not ship", () => {
    expect(stateLabel("abandoned")).toBe("Left out");
    expect(shipsToOutput("abandoned")).toBe(false);
  });

  test("the desktop decides about the cut, and the page shows its answer", async () => {
    const seed = structuredClone(demoProject);
    seed.recordingTakeId = seed.segments[0].takes[1].id;
    const answer = structuredClone(seed);
    answer.name = "from the desktop";
    const calls: string[] = [];
    const store = makeProjectStore(seed, {
      ...projectIpc,
      load: async () => structuredClone(seed),
      subscribe: undefined,
      rewind: async () => { calls.push("rewind"); return answer; },
    });
    await Promise.resolve();
    store.actions.rewind();
    expect(store.project.segments[0].takes.map((t) => t.state)).toEqual(seed.segments[0].takes.map((t) => t.state));
    await new Promise((done) => setTimeout(done, 5));
    expect(calls).toEqual(["rewind"]);
    expect(store.project.name).toBe("from the desktop");
  });
});
