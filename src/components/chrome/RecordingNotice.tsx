import { createEffect, createMemo, createSignal, onCleanup, Show } from "solid-js";
import { hasTauri } from "../../lib/globalKeymap";
import { LOW_SPACE_SECONDS, missingMessage, saveFailed, spaceMessage, stopMessage } from "../../lib/recordingState";
import { AUTOSAVE_FAILED_BANNER, sanitizeLogError } from "../../lib/failureMessages";
import { useStreamStats } from "../../lib/useStreamStats";
import { useProject } from "../../state/projectStore";
import { log } from "../../logger";
import { Icon } from "../shared/Icon";

/** How long the hint about the space stays. It comes once per recording. */
const SPACE_HINT_MS = 15_000;

/**
 * The one place that says that recording stopped by itself, in every mode of the app. It is read
 * from the backend, so it is also there after a reload, and it stays until the person starts
 * again, opens another project or closes it.
 */
export function RecordingNotice() {
  const stats = useStreamStats();
  const [closed, setClosed] = createSignal<number>();
  // The number is what the message hangs on: a second press gets a second message, also with the same words.
  const failed = createMemo(
    () => {
      const stop = stats().recording_stop;
      return stop && saveFailed(stop) && (stop.id ?? 0) !== closed() ? { id: stop.id ?? 0, text: stopMessage(stop) } : undefined;
    },
    undefined,
    { equals: (a, b) => a?.id === b?.id && a?.text === b?.text },
  );
  const close = async () => {
    setClosed(failed()?.id);
    if (!hasTauri()) return;
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      await invoke("recording_stop_dismiss");
    } catch (error) {
      log.warn("action", "Recording notice dismissal not persisted", {
        command: "recording_stop_dismiss",
        error: sanitizeLogError(error),
      });
    }
  };

  const [space, setSpace] = createSignal<string>();
  let warned = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  createEffect(() => {
    const left = stats().recording_space_left_s;
    if (left == null) {
      warned = false;
      setSpace(undefined);
    } else if (left < LOW_SPACE_SECONDS && !warned) {
      warned = true;
      setSpace(spaceMessage(left));
      clearTimeout(timer);
      timer = setTimeout(() => setSpace(undefined), SPACE_HINT_MS);
    }
  });
  onCleanup(() => clearTimeout(timer));

  // Autosave failure notice: stays until dismissed or autosave recovers, never flashes on polls.
  const [autosaveDismissed, setAutosaveDismissed] = createSignal(false);
  createEffect(() => {
    if (!stats().autosave_failed) setAutosaveDismissed(false);
  });
  const showAutosaveFailed = () => Boolean(stats().autosave_failed) && !autosaveDismissed();

  // Once per project, until the person has read it.
  const project = useProject();
  const [read, setRead] = createSignal<number>();
  const missing = () => {
    const takes = stats().takes_missing_footage ?? 0;
    return takes > 0 && read() !== project.project.id ? missingMessage(takes) : undefined;
  };

  return (
    <>
      <Show when={failed()} keyed>
        {(stop) => (
        <div data-rf-name="Recording stopped" role="alert" class="flex shrink-0 items-center gap-2 border-b border-danger/40 bg-danger/15 px-3 py-1.5 text-xs">
          <Icon name="alert" size={13} class="shrink-0 text-danger" />
          <span class="min-w-0 flex-1 text-text-primary">{stop.text}</span>
          <button
            onClick={() => void close()}
            title="Dismiss"
            aria-label="Dismiss"
            class="flex shrink-0 items-center justify-center rounded p-1 text-text-secondary hover:bg-surface-inset hover:text-text-primary"
          >
            <Icon name="x" size={13} />
          </button>
        </div>
        )}
      </Show>
      <Show when={showAutosaveFailed()}>
        <div data-rf-name="Autosave failed" role="alert" class="flex shrink-0 items-center gap-2 border-b border-warn/40 bg-warn/15 px-3 py-1 text-xs">
          <Icon name="alert" size={13} class="shrink-0 text-warn" />
          <span class="min-w-0 flex-1 text-text-primary">{AUTOSAVE_FAILED_BANNER}</span>
          <button
            onClick={() => setAutosaveDismissed(true)}
            title="Dismiss"
            aria-label="Dismiss"
            class="flex shrink-0 items-center justify-center rounded p-1 text-text-secondary hover:bg-surface-inset hover:text-text-primary"
          >
            <Icon name="x" size={13} />
          </button>
        </div>
      </Show>
      <Show when={missing()}>
        <div data-rf-name="Missing footage" role="status" class="flex shrink-0 items-center gap-2 border-b border-warn/40 bg-warn/15 px-3 py-1 text-xs">
          <Icon name="alert" size={13} class="shrink-0 text-warn" />
          <span class="min-w-0 flex-1 text-text-primary">{missing()}</span>
          <button
            onClick={() => setRead(project.project.id)}
            title="Dismiss"
            aria-label="Dismiss"
            class="flex shrink-0 items-center justify-center rounded p-1 text-text-secondary hover:bg-surface-inset hover:text-text-primary"
          >
            <Icon name="x" size={13} />
          </button>
        </div>
      </Show>
      <Show when={space()}>
        <div data-rf-name="Low disk space" role="status" class="flex shrink-0 items-center gap-2 border-b border-warn/40 bg-warn/15 px-3 py-1 text-xs">
          <Icon name="alert" size={13} class="shrink-0 text-warn" />
          <span class="min-w-0 flex-1 text-text-primary">{space()}</span>
        </div>
      </Show>
    </>
  );
}
