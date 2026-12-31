import { createSignal, createEffect, onCleanup, onMount, For, Show } from "solid-js";
import { createStore, produce } from "solid-js/store";
import { EditableName } from "./shared/EditableName";
import { Icon } from "./shared/Icon";
import { BrandMark } from "./shared/BrandMark";
import { hasTauri } from "../lib/globalKeymap";
import { log } from "../logger";
import {
  isSaveBeforeSwitchFailure,
  openedBackupNotice,
  sanitizeLogError,
  unreadableProjectCardCopy,
  unreadableProjectsNotice,
  workspaceActionError,
  type UnreadableProjectSummary,
} from "../lib/failureMessages";
import { theme, setTheme, type Theme } from "../lib/theme";
import { VARIANT_AXES, variant, setVariant } from "../lib/appearance";
import { FirstRun, firstRunPending } from "./onboarding/FirstRun";

/** Backend project summary returned by `projects_list`. */
interface ProjectSummaryWire { id: number; name: string; segments: number; takes: number; modifiedAt: string }
const fmtUpdated = (iso: string) => {
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? "" : d.toLocaleDateString();
};

/**
 * WorkspacePicker — the app's front door (workspace-picker.html). A workspace rail beside
 * a grid of projects. Picking a project opens it into the mode shell.
 *
 * State is reactive + in-session: New Workspace / New Project add entries and names are
 * inline-editable (click the name or ✎). Persistence + a real multi-project backend
 * (workspace/project CRUD in `storage.rs` + `project_commands`) is the next chunk — today
 * opening any project loads the single live `AppState.project`.
 */
interface ProjectCard { id: number; name: string; segments: number; takes: number; updated: string; colorIndex: number }
interface WorkspaceRow { name: string; projects: ProjectCard[] }

// Start with an empty project list so users create and open real projects directly.
const INITIAL: WorkspaceRow[] = [{ name: "My workspace", projects: [] }];

/**
 * Appearance quick-settings shown on the project picker so theme and design style
 * can be chosen before opening a project. Uses the same persisted stores as
 * Settings > Appearance so the choice carries into the workspace.
 */
function QuickAppearance() {
  const styleAxis = VARIANT_AXES.find((a) => a.key === "style");
  const THEMES: Array<{ v: Theme; label: string }> = [
    { v: "dark", label: "Dark" },
    { v: "light", label: "Light" },
    { v: "system", label: "System" },
  ];
  return (
    <div class="flex w-60 flex-col gap-3" data-rf-name="Appearance quick-settings">
      {/* Theme — a real segmented control instead of three loose buttons. */}
      <div>
        <div class="mb-1 text-[10px] font-semibold uppercase tracking-wide text-text-secondary">Theme</div>
        <div class="flex gap-px rounded-md bg-surface-inset p-0.5">
          <For each={THEMES}>
            {(t) => (
              <button
                onClick={() => setTheme(t.v)}
                class={
                  "flex-1 rounded px-2 py-1 text-xs " +
                  (theme() === t.v ? "bg-accent text-accent-contrast" : "text-text-secondary hover:text-text-primary")
                }
              >
                {t.label}
              </button>
            )}
          </For>
        </div>
      </div>
      {/* Design style — compact swatch chips that paint their real palette (data-style on the
          swatch + raw --token-* vars), mirroring the Settings gallery. "custom" needs its color
          editor (Settings → Appearance), so it's not offered here. */}
      <div>
        <div class="mb-1 text-[10px] font-semibold uppercase tracking-wide text-text-secondary">Design style</div>
        <div class="grid grid-cols-2 gap-1.5">
          <For each={(styleAxis?.options ?? []).filter((o) => o.value !== "custom")}>
            {(o) => (
              <button
                onClick={() => setVariant("style", o.value)}
                title={o.label}
                class={
                  "flex items-center gap-2 overflow-hidden rounded-md border px-2 py-1.5 text-left transition-colors " +
                  (variant("style") === o.value ? "border-accent" : "border-border hover:border-accent-border")
                }
              >
                <span data-style={o.value} class="flex shrink-0 gap-0.5 rounded p-0.5" style={{ "background-color": "var(--token-surface)" }}>
                  <span class="h-3 w-3 rounded-sm" style={{ "background-color": "var(--token-accent)" }} />
                  <span class="h-3 w-3 rounded-sm" style={{ "background-color": "var(--token-surface-raised)", border: "1px solid var(--token-border)" }} />
                </span>
                <span class="truncate text-xs text-text-primary">{o.label.split(" ")[0]}</span>
              </button>
            )}
          </For>
        </div>
      </div>
      <p class="text-[10px] leading-snug text-text-secondary">Custom colors and more options live in Settings → Appearance.</p>
    </div>
  );
}

/** Compact picker-bar button that opens QuickAppearance in a popover instead of using a full-width bar. */
function AppearanceMenu() {
  const [open, setOpen] = createSignal(false);
  let root: HTMLDivElement | undefined;
  createEffect(() => {
    if (!open()) return;
    const onDoc = (e: MouseEvent) => { if (root && !root.contains(e.target as Node)) setOpen(false); };
    document.addEventListener("mousedown", onDoc);
    onCleanup(() => document.removeEventListener("mousedown", onDoc));
  });
  return (
    <div ref={root} class="relative">
      <button
        onClick={() => setOpen((v) => !v)}
        title="Appearance"
        class={"flex items-center gap-1.5 rounded px-2 py-0.5 text-[11px] " + (open() ? "bg-surface-inset text-text-primary" : "text-text-secondary hover:bg-surface-inset hover:text-text-primary")}
      >
        <Icon name="settings" size={12} /> Appearance
      </button>
      <Show when={open()}>
        <div class="absolute right-0 top-8 z-50 rounded-lg border border-border bg-surface-overlay p-2 shadow-xl">
          <QuickAppearance />
        </div>
      </Show>
    </div>
  );
}

export function WorkspacePicker(props: { onOpen: (projectId: number, initialNotice?: string) => void }) {
  const [spaces, setSpaces] = createStore<WorkspaceRow[]>(structuredClone(INITIAL));
  const [wsIdx, setWsIdx] = createSignal(0);
  // First-run welcome: auto-shows once on a fresh install and stays re-openable via
  // the "Setup guide" button as an OBS setup reference. Tauri-only because browser
  // sim/demo sessions start with fresh storage and would otherwise block headless runs.
  const [showWelcome, setShowWelcome] = createSignal(hasTauri() && firstRunPending());
  // Action failure banner (open, create, rename, delete, restore, list) and unreadable project list.
  const [pickerError, setPickerError] = createSignal<string>();
  const [switchingNotice, setSwitchingNotice] = createSignal<string>();
  const [pendingForce, setPendingForce] = createSignal<
    | { kind: "open"; id: number }
    | { kind: "create" }
    | { kind: "open-backup"; item: UnreadableProjectSummary }
    | undefined
  >();
  const [unreadableNotice, setUnreadableNotice] = createSignal<string>();
  const [unreadableProjects, setUnreadableProjects] = createSignal<UnreadableProjectSummary[]>([]);
  const [recoveringId, setRecoveringId] = createSignal<number | undefined>();
  const ws = () => spaces[wsIdx()];
  let nextId = 100;
  // Archived view: switches the grid to archived projects so they can be restored or deleted.
  // Tauri-only because browser sim/demo has no on-disk archive.
  interface ArchivedWire { archive: string; name: string; segments: number; takes: number; modifiedAt: string }
  const [showArchived, setShowArchived] = createSignal(false);
  const [archived, setArchived] = createSignal<ArchivedWire[]>([]);
  const refreshArchived = async () => {
    if (!hasTauri()) return;
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      setArchived(await invoke<ArchivedWire[]>("archived_projects_list"));
    } catch (e) {
      log.warn("project", "Archived projects not loaded", {
        command: "archived_projects_list",
        error: sanitizeLogError(e),
      });
      setPickerError(workspaceActionError("list-archived", e));
    }
  };
  const restoreArchived = async (archive: string) => {
    if (!hasTauri()) return;
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      const list = await invoke<ProjectSummaryWire[]>("project_restore", { archive });
      setPickerError(undefined);
      setSpaces(0, "projects", list.map((p, i) => ({
        id: p.id, name: p.name, segments: p.segments, takes: p.takes,
        updated: fmtUpdated(p.modifiedAt), colorIndex: (i % 5) + 1,
      })));
      await refreshArchived();
      if (!archived().length) setShowArchived(false); // nothing left to show
    } catch (e) {
      log.warn("project", "Archived project not restored", {
        command: "project_restore",
        error: sanitizeLogError(e),
      });
      setPickerError(workspaceActionError("restore", e));
    }
  };
  // Permanent delete from the archive (the "empty the trash" action) — guarded by a per-card
  // confirm because it's the one place that actually erases from disk.
  const [confirmDelArchive, setConfirmDelArchive] = createSignal<string | undefined>();
  const deleteArchivedNow = async (archive: string) => {
    if (!hasTauri()) return;
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      setArchived(await invoke<ArchivedWire[]>("archived_project_delete", { archive }));
      setPickerError(undefined);
      setConfirmDelArchive(undefined);
      if (!archived().length) setShowArchived(false);
    } catch (e) {
      log.warn("project", "Archived project not deleted", {
        command: "archived_project_delete",
        error: sanitizeLogError(e),
      });
      setConfirmDelArchive(undefined);
      setPickerError(workspaceActionError("delete-archived", e));
    }
  };

  // In the Tauri app, list real project files from disk; keep the in-memory list for demo/sim.
  const refresh = async () => {
    if (!hasTauri()) return;
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      const list = await invoke<ProjectSummaryWire[]>("projects_list");
      setSpaces(0, "projects", list.map((p, i) => ({
        id: p.id,
        name: p.name,
        segments: p.segments,
        takes: p.takes,
        updated: fmtUpdated(p.modifiedAt),
        colorIndex: (i % 5) + 1,
      })));
      try {
        const unreadable = await invoke<UnreadableProjectSummary[]>("unreadable_projects_list");
        setUnreadableProjects(unreadable);
        setUnreadableNotice(unreadableProjectsNotice(unreadable));
      } catch {
        setUnreadableProjects([]);
        setUnreadableNotice(undefined);
      }
    } catch (e) {
      log.warn("project", "Projects not loaded", {
        command: "projects_list",
        error: sanitizeLogError(e),
      });
      setPickerError(workspaceActionError("list", e));
    }
  };
  onMount(() => { void refresh(); void refreshArchived(); });

  const openBackup = async (item: UnreadableProjectSummary, discardUnsaved = false) => {
    if (!hasTauri() || recoveringId() != null || switchingNotice()) return;
    setRecoveringId(item.id);
    setPendingForce(undefined);
    setSwitchingNotice("Saving current project before opening...");
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      const res = await invoke<{ backupModifiedAt: string }>("project_open_backup", {
        id: item.id,
        discardUnsaved,
      });
      setPickerError(undefined);
      props.onOpen(item.id, openedBackupNotice(res.backupModifiedAt || item.backupModifiedAt || ""));
    } catch (e) {
      log.warn("project", "Project backup not opened", {
        command: "project_open_backup",
        project: item.id,
        error: sanitizeLogError(e),
      });
      const msg = workspaceActionError("open-backup", e);
      setPickerError(msg);
      if (!discardUnsaved && isSaveBeforeSwitchFailure(msg)) {
        setPendingForce({ kind: "open-backup", item });
      }
      void refresh();
    } finally {
      setSwitchingNotice(undefined);
      setRecoveringId(undefined);
    }
  };

  const open = async (id: number, discardUnsaved = false) => {
    if (switchingNotice()) return;
    setPendingForce(undefined);
    if (hasTauri()) {
      setSwitchingNotice("Saving current project before opening...");
      try {
        const { invoke } = await import("@tauri-apps/api/core");
        await invoke("project_open", { id, discardUnsaved }); // loads the file + retargets autosave
        setPickerError(undefined);
      } catch (e) {
        log.warn("project", "Project not opened", {
          command: "project_open",
          project: id,
          error: sanitizeLogError(e),
        });
        const msg = workspaceActionError("open", e);
        setPickerError(msg);
        if (!discardUnsaved && isSaveBeforeSwitchFailure(msg)) {
          setPendingForce({ kind: "open", id });
        }
        return; // don't enter the shell on a project that didn't open
      } finally {
        setSwitchingNotice(undefined);
      }
    }
    props.onOpen(id);
  };

  const renameWs = (i: number, name: string) => setSpaces(i, "name", name);
  const renameProj = (pi: number, name: string) => {
    const id = spaces[wsIdx()].projects[pi]?.id;
    setSpaces(wsIdx(), "projects", pi, "name", name);
    if (hasTauri() && id != null) {
      void import("@tauri-apps/api/core").then(({ invoke }) =>
        invoke("project_rename_file", { id, name })
          .then(() => setPickerError(undefined))
          .catch((e) => {
            log.warn("project", "Project rename not saved", {
              command: "project_rename_file",
              project: id,
              error: sanitizeLogError(e),
            });
            setPickerError(workspaceActionError("rename", e));
            void refresh();
          }),
      );
    }
  };
  const newWorkspace = () => {
    setSpaces(produce((s) => s.push({ name: "New workspace", projects: [] })));
    setWsIdx(spaces.length - 1);
  };
  // Deleting archives the project under archived-projects/ rather than unlinking it.
  // Two-click inline confirmation prevents accidental archiving without a native dialog.
  const [confirmDel, setConfirmDel] = createSignal<number | undefined>();
  const deleteProject = async (id: number) => {
    if (hasTauri()) {
      try {
        const { invoke } = await import("@tauri-apps/api/core");
        const list = await invoke<ProjectSummaryWire[]>("project_delete", { id });
        setPickerError(undefined);
        setSpaces(0, "projects", list.map((p, i) => ({
          id: p.id, name: p.name, segments: p.segments, takes: p.takes,
          updated: fmtUpdated(p.modifiedAt), colorIndex: (i % 5) + 1,
        })));
      } catch (e) {
        log.warn("project", "Project not archived", {
          command: "project_delete",
          project: id,
          error: sanitizeLogError(e),
        });
        setPickerError(workspaceActionError("delete", e));
      }
    } else {
      setSpaces(wsIdx(), "projects", (ps) => ps.filter((p) => p.id !== id));
    }
    setConfirmDel(undefined);
    void refreshArchived(); // the just-archived project now appears under Archived
  };
  const newProject = async (discardUnsaved = false) => {
    if (switchingNotice()) return;
    setPendingForce(undefined);
    if (hasTauri()) {
      setSwitchingNotice("Saving current project before opening...");
      // Backend creates the project file and opens it immediately.
      try {
        const { invoke } = await import("@tauri-apps/api/core");
        const p = await invoke<{ id: number }>("project_create", {
          name: "New project",
          discardUnsaved,
        });
        setPickerError(undefined);
        props.onOpen(p.id);
      } catch (e) {
        log.warn("project", "Project not created", {
          command: "project_create",
          error: sanitizeLogError(e),
        });
        const msg = workspaceActionError("create", e);
        setPickerError(msg);
        if (!discardUnsaved && isSaveBeforeSwitchFailure(msg)) {
          setPendingForce({ kind: "create" });
        }
      } finally {
        setSwitchingNotice(undefined);
      }
      return;
    }
    setSpaces(
      wsIdx(),
      "projects",
      produce((ps) =>
        ps.push({ id: nextId++, name: "New project", segments: 0, takes: 0, updated: "just now", colorIndex: (ps.length % 5) + 1 }),
      ),
    );
  };

  return (
    <div class="flex h-screen flex-col bg-surface text-text-primary">
      <div class="flex shrink-0 items-center gap-3 border-b border-border bg-surface-raised px-3 py-2">
        <span class="flex items-center gap-1.5 text-sm font-semibold">
          <BrandMark size={16} class="text-accent" />
          RetakeForge
        </span>
        <span class="text-xs text-text-secondary">Choose a project</span>
        <div class="flex-1" />
        <AppearanceMenu />
        <span class="h-4 w-px bg-border" />
        <button
          onClick={() => setShowWelcome(true)}
          title="OBS setup steps + first-project walkthrough"
          class="rounded px-2 py-0.5 text-[11px] text-text-secondary hover:bg-surface-inset hover:text-text-primary"
        >
          Setup guide
        </button>
      </div>

      <Show when={showWelcome()}>
        <FirstRun
          appearance={<QuickAppearance />}
          onCreateProject={() => { setShowWelcome(false); void newProject(); }}
          onDismiss={() => setShowWelcome(false)}
        />
      </Show>

      <div
        class="grid min-h-0 flex-1 gap-1 bg-border p-1
          [grid-template-columns:minmax(0,1fr)] [grid-template-rows:auto_minmax(0,1fr)]
          narrow:[grid-template-columns:280px_minmax(0,1fr)] narrow:[grid-template-rows:minmax(0,1fr)]"
      >
        {/* workspace rail */}
        <div class="grid-cell-flex gap-3 overflow-y-auto bg-surface-raised p-3">
          <div class="rounded-lg border border-border bg-surface-inset p-3">
            <div class="text-[10px] font-semibold uppercase tracking-wide text-text-secondary">Workspace</div>
            <EditableName
              value={ws().name}
              onRename={(n) => renameWs(wsIdx(), n)}
              class="mt-1 text-sm font-semibold text-text-primary"
              inputClass="mt-1 text-sm font-semibold w-full"
            />
            <div class="mt-2 flex gap-4 text-xs text-text-secondary">
              <span><span class="text-base font-semibold text-accent">{ws().projects.length}</span> {ws().projects.length === 1 ? "project" : "projects"}</span>
            </div>
          </div>
          <div>
            <div class="mb-1.5 text-[10px] font-semibold uppercase tracking-wide text-text-secondary">Switch</div>
            <div class="flex flex-col gap-0.5">
              <For each={spaces}>
                {(w, i) => (
                  <button
                    onClick={() => setWsIdx(i())}
                    class={
                      "flex items-center gap-2 rounded px-2 py-1.5 text-left text-sm " +
                      (i() === wsIdx()
                        ? "bg-accent-soft text-accent"
                        : "text-text-secondary hover:bg-surface-inset hover:text-text-primary")
                    }
                  >
                    <span class={"h-3.5 w-3.5 shrink-0 rounded " + (i() === wsIdx() ? "bg-accent" : "bg-surface-overlay")} />
                    <EditableName value={w.name} onRename={(n) => renameWs(i(), n)} class="flex-1" inputClass="w-full text-sm" />
                    <span class="text-[10px] text-text-secondary">{w.projects.length}</span>
                  </button>
                )}
              </For>
              <button
                onClick={newWorkspace}
                class="mt-1 flex items-center gap-2 rounded border border-dashed border-border px-2 py-1.5 text-sm text-text-secondary hover:border-accent-border hover:text-accent"
              >
                <Icon name="plus" size={12} /> New workspace
              </button>
            </div>
          </div>
        </div>

        {/* Single grid cell with Projects and Archived tabs; swaps content in place so
            display utilities cannot accidentally render both views at once. */}
        <div class="grid-cell-flex bg-surface-raised">
          <div class="flex items-center justify-between border-b border-border px-2 py-1.5">
            <div class="flex items-center gap-1">
              <button
                onClick={() => setShowArchived(false)}
                class={"rounded px-3 py-1 text-sm " + (!showArchived() ? "bg-surface-inset font-medium text-text-primary" : "text-text-secondary hover:text-text-primary")}
              >
                Projects <span class="text-[10px] opacity-70">{ws().projects.length}</span>
              </button>
              <Show when={hasTauri()}>
                <button
                  onClick={() => { setShowArchived(true); void refreshArchived(); }}
                  class={"flex items-center gap-1.5 rounded px-3 py-1 text-sm " + (showArchived() ? "bg-surface-inset font-medium text-text-primary" : "text-text-secondary hover:text-text-primary")}
                >
                  <Icon name="archive" size={12} /> Archived <span class="text-[10px] opacity-70">{archived().length}</span>
                </button>
              </Show>
            </div>
            <span class="px-2 text-[10px] text-text-secondary">{showArchived() ? "deleted projects · recoverable" : ws().name}</span>
          </div>

          {/* Slow-save status while switching projects. */}
          <Show when={switchingNotice()}>
            {(msg) => (
              <div role="status" data-rf-name="Project switching status" class="flex items-center gap-2 border-b border-border bg-surface-inset px-3 py-1.5 text-xs text-text-secondary">
                <span>{msg()}</span>
              </div>
            )}
          </Show>

          {/* Action failure or damaged project file banner. */}
          <Show when={pickerError()}>
            {(reason) => (
              <div role="alert" data-rf-name="Project list error" class="flex flex-col gap-1.5 border-b border-danger/40 bg-danger/10 px-3 py-1.5 text-xs text-danger">
                <div class="flex items-center justify-between gap-2">
                  <span>{reason()}</span>
                  <button onClick={() => { setPickerError(undefined); setPendingForce(undefined); }} class="flex items-center rounded p-1 text-danger/80 hover:bg-danger/20 hover:text-danger" aria-label="Dismiss">
                    <Icon name="x" size={12} />
                  </button>
                </div>
                <Show when={pendingForce()}>
                  {(force) => (
                    <div class="flex items-center gap-2">
                      <button
                        type="button"
                        data-rf-name="Open anyway button"
                        onClick={() => {
                          const target = force();
                          if (target.kind === "open") void open(target.id, true);
                          else if (target.kind === "create") void newProject(true);
                          else void openBackup(target.item, true);
                        }}
                        class="rounded border border-danger/50 bg-danger/15 px-2 py-0.5 text-[11px] font-medium text-danger hover:bg-danger/25"
                      >
                        Open anyway and lose the unsaved changes
                      </button>
                    </div>
                  )}
                </Show>
              </div>
            )}
          </Show>
          <Show when={unreadableNotice()}>
            {(notice) => (
              <div role="alert" data-rf-name="Damaged project notice" class="flex items-center justify-between gap-2 border-b border-warn/40 bg-warn/15 px-3 py-1.5 text-xs text-text-primary">
                <span class="flex items-center gap-2">
                  <Icon name="alert" size={13} class="shrink-0 text-warn" />
                  <span>{notice()}</span>
                </span>
                <button onClick={() => setUnreadableNotice(undefined)} class="flex items-center rounded p-1 text-text-secondary hover:bg-surface-inset hover:text-text-primary" aria-label="Dismiss">
                  <Icon name="x" size={12} />
                </button>
              </div>
            )}
          </Show>

          {/* ARCHIVED body */}
          <Show when={showArchived()}>
            <div class="module-content overflow-y-auto p-4">
              <Show
                when={archived().length}
                fallback={<div class="py-8 text-center text-xs text-text-secondary">No archived projects. Deleting a project moves it here · nothing is erased from disk.</div>}
              >
                <div class="grid gap-3 [grid-template-columns:repeat(auto-fill,minmax(240px,1fr))]">
                  <For each={archived()}>
                    {(a) => (
                      <div class="relative flex flex-col gap-2 rounded-xl border border-border bg-surface-inset/60 p-3">
                        <div class="min-w-0">
                          <div class="truncate text-sm font-semibold text-text-secondary">{a.name}</div>
                          <div class="text-[10px] text-text-secondary opacity-70">archived · {fmtUpdated(a.modifiedAt)}</div>
                        </div>
                        <div class="flex gap-4 text-xs text-text-secondary opacity-70">
                          <span><span class="font-semibold">{a.segments}</span> {a.segments === 1 ? "segment" : "segments"}</span>
                          <span><span class="font-semibold">{a.takes}</span> {a.takes === 1 ? "take" : "takes"}</span>
                        </div>
                        <div class="mt-1 flex items-center gap-2">
                          <button
                            onClick={() => void restoreArchived(a.archive)}
                            class="flex items-center gap-1.5 rounded border border-accent-border bg-accent-soft px-2 py-0.5 text-xs text-accent hover:brightness-110"
                          >
                            <Icon name="replay" size={12} /> Restore
                          </button>
                          <button
                            onClick={() => setConfirmDelArchive(a.archive)}
                            title="Permanently delete this archived project from disk"
                            class="flex items-center gap-1.5 rounded border border-border px-2 py-0.5 text-xs text-text-secondary hover:border-danger hover:text-danger"
                          >
                            <Icon name="trash" size={12} /> Delete forever
                          </button>
                        </div>
                        {/* Permanent-delete confirm — the only place that erases from disk, so it
                            asks before doing it (no undo past this point). */}
                        <Show when={confirmDelArchive() === a.archive}>
                          <div class="absolute inset-0 z-10 flex flex-col justify-center gap-2 rounded-xl border border-danger/50 bg-surface p-3 text-center">
                            <div class="text-xs font-semibold text-text-primary">Permanently delete “{a.name}”?</div>
                            <div class="text-[10px] leading-snug text-text-secondary">This erases it from disk. It can't be undone or restored.</div>
                            <div class="flex justify-center gap-2">
                              <button onClick={() => setConfirmDelArchive(undefined)} class="rounded border border-border px-2 py-0.5 text-xs text-text-secondary hover:text-text-primary">Cancel</button>
                              <button onClick={() => void deleteArchivedNow(a.archive)} class="rounded border border-danger bg-danger/15 px-2 py-0.5 text-xs font-semibold text-danger hover:bg-danger/25">Delete forever</button>
                            </div>
                          </div>
                        </Show>
                      </div>
                    )}
                  </For>
                </div>
              </Show>
            </div>
          </Show>

          {/* PROJECTS body */}
          <Show when={!showArchived()}>
          <div class="module-content overflow-y-auto p-4">
            <div class="grid gap-3 [grid-template-columns:repeat(auto-fill,minmax(240px,1fr))]">
              <For each={ws().projects}>
                {(p, pi) => (
                  <div class="group relative flex flex-col gap-2 rounded-xl border border-border bg-surface-inset p-3 transition-colors hover:border-accent-border">
                    {/* Deleting moves the project to the archive folder; reveal the trash button
                        on card hover and show an inline confirmation explaining it is recoverable. */}
                    <button
                      onClick={() => setConfirmDel(p.id)}
                      title="Delete project"
                      aria-label="Delete project"
                      class="absolute right-2 top-2 hidden rounded p-1 text-text-secondary opacity-0 transition-opacity hover:bg-surface-overlay hover:text-danger group-hover:flex group-hover:opacity-100"
                    >
                      <Icon name="trash" size={13} />
                    </button>
                    <Show when={confirmDel() === p.id}>
                      <div class="absolute inset-0 z-10 flex flex-col justify-center gap-2 rounded-xl border border-danger/40 bg-surface-overlay/95 p-3 text-center backdrop-blur-sm">
                        <div class="text-xs font-semibold text-text-primary">Delete “{p.name}”?</div>
                        <div class="text-[10px] leading-snug text-text-secondary">
                          It's moved to an archive folder · not erased from disk, and recoverable.
                        </div>
                        <div class="mt-1 flex justify-center gap-2">
                          <button onClick={() => setConfirmDel(undefined)} class="rounded border border-border px-2 py-0.5 text-[11px] text-text-secondary hover:text-text-primary">Cancel</button>
                          <button onClick={() => void deleteProject(p.id)} class="rounded border border-danger/50 bg-danger/15 px-2 py-0.5 text-[11px] font-semibold text-danger hover:bg-danger/25">Delete</button>
                        </div>
                      </div>
                    </Show>
                    <div class="flex items-center gap-2">

                      <div class="min-w-0 pr-6">
                        <EditableName
                          value={p.name}
                          onRename={(n) => renameProj(pi(), n)}
                          class="text-sm font-semibold text-text-primary"
                          inputClass="w-full text-sm font-semibold"
                        />
                        <div class="text-[10px] text-text-secondary">updated {p.updated}</div>
                      </div>
                    </div>
                    <div class="flex gap-4 text-xs text-text-secondary">
                      <span><span class="font-semibold text-text-primary">{p.segments}</span> {p.segments === 1 ? "segment" : "segments"}</span>
                      <span><span class="font-semibold text-text-primary">{p.takes}</span> {p.takes === 1 ? "take" : "takes"}</span>
                    </div>
                    <button
                      onClick={() => void open(p.id)}
                      class="mt-1 self-start text-xs text-text-secondary hover:text-accent"
                    >
                      Open →
                    </button>
                  </div>
                )}
              </For>
              <For each={unreadableProjects()}>
                {(item) => {
                  const copy = () => unreadableProjectCardCopy(item);
                  return (
                    <div
                      data-rf-name="Unreadable project card"
                      class="flex flex-col gap-2 rounded-xl border border-warn/40 bg-warn/10 p-3"
                    >
                      <div class="flex items-center gap-1.5 text-sm font-semibold text-text-primary">
                        <Icon name="alert" size={14} class="shrink-0 text-warn" />
                        <span>Project {item.id}</span>
                      </div>
                      <div class="text-xs font-medium text-text-primary">{copy().summary}</div>
                      <div class="text-[11px] leading-snug text-text-secondary">{copy().detail}</div>
                      <Show when={copy().actionLabel}>
                        {(label) => (
                          <button
                            type="button"
                            disabled={recoveringId() === item.id}
                            onClick={() => void openBackup(item)}
                            class="mt-1 self-start rounded border border-accent-border bg-accent-soft px-2.5 py-1 text-xs font-medium text-accent hover:brightness-110 disabled:opacity-50"
                          >
                            {recoveringId() === item.id ? "Opening copy..." : label()}
                          </button>
                        )}
                      </Show>
                    </div>
                  );
                }}
              </For>
              <button
                onClick={() => void newProject()}
                class="flex min-h-28 flex-col items-center justify-center gap-1 rounded-xl border border-dashed border-border p-3 text-text-secondary hover:border-accent hover:text-accent"
              >
                <Icon name="plus" size={22} />
                <span class="text-sm">New project</span>
              </button>
            </div>
          </div>
          </Show>
        </div>
      </div>
    </div>
  );
}
