import { createSignal, createMemo, createEffect, onCleanup, onMount, For, Show, type Component } from "solid-js";
import { Dynamic } from "solid-js/web";
import { hasTauriDiagHost } from "../ipc/diag";
import { flightRecorder } from "../lib/flightRecorder";
import { IssueCaptureSheet } from "./shared/IssueCaptureSheet";
import { log } from "../logger";
import { CommandRegistryProvider, dispatchCommandById, useCommandRegistry, useCommands, useModuleLabels, fmtKeys } from "../lib/commands";
import { hasTauri } from "../lib/globalKeymap";
import { resolveCommand } from "../lib/commandList";
import { useGlobalShortcuts } from "../lib/useGlobalShortcuts";
import { shellUtilityCommands } from "../lib/shellCommands";
import { noObsPort, obsServer } from "../lib/obsAddress";
import { obsLocalTargetCopy } from "../lib/obsPresentation";
import { useStreamStats } from "../lib/useStreamStats";
import { effectivePaused, reconcilePauseOverride, waitForPauseSettled } from "../lib/capturePause";
import { runCreateProject } from "../lib/creatorUi";
import { isSaveBeforeSwitchFailure } from "../lib/failureMessages";
import { saveFailed } from "../lib/recordingState";
import { createKeyframeResolveTracker, keyframeIntervalAdvice } from "../lib/keyframeAdvice";
import { Icon } from "./shared/Icon";
import { BrandMark } from "./shared/BrandMark";
import { ProjectProvider, useProject, type ProjectSource } from "../state/projectStore";
import { HotkeyHelp } from "./overlays/HotkeyHelp";
import { ForgeMenuBar } from "./chrome/ForgeMenuBar";
import { ObsControl } from "./chrome/ObsControl";
import { RecordingNotice } from "./chrome/RecordingNotice";
import { EditableName } from "./shared/EditableName";
import { ModuleHoverName } from "./shared/ModuleHoverName";
import { ForgeSettings } from "./ForgeSettings";
import { CaptureEdit } from "./modes/CaptureEdit";
import { Cull } from "./modes/Cull";
import { MonitorFollowProvider, useMonitorFollow } from "../context/MonitorFollowProvider";
import { CaptureCommandProvider } from "../context/CaptureCommandProvider";
import { ObsControlProvider, useObsControl } from "../context/ObsControlProvider";
import { Review } from "./modes/Review";
import { ExportPrep } from "./modes/ExportPrep";
import { Film } from "./library/LibraryIcons";
import { CreatorLibraryView } from "./library/CreatorLibraryView";

/**
 * AppFrame is the single app shell. It provides the command registry and project store,
 * then renders the Shell (top bar, active mode, and help overlay).
 *
 * Four top-level modes (Capture-Edit, Cull, Review, Export-Prep). Compare (A/B takes)
 * is a sub-workflow launched from Cull/Review rather than a peer mode; `modes/Compare.tsx`
 * is kept for that.
 *
 * Global hotkeys: Ctrl/Cmd+1-4 jump to a mode, `[` / `]` cycle, and `?` opens the
 * shortcut help. They are in-app scoped and ignored while typing. Per-mode keymaps
 * register themselves from inside each mode.
 */

type ModeId = "capture-edit" | "cull" | "review" | "export-prep";

const MODES: Array<{ id: ModeId; label: string; key: string; comp: Component; experimental?: boolean }> = [
  { id: "capture-edit", label: "Capture-Edit", key: "1", comp: CaptureEdit },
  // Cull and Review are experimental; the primary flow is Capture-Edit to Export-Prep.
  { id: "cull", label: "Cull", key: "2", comp: Cull, experimental: true },
  { id: "review", label: "Review", key: "3", comp: Review, experimental: true },
  { id: "export-prep", label: "Export-Prep", key: "4", comp: ExportPrep },
];

export function AppFrame(props: {
  source?: ProjectSource;
  onHome?: () => void;
  onOpenProject?: (id: number) => void;
  initialNotice?: string;
  onDismissInitialNotice?: () => void;
}) {
  return (
    <CommandRegistryProvider>
      <ProjectProvider source={props.source}>
        <CaptureCommandProvider>
          <MonitorFollowProvider>
            <ObsControlProvider>
              <Shell
                onHome={props.onHome}
                onOpenProject={props.onOpenProject}
                initialNotice={props.initialNotice}
                onDismissInitialNotice={props.onDismissInitialNotice}
              />
            </ObsControlProvider>
          </MonitorFollowProvider>
        </CaptureCommandProvider>
      </ProjectProvider>
    </CommandRegistryProvider>
  );
}

/** Autosave indicator: shows a quiet "saved" chip once changes have been written
 *  to disk. Hidden until the first save (demo mode never saves, so it stays hidden).
 *  Also hidden after a failed save: footage or changes are missing then. */
function AutosaveChip() {
  const stats = useStreamStats(1000);
  const finishingPause = () => (stats().pause_finishing_ms ?? 0) >= 1000;
  const ts = () =>
    stats().autosave_failed || saveFailed(stats().recording_stop) ? 0 : stats().last_autosave_epoch_ms ?? 0;
  return (
    <Show
      when={!finishingPause()}
      fallback={
        <span
          data-rf-name="Pause saving indicator"
          class="hidden shrink-0 items-center gap-1 whitespace-nowrap rounded-full border border-warn/50 bg-warn/15 px-2 py-0.5 text-[10px] text-warn standard:inline-flex"
          title="Finishing writing the last complete seconds recorded before Pause"
        >
          Saving the last seconds...
        </span>
      }
    >
      <Show when={ts() > 0}>
        <span
          data-rf-name="Autosave indicator"
          class="hidden shrink-0 items-center gap-1 whitespace-nowrap rounded-full border border-border bg-surface-inset px-2 py-0.5 text-[10px] text-text-secondary standard:inline-flex"
          title={`Auto-saved ${new Date(ts()).toLocaleTimeString()}, every change is written to disk and restored on next launch`}
        >
          <Icon name="check" size={10} /> saved
        </span>
      </Show>
    </Show>
  );
}

const SRC_BADGE: Record<string, { label: string; short: string; cls: string; icon?: "x" }> = {
  demo: { label: "◆ DEMO DATA", short: "◆", cls: "bg-warn/15 text-warn border border-warn/40" },
  loading: { label: "connecting…", short: "…", cls: "bg-surface-inset text-text-secondary border border-border" },
  live: { label: "● LIVE VIDEO", short: "●", cls: "bg-success/15 text-success border border-success/40" },
  "no-video": { label: "○ NO VIDEO", short: "○", cls: "bg-surface-inset text-text-secondary border border-border" },
  error: { label: "BACKEND ERROR", short: "!", cls: "bg-danger/15 text-danger border border-danger/40", icon: "x" },
};

function Shell(props: {
  onHome?: () => void;
  onOpenProject?: (id: number) => void;
  initialNotice?: string;
  onDismissInitialNotice?: () => void;
}) {
  const proj = useProject();
  const registry = useCommandRegistry();
  const monitorFollow = useMonitorFollow();
  const moduleLabels = useModuleLabels();
  const [active, setActiveRaw] = createSignal<ModeId>("capture-edit");
  // Named transition log (silent-branches rule): mode switches used to be invisible in
  // logs — the unmount/remount side effects (MSE disposal, GOP catch-up) read as mysteries.
  const setActive = (id: ModeId) => {
    if (id !== active()) log.info("forge", `mode := ${id}`);
    setActiveRaw(id);
  };
  const [settingsOpen, setSettingsOpen] = createSignal(false);
  const [helpOpen, setHelpOpen] = createSignal(false);
  const [issueOpen, setIssueOpen] = createSignal(false);
  const [libraryOpen, setLibraryOpen] = createSignal(false);
  onMount(() => {
    const stopDomWatch = flightRecorder.startDomWatch();
    void flightRecorder.syncClock();
    onCleanup(stopDomWatch);
  });
  // Deep-link target for ForgeSettings (the help overlay's "customize" links land on a tab).
  const [settingsTab, setSettingsTab] = createSignal<string | undefined>();
  const idx = () => MODES.findIndex((m) => m.id === active());
  const current = () => MODES[idx()];
  const cycle = (d: number) => { setActive(MODES[(idx() + d + MODES.length) % MODES.length].id); };

  // RTMP port-conflict warning: poll stream stats to surface when port 1935 cannot be bound
  // (another process holds it, so OBS streams elsewhere and this window sees no stream).
  const liveStats = useStreamStats(1500);
  // The project can be older than what the backend does. Memoized so 1.5s stats polls
  // do not notify consumers like ForgeMenuBar when recording state has not changed.
  const recording = createMemo(() => liveStats().recording_armed ?? proj.project.status === "recording");
  const paused = createMemo(() => effectivePaused(liveStats().is_paused));
  createEffect(() => reconcilePauseOverride(liveStats().is_paused));
  // "LIVE" only while video arrives.
  const noVideo = () => proj.sourceStatus() === "live" && !liveStats().is_streaming;
  const sourceBadge = () => SRC_BADGE[noVideo() ? "no-video" : proj.sourceStatus()];
  // Fallback-port banner: dismissible, and auto-resolves as soon as frames arrive on the
  // fallback port (meaning OBS has been repointed). Both latches are session-scoped.
  const [portNagDismissed, setPortNagDismissed] = createSignal(false);
  const [portNagResolved, setPortNagResolved] = createSignal(false);
  createEffect(() => {
    if ((liveStats().rtmp_port || 1935) !== 1935 && liveStats().is_streaming) setPortNagResolved(true);
  });
  const showPortNag = () =>
    !liveStats().rtmp_bind_failed &&
    (liveStats().rtmp_port || 1935) !== 1935 &&
    !portNagDismissed() &&
    !portNagResolved();

  // Long keyframe interval. A fresh OBS profile streams at keyint 250 (~8.3 s at 30 fps), which is
  // the real cause behind "Retry does nothing for ~8 seconds" and "zero duration · an empty or
  // interrupted take": no verb can cut and no take has footage until a keyframe closes the GOP.
  // Measured, not guessed — last_gop_assembly_us is the last COMPLETED GOP. Same latches as the
  // port nag: session-scoped dismiss, and auto-resolve once a measured GOP comes back short.
  const keyframeAdvice = () => keyframeIntervalAdvice(liveStats());
  const [keyframeNagDismissed, setKeyframeNagDismissed] = createSignal(false);
  const [keyframeNagResolved, setKeyframeNagResolved] = createSignal(false);
  // Auto-resolve needs a RUN of short GOPs, not one. x264 emits a keyframe at every scene change,
  // so a keyint-250 user produces occasional short GOPs; resolving on one would suppress the
  // banner for the rest of the session in exactly the case it exists for. The tracker also
  // ignores an unchanged gops_completed, so the 1.5 s poll cannot count one GOP three times.
  const keyframeResolve = createKeyframeResolveTracker();
  createEffect(() => {
    if (keyframeResolve.observe(liveStats())) setKeyframeNagResolved(true);
  });
  const showKeyframeNag = () => !!keyframeAdvice() && !keyframeNagDismissed() && !keyframeNagResolved();

  // OBS reports streaming while no RTMP video arrives (for example, after an app relaunch
  // when OBS does not reconnect to the new RTMP server, leaving Start Recording hidden).
  // This banner names the mismatch and how to recover. Same session-scoped dismiss latch,
  // and it auto-resolves once ingest goes live (is_streaming from the GOP pipeline).
  const obs = useObsControl();
  const [ingestNagDismissed, setIngestNagDismissed] = createSignal(false);
  const ingestMismatch = () => {
    const s = obs.status();
    return obs.statusKnown() && s.connected && s.streaming && !liveStats().is_streaming;
  };
  // One named log line per transition into the mismatch, per the silent-branches rule
  // (status refreshes every 5s, so this must latch, not re-log each poll).
  let ingestMismatchLogged = false;
  createEffect(() => {
    const mismatch = ingestMismatch();
    if (mismatch && !ingestMismatchLogged) {
      ingestMismatchLogged = true;
      log.warn("obs", "OBS reports streaming but no RTMP video is reaching RetakeForge (Start Recording is unavailable until a stream arrives)");
    } else if (!mismatch) {
      if (ingestMismatchLogged) log.info("obs", "OBS ingest mismatch cleared: RTMP video is arriving");
      ingestMismatchLogged = false;
    }
  });
  const showIngestNag = () => ingestMismatch() && !ingestNagDismissed();

  // Undo and Redo are allowed whenever nothing is actively being written into a Take:
  // before Start Recording, while recording is paused, or after OBS stops streaming.
  const undoBlocked = () => recording() && !paused();
  const undoReason = "Undo and Redo work while recording is paused, or after you stop streaming in OBS.";
  const [showUndoReason, setShowUndoReason] = createSignal(false);
  let undoTimer: ReturnType<typeof setTimeout> | undefined;
  onCleanup(() => clearTimeout(undoTimer));
  const showBlocked = () => {
    clearTimeout(undoTimer);
    setShowUndoReason(true);
    undoTimer = setTimeout(() => setShowUndoReason(false), 4500);
  };
  const attempt = (step: (onBlocked: () => void) => void) => () => {
    if (undoBlocked()) return showBlocked();
    void waitForPauseSettled().then(
      () => {
        if (undoBlocked()) return showBlocked();
        step(showBlocked);
      },
      () => {
        showBlocked();
      },
    );
  };
  const attemptUndo = attempt((onBlocked) => proj.actions.undo(onBlocked));
  const attemptRedo = attempt((onBlocked) => proj.actions.redo(onBlocked));

  const [newProjectError, setNewProjectError] = createSignal<string>();
  const [creatingProject, setCreatingProject] = createSignal(false);
  const [canForceNewProject, setCanForceNewProject] = createSignal(false);
  const createNewProject = async (discardUnsaved = false) => {
    setCanForceNewProject(false);
    await runCreateProject({
      hasTauri: hasTauri(),
      recording: recording(),
      invokeCreate: async (name) => {
        const { invoke } = await import("@tauri-apps/api/core");
        return invoke<{ id: number }>("project_create", { name, discardUnsaved });
      },
      onOpenProject: props.onOpenProject,
      onRefresh: () => proj.actions.refresh(),
      onBusy: setCreatingProject,
      onError: (msg) => {
        setNewProjectError(msg);
        if (!discardUnsaved && msg && isSaveBeforeSwitchFailure(msg)) {
          setCanForceNewProject(true);
        }
      },
      onLogWarn: (msg) => log.warn("action", msg),
    });
  };
  const openOrRunExport = () => {
    const cmds = registry?.commands() ?? [];
    if (active() === "export-prep" && resolveCommand(cmds, "export.run")) {
      void dispatchCommandById(cmds, "export.run", { source: "ui" });
      return;
    }
    setActive("export-prep");
  };

  // Global commands — registered in the registry (→ shown in `?` help) + bound.
  // mod+digit (not bare digit) so per-mode bare-digit keys don't collide.
  useCommands([
    ...MODES.map((m) => ({
      id: `mode.${m.id}`,
      title: `Go to ${m.label}`,
      group: "Global",
      keys: [`mod+${m.key}`],
      run: () => { setActive(m.id); },
    })),
    { id: "mode.next", title: "Next mode", group: "Global", keys: ["]"], run: () => cycle(1) },
    { id: "mode.prev", title: "Previous mode", group: "Global", keys: ["["], run: () => cycle(-1) },
    {
      id: "app.new-project",
      title: "New project",
      group: "Global",
      keys: [],
      availability: () => hasTauri() && !recording(),
      disabledReason: () =>
        !hasTauri()
          ? "New project needs the desktop app"
          : "Stop recording before creating a project",
      run: () => createNewProject(),
    },
    { id: "app.export", title: "Export", group: "Global", keys: [], run: openOrRunExport },
    { id: "app.settings", title: "Settings", group: "Global", keys: ["mod+,"], run: () => { setSettingsOpen((o) => !o); } },
    { id: "app.report-issue", title: "Report issue (last 60s)", group: "Global", keys: ["mod+shift+i"], run: () => { setIssueOpen(true); } },
    // Deep-link used by the OBS chip's unverified-topology pointer (quiet affordance, no popup).
    { id: "app.open-automation-settings", title: "Open monitor follow settings", group: "Global", keys: [], run: () => { setSettingsTab("automation"); setSettingsOpen(true); } },
    ...shellUtilityCommands({
      openHelp: () => setHelpOpen(true),
      toggleModuleLabels: () => moduleLabels.toggle(),
    }),
    // Undo/redo: backend snapshot stacks over every user verb. Benign no-ops while
    // recording or when the stack is empty.
    { id: "app.undo", title: "Undo", group: "Global", keys: ["mod+z"], run: attemptUndo },
    { id: "app.redo", title: "Redo", group: "Global", keys: ["mod+shift+z"], run: attemptRedo },
    // Monitor follow starts off on every app launch. Both commands are assignable as
    // global hotkeys in Settings > Hotkeys without taking ActionBar space; resume clears
    // manual-override or actuation holds without opening the popover.
    { id: "automation.monitor-follow.toggle", title: "Toggle monitor following", group: "Automation", globalEligible: true, run: () => void monitorFollow.toggleAllowed() },
    // Distinct from the toggle: this clears a manual-override or uncertainty hold so
    // automatic switching resumes; the command titles reflect that difference.
    { id: "automation.monitor-follow.resume", title: "Resume following after manual switch", group: "Automation", globalEligible: true, run: () => void monitorFollow.resume() },
  ]);

  // Bridge the OS-level global hotkeys ↔ the registry (no-op in the demo build).
  useGlobalShortcuts();

  return (
    <div class="flex h-screen flex-col bg-surface text-text-primary">
      {/* app bar — brand + mode tabs + status */}
      <div data-fr="studio-topbar" class="flex shrink-0 items-center gap-3 border-b border-border bg-surface-raised px-3 py-1.5">
        <button
          onClick={() => props.onHome?.()}
          title="Back to projects"
          class="flex items-center gap-1.5 text-sm font-semibold text-text-primary hover:text-accent"
        >
          {/* Show only the mark in the app shell because the OS title bar already displays
              RetakeForge. The full wordmark lives on the WorkspacePicker front door. */}
          <BrandMark size={18} class="text-accent" />
        </button>
        {/* Current project name — editable inline (breadcrumb-style). */}
        <span class="hidden text-text-secondary narrow:inline">·</span>
        <EditableName
          value={proj.project.name}
          onRename={(n) => proj.actions.renameProject(n)}
          class="hidden max-w-[7rem] text-sm font-medium text-text-primary narrow:inline-flex standard:max-w-[16rem]"
          inputClass="text-sm font-medium"
          title="Rename project"
        />
        <ForgeMenuBar
          onHome={props.onHome}
          undoBlocked={undoBlocked()}
          undoReason={undoReason}
          inExportPrep={active() === "export-prep"}
        />
        <div class="h-4 w-px bg-border" />
        <nav class="flex items-center gap-0.5">
          <For each={MODES}>
            {(m) => (
              <button
                onClick={() => setActive(m.id)}
                title={
                  `${m.label} (${fmtKeys(`mod+${m.key}`)})` +
                  (m.experimental ? ", experimental" : "")
                }
                class={
                  "flex shrink-0 items-center gap-1 whitespace-nowrap rounded-md px-1.5 py-1 text-xs transition-colors standard:px-2.5 " +
                  (active() === m.id
                    ? "bg-accent text-accent-contrast"
                    : "text-text-secondary hover:bg-surface-inset hover:text-text-primary") +
                  (m.experimental && active() !== m.id ? " opacity-80" : "")
                }
              >
                {/* Always render short labels (Capture / Cull / Review / Export) so tabs do not
                    wrap to two lines beside the LIVE source pill and EXP badges. The full name
                    lives in the tooltip, and whitespace-nowrap prevents vertical stacking. */}
                <span>{m.label.split("-")[0]}</span>
                <Show when={m.experimental}>
                  <span
                    class={
                      "hidden rounded px-1 text-[8px] font-semibold uppercase tracking-wide standard:inline " +
                      (active() === m.id ? "bg-accent-contrast/25 text-accent-contrast" : "bg-warn/15 text-warn")
                    }
                  >
                    exp
                  </span>
                </Show>
              </button>
            )}
          </For>
        </nav>
        <div class="h-4 w-px bg-border" />
        <button
          type="button"
          data-rf-name="Open library"
          aria-pressed={libraryOpen()}
          onClick={(e) => {
            e.currentTarget.blur();
            setLibraryOpen(true);
          }}
          class={
            "flex shrink-0 items-center gap-1 whitespace-nowrap rounded-md px-2 py-1 text-xs font-medium transition-colors " +
            (libraryOpen()
              ? "bg-accent text-accent-contrast"
              : "text-text-secondary hover:bg-surface-inset hover:text-text-primary")
          }
        >
          <Film class="h-3.5 w-3.5" aria-hidden="true" />
          <span>Library</span>
        </button>
        <div class="flex-1" />
        {/* Top-bar undo/redo buttons matching Ctrl+Z / Ctrl+Shift+Z. No-ops while recording. */}
        <button
          data-rf-name="Undo"
          aria-label="Undo"
          title={undoBlocked() ? undoReason : `Undo (${fmtKeys("mod+z")})`}
          aria-disabled={undoBlocked()}
          onClick={attemptUndo}
          class="hidden h-6 w-6 items-center justify-center rounded border border-border text-text-secondary hover:text-text-primary aria-disabled:cursor-not-allowed aria-disabled:opacity-40 aria-disabled:hover:text-text-secondary compact:flex"
        >
          <Icon name="undo" size={13} />
        </button>
        <button
          data-rf-name="Redo"
          aria-label="Redo"
          title={undoBlocked() ? undoReason : `Redo (${fmtKeys("mod+shift+z")})`}
          aria-disabled={undoBlocked()}
          onClick={attemptRedo}
          class="hidden h-6 w-6 items-center justify-center rounded border border-border text-text-secondary hover:text-text-primary aria-disabled:cursor-not-allowed aria-disabled:opacity-40 aria-disabled:hover:text-text-secondary compact:flex"
        >
          <Icon name="redo" size={13} />
        </button>
        <button
          title={`Settings (${fmtKeys("mod+,")})`}
          onClick={() => setSettingsOpen(true)}
          class="flex h-6 w-6 items-center justify-center rounded border border-border text-text-secondary hover:text-text-primary"
        >
          <Icon name="settings" size={13} />
        </button>
        <AutosaveChip />
        <span
          class={"inline-flex shrink-0 items-center gap-1 whitespace-nowrap rounded-full px-2 py-0.5 text-[10px] font-semibold tracking-wide " + sourceBadge().cls}
          title={noVideo() ? "No video arrives from OBS. Start streaming there." : proj.sourceError() ?? `Data source: ${proj.sourceStatus()}. DEMO means nothing is being recorded.`}
        >
          <Show when={sourceBadge().icon}>
            {(icon) => <Icon name={icon()} size={10} />}
          </Show>
          <span class="standard:hidden">{sourceBadge().short}</span>
          <span class="hidden standard:inline">{sourceBadge().label}</span>
        </span>
        <ObsControl />
      </div>

      <RecordingNotice />
      {/* RTMP port conflict banners. Two states the backend can report:
          (1) rtmp_bind_failed: could not bind any port in the fallback range 1935-1940
              (for example, a stale process, a stuck kernel socket, or firewall filter holding
              the ports). Blocking danger banner.
          (2) port fell back from 1935: the server is listening on a higher port because 1935
              was busy, so OBS must be repointed from 1935. Actionable warning banner. */}
      <Show when={liveStats().rtmp_bind_failed}>
        <div data-fr="studio-banner" class="flex shrink-0 items-center gap-2 border-b border-danger/40 bg-danger/15 px-3 py-1.5 text-xs">
          <Icon name="alert" size={13} class="shrink-0 text-danger" />
          <span class="flex-1 text-text-primary">
            {noObsPort}
          </span>
          <button
            type="button"
            onClick={() => setIssueOpen(true)}
            class="shrink-0 rounded border border-border bg-surface-raised px-2 py-0.5 text-[11px] font-medium text-text-primary hover:bg-surface-inset"
          >
            Report issue
          </button>
        </div>
      </Show>
      <Show when={proj.sourceStatus() === "error"}>
        <div data-fr="studio-banner" class="flex shrink-0 items-center gap-2 border-b border-danger/40 bg-danger/15 px-3 py-1.5 text-xs">
          <Icon name="alert" size={13} class="shrink-0 text-danger" />
          <span class="flex-1 text-text-primary">
            <b>Backend error:</b> {proj.sourceError() ?? "Unable to reach the local backend."}
          </span>
          <button
            type="button"
            onClick={() => setIssueOpen(true)}
            class="shrink-0 rounded border border-border bg-surface-raised px-2 py-0.5 text-[11px] font-medium text-text-primary hover:bg-surface-inset"
          >
            Report issue
          </button>
        </div>
      </Show>
      <Show when={creatingProject()}>
        <div
          data-fr="studio-banner"
          data-rf-name="New project busy"
          role="status"
          class="flex shrink-0 items-center gap-2 border-b border-border bg-surface-inset px-3 py-1.5 text-xs text-text-secondary"
        >
          <span>Saving current project before opening...</span>
        </div>
      </Show>
      <Show when={newProjectError()}>
        {(reason) => (
          <div
            data-fr="studio-banner"
            data-rf-name="New project error"
            role="alert"
            class="flex shrink-0 flex-col gap-1.5 border-b border-danger/40 bg-danger/15 px-3 py-1.5 text-xs"
          >
            <div class="flex items-center gap-2">
              <Icon name="alert" size={13} class="shrink-0 text-danger" />
              <span class="min-w-0 flex-1 text-text-primary">{reason()}</span>
              <button
                type="button"
                onClick={() => { setNewProjectError(undefined); setCanForceNewProject(false); }}
                title="Dismiss"
                aria-label="Dismiss"
                class="flex shrink-0 items-center justify-center rounded p-1 text-text-secondary hover:bg-surface-inset hover:text-text-primary"
              >
                <Icon name="x" size={13} />
              </button>
            </div>
            <Show when={canForceNewProject()}>
              <div class="flex items-center gap-2 pl-5">
                <button
                  type="button"
                  data-rf-name="Open anyway button"
                  onClick={() => void createNewProject(true)}
                  class="rounded border border-danger/50 bg-danger/15 px-2 py-0.5 text-[11px] font-medium text-danger hover:bg-danger/25"
                >
                  Open anyway and lose the unsaved changes
                </button>
              </div>
            </Show>
          </div>
        )}
      </Show>
      <Show when={props.initialNotice}>
        {(notice) => (
          <div
            data-fr="studio-banner"
            data-rf-name="Recovered backup notice"
            role="status"
            class="flex shrink-0 items-center gap-2 border-b border-warn/40 bg-warn/15 px-3 py-1.5 text-xs"
          >
            <Icon name="alert" size={13} class="shrink-0 text-warn" />
            <span class="min-w-0 flex-1 text-text-primary">{notice()}</span>
            <button
              type="button"
              onClick={() => props.onDismissInitialNotice?.()}
              title="Dismiss"
              aria-label="Dismiss"
              class="flex shrink-0 items-center justify-center rounded p-1 text-text-secondary hover:bg-surface-inset hover:text-text-primary"
            >
              <Icon name="x" size={13} />
            </button>
          </div>
        )}
      </Show>
      <Show when={showPortNag()}>
        <div class="flex shrink-0 items-center gap-2 border-b border-warn/40 bg-warn/15 px-3 py-1 text-xs">
          <Icon name="alert" size={13} class="shrink-0 text-warn" />
          <span class="min-w-0 flex-1 text-text-primary">
            Stream on port <b>{liveStats().rtmp_port}</b> (1935 was busy), point OBS to{" "}
            <code class="rounded bg-surface-inset px-1">{obsServer(liveStats())}</code>{" "}
            or, while OBS is connected, click "{obsLocalTargetCopy(liveStats().rtmp_port ?? null).label}" in the OBS menu.
          </span>
          <button
            onClick={() => setPortNagDismissed(true)}
            title="Dismiss"
            aria-label="Dismiss"
            class="flex shrink-0 items-center justify-center rounded p-1 text-text-secondary hover:bg-surface-inset hover:text-text-primary"
          >
            <Icon name="x" size={13} />
          </button>
        </div>
      </Show>
      <Show when={showKeyframeNag()}>
        <div class="flex shrink-0 items-center gap-2 border-b border-warn/40 bg-warn/15 px-3 py-1 text-xs">
          <Icon name="alert" size={13} class="shrink-0 text-warn" />
          <span class="min-w-0 flex-1 text-text-primary">
            OBS keyframe interval is about <b>{keyframeAdvice()?.seconds}s</b>; takes cannot be cut, retried, or
            shown as having footage until a keyframe arrives. In OBS: Settings, Output, Output Mode Advanced,
            Keyframe Interval 1, B-frames 0.
          </span>
          <button
            onClick={() => setKeyframeNagDismissed(true)}
            title="Dismiss"
            aria-label="Dismiss"
            class="flex shrink-0 items-center justify-center rounded p-1 text-text-secondary hover:bg-surface-inset hover:text-text-primary"
          >
            <Icon name="x" size={13} />
          </button>
        </div>
      </Show>
      <Show when={showIngestNag()}>
        <div class="flex shrink-0 items-center gap-2 border-b border-warn/40 bg-warn/15 px-3 py-1 text-xs">
          <Icon name="alert" size={13} class="shrink-0 text-warn" />
          <span class="min-w-0 flex-1 text-text-primary">
            OBS is streaming, but its video is not reaching RetakeForge, so Start Recording stays unavailable.
            This usually happens after RetakeForge restarts. In OBS, stop and start streaming again (or click
            the OBS chip above and toggle the stream).
          </span>
          <button
            type="button"
            onClick={() => setIssueOpen(true)}
            class="shrink-0 rounded border border-border bg-surface-raised px-2 py-0.5 text-[11px] font-medium text-text-primary hover:bg-surface-inset"
          >
            Report issue
          </button>
          <button
            onClick={() => setIngestNagDismissed(true)}
            title="Dismiss"
            aria-label="Dismiss"
            class="flex shrink-0 items-center justify-center rounded p-1 text-text-secondary hover:bg-surface-inset hover:text-text-primary"
          >
            <Icon name="x" size={13} />
          </button>
        </div>
      </Show>

      {/* Below the messages above, so it never covers one of them or its button. */}
      <div role="status" aria-atomic="true" data-rf-name="Undo status" class="pointer-events-none relative z-50 h-0 shrink-0">
        <Show when={showUndoReason() && undoBlocked()}>
          <div class="absolute right-3 top-2 rounded border border-border bg-surface-raised px-3 py-2 text-xs shadow">{undoReason}</div>
        </Show>
      </div>

      {/* Keep-alive for Capture-Edit: unmounting it on mode switches would tear down the live
          MSE pipeline and force a re-fetch of evicted GOPs on return. Capture-Edit stays mounted
          with display:none and pauses work via its `active` gate; other modes remount normally
          because they hold no persistent media pipelines. Never reparent a playing MSE element. */}
      <div class="flex min-h-0 flex-1 flex-col">
        <div
          class="flex min-h-0 flex-1 flex-col"
          style={{ display: !libraryOpen() && active() === "capture-edit" ? undefined : "none" }}
        >
          <CaptureEdit active={() => !libraryOpen() && active() === "capture-edit"} />
        </div>
        <Show when={active() !== "capture-edit"}>
          <div
            class="flex min-h-0 flex-1 flex-col"
            style={{ display: libraryOpen() ? "none" : undefined }}
          >
            <Dynamic component={current().comp} />
          </div>
        </Show>
      </div>

      <Show when={libraryOpen()}>
        <div data-overlay="" class="fixed inset-0 z-40">
          <CreatorLibraryView onBack={() => setLibraryOpen(false)} />
        </div>
      </Show>

      <HotkeyHelp
        open={helpOpen()}
        onClose={() => setHelpOpen(false)}
        onOpenSettings={(tab) => {
          setSettingsTab(tab);
          setSettingsOpen(true);
        }}
      />
      <ModuleHoverName />
      <ForgeSettings
        open={settingsOpen()}
        onClose={() => setSettingsOpen(false)}
        initialTab={settingsTab()}
        captureActive={recording()}
      />
      <IssueCaptureSheet
        open={issueOpen()}
        launcher={hasTauriDiagHost() ? "studio" : "browser_sandbox"}
        onClose={() => setIssueOpen(false)}
        onUnavailable={(reason) => setNewProjectError(reason)}
      />
    </div>
  );
}
