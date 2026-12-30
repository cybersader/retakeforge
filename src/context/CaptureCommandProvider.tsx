import {
  createContext,
  createEffect,
  on,
  createSignal,
  onCleanup,
  useContext,
  type Accessor,
  type ParentProps,
} from "solid-js";
import { captureCommandEntries } from "../lib/actionCatalog";
import {
  CaptureCommandController,
  type CaptureCommandStatus,
  type CapturePreviewContext,
  claimingPlayback,
  type PreviewPlayback,
} from "../lib/captureCommands";
import { effectivePaused, reconcilePauseOverride, setCapturePaused, toggleCapturePause } from "../lib/capturePause";
import { useCommands, type CommandInvocation } from "../lib/commands";
import { createJustStarted, createProjectCheck } from "../lib/recordingState";
import { useStreamStats } from "../lib/useStreamStats";
import { useProject } from "../state/projectStore";

interface PreviewOwner {
  token: symbol;
  read: Accessor<CapturePreviewContext>;
}

interface CaptureCommandApi {
  status: (commandId: string, invocation?: CommandInvocation) => CaptureCommandStatus;
  run: (commandId: string, invocation?: CommandInvocation) => Promise<void>;
  ownPreview: (read: Accessor<CapturePreviewContext>) => () => void;
  ownModePlayback: (read: Accessor<PreviewPlayback>) => () => void;
}

const CaptureCommandContext = createContext<CaptureCommandApi>();
const DEFAULT_INVOCATION: CommandInvocation = { source: "ui" };

/** Project-shell owner for every Forge capture command. */
export function CaptureCommandProvider(props: ParentProps) {
  const project = useProject();
  const stream = useStreamStats(1000);
  const [previewOwner, setPreviewOwner] = createSignal<PreviewOwner>();
  // Mode playback owners (Export-Prep assembled preview): newest registration wins, and only
  // while it claims the press. Kept apart from the preview owner, which also carries
  // Capture-Edit's Good/Discard/marker targets.
  const [modeOwners, setModeOwners] = createSignal<Array<{ token: symbol; read: Accessor<PreviewPlayback> }>>([]);

  createEffect(() => reconcilePauseOverride(stream().is_paused));
  const isOutdated = createProjectCheck();
  createEffect(on(stream, (now) => {
    if (isOutdated(now.recording_armed, project.project.status === "recording")) project.actions.refresh();
  }));
  const justStarted = createJustStarted();
  const [started, setStarted] = createSignal(false);
  createEffect(() => setStarted(justStarted.project(project.project.id, project.project.status === "recording")));
  createEffect(on(stream, (now) => setStarted(justStarted.report(now.recording_armed)), { defer: true }));
  const paused = () => effectivePaused(stream().is_paused);

  const controller = new CaptureCommandController({
    state: {
      project: () => project.project,
      sourceStatus: project.sourceStatus,
      streaming: () => stream().is_streaming,
      armed: () => started() || stream().recording_armed,
      paused,
      preview: () => previewOwner()?.read(),
      modePlayback: () => claimingPlayback(modeOwners().map((owner) => owner.read)),
    },
    actions: project.actions,
    pause: {
      set: setCapturePaused,
      toggle: toggleCapturePause,
    },
  });

  const api: CaptureCommandApi = {
    status: (commandId, invocation = DEFAULT_INVOCATION) => controller.status(commandId, invocation),
    run: (commandId, invocation = DEFAULT_INVOCATION) => controller.run(commandId, invocation),
    ownPreview: (read) => {
      const token = Symbol("capture-preview-owner");
      setPreviewOwner({ token, read });
      return () => setPreviewOwner((current) => (current?.token === token ? undefined : current));
    },
    ownModePlayback: (read) => {
      const token = Symbol("mode-playback-owner");
      setModeOwners((owners) => [...owners, { token, read }]);
      return () => setModeOwners((owners) => owners.filter((owner) => owner.token !== token));
    },
  };

  // Register the complete catalog at project-shell lifetime. ActionBar visibility never decides
  // whether Chapter or another command exists in the command/keymap spine.
  useCommands(
    captureCommandEntries().map((entry) => ({
      id: entry.commandId,
      title: entry.label,
      group: "Capture",
      keys: entry.defaultKeys,
      globalEligible: true,
      oncePerPress: true,
      planned: entry.planned,
      availability: (invocation: CommandInvocation) => api.status(entry.commandId, invocation).available,
      disabledReason: (invocation: CommandInvocation) => api.status(entry.commandId, invocation).reason,
      run: (invocation: CommandInvocation) => api.run(entry.commandId, invocation),
    })),
  );

  return <CaptureCommandContext.Provider value={api}>{props.children}</CaptureCommandContext.Provider>;
}

export function useCaptureCommands(): CaptureCommandApi {
  const context = useContext(CaptureCommandContext);
  if (!context) throw new Error("Capture commands require CaptureCommandProvider");
  return context;
}

/** Publish Capture-Edit's live preview/target context for exactly that component's lifetime. */
export function useCapturePreviewContext(read: Accessor<CapturePreviewContext>): void {
  const capture = useCaptureCommands();
  const release = capture.ownPreview(read);
  onCleanup(release);
}

/** Let a non-Capture-Edit playback surface own the local Pause/Space press while it claims it. */
export function useModePlayback(read: Accessor<PreviewPlayback>): void {
  const capture = useCaptureCommands();
  const release = capture.ownModePlayback(read);
  onCleanup(release);
}
