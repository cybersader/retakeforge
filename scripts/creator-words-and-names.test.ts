import { describe, expect, test } from "bun:test";
import { ACTION_CATALOG, keysForEntry } from "../src/lib/actionCatalog";
import { ACTION_DEFS, actionButtonTitle } from "../src/lib/actions";
import { VARIANT_AXES } from "../src/lib/appearance";
import { fmtKeysFor, type Command } from "../src/lib/commands";
import { countLabel } from "../src/lib/countLabel";
import {
  buildForgeMenus,
  helpShortcutGroups,
  inspectorEmptyLabel,
  runCreateProject,
  takeStateBadgeTitle,
} from "../src/lib/creatorUi";

describe("platform shortcut formatting", () => {
  test("top bar and library shortcuts format for Windows/Linux and macOS", () => {
    expect(fmtKeysFor("mod+z", false)).toBe("Ctrl+Z");
    expect(fmtKeysFor("mod+z", true)).toBe("⌘Z");
    expect(fmtKeysFor("mod+shift+z", false)).toBe("Ctrl+Shift+Z");
    expect(fmtKeysFor("mod+shift+z", true)).toBe("⌘⇧Z");
    expect(fmtKeysFor("mod+,", false)).toBe("Ctrl+,");
    expect(fmtKeysFor("mod+,", true)).toBe("⌘,");
    expect(fmtKeysFor("mod+shift+i", false)).toBe("Ctrl+Shift+I");
    expect(fmtKeysFor("mod+shift+i", true)).toBe("⌘⇧I");
    expect(fmtKeysFor("f1", false)).toBe("F1");
    expect(fmtKeysFor("f1", true)).toBe("F1");
  });
});

describe("help overlay shortcut grouping", () => {
  const cmd = (id: string, title: string, group: string, keys?: string[]): Command => ({
    id,
    title,
    group,
    keys,
    run: () => undefined,
  });

  test("deduplicates repeated registrations and includes global-only shortcuts", () => {
    const commands = [
      cmd("capture.retry", "Old retry", "Capture", ["r"]),
      cmd("capture.retry", "Retry take", "Capture", ["r"]),
      cmd("automation.monitor-follow.toggle", "Toggle monitor following", "Automation"),
      cmd("app.help", "Keyboard shortcuts", "Global", ["?", "f1"]),
    ];
    const groups = Object.fromEntries(
      helpShortcutGroups(commands, {
        localKeysFor: (c) => c.keys ?? [],
        globals: {
          "capture.retry": "mod+shift+t",
          "automation.monitor-follow.toggle": "meta+shift+f",
        },
        isMac: false,
      }),
    );

    expect(groups.Capture.length).toBe(1);
    expect(groups.Capture[0].command.title).toBe("Retry take");
    expect(groups.Capture[0].chips).toEqual([
      { label: "R", global: false },
      { label: "Ctrl+Shift+T", global: true },
    ]);

    expect(groups.Automation.length).toBe(1);
    expect(groups.Automation[0].chips).toEqual([
      { label: "Meta+Shift+F", global: true },
    ]);

    expect(groups.Global[0].chips.map((chip) => chip.label)).toEqual(["?", "F1"]);
  });

  test("does not offer a key that cannot do anything yet", () => {
    const label = ACTION_CATALOG.find((entry) => entry.commandId === "capture.label")!;
    const commands: Command[] = [
      { ...cmd("capture.label", label.label, "Capture", label.defaultKeys), planned: label.planned },
      cmd("capture.marker", "Drop marker", "Capture", ["m"]),
    ];
    const titles = helpShortcutGroups(commands, { localKeysFor: (c) => c.keys ?? [], globals: {} })
      .flatMap(([, entries]) => entries.map((entry) => entry.command.title));
    expect(titles).toEqual(["Drop marker"]);
  });

  test("reflects updated global shortcuts and avoids duplicate chips when local equals global", () => {
    const commands = [
      cmd("automation.monitor-follow.toggle", "Toggle monitor following", "Automation"),
      cmd("capture.pause", "Pause", "Capture", ["mod+shift+p"]),
    ];
    const groups = Object.fromEntries(
      helpShortcutGroups(commands, {
        localKeysFor: (c) => c.keys ?? [],
        globals: {
          "capture.pause": "mod+shift+p",
        },
        isMac: true,
      }),
    );
    expect(groups.Automation).toBeUndefined();
    expect(groups.Capture[0].chips).toEqual([{ label: "⌘⇧P", global: true }]);
  });
});

describe("Action Bar button titles", () => {
  test("each Action Bar hover title includes the shortcut once and no middle dots", () => {
    for (const def of ACTION_DEFS) {
      const entry = ACTION_CATALOG.find((e) => e.actionBarId === def.id);
      const keys = entry ? keysForEntry(entry).map((k) => fmtKeysFor(k, false)).join("/") : undefined;
      const title = actionButtonTitle({ title: def.title, keys });
      expect(title).not.toContain("·");
      if (keys) {
        expect(title.endsWith(`(${keys})`)).toBe(true);
        const beforeKeys = title.slice(0, -(` (${keys})`).length);
        expect(beforeKeys).not.toMatch(/\([A-Z]\)|\(Space\)/);
      }
    }
  });
});

describe("Take Inspector empty state and state badge", () => {
  test("shows empty label only when no take is open and nothing is recording", () => {
    expect(inspectorEmptyLabel(undefined, false)).toBe(true);
    expect(inspectorEmptyLabel(undefined, true)).toBe(false);
    expect(inspectorEmptyLabel({ state: "active" }, false)).toBe(false);
  });

  test("state badge title describes the keep-status and uses current Good and Discard keys", () => {
    const title = takeStateBadgeTitle("alternative", { good: "G", discard: "X" });
    expect(title).toContain("Alternative");
    expect(title).toContain("Kept as a backup");
    expect(title).toContain("G");
    expect(title).toContain("X");
    expect(title.toLowerCase()).not.toContain("derived from markers");
  });
});

describe("Appearance descriptions", () => {
  test("take double-click and live preview descriptions are truthful and free of middle dots", () => {
    const dbl = VARIANT_AXES.find((a) => a.key === "take-dblclick")!;
    expect(dbl.description).not.toContain("like today");

    const monitor = VARIANT_AXES.find((a) => a.key === "live-monitor-source")!;
    expect(monitor.description).toContain("keyframe interval");
    expect(monitor.description).not.toContain("about 2 seconds behind");
    for (const option of monitor.options) {
      expect(option.label).not.toContain("·");
      expect(option.label).not.toContain("~2s");
    }
  });
});

describe("ForgeMenuBar dispatches through the command registry with matching conditions", () => {
  test("New Project, Export, Undo, Redo follow availability and Help omits dead About", () => {
    const dispatched: string[] = [];
    let recording = false;
    const commands: Command[] = [
      {
        id: "app.new-project",
        title: "New project",
        group: "Global",
        availability: () => !recording,
        disabledReason: () => "Stop recording before creating a project",
        run: () => undefined,
      },
      { id: "app.export", title: "Export", group: "Global", run: () => undefined },
      { id: "export.run", title: "Export MP4", group: "Export-Prep", keys: ["e"], run: () => undefined },
      { id: "app.undo", title: "Undo", group: "Global", keys: ["mod+z"], run: () => undefined },
      { id: "app.redo", title: "Redo", group: "Global", keys: ["mod+shift+z"], run: () => undefined },
      { id: "app.settings", title: "Settings", group: "Global", keys: ["mod+,"], run: () => undefined },
      { id: "app.help", title: "Keyboard shortcuts", group: "Global", keys: ["?", "f1"], run: () => undefined },
      { id: "app.report-issue", title: "Report issue (last 60s)", group: "Global", keys: ["mod+shift+i"], run: () => undefined },
    ];

    const idleMenus = buildForgeMenus({
      commands,
      dispatch: (id) => dispatched.push(id),
      undoBlocked: false,
      undoReason: "Undo and Redo work while recording is paused, or after you stop streaming in OBS.",
      inExportPrep: false,
      moduleLabelsOn: false,
      toggleModuleLabels: () => undefined,
      currentTheme: "dark",
      setTheme: () => undefined,
    });

    const file = idleMenus.find((m) => m.name === "File")!;
    const newProj = file.items.find((i) => i.kind === "item" && i.label === "New Project");
    const exp = file.items.find((i) => i.kind === "item" && i.label === "Export…");
    expect(newProj && newProj.kind === "item" && !newProj.disabled).toBe(true);
    if (newProj?.kind === "item") newProj.run?.();
    if (exp?.kind === "item") exp.run?.();
    expect(dispatched).toEqual(["app.new-project", "app.export"]);

    const help = idleMenus.find((m) => m.name === "Help")!;
    expect(help.items.some((i) => i.kind === "item" && /about/i.test(i.label))).toBe(false);

    // While recording: New Project is disabled; Undo/Redo remain clickable so the same refusal runs.
    recording = true;
    dispatched.length = 0;
    const recMenus = buildForgeMenus({
      commands,
      dispatch: (id) => dispatched.push(id),
      undoBlocked: true,
      undoReason: "Undo and Redo work while recording is paused, or after you stop streaming in OBS.",
      inExportPrep: true,
      moduleLabelsOn: false,
      toggleModuleLabels: () => undefined,
      currentTheme: "dark",
      setTheme: () => undefined,
    });
    const recFile = recMenus.find((m) => m.name === "File")!;
    const recNew = recFile.items.find((i) => i.kind === "item" && i.label === "New Project");
    const recExp = recFile.items.find((i) => i.kind === "item" && i.label === "Export…");
    expect(recNew && recNew.kind === "item" && recNew.disabled).toBe(true);
    expect(recNew && recNew.kind === "item" && recNew.title).toBe("Stop recording before creating a project");
    if (recExp?.kind === "item") recExp.run?.();

    const recEdit = recMenus.find((m) => m.name === "Edit")!;
    const recUndo = recEdit.items.find((i) => i.kind === "item" && i.label === "Undo");
    const recRedo = recEdit.items.find((i) => i.kind === "item" && i.label === "Redo");
    expect(recUndo && recUndo.kind === "item" && recUndo.softDisabled && !recUndo.disabled).toBe(true);
    expect(recUndo && recUndo.kind === "item" && recUndo.title).toBe("Undo and Redo work while recording is paused, or after you stop streaming in OBS.");
    if (recUndo?.kind === "item") recUndo.run?.();
    if (recRedo?.kind === "item") recRedo.run?.();
    expect(dispatched).toEqual(["export.run", "app.undo", "app.redo"]);
  });

  test("File > New Project surfaces backend errors to the user and clears them on success", async () => {
    const errors: Array<string | undefined> = [];
    const logs: string[] = [];
    const opened: number[] = [];
    let refreshed = 0;

    const failed = await runCreateProject({
      hasTauri: true,
      recording: false,
      invokeCreate: async () => {
        throw "Stop recording before creating a project";
      },
      onOpenProject: (id) => opened.push(id),
      onRefresh: () => {
        refreshed += 1;
      },
      onError: (msg) => errors.push(msg),
      onLogWarn: (msg) => logs.push(msg),
    });

    expect(failed).toBe(false);
    expect(opened).toEqual([]);
    expect(refreshed).toBe(0);
    expect(logs).toEqual([
      "Project not created | command=project_create error=Stop recording before creating a project",
    ]);
    expect(errors.at(-1)).toBe("Stop recording before creating a project.");

    const ok = await runCreateProject({
      hasTauri: true,
      recording: false,
      invokeCreate: async () => ({ id: 7 }),
      onOpenProject: (id) => opened.push(id),
      onRefresh: () => {
        refreshed += 1;
      },
      onError: (msg) => errors.push(msg),
      onLogWarn: (msg) => logs.push(msg),
    });

    expect(ok).toBe(true);
    expect(errors.at(-1)).toBeUndefined();
    expect(opened).toEqual([7]);
    expect(refreshed).toBe(1);

    let invokedWhileRecording = false;
    const skipped = await runCreateProject({
      hasTauri: true,
      recording: true,
      invokeCreate: async () => {
        invokedWhileRecording = true;
        return { id: 8 };
      },
      onRefresh: () => {
        refreshed += 1;
      },
      onError: (msg) => errors.push(msg),
    });
    expect(skipped).toBe(false);
    expect(invokedWhileRecording).toBe(false);
  });
});

describe("countLabel singular and plural formatting", () => {
  test("uses singular for 1 and plural for 0 and 2+", () => {
    expect(countLabel(0, "take")).toBe("0 takes");
    expect(countLabel(1, "take")).toBe("1 take");
    expect(countLabel(2, "take")).toBe("2 takes");
    expect(countLabel(1, "segment")).toBe("1 segment");
    expect(countLabel(3, "segment")).toBe("3 segments");
    expect(countLabel(1, "GOP")).toBe("1 GOP");
    expect(countLabel(11, "GOP")).toBe("11 GOPs");
    expect(countLabel(1, "scene")).toBe("1 scene");
    expect(countLabel(1, "display")).toBe("1 display");
  });
});
