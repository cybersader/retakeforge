import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { createRoot } from "solid-js";
import {
  AUTOSAVE_FAILED_BANNER,
  ISSUE_SHEET_UNAVAILABLE,
  KNOWN_BACKEND_USER_MESSAGES,
  NOTE_NOT_SAVED_HINT,
  backendUserMessage,
  captureActionError,
  createPollFailureTracker,
  isObsDisconnectedError,
  openedBackupNotice,
  projectSyncError,
  sanitizeLogError,
  settingsActionError,
  unreadableProjectCardCopy,
  unreadableProjectsNotice,
  workspaceActionError,
  type WorkspaceAction,
} from "../src/lib/failureMessages";
import { obsActionFailure } from "../src/lib/obsPresentation";
import { createObsControl, type ObsControlClient } from "../src/lib/useObsControl";
import { makeProjectStore, type ProjectSource } from "../src/state/projectStore";
import { demoProject } from "../src/demo/sampleProject";

const REPO_ROOT = join(import.meta.dir, "..");

function normalizedRustText(relPath: string): string {
  const raw = readFileSync(join(REPO_ROOT, relPath), "utf8");
  // Collapse Rust string line-continuation `\` + newline + leading spaces into single spaces.
  return raw
    .replace(/\\\r?\n\s*/g, "")
    .replace(/\s*—\s*/g, ": ")
    .replace(/\s+/g, " ")
    .toLowerCase();
}

describe("backend user-facing sentences vs unknown technical errors", () => {
  test("every sentence in KNOWN_BACKEND_USER_MESSAGES still exists in the Rust backend sources", () => {
    const rustCorpus = [
      "src-tauri/src/project_commands.rs",
      "src-tauri/src/history.rs",
      "src-tauri/src/storage.rs",
      "src-tauri/src/stitcher/remux.rs",
    ]
      .map(normalizedRustText)
      .join("\n");

    for (const sentence of KNOWN_BACKEND_USER_MESSAGES) {
      const needle = sentence.replace(/\s*—\s*/g, ": ").replace(/\s+/g, " ").toLowerCase();
      expect(rustCorpus).toContain(needle);
    }
  });

  test("known backend sentences pass through verbatim across capture, sync, workspace, and settings helpers", () => {
    const undoRefusal =
      "Can't undo/redo while recording: it would remove the take currently in progress. Stop recording first.";
    expect(captureActionError("edit.undo", undoRefusal)).toBe(undoRefusal);
    expect(projectSyncError(undoRefusal)).toBe(undoRefusal);

    expect(workspaceActionError("open", "Stop recording before switching projects")).toBe(
      "Stop recording before switching projects.",
    );
    expect(
      workspaceActionError(
        "open",
        "Could not save the current project before switching: The drive is full. Free disk space and try again.",
      ),
    ).toBe(
      "Could not save the current project before switching: The drive is full. Free disk space and try again.",
    );
    expect(workspaceActionError("create", "The project folder is not writable. Check folder permissions and try again.")).toBe(
      "The project folder is not writable. Check folder permissions and try again.",
    );
    expect(
      captureActionError(
        "edit.undo",
        "Still saving the last seconds before pausing. Wait a moment and try again.",
      ),
    ).toBe("Still saving the last seconds before pausing. Wait a moment and try again.");
    expect(captureActionError("capture.delete", "only a segment with no takes can be deleted")).toBe(
      "Only a segment with no takes can be deleted.",
    );
    expect(settingsActionError("save", "The drive is full. Free disk space and try again.")).toBe(
      "The drive is full. Free disk space and try again.",
    );
  });

  test("unknown technical errors never guess a cause and never mention app backend or OBS", () => {
    const unknown = new Error("Io(Os { code: 5, kind: Uncategorized, path: \"/home/alice/secret\" })");
    expect(backendUserMessage(unknown)).toBeUndefined();

    const capMsg = captureActionError("capture.start", unknown);
    expect(capMsg).toContain("Nothing was changed");
    expect(capMsg).toContain("retakeforge.log");
    expect(capMsg).not.toContain("OBS");
    expect(capMsg).not.toContain("/home/alice");

    const syncMsg = projectSyncError(unknown);
    expect(syncMsg).toBe("Your last change was not saved. Try again, or check retakeforge.log.");
    expect(syncMsg.toLowerCase()).not.toContain("backend");
    expect(syncMsg.toLowerCase()).not.toContain("sync");
    expect(syncMsg).not.toContain("OBS");

    const actions: WorkspaceAction[] = [
      "list",
      "list-archived",
      "create",
      "open",
      "open-backup",
      "rename",
      "delete",
      "restore",
      "delete-archived",
    ];
    for (const action of actions) {
      const msg = workspaceActionError(action, unknown);
      expect(msg.length).toBeGreaterThan(15);
      expect(msg).not.toContain("Io(");
      expect(msg).not.toContain("/home/alice");
      expect(msg).not.toMatch(/[·—]/);
      expect(msg).toContain("retakeforge.log");
    }
  });
});

describe("unreadable project notices and damaged-project backup cards", () => {
  test("unreadableProjectsNotice reports each project's real reason and never calls permission errors damaged", () => {
    expect(unreadableProjectsNotice([])).toBeUndefined();

    expect(
      unreadableProjectsNotice([{ id: 2, kind: "damaged", reason: "The project file is damaged." }]),
    ).toBe("Project 2 could not be read because its file is damaged.");

    const perm = unreadableProjectsNotice([
      { id: 3, kind: "permission", reason: "You do not have permission to read the project file." },
    ]);
    expect(perm).toBe("Project 3 could not be read because you do not have permission to read it.");
    expect(perm?.toLowerCase()).not.toContain("damaged");

    expect(
      unreadableProjectsNotice([{ id: 4, kind: "notFound", reason: "The project file is missing." }]),
    ).toBe("Project 4 could not be read because its project file is missing.");

    expect(
      unreadableProjectsNotice([{ id: 5, kind: "io", reason: "Could not read the project file." }]),
    ).toBe("Project 5 could not be read.");
  });

  test("unreadableProjectsNotice uses only the count and 'could not be read' when reasons differ", () => {
    expect(
      unreadableProjectsNotice([
        { id: 2, kind: "damaged", reason: "The project file is damaged." },
        { id: 3, kind: "permission", reason: "You do not have permission to read the project file." },
      ]),
    ).toBe("2 projects could not be read.");

    expect(
      unreadableProjectsNotice([
        { id: 2, kind: "permission", reason: "No permission" },
        { id: 3, kind: "permission", reason: "No permission" },
      ]),
    ).toBe("2 projects could not be read because you do not have permission to read them.");
  });

  test("unreadableProjectCardCopy offers 'Open the copy from <time>' only for a damaged file with a readable backup", () => {
    const withBackup = unreadableProjectCardCopy({
      id: 2,
      kind: "damaged",
      reason: "The project file is damaged.",
      backupModifiedAt: "2026-12-29T18:30:00Z",
      folderName: "project-2",
    });
    expect(withBackup.actionLabel).toMatch(/^Open the copy from /);
    expect(withBackup.detail).toContain("kept beside it");

    const noBackup = unreadableProjectCardCopy({
      id: 3,
      kind: "damaged",
      reason: "The project file is damaged.",
      backupModifiedAt: null,
      folderName: "project-3",
    });
    expect(noBackup.actionLabel).toBeUndefined();
    expect(noBackup.detail).toContain("footage is still on disk");
    expect(noBackup.detail).toContain("project-3");

    const perm = unreadableProjectCardCopy({
      id: 4,
      kind: "permission",
      reason: "No permission",
      backupModifiedAt: null,
      folderName: "project-4",
    });
    expect(perm.actionLabel).toBeUndefined();
    expect(perm.summary.toLowerCase()).toContain("permission");
    expect(perm.summary.toLowerCase()).not.toContain("damaged");
    expect(perm.detail).toContain("project-4");

    const opened = openedBackupNotice("2026-12-29T18:30:00Z");
    expect(opened).toContain("Opened the backup copy from");
    expect(opened).toContain("damaged file was kept beside it");
    expect(opened).not.toMatch(/[·—]/);
  });
});

describe("autosave, notes, and projectStore error surfacing", () => {
  test("autosave, note, and Report issue warnings are short and free of middle dots or em dashes", () => {
    for (const msg of [AUTOSAVE_FAILED_BANNER, NOTE_NOT_SAVED_HINT, ISSUE_SHEET_UNAVAILABLE]) {
      expect(msg.length).toBeGreaterThan(20);
      expect(msg).not.toMatch(/[·—]/);
    }
  });

  test("projectStore surfaces backend refusal verbatim, uses plain fallback for unknown errors, and clears on success", async () => {
    let mode: "refusal" | "unknown" | "ok" = "refusal";
    const seed = structuredClone(demoProject);
    const source: ProjectSource = {
      load: async () => seed,
      setTakeState: async () => {
        if (mode === "refusal") {
          throw new Error(
            "Can't undo/redo while recording: it would remove the take currently in progress. Stop recording first.",
          );
        }
        if (mode === "unknown") {
          throw new Error("PoisonError on /home/alice/project-1/project.json");
        }
        return seed;
      },
      rewind: async () => seed,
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
        "Can't undo/redo while recording: it would remove the take currently in progress. Stop recording first.",
      );

      mode = "unknown";
      store.actions.setTakeState(seed.segments[0].id, seed.segments[0].takes[0].id, "discarded");
      await new Promise((r) => setTimeout(r, 10));
      expect(store.sourceError()).toBe(
        "Your last change was not saved. Try again, or check retakeforge.log.",
      );
      expect(store.sourceError()).not.toContain("/home/alice");

      mode = "ok";
      store.actions.setTakeState(seed.segments[0].id, seed.segments[0].takes[0].id, "active");
      await new Promise((r) => setTimeout(r, 10));
      expect(store.sourceStatus()).toBe("live");
      expect(store.sourceError()).toBeUndefined();
      dispose();
    });
  });
});

describe("OBS control failures and narrow disconnect detection", () => {
  test("launch, custom path, and scene switch failures surface through actionError and clear on dismiss", async () => {
    const client: ObsControlClient = {
      status: async () => ({ connected: false, streaming: false, recording: false, virtual_cam: false }),
      mutate: async () => undefined,
      launch: async () => {
        throw new Error("Could not find OBS.");
      },
      pickCustomPath: async () => {
        throw new Error("The chosen file is not OBS.");
      },
      clearCustomPath: async () => undefined,
      pointStreamToLocal: async () => undefined,
      listScenes: async () => ({ scenes: ["Main"], current: "Main" }),
      switchScene: async () => {
        throw new Error("Connection refused");
      },
    };

    await createRoot(async (dispose) => {
      const obs = createObsControl({ client, intervalMs: 0, desktopAvailable: () => true });
      await obs.launch();
      expect(obs.actionError()).toContain("Could not find OBS");
      obs.dismissError();
      expect(obs.actionError()).toBeNull();

      await obs.choosePath();
      expect(obs.actionError()).toContain("The chosen file is not OBS");

      await obs.switchScene("Main");
      expect(obs.actionError()).toContain("Connection refused");
      dispose();
    });
  });

  test("isObsDisconnectedError matches only lost connections, never timeouts or unconfirmed commands", () => {
    expect(
      isObsDisconnectedError(
        "Could not reach OBS WebSocket on localhost:4455. In OBS: Tools -> WebSocket Server Settings -> Enable (port 4455).",
      ),
    ).toBe(true);
    expect(isObsDisconnectedError("OBS WebSocket is not connected")).toBe(true);
    expect(isObsDisconnectedError("Connection refused (os error 111)")).toBe(true);
    expect(isObsDisconnectedError("Connection reset by peer")).toBe(true);
    expect(isObsDisconnectedError("Broken pipe")).toBe(true);

    // Must NOT misclassify timeouts, unconfirmed states, or incidental words as "OBS closed".
    expect(
      isObsDisconnectedError("OBS did not answer on localhost:4455 in time. Check that OBS is running."),
    ).toBe(false);
    expect(
      isObsDisconnectedError("OBS start_stream timed out. Check the output state in OBS before retrying."),
    ).toBe(false);
    expect(isObsDisconnectedError("OBS did not confirm the requested streaming state")).toBe(false);
    expect(isObsDisconnectedError("Unexpected EOF while parsing scene list")).toBe(false);
    expect(isObsDisconnectedError("Settings window was closed")).toBe(false);

    const disconnected = obsActionFailure({
      resource: "stream",
      error: "Could not reach OBS WebSocket on localhost:4455.",
      platform: "Linux",
    });
    expect(disconnected.explanation).toBe(
      "OBS closed or disconnected before the command finished. Reopen OBS and try again.",
    );
    expect(disconnected.hint).toBeNull();

    const timeout = obsActionFailure({
      resource: "stream",
      error: "OBS start_stream timed out. Check the output state in OBS before retrying.",
      platform: "Linux",
    });
    expect(timeout.explanation).not.toContain("OBS closed");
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

    tracker.recordSuccess((key, repeats) => recovered.push({ key, repeats }));
    expect(recovered).toHaveLength(1);
  });
});
