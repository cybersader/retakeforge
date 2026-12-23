import { describe, expect, test } from "bun:test";
import { projectIpc } from "../src/ipc/project";
import { demoProject } from "../src/demo/sampleProject";
import { makeProjectStore } from "../src/state/projectStore";
import { makeSimSource } from "../src/ipc/simSource";
import type { MarkerBehavior } from "../src/types/primitives";

const chapter: MarkerBehavior = { kind: "promote-to-chapter" };

describe("optional marker behavior paths", () => {
  test("IPC carries chapter behavior and preserves omitted behavior compatibility", async () => {
    // Exercise the real Tauri module. Bun caches mock.module replacements across
    // files; the native bridge is read synchronously, so restore it before yielding.
    const invokeCalls: Array<{ command: string; args: unknown }> = [];
    const invoke = async (command: string, args: unknown) => {
      invokeCalls.push({ command, args });
      return structuredClone(demoProject);
    };
    const previous = Object.getOwnPropertyDescriptor(globalThis, "window");
    let pending;
    try {
      Object.defineProperty(globalThis, "window", {
        configurable: true, value: { __TAURI_INTERNALS__: { invoke } },
      });
      pending = Promise.all([
        projectIpc.addMarker(1, 2, 300, "plain"),
        projectIpc.addMarker(1, 2, 600, "chapter", chapter),
      ]);
    } finally {
      if (previous) Object.defineProperty(globalThis, "window", previous);
      else Reflect.deleteProperty(globalThis, "window");
    }
    await pending;
    expect(invokeCalls).toEqual([
      {
        command: "project_add_marker",
        args: { segmentId: 1, takeId: 2, positionMs: 300, label: "plain", behavior: undefined },
      },
      {
        command: "project_add_marker",
        args: { segmentId: 1, takeId: 2, positionMs: 600, label: "chapter", behavior: chapter },
      },
    ]);
  });

  test("ProjectStore optimistic markers retain optional behavior atomically", () => {
    const seed = structuredClone(demoProject);
    const segment = seed.segments[0];
    const take = segment.takes[0];
    const before = take.markers.length;
    const store = makeProjectStore(seed);
    store.actions.addMarker(segment.id, take.id, 900, "chapter", chapter);
    const markers = store.project.segments[0].takes[0].markers;
    expect(markers).toHaveLength(before + 1);
    expect(markers.at(-1)?.behavior).toEqual(chapter);
  });

  test("simulated live source persists plain and chapter marker behavior", async () => {
    const source = makeSimSource(2_000_000_000);
    try {
      await source.startRecording?.();
      source.tick();
      let project = await source.load();
      const segment = project.segments[0];
      const take = segment.takes[0];
      project = await source.addMarker(segment.id, take.id, 100, "plain");
      project = await source.addMarker(segment.id, take.id, 200, "chapter", chapter);
      const markers = project.segments[0].takes[0].markers;
      expect(markers[0].behavior).toBeUndefined();
      expect(markers[1].behavior).toEqual(chapter);
    } finally {
      source.dispose();
    }
  });
});
