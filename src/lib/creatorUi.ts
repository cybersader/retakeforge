import {
  commandUnavailableReason,
  fmtKeys,
  fmtKeysFor,
  IS_MAC,
  type Command,
} from "./commands";
import { dedupeCommands, resolveCommand } from "./commandList";
import { globalBindings } from "./globalKeymap";
import { effectiveKeys } from "./keymap";
import { PROJECTION_LABEL, TAKE_STATE_DEFS, stateLabel } from "./takeStates";
import { sanitizeLogError, workspaceActionError } from "./failureMessages";
import type { TakeState } from "../types/primitives";

export interface HelpKeyChip {
  label: string;
  global: boolean;
}

export interface HelpShortcutEntry {
  command: Command;
  chips: HelpKeyChip[];
}

/**
 * Deduplicate registered commands and combine each command's active local keys with its
 * current OS-global binding so the help overlay stays complete and free of duplicate rows.
 */
export function helpShortcutGroups(
  registered: readonly Command[],
  options: {
    localKeysFor?: (command: Command) => readonly string[];
    globals?: Readonly<Record<string, string>>;
    isMac?: boolean;
  } = {},
): Array<[string, HelpShortcutEntry[]]> {
  const localKeysFor = options.localKeysFor ?? ((c) => effectiveKeys(c.id, c.keys ?? []));
  const globals = options.globals ?? globalBindings();
  const isMac = options.isMac ?? IS_MAC;
  const format = (combo: string) => fmtKeysFor(combo, isMac);
  const groups = new Map<string, HelpShortcutEntry[]>();

  for (const command of dedupeCommands(registered)) {
    if (command.planned) continue;
    const chips: HelpKeyChip[] = [];
    const seenLabels = new Set<string>();
    const globalCombo = globals[command.id];
    const globalLabel = globalCombo ? format(globalCombo) : undefined;

    for (const key of localKeysFor(command)) {
      const label = format(key);
      if (seenLabels.has(label)) continue;
      seenLabels.add(label);
      chips.push({ label, global: false });
    }
    if (globalLabel) {
      const existing = chips.find((chip) => chip.label === globalLabel);
      if (existing) existing.global = true;
      else chips.push({ label: globalLabel, global: true });
    }
    if (!chips.length) continue;

    const list = groups.get(command.group) ?? [];
    list.push({ command, chips });
    groups.set(command.group, list);
  }
  return [...groups.entries()];
}

export type MenuItem =
  | { kind: "divider" }
  | {
      kind: "item";
      label: string;
      commandId?: string;
      shortcut?: string;
      run?: () => void;
      disabled?: boolean;
      softDisabled?: boolean;
      title?: string;
      checked?: boolean;
    };

export interface MenuSection {
  name: string;
  items: MenuItem[];
}

export function buildForgeMenus(options: {
  commands: readonly Command[];
  dispatch: (id: string) => void;
  onHome?: () => void;
  undoBlocked?: boolean;
  undoReason?: string;
  inExportPrep?: boolean;
  moduleLabelsOn: boolean;
  toggleModuleLabels: () => void;
  currentTheme: "dark" | "light" | "system";
  setTheme: (next: "dark" | "light" | "system") => void;
}): MenuSection[] {
  const newProjCmd = resolveCommand(options.commands, "app.new-project");
  const newProjReason = newProjCmd
    ? commandUnavailableReason(newProjCmd, { source: "ui" })
    : "New project is unavailable";
  const exportCmdId =
    options.inExportPrep && resolveCommand(options.commands, "export.run")
      ? "export.run"
      : resolveCommand(options.commands, "app.export")
        ? "app.export"
        : "mode.export-prep";
  const exportShortcut =
    exportCmdId === "export.run"
      ? effectiveKeys("export.run", ["e"])[0]
      : effectiveKeys("mode.export-prep", ["mod+4"])[0];

  return [
    {
      name: "File",
      items: [
        { kind: "item", label: "Back to projects", run: () => options.onHome?.() },
        { kind: "divider" },
        {
          kind: "item",
          label: "New Project",
          commandId: "app.new-project",
          disabled: Boolean(newProjReason),
          title: newProjReason,
          run: () => options.dispatch("app.new-project"),
        },
        {
          kind: "item",
          label: "Export…",
          commandId: exportCmdId,
          shortcut: exportShortcut,
          run: () => options.dispatch(exportCmdId),
        },
      ],
    },
    {
      name: "Edit",
      items: [
        {
          kind: "item",
          label: "Undo",
          commandId: "app.undo",
          shortcut: effectiveKeys("app.undo", ["mod+z"])[0],
          softDisabled: Boolean(options.undoBlocked),
          title: options.undoBlocked ? options.undoReason : undefined,
          run: () => options.dispatch("app.undo"),
        },
        {
          kind: "item",
          label: "Redo",
          commandId: "app.redo",
          shortcut: effectiveKeys("app.redo", ["mod+shift+z"])[0],
          softDisabled: Boolean(options.undoBlocked),
          title: options.undoBlocked ? options.undoReason : undefined,
          run: () => options.dispatch("app.redo"),
        },
        { kind: "divider" },
        {
          kind: "item",
          label: "Settings…",
          commandId: "app.settings",
          shortcut: effectiveKeys("app.settings", ["mod+,"])[0],
          run: () => options.dispatch("app.settings"),
        },
      ],
    },
    {
      name: "View",
      items: [
        {
          kind: "item",
          label: "Module names",
          commandId: "view.module-labels.toggle",
          shortcut: effectiveKeys("view.module-labels.toggle", [])[0],
          checked: options.moduleLabelsOn,
          run: () => options.toggleModuleLabels(),
        },
        { kind: "divider" },
        { kind: "item", label: "Theme: Dark", checked: options.currentTheme === "dark", run: () => options.setTheme("dark") },
        { kind: "item", label: "Theme: Light", checked: options.currentTheme === "light", run: () => options.setTheme("light") },
        { kind: "item", label: "Theme: System", checked: options.currentTheme === "system", run: () => options.setTheme("system") },
        { kind: "divider" },
        {
          kind: "item",
          label: "Appearance settings…",
          commandId: "app.settings",
          run: () => options.dispatch("app.settings"),
        },
      ],
    },
    {
      name: "Help",
      items: [
        {
          kind: "item",
          label: "Keyboard shortcuts",
          commandId: "app.help",
          shortcut: effectiveKeys("app.help", ["?", "f1"])[0],
          run: () => options.dispatch("app.help"),
        },
        {
          kind: "item",
          label: "Report issue (last 60s)...",
          commandId: "app.report-issue",
          shortcut: effectiveKeys("app.report-issue", ["mod+shift+i"])[0],
          run: () => options.dispatch("app.report-issue"),
        },
      ],
    },
  ];
}

/** Build the Take Inspector state badge hover text with the real meaning and current keys. */
export function takeStateBadgeTitle(
  state: TakeState,
  keys: { good?: string; discard?: string } = {},
): string {
  const goodKey = keys.good ?? fmtKeys(effectiveKeys("capture.good", ["g"])[0] ?? "g");
  const discardKey = keys.discard ?? fmtKeys(effectiveKeys("capture.discard", ["x"])[0] ?? "x");
  const projection = TAKE_STATE_DEFS.find((d) => d.key === state)?.projection;
  const meaning = projection ? PROJECTION_LABEL[projection] : stateLabel(state);
  return `${stateLabel(state)}: ${meaning}. Press ${goodKey} for ${stateLabel("active")} or ${discardKey} for ${stateLabel("discarded")}.`;
}

/** True when the Take Inspector has no opened or recording Take and should show "No Take yet". */
export function inspectorEmptyLabel(take: { state: TakeState } | undefined, live: boolean): boolean {
  return !take && !live;
}

export function formatProjectError(error: unknown): string {
  const raw =
    typeof error === "string"
      ? error
      : error &&
          typeof error === "object" &&
          "message" in error &&
          typeof (error as { message?: unknown }).message === "string"
        ? (error as { message: string }).message
        : String(error);
  const trimmed = raw.trim();
  return trimmed || "Unknown error";
}

/** Run File > New Project and surface backend errors instead of failing only in the log. */
export async function runCreateProject(deps: {
  hasTauri: boolean;
  recording: boolean;
  invokeCreate: (name: string) => Promise<{ id: number }>;
  onOpenProject?: (id: number) => void;
  onRefresh: () => void;
  onError: (message: string | undefined) => void;
  onBusy?: (busy: boolean) => void;
  onLogWarn?: (message: string) => void;
}): Promise<boolean> {
  if (!deps.hasTauri || deps.recording) return false;
  deps.onError(undefined);
  deps.onBusy?.(true);
  try {
    const created = await deps.invokeCreate("New project");
    deps.onOpenProject?.(created.id);
    deps.onRefresh();
    return true;
  } catch (error) {
    const reason = sanitizeLogError(error);
    deps.onLogWarn?.(`Project not created | command=project_create error=${reason}`);
    deps.onError(workspaceActionError("create", error));
    return false;
  } finally {
    deps.onBusy?.(false);
  }
}
