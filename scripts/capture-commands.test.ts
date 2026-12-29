import { describe, expect, test } from "bun:test";
import { ACTION_CATALOG } from "../src/lib/actionCatalog";
import { isActionVisible } from "../src/lib/actions";
import {
  CaptureCommandController,
  claimingPlayback,
  type CapturePreviewContext,
  type PreviewPlayback,
} from "../src/lib/captureCommands";
import { demoProject } from "../src/demo/sampleProject";
import type { MarkerBehavior, Project, TakeState } from "../src/types/primitives";
import type { ProjectActions, SourceStatus } from "../src/state/projectStore";

function harness() {
  let project: Project = structuredClone(demoProject);
  const segment = project.segments[0];
  const take = segment.takes[0];
  project.status = "recording";
  project.recordingSegmentId = segment.id;
  project.recordingTakeId = take.id;
  let sourceStatus: SourceStatus = "live";
  let streaming = true;
  let paused = false;
  let armed: boolean | undefined;
  let preview: CapturePreviewContext | undefined;
  let modePlayback: PreviewPlayback | undefined;
  const calls: Array<{ action: string; args: unknown[] }> = [];
  const action = (name: string) => (...args: unknown[]) => { calls.push({ action: name, args }); };
  const actions = {
    newSegment: action("newSegment"),
    startRecording: () => {
      calls.push({ action: "startRecording", args: [] });
      project.status = "recording";
    },
    retry: action("retry"),
    newTake: action("newTake"),
    rewind: action("rewind"),
    setTakeState: action("setTakeState") as ProjectActions["setTakeState"],
    addMarker: action("addMarker") as ProjectActions["addMarker"],
    markRecording: action("markRecording") as ProjectActions["markRecording"],
  } satisfies Pick<
    ProjectActions,
    "newSegment" | "startRecording" | "retry" | "newTake" | "rewind" | "setTakeState" | "addMarker" | "markRecording"
  >;
  const controller = new CaptureCommandController({
    state: {
      project: () => project,
      sourceStatus: () => sourceStatus,
      streaming: () => streaming,
      armed: () => armed,
      paused: () => paused,
      preview: () => preview,
      modePlayback: () => modePlayback,
    },
    actions,
    pause: {
      set: async (target, current) => { calls.push({ action: "pause.set", args: [target, current] }); paused = target; },
      toggle: async (current) => { calls.push({ action: "pause.toggle", args: [current] }); paused = !current; },
    },
  });
  return {
    controller,
    calls,
    segment,
    take,
    get project() { return project; },
    set project(value: Project) { project = value; },
    setPreview(value: CapturePreviewContext | undefined) { preview = value; },
    setModePlayback(value: PreviewPlayback | undefined) { modePlayback = value; },
    setStreaming(value: boolean) { streaming = value; },
    setArmed(value: boolean | undefined) { armed = value; },
    setPaused(value: boolean) { paused = value; },
    setSourceStatus(value: SourceStatus) { sourceStatus = value; },
  };
}

describe("CaptureCommandController", () => {
  test("the Rewind key works only in Capture, and the global one everywhere", async () => {
    const h = harness();
    h.setPreview({ projectId: h.project.id, hidden: true });
    expect(h.controller.status("capture.rewind", { source: "local" })).toEqual({ available: false, reason: "This key works in Capture." });
    await h.controller.run("capture.rewind", { source: "global", ageMs: 40 });
    expect(h.calls).toEqual([{ action: "rewind", args: [40] }]);
    h.setPreview({ projectId: h.project.id, hidden: false });
    await h.controller.run("capture.rewind", { source: "local", ageMs: 0 });
    expect(h.calls).toHaveLength(2);
  });

  test("the backend decides whether something is recorded, not an old project", async () => {
    const h = harness();
    h.setArmed(false);
    for (const command of ["capture.retry", "capture.take", "capture.rewind", "capture.pause", "capture.pause.on"]) {
      expect(h.controller.status(command, { source: "global" }).available).toBe(false);
    }
    await h.controller.run("capture.start", { source: "ui" });
    expect(h.calls).toEqual([{ action: "startRecording", args: [] }]);
    h.setArmed(true);
    await h.controller.run("capture.start", { source: "ui" });
    expect(h.calls).toHaveLength(1);
  });

  test("structural Project actions remain available without a mounted preview owner", async () => {
    const h = harness();
    h.setPreview(undefined);
    expect(h.controller.status("capture.retry", { source: "global" }).available).toBe(true);
    await h.controller.run("capture.retry", { source: "global" });
    await h.controller.run("capture.take", { source: "local" });
    await h.controller.run("capture.rewind", { source: "global" });
    expect(h.calls).toEqual([
      { action: "retry", args: [h.segment.id] },
      { action: "newTake", args: [h.segment.id] },
      { action: "rewind", args: [undefined] },
    ]);
  });

  test("preview actions invalidate on mode exit, deletion, and project switch", async () => {
    const h = harness();
    const context: CapturePreviewContext = {
      projectId: h.project.id,
      stateTarget: { segmentId: h.segment.id, takeId: h.take.id },
      annotationTarget: { segmentId: h.segment.id, takeId: h.take.id, positionMs: 420 },
    };
    h.setPreview(context);
    expect(h.controller.status("capture.good", { source: "local" }).available).toBe(true);
    await h.controller.run("capture.good", { source: "local" });
    expect(h.calls.at(-1)).toEqual({
      action: "setTakeState",
      args: [h.segment.id, h.take.id, "active" satisfies TakeState],
    });

    h.setPreview(undefined);
    expect(h.controller.status("capture.marker", { source: "global" }).reason).toBe(
      "Open a take in Capture-Edit",
    );

    h.setPreview(context);
    h.project.segments[0].takes = h.project.segments[0].takes.filter((take) => take.id !== h.take.id);
    expect(h.controller.status("capture.discard", { source: "local" }).available).toBe(false);

    const switched = structuredClone(demoProject);
    switched.id = h.project.id + 1;
    h.project = switched;
    expect(h.controller.status("capture.chapter", { source: "global" }).available).toBe(false);
  });

  test("without a Take the page says why, in the same words for a button and a key", () => {
    const h = harness();
    h.setPreview({ projectId: h.project.id, noTarget: "Open a Take first." });
    for (const command of ["capture.good", "capture.discard", "capture.marker", "capture.chapter"]) {
      for (const source of ["ui", "local", "global"] as const) {
        expect(h.controller.status(command, { source })).toEqual({ available: false, reason: "Open a Take first." });
      }
    }
  });

  test("on another page the keys of Capture do nothing, and global hotkeys act on the recording", async () => {
    const h = harness();
    const running = { segmentId: h.segment.id, takeId: h.take.id };
    h.setPreview({ projectId: h.project.id, hidden: true, stateTarget: running, annotationTarget: "recording" });
    const keys = ACTION_CATALOG.map((entry) => entry.commandId).filter((id) => !/start|pause|label/.test(id));
    expect(keys).toHaveLength(8);
    for (const command of keys) {
      expect(h.controller.status(command, { source: "local" }).available).toBe(false);
      expect(h.controller.status(command, { source: "global" }).available).toBe(true);
    }
    await expect(h.controller.run("capture.discard", { source: "local" })).rejects.toThrow();
    expect(h.calls).toEqual([]);
    await h.controller.run("capture.discard", { source: "global" });
    expect(h.calls).toEqual([{ action: "setTakeState", args: [h.segment.id, h.take.id, "discarded"] }]);
    for (const command of ["capture.start", "capture.pause"]) {
      expect(h.controller.status(command, { source: "local" }).available).toBe(true);
    }
  });

  test("a mark while recording leaves the place to the backend", async () => {
    const h = harness();
    h.setPreview({ projectId: h.project.id, annotationTarget: "recording" });
    await h.controller.run("capture.marker", { source: "ui" });
    await h.controller.run("capture.chapter", { source: "global" });
    expect(h.calls).toEqual([
      { action: "markRecording", args: [undefined] },
      { action: "markRecording", args: [{ kind: "promote-to-chapter" } satisfies MarkerBehavior] },
    ]);
  });

  test("marker and chapter share the exact annotation target, with atomic chapter behavior", async () => {
    const h = harness();
    h.setPreview({
      projectId: h.project.id,
      stateTarget: { segmentId: h.segment.id, takeId: h.take.id },
      annotationTarget: { segmentId: h.segment.id, takeId: h.take.id, positionMs: 1234 },
    });
    await h.controller.run("capture.marker", { source: "local" });
    await h.controller.run("capture.chapter", { source: "global" });
    expect(h.calls[0]).toEqual({
      action: "addMarker",
      args: [h.segment.id, h.take.id, 1234, "", undefined],
    });
    expect(h.calls[1]).toEqual({
      action: "addMarker",
      args: [
        h.segment.id,
        h.take.id,
        1234,
        "",
        { kind: "promote-to-chapter" } satisfies MarkerBehavior,
      ],
    });
  });

  test("pause safety covers draft, recording, paused, and preview-owned local Space", async () => {
    const h = harness();
    h.project.status = "draft";
    h.setPaused(false);
    expect(h.controller.status("capture.pause", { source: "global" }).available).toBe(false);

    h.setPaused(true);
    expect(h.controller.status("capture.pause.off", { source: "global" }).available).toBe(true);
    await h.controller.run("capture.pause.off", { source: "global" });
    expect(h.calls.at(-1)).toEqual({ action: "pause.set", args: [false, true] });

    let previewToggles = 0;
    h.setPreview({
      projectId: h.project.id,
      previewPlayback: { ownsPauseCommand: true, toggle: () => { previewToggles += 1; } },
    });
    await h.controller.run("capture.pause", { source: "local" });
    expect(previewToggles).toBe(1);

    h.project.status = "recording";
    await h.controller.run("capture.pause", { source: "global" });
    expect(previewToggles).toBe(1);
    expect(h.calls.at(-1)?.action).toBe("pause.toggle");
  });

  test("claimingPlayback picks the newest claiming owner and forgets released ones", () => {
    const owner = (id: string, claims: boolean) => () => ({ ownsPauseCommand: claims, toggle: () => {}, id });
    const older = owner("older", true);
    const newer = owner("newer", true);
    const idle = owner("idle", false);
    expect((claimingPlayback([older, newer]) as unknown as { id: string }).id).toBe("newer");
    expect((claimingPlayback([older, newer, idle]) as unknown as { id: string }).id).toBe("newer");
    // Releasing the newest owner (cleanup filters it out) hands the press back to the older one.
    expect((claimingPlayback([older]) as unknown as { id: string }).id).toBe("older");
    expect(claimingPlayback([idle])).toBeUndefined();
    expect(claimingPlayback([])).toBeUndefined();
  });

  test("mode playback (Export-Prep assembled preview) owns local Pause over the capture preview", async () => {
    const h = harness();
    let captureToggles = 0;
    let modeToggles = 0;
    h.setPreview({
      projectId: h.project.id,
      previewPlayback: { ownsPauseCommand: true, toggle: () => { captureToggles += 1; } },
    });
    h.setModePlayback({ ownsPauseCommand: true, toggle: () => { modeToggles += 1; } });
    await h.controller.run("capture.pause", { source: "local" });
    expect([modeToggles, captureToggles]).toEqual([1, 0]);

    // Not claiming (no assembled preview open): the capture preview keeps the press.
    h.setModePlayback({ ownsPauseCommand: false, toggle: () => { modeToggles += 1; } });
    await h.controller.run("capture.pause", { source: "local" });
    expect([modeToggles, captureToggles]).toEqual([1, 1]);

    // Neither claims (hidden keep-alive Capture-Edit): Space falls through to capture pause.
    h.setPreview({ projectId: h.project.id, previewPlayback: { ownsPauseCommand: false, toggle: () => { captureToggles += 1; } } });
    await h.controller.run("capture.pause", { source: "local" });
    expect([modeToggles, captureToggles]).toEqual([1, 1]);
    expect(h.calls.at(-1)?.action).toBe("pause.toggle");

    // Global presses always act on capture itself, never a playback surface.
    h.setModePlayback({ ownsPauseCommand: true, toggle: () => { modeToggles += 1; } });
    await h.controller.run("capture.pause", { source: "global" });
    expect(modeToggles).toBe(1);
  });

  test("Start Capture requires a live project source and OBS stream, then stays idempotent downstream", async () => {
    const h = harness();
    h.project.status = "draft";
    h.setStreaming(false);
    expect(h.controller.status("capture.start", { source: "global" }).reason).toContain("OBS stream");
    h.setStreaming(true);
    h.setSourceStatus("loading");
    expect(h.controller.status("capture.start", { source: "local" }).reason).toContain("loading");
    h.setSourceStatus("live");
    await h.controller.run("capture.start", { source: "global" });
    await h.controller.run("capture.start", { source: "global" });
    expect(h.calls.filter((call) => call.action === "startRecording")).toEqual([
      { action: "startRecording", args: [] },
    ]);
  });
});

describe("capture catalog availability", () => {
  test("Chapter is registrable with its existing key but default-hidden on the ActionBar", () => {
    const chapter = ACTION_CATALOG.find((entry) => entry.commandId === "capture.chapter");
    expect(chapter?.defaultKeys).toEqual(["c"]);
    expect(chapter?.actionBarId).toBe("chapter");
    expect(isActionVisible("chapter")).toBe(false);
  });

  test("explicit Start/Pause/Resume commands claim no defaults and existing capture aliases remain", () => {
    const defaults = Object.fromEntries(ACTION_CATALOG.map((entry) => [entry.commandId, entry.defaultKeys]));
    expect(defaults["capture.start"]).toEqual([]);
    expect(defaults["capture.pause.on"]).toEqual([]);
    expect(defaults["capture.pause.off"]).toEqual([]);
    expect(defaults["capture.pause"]).toEqual(["space", "mod+shift+p"]);
    expect(defaults["capture.rewind"]).toEqual(["shift+r", "mod+shift+r"]);
    expect(defaults["capture.marker"]).toEqual(["m", "mod+shift+m"]);
    expect(defaults["capture.retry"]).toEqual(["r", "mod+shift+t"]);
  });
});
