import { describe, expect, test } from "bun:test";
import { createRoot } from "solid-js";
import {
  AUTOSAVE_FAILED_BANNER,
  ISSUE_SHEET_UNAVAILABLE,
  NOTE_NOT_SAVED_HINT,
  captureActionError,
  createPollFailureTracker,
  projectSyncError,
  sanitizeLogError,
  settingsActionError,
  unreadableProjectsNotice,
  workspaceActionError,
} from "../src/lib/failureMessages";
import { obsActionFailure } from "../src/lib/obsPresentation";
import { createObsControl, type ObsControlClient } from "../src/lib/useObsControl";
import { makeProjectStore, type ProjectSource } from "../src/state/projectStore";
import { demoProject } from "../src/demo/sampleProject";

describe("project list failure messages and damaged project notice", () => {
  test("every workspace action produces a short actionable sentence without raw Rust debug text", () => {
    const perm = "Io(Os { code: 13, kind: PermissionDenied, message: \"Permission denied\" })";
    const full = "Io(Os { code: 28, kind: StorageFull, message: \"No space left on device\" })";
    const rec = "Stop recording before creating a project";

    const createPerm = workspaceActionError("create", perm);
    expect(createPerm).toContain("Could not create the project");
    expect(createPerm).toContain("Check folder permissions");
    expect(createPerm).not.toContain("Io(Os");
    expect(createPerm).not.toMatch(/[·—]/);

    const createFull = workspaceActionError("create", full);
    expect(createFull).toContain("drive is full");
    expect(createFull).toContain("Free disk space");

    const createRec = workspaceActionError("create", rec);
    expect(createRec).toContain("Stop recording");

    for (const action of ["list", "list-archived", "open", "rename", "delete", "restore", "delete-archived"] as const) {
      const msg = workspaceActionError(action, perm);
      expect(msg).toContain("Could not");
      expect(msg).not.toContain("Io(Os");
      expect(msg).not.toMatch(/[·—]/);
    }
  });

  test("unreadableProjectsNotice reports singular and plural damaged projects clearly", () => {
    expect(unreadableProjectsNotice([])).toBeUndefined();
    const one = unreadableProjectsNotice([{ id: 2, reason: "The project file is damaged." }]);
    expect(one).toBe(
      "Project 2 could not be read because its file is damaged. Check the backup file or open another project.",
    );
    const two = unreadableProjectsNotice([
      { id: 2, reason: "The project file is damaged." },
      { id: 5, reason: "The project file is damaged." },
    ]);
    expect(two).toBe(
      "2 projects could not be read because their files are damaged. Check their backup files or open another project.",
    );
  });
});

describe("autosave, notes, capture, settings, and Report issue failure messages", () => {
  test("autosave and note warnings are short, actionable, and free of middle dots or em dashes", () => {
    for (const msg of [
      AUTOSAVE_FAILED_BANNER,
      NOTE_NOT_SAVED_HINT,
      ISSUE_SHEET_UNAVAILABLE,
      settingsActionError("load"),
      settingsActionError("save", "No space left on device"),
      settingsActionError("save", "Permission denied"),
      settingsActionError("shortcuts"),
      captureActionError("capture.start"),
      captureActionError("capture.pause"),
      captureActionError("capture.retry"),
      projectSyncError("Permission denied"),
      projectSyncError("No space left on device"),
    ]) {
      expect(msg.length).toBeGreaterThan(20);
      expect(msg).not.toMatch(/[·—]/);
    }
  });

  test("projectStore surfaces a plain error on sync failure and clears it on next success", async () => {
    let shouldFail = true;
    const seed = structuredClone(demoProject);
    const source: ProjectSource = {
      load: async () => seed,
      setTakeState: async () => {
        if (shouldFail) throw new Error("Permission denied on /home/alice/project-1/project.json");
        return seed;
      },
      abandonActive: async () => seed,
      togglePromote: async () => seed,
      moveSegment: async () => seed,
      createSegment: async () => seed,
      retry: async () => seed,
      newTake: async () => seed,
      addMarker: async () => seed,
    };

    await createRoot(async (dispose) => {
      const store = makeProjectStore(seed, source);
      await Promise.resolve();
      store.actions.setTakeState(seed.segments[0].id, seed.segments[0].takes[0].id, "discarded");
      await new Promise((r) => setTimeout(r, 10));
      expect(store.sourceStatus()).toBe("error");
      expect(store.sourceError()).toBe(
        "Could not save that change because the project folder is not writable. Check folder permissions and try again.",
      );
      expect(store.sourceError()).not.toContain("/home/alice");

      shouldFail = false;
      store.actions.setTakeState(seed.segments[0].id, seed.segments[0].takes[0].id, "active");
      await new Promise((r) => setTimeout(r, 10));
      expect(store.sourceStatus()).toBe("live");
      expect(store.sourceError()).toBeUndefined();
      dispose();
    });
  });
});

describe("OBS control failures surface launch, path, scene, and disconnect errors", () => {
  test("launch, custom path, and scene switch failures surface through actionError and clear on dismiss", async () => {
    const client: ObsControlClient = {
      status: async () => ({ connected: true, streaming: false, recording: false, virtual_cam: false }),
      mutate: async () => undefined,
      launch: async () => {
        throw new Error("Could not find OBS.");
      },
      pickCustomPath: async () => {
        throw new Error("The chosen file is not OBS.");
      },
      clearCustomPath: async () => {
        throw new Error("Could not clear OBS path.");
      },
      pointStreamToLocal: async () => undefined,
      listScenes: async () => ({ scenes: ["Main"], current: "Main" }),
      switchScene: async () => {
        throw new Error("Connection refused");
      },
    };

    await createRoot(async (dispose) => {
      const obs = createObsControl({
        client,
        desktopAvailable: () => true,
        intervalMs: 60_000,
      });

      await obs.launch();
      expect(obs.actionError()).toBe("Could not find OBS.");
      obs.dismissError();
      expect(obs.actionError()).toBeNull();

      await obs.choosePath();
      expect(obs.actionError()).toBe("The chosen file is not OBS.");
      obs.dismissError();

      await obs.switchScene("Main");
      expect(obs.actionError()).toBe("Connection refused");
      obs.dismissError();
      expect(obs.actionError()).toBeNull();
      dispose();
    });
  });

  test("OBS closed mid-command renders a concise reconnect sentence without Settings-window noise", () => {
    const f = obsActionFailure({
      resource: "stream",
      error: "OBS WebSocket connection refused",
      platform: "Linux",
    });
    expect(f.summary).toBe("The OBS streaming action did not go through.");
    expect(f.explanation).toBe(
      "OBS closed or disconnected before the command finished. Reopen OBS and try again.",
    );
    expect(f.hint).toBeNull();
  });
});

describe("log privacy sanitizer and poll-failure deduplication", () => {
  test("sanitizeLogError strips Unix and Windows full paths, user filenames, em dashes, and newlines", () => {
    const raw =
      "Failed to write /home/alice/Videos/CANARY_EXPORT_99.mp4 — C:\\Users\\Alice\\CANARY_PROJ_99\\out.mkv\nPermission denied";
    const clean = sanitizeLogError(raw);
    expect(clean).not.toContain("/home/alice");
    expect(clean).not.toContain("C:\\Users\\Alice");
    expect(clean).not.toContain("CANARY_EXPORT_99");
    expect(clean).not.toContain("CANARY_PROJ_99");
    expect(clean).not.toContain("—");
    expect(clean).not.toContain("\n");
    expect(clean).toContain(".mp4");
    expect(clean).toContain(".mkv");
    expect(clean).toContain("Permission denied");
  });

  test("createPollFailureTracker logs once per failure streak and reports suppressed repeat count on recovery", () => {
    const tracker = createPollFailureTracker();
    const logged: string[] = [];
    const recovered: Array<{ key: string; repeats: number }> = [];

    tracker.recordFailure("timeout", (k) => logged.push(k));
    tracker.recordFailure("timeout", (k) => logged.push(k));
    tracker.recordFailure("timeout", (k) => logged.push(k));
    expect(logged).toEqual(["timeout"]);
    expect(tracker.currentRepeats()).toBe(2);

    tracker.recordSuccess((key, repeats) => recovered.push({ key, repeats }));
    expect(recovered).toEqual([{ key: "timeout", repeats: 2 }]);

    // Subsequent success after recovery emits nothing
    tracker.recordSuccess((key, repeats) => recovered.push({ key, repeats }));
    expect(recovered).toHaveLength(1);
  });
});
