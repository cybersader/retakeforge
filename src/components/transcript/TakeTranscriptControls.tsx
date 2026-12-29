import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import { transcriptIpc } from "../../ipc/transcript";
import { useCommands } from "../../lib/commands";
import {
  TranscriptController,
  TranscriptionModelController,
  isPersistedTakeOwnershipId,
  runtimeSupportsModelSetup,
  safeUserFailure,
  shouldAutomaticallyCheckModel,
  transcriptActionLabel,
  transcriptDisabledReason,
  transcriptStatusText,
  wrappedDialogFocusIndex,
  type ProjectSourceStatus,
  type TranscriptControlSnapshot,
  type TranscriptionModelControllerSnapshot,
} from "../../lib/transcriptionController";
import type { TakeOwnershipId, TakeRef } from "../../types/primitives";
import { Icon } from "../shared/Icon";

export interface TranscriptSelection {
  takeRef: TakeRef;
  takeOwnershipId?: TakeOwnershipId;
  recordingTake: boolean;
  /** Which footage the Take has. */
  footage?: string;
}

export interface TakeTranscriptControlsProps {
  selection?: TranscriptSelection;
  desktopAvailable: boolean;
  sourceStatus: ProjectSourceStatus;
}

const GLOBAL_MODEL = new TranscriptionModelController(transcriptIpc);

function modelSetupAvailable(snapshot: TranscriptionModelControllerSnapshot): boolean {
  return (
    runtimeSupportsModelSetup(snapshot.payload?.runtimeStatus) &&
    snapshot.payload?.modelStatus !== "installed"
  );
}

export function TakeTranscriptControls(props: TakeTranscriptControlsProps) {
  const controller = new TranscriptController(transcriptIpc);
  const [transcript, setTranscript] = createSignal<TranscriptControlSnapshot>(controller.snapshot());
  const [model, setModel] = createSignal<TranscriptionModelControllerSnapshot>(GLOBAL_MODEL.snapshot());
  const [setupOpen, setSetupOpen] = createSignal(false);
  const [sourcePath, setSourcePath] = createSignal<string>();
  const [attributionConfirmed, setAttributionConfirmed] = createSignal(false);
  const [choosingFile, setChoosingFile] = createSignal(false);
  const [setupError, setSetupError] = createSignal<string>();
  const [importComplete, setImportComplete] = createSignal(false);
  let controlsRoot: HTMLElement | undefined;
  let dialogRoot: HTMLDivElement | undefined;
  let dialogInitialFocus: HTMLButtonElement | undefined;
  let setupOpener: HTMLElement | null = null;

  const stopTranscript = controller.subscribe(setTranscript);
  const stopModel = GLOBAL_MODEL.subscribe(setModel);
  onCleanup(() => {
    stopTranscript();
    stopModel();
    controller.dispose();
  });

  const modelCheckEligible = () =>
    shouldAutomaticallyCheckModel({
      desktopAvailable: props.desktopAvailable,
      sourceStatus: props.sourceStatus,
      hasSelection: Boolean(props.selection),
      takeOwnershipId: props.selection?.takeOwnershipId,
      recordingTake: props.selection?.recordingTake ?? false,
    });

  createEffect(() => {
    const enabled = props.desktopAvailable && props.sourceStatus === "live";
    const selection = props.selection;
    controller.setTarget(
      selection && isPersistedTakeOwnershipId(selection.takeOwnershipId)
        ? {
            takeRef: selection.takeRef,
            takeOwnershipId: selection.takeOwnershipId,
            // A Take that records changes every second and has no transcript.
            footage: selection.recordingTake ? undefined : selection.footage,
          }
        : null,
    );
    controller.setEnabled(enabled);
    GLOBAL_MODEL.setPlatformAvailable(props.desktopAvailable);
    if (modelCheckEligible()) void GLOBAL_MODEL.ensureLoaded();
  });

  const focusableDialogElements = (): HTMLElement[] => {
    if (!dialogRoot) return [];
    const selector = [
      "button:not([disabled])",
      "input:not([disabled])",
      "select:not([disabled])",
      "textarea:not([disabled])",
      "a[href]",
      "[tabindex]:not([tabindex='-1'])",
    ].join(",");
    return Array.from(dialogRoot.querySelectorAll<HTMLElement>(selector)).filter(
      (element) => !element.hidden && !element.closest("[hidden]") && element.getAttribute("aria-hidden") !== "true",
    );
  };

  const restoreSetupFocus = (opener: HTMLElement | null) => {
    queueMicrotask(() => {
      if (opener?.isConnected) {
        opener.focus();
        return;
      }
      if (controlsRoot?.isConnected) controlsRoot.focus();
    });
  };

  const closeSetup = () => {
    const opener = setupOpener;
    setupOpener = null;
    setSetupOpen(false);
    setSourcePath(undefined);
    setAttributionConfirmed(false);
    setSetupError(undefined);
    restoreSetupFocus(opener);
  };

  const openSetup = (opener: HTMLElement) => {
    setupOpener = opener;
    setImportComplete(false);
    setSetupError(undefined);
    setSetupOpen(true);
  };

  createEffect(() => {
    if (setupOpen() && !modelCheckEligible() && !model().importing) closeSetup();
  });

  const restoreDialogFocusAfterPicker = (preferred: HTMLElement | null) => {
    queueMicrotask(() => {
      if (!setupOpen()) return;
      if (preferred?.isConnected && !preferred.matches(":disabled")) {
        preferred.focus();
        return;
      }
      if (dialogInitialFocus?.isConnected) dialogInitialFocus.focus();
    });
  };

  createEffect(() => {
    if (!setupOpen()) return;
    queueMicrotask(() => {
      if (setupOpen() && dialogInitialFocus?.isConnected) dialogInitialFocus.focus();
    });
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        closeSetup();
        return;
      }
      if (event.key !== "Tab") return;
      const elements = focusableDialogElements();
      if (elements.length === 0) {
        event.preventDefault();
        return;
      }
      const active = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      const nextIndex = wrappedDialogFocusIndex(elements.length, active ? elements.indexOf(active) : -1, event.shiftKey);
      event.preventDefault();
      event.stopPropagation();
      elements[nextIndex]?.focus();
    };
    window.addEventListener("keydown", onKey, { capture: true });
    onCleanup(() => window.removeEventListener("keydown", onKey, { capture: true }));
  });

  const blockedReason = () =>
    transcriptDisabledReason({
      desktopAvailable: props.desktopAvailable,
      sourceStatus: props.sourceStatus,
      hasSelection: Boolean(props.selection),
      takeOwnershipId: props.selection?.takeOwnershipId,
      recordingTake: props.selection?.recordingTake ?? false,
      model: model(),
    });

  const canStart = () =>
    blockedReason() === null &&
    transcript().ready &&
    !transcript().refreshing &&
    !transcript().starting &&
    !transcript().cancelling &&
    transcript().payload?.status !== "pending";
  const canCancel = () =>
    transcript().ready &&
    transcript().payload?.status === "pending" &&
    Boolean(transcript().payload?.activeRunId) &&
    !transcript().starting &&
    !transcript().cancelling;

  const start = () => {
    if (canStart()) void controller.start();
  };
  const cancel = () => {
    if (canCancel()) void controller.cancel();
  };

  useCommands([
    {
      id: "take.transcribe",
      title: "Transcribe selected take",
      group: "Take",
      globalEligible: false,
      run: start,
    },
    {
      id: "take.transcribe.cancel",
      title: "Cancel selected take transcription",
      group: "Take",
      globalEligible: false,
      run: cancel,
    },
  ]);

  const chooseLocalModel = async () => {
    if (!modelCheckEligible() || choosingFile() || model().importing) return;
    const returnFocus = document.activeElement instanceof HTMLElement ? document.activeElement : dialogInitialFocus ?? null;
    setChoosingFile(true);
    setSetupError(undefined);
    try {
      const { open } = await import("@tauri-apps/plugin-dialog");
      const selected = await open({
        title: "Choose the pinned Parakeet model",
        multiple: false,
        directory: false,
        filters: [{ name: "Parakeet model", extensions: ["bin"] }],
      });
      if (typeof selected === "string" && setupOpen() && modelCheckEligible()) {
        setSourcePath(selected);
        setAttributionConfirmed(false);
        setImportComplete(false);
      }
    } catch (error) {
      setSetupError(safeUserFailure(error, "The local model file picker could not be opened.").message);
    } finally {
      setChoosingFile(false);
      restoreDialogFocusAfterPicker(returnFocus);
    }
  };

  const importLocalModel = async () => {
    const path = sourcePath();
    if (!modelCheckEligible() || !path || !attributionConfirmed() || model().importing) return;
    setSetupError(undefined);
    const installed = await GLOBAL_MODEL.importLocal(path, true);
    if (installed) {
      setSourcePath(undefined);
      setAttributionConfirmed(false);
      setImportComplete(true);
    }
  };

  const payloadStatus = () => transcript().payload?.status;
  const statusText = () => {
    if (transcript().enabled && !transcript().ready) {
      return transcript().connectionError?.message ?? "Connecting transcript updates.";
    }
    if (transcript().starting) return "Starting transcription.";
    if (transcript().cancelling) return "Cancelling transcription.";
    if (transcript().refreshing && !transcript().payload) return "Checking transcript status.";
    return transcriptStatusText(transcript().payload);
  };
  const primaryStatusText = () => {
    if (transcript().error) return transcript().error!.message;
    if (transcript().connectionError) return transcript().connectionError!.message;
    const current = transcript().payload;
    if (current && (current.status !== "none" || current.staleArtifactAvailable)) return statusText();
    return blockedReason() ?? statusText();
  };
  const secondaryBlockedReason = () => {
    const current = transcript().payload;
    return current && (current.status !== "none" || current.staleArtifactAvailable) ? blockedReason() : null;
  };
  const attribution = () => model().payload?.attribution;

  return (
    <section
      ref={controlsRoot}
      tabindex="-1"
      aria-label="Transcription"
      class="rounded border border-border bg-surface-inset px-2 py-1.5 focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent"
    >
      <div class="flex items-center gap-2">
        <span class="flex min-w-0 items-center gap-1.5 text-[10px] font-semibold uppercase tracking-wide text-text-secondary">
          <Icon name="mic" size={12} /> Transcript
        </span>
        <div class="ml-auto flex shrink-0 items-center gap-1">
          <Show when={transcript().enabled && !transcript().ready && transcript().connectionError}>
            <button
              type="button"
              onClick={() => controller.ensureSubscription()}
              class="rounded border border-border bg-surface px-2 py-0.5 text-[10px] text-text-secondary hover:border-accent-border hover:text-accent focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent"
              aria-label="Retry transcript update connection"
            >
              Retry connection
            </button>
          </Show>
          <Show when={model().error && !model().payload && modelCheckEligible()}>
            <button
              type="button"
              onClick={() => void GLOBAL_MODEL.refresh()}
              disabled={model().loading || model().importing}
              class="rounded border border-border bg-surface px-2 py-0.5 text-[10px] text-text-secondary hover:border-accent-border hover:text-accent focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent disabled:opacity-50"
              aria-label="Retry local transcription model check"
            >
              Retry model check
            </button>
          </Show>
          <Show when={modelSetupAvailable(model()) && !model().importing && modelCheckEligible()}>
            <button
              type="button"
              onClick={(event) => openSetup(event.currentTarget)}
              class="rounded border border-border bg-surface px-2 py-0.5 text-[10px] text-text-secondary hover:border-accent-border hover:text-accent focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent"
              aria-label="Set up local transcription model"
            >
              Model setup
            </button>
          </Show>
          <Show
            when={payloadStatus() === "pending"}
            fallback={
              <button
                type="button"
                onClick={start}
                disabled={!canStart()}
                title={blockedReason() ?? `Run ${transcriptActionLabel(payloadStatus()).toLowerCase()}`}
                class="inline-flex items-center gap-1 rounded border border-accent-border bg-accent-soft px-2 py-0.5 text-[10px] font-semibold text-accent hover:bg-accent hover:text-accent-contrast focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent disabled:cursor-not-allowed disabled:border-border disabled:bg-surface disabled:text-text-secondary disabled:opacity-55"
              >
                <Icon name={payloadStatus() === "failed" ? "refresh" : "mic"} size={11} />
                {transcriptActionLabel(payloadStatus())}
              </button>
            }
          >
            <button
              type="button"
              onClick={cancel}
              disabled={!canCancel()}
              title={canCancel() ? "Cancel this exact transcript attempt" : "Waiting for the current attempt identity"}
              class="inline-flex items-center gap-1 rounded border border-border bg-surface px-2 py-0.5 text-[10px] font-semibold text-text-primary hover:border-danger hover:text-danger focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent disabled:cursor-not-allowed disabled:opacity-50"
            >
              <Icon name="x" size={11} /> {transcript().cancelling ? "Cancelling" : "Cancel"}
            </button>
          </Show>
        </div>
      </div>

      <p class="mt-1 text-[10px] leading-snug text-text-secondary" aria-live="polite" aria-atomic="true">
        {primaryStatusText()}
      </p>
      <Show when={secondaryBlockedReason()}>
        {(reason) => <p class="mt-0.5 text-[10px] leading-snug text-text-secondary">{reason()}</p>}
      </Show>
      <Show when={transcript().payload?.staleArtifactAvailable && transcript().payload?.status === "pending"}>
        <p class="mt-0.5 text-[10px] leading-snug text-text-secondary">The previous transcript stays available while this attempt runs.</p>
      </Show>

      <Show when={setupOpen()}>
        <div
          ref={dialogRoot}
          data-overlay
          role="dialog"
          aria-modal="true"
          aria-labelledby="transcription-model-title"
          aria-busy={model().importing}
          class="fixed inset-0 z-[120] flex items-center justify-center bg-black/65 p-4"
          onPointerDown={(event) => {
            if (event.target === event.currentTarget) closeSetup();
          }}
        >
          <div class="w-full max-w-lg rounded-lg border border-border bg-surface-overlay p-4 text-text-primary shadow-2xl">
            <div class="flex items-start gap-3">
              <div class="min-w-0 flex-1">
                <h2 id="transcription-model-title" class="text-sm font-semibold">Verified local transcription model</h2>
                <p class="mt-1 text-[11px] leading-relaxed text-text-secondary">
                  RetakeForge does not download models. Choose the exact pinned local Parakeet file, then RetakeForge verifies its size and SHA-256 identity before installation.
                </p>
              </div>
              <button
                ref={dialogInitialFocus}
                type="button"
                onClick={closeSetup}
                aria-label="Close model setup"
                class="flex h-7 w-7 items-center justify-center rounded border border-border text-text-secondary hover:text-text-primary focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent disabled:opacity-40"
              >
                <Icon name="x" size={13} />
              </button>
            </div>

            <div class="mt-3 rounded border border-border bg-surface-inset p-3 text-[11px] leading-relaxed text-text-secondary">
              <p><span class="font-semibold text-text-primary">Model:</span> {attribution()?.modelId ?? "NVIDIA Parakeet-TDT-0.6B-v3"}</p>
              <p><span class="font-semibold text-text-primary">Creator:</span> {attribution()?.creator ?? "NVIDIA"}</p>
              <p><span class="font-semibold text-text-primary">License:</span> {attribution()?.license ?? "CC-BY-4.0"}</p>
              <p><span class="font-semibold text-text-primary">Conversion:</span> {attribution()?.conversionCreator ?? "ggml-org"}</p>
              <p class="mt-1">{attribution()?.modificationStatement ?? "RetakeForge performs a byte-preserving verified local import."}</p>
              <p>{attribution()?.noEndorsementStatement ?? "RetakeForge is not endorsed by NVIDIA or ggml-org."}</p>
              <p class="mt-2 text-[10px]">
                Importing saves model-manifest.json and the full CC BY 4.0 license text (LICENSE-CC-BY-4.0.txt) alongside the installed model.
              </p>
            </div>

            <div class="mt-3 flex flex-wrap items-center gap-2">
              <button
                type="button"
                onClick={() => void chooseLocalModel()}
                disabled={choosingFile() || model().importing}
                class="inline-flex items-center gap-1.5 rounded border border-border bg-surface-inset px-3 py-1.5 text-[11px] font-medium hover:border-accent-border hover:text-accent focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent disabled:opacity-50"
              >
                <Icon name="folder" size={13} /> {choosingFile() ? "Opening picker" : sourcePath() ? "Choose another local file" : "Choose local file"}
              </button>
              <Show when={sourcePath()}>
                <span class="inline-flex items-center gap-1 text-[10px] text-success"><Icon name="check" size={11} /> Local file selected</span>
              </Show>
            </div>

            <label class="mt-3 flex items-start gap-2 text-[11px] leading-relaxed text-text-secondary">
              <input
                type="checkbox"
                checked={attributionConfirmed()}
                onChange={(event) => setAttributionConfirmed(event.currentTarget.checked)}
                disabled={!sourcePath() || model().importing}
                class="mt-0.5 accent-[var(--color-accent)]"
              />
              <span>I confirm the required CC BY 4.0 attribution above and want RetakeForge to verify and import this local file.</span>
            </label>

            <Show when={setupError() ?? model().error?.message}>
              {(message) => <p class="mt-2 text-[11px] text-danger" role="alert">{message()}</p>}
            </Show>
            <Show when={importComplete()}>
              <p class="mt-2 text-[11px] text-success" role="status">The exact pinned model is installed and verified.</p>
            </Show>

            <div class="mt-4 flex items-center justify-end gap-2">
              <button
                type="button"
                onClick={closeSetup}
                class="rounded border border-border px-3 py-1.5 text-[11px] text-text-secondary hover:text-text-primary focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent"
              >
                Close
              </button>
              <button
                type="button"
                onClick={() => void importLocalModel()}
                disabled={!sourcePath() || !attributionConfirmed() || model().importing}
                class="inline-flex items-center gap-1.5 rounded border border-accent-border bg-accent px-3 py-1.5 text-[11px] font-semibold text-accent-contrast hover:bg-accent-hover focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent disabled:cursor-not-allowed disabled:border-border disabled:bg-surface-inset disabled:text-text-secondary disabled:opacity-50"
              >
                <Icon name="upload" size={13} /> {model().importing ? "Verifying local file" : "Verify and import"}
              </button>
            </div>
            <Show when={model().importing}>
              <p class="mt-2 text-right text-[10px] text-text-secondary" aria-live="polite">
                Verifying the exact pinned file locally. No completion estimate is available. You may close this dialog; closing it does not cancel backend verification.
              </p>
            </Show>
          </div>
        </div>
      </Show>
    </section>
  );
}
