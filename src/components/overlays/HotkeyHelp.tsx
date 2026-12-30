import { For, Show, createSignal, onCleanup, onMount } from "solid-js";
import { useCommandRegistry, fmtKeys } from "../../lib/commands";
import { helpShortcutGroups } from "../../lib/creatorUi";
import { globalBindings } from "../../lib/globalKeymap";
import { effectiveKeys } from "../../lib/keymap";
import { eventComboCandidates, isTypingTarget, normalize } from "../../lib/useHotkey";

export const HELP_COMMAND_ID = "app.help";
export const HELP_DEFAULT_KEYS = ["?", "f1"];
export { helpShortcutGroups, type HelpKeyChip, type HelpShortcutEntry } from "../../lib/creatorUi";

/** Match key release against effective help bindings, including numpad and symbol fallbacks. */
export function isHelpRelease(e: KeyboardEvent, keys: readonly string[]): boolean {
  const bound = new Set(keys.map(normalize));
  return eventComboCandidates(e).some((combo) => bound.has(combo));
}

interface HelpEventTarget {
  addEventListener: (type: string, listener: EventListener, options?: boolean | AddEventListenerOptions) => void;
  removeEventListener: (type: string, listener: EventListener, options?: boolean | EventListenerOptions) => void;
}

interface HelpDocumentTarget extends HelpEventTarget {
  querySelector: (selectors: string) => Element | null;
}

/** Install the hold/release lifecycle in a testable form and return its unmount cleanup. */
export function installHelpLifecycle(options: {
  documentTarget: HelpDocumentTarget;
  windowTarget: HelpEventTarget;
  open: () => boolean;
  keys: () => readonly string[];
  close: () => void;
  /** Is Help open because its key is held down? */
  held?: (held: boolean) => void;
}): () => void {
  let heldCode: string | undefined;
  const hold = (code: string | undefined) => {
    heldCode = code;
    options.held?.(code !== undefined);
  };
  const close = () => {
    hold(undefined);
    options.close();
  };
  const onKeyDown = ((event: Event) => {
    const e = event as KeyboardEvent;
    if (options.open() && e.key === "Escape") {
      e.preventDefault();
      close();
      return;
    }
    if (
      !options.open() &&
      !isTypingTarget(e.target) &&
      !options.documentTarget.querySelector("[data-overlay]") &&
      isHelpRelease(e, options.keys())
    ) {
      hold(e.code);
    }
  }) as EventListener;
  const onKeyUp = ((event: Event) => {
    const e = event as KeyboardEvent;
    if (options.open() && ((heldCode && e.code === heldCode) || isHelpRelease(e, options.keys()))) close();
    else if (e.code === heldCode) hold(undefined);
  }) as EventListener;
  const onBlur = (() => {
    if (options.open()) close();
  }) as EventListener;

  options.documentTarget.addEventListener("keydown", onKeyDown, true);
  options.documentTarget.addEventListener("keyup", onKeyUp);
  options.windowTarget.addEventListener("blur", onBlur);
  return () => {
    options.documentTarget.removeEventListener("keydown", onKeyDown, true);
    options.documentTarget.removeEventListener("keyup", onKeyUp);
    options.windowTarget.removeEventListener("blur", onBlur);
    if (options.open()) close();
  };
}

/**
 * Registry-backed shortcut overlay. The command registry owns keydown/open; this component
 * preserves hold-to-show by closing on the effective trigger's release, blur, or unmount.
 */
export function HotkeyHelp(props: {
  open: boolean;
  onClose: () => void;
  onOpenSettings?: (tab: string) => void;
}) {
  const registry = useCommandRegistry();
  const helpKeys = () => effectiveKeys(HELP_COMMAND_ID, HELP_DEFAULT_KEYS);
  const close = () => props.onClose();
  const [held, setHeld] = createSignal(false);
  const jump = (tab: string) => {
    close();
    props.onOpenSettings?.(tab);
  };

  let removeLifecycle: (() => void) | undefined;
  onMount(() => {
    removeLifecycle = installHelpLifecycle({
      documentTarget: document,
      windowTarget: window,
      open: () => props.open,
      keys: helpKeys,
      close,
      held: setHeld,
    });
  });
  onCleanup(() => removeLifecycle?.());

  const grouped = () => helpShortcutGroups(registry?.commands() ?? [], { globals: globalBindings() });
  // From the menu, no key is held that could be released.
  const closeHint = () => {
    const labels = helpKeys().map(fmtKeys);
    if (!held() || !labels.length) return "Esc or click outside to close";
    return `Release ${labels.join(" or ")} to close`;
  };

  return (
    <Show when={props.open}>
      <div
        data-overlay
        class="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-6"
        onClick={close}
      >
        <div
          class="max-h-[80vh] w-full max-w-2xl overflow-y-auto rounded-xl border border-border bg-surface-overlay p-5 shadow-2xl"
          onClick={(e) => e.stopPropagation()}
        >
          <div class="mb-4 flex items-center justify-between">
            <h2 class="text-base font-semibold text-text-primary">Keyboard shortcuts</h2>
            <span class="text-xs text-text-secondary">{closeHint()}</span>
          </div>
          <div class="grid grid-cols-1 gap-5 narrow:grid-cols-2">
            <For each={grouped()}>
              {([group, commands]) => (
                <div>
                  <div class="mb-1.5 flex items-center gap-1.5">
                    <span class="text-xs font-semibold uppercase tracking-wide text-accent">{group}</span>
                    <Show when={commands.some((entry) => entry.command.scope)}>
                      <span
                        title="These keys fire only when this panel has keyboard focus; click the panel to focus it."
                        class="rounded bg-surface-inset px-1 py-px text-[9px] font-medium normal-case tracking-normal text-text-secondary"
                      >
                        when focused
                      </span>
                    </Show>
                  </div>
                  <div class="flex flex-col gap-1">
                    <For each={commands}>
                      {(entry) => (
                        <div class="flex items-center justify-between gap-3 text-sm">
                          <span class="text-text-primary">{entry.command.title}</span>
                          <span class="flex flex-wrap justify-end gap-1">
                            <For each={entry.chips}>
                              {(chip) => (
                                <kbd
                                  title={chip.global ? "Global shortcut (works while another app is focused)" : undefined}
                                  class={
                                    "inline-flex items-center gap-1 rounded border px-1.5 py-0.5 font-mono text-[11px] " +
                                    (chip.global
                                      ? "border-success/40 bg-success/10 text-success"
                                      : "border-border bg-surface-inset text-text-secondary")
                                  }
                                >
                                  <span>{chip.label}</span>
                                  <Show when={chip.global}>
                                    <span class="font-sans text-[9px] font-medium uppercase tracking-wide opacity-80">global</span>
                                  </Show>
                                </kbd>
                              )}
                            </For>
                          </span>
                        </div>
                      )}
                    </For>
                  </div>
                </div>
              )}
            </For>
          </div>
          <Show when={props.onOpenSettings}>
            <div class="mt-4 flex flex-wrap items-center gap-2 border-t border-border pt-3 text-xs">
              <span class="text-text-secondary">Make them yours:</span>
              <button
                onClick={() => jump("hotkeys")}
                class="rounded border border-border bg-surface px-2 py-0.5 text-text-primary hover:border-accent hover:text-accent"
              >
                Hotkeys settings
              </button>
              <button
                onClick={() => jump("overview")}
                class="rounded border border-border bg-surface px-2 py-0.5 text-text-primary hover:border-accent hover:text-accent"
              >
                Action bar settings
              </button>
            </div>
          </Show>
        </div>
      </div>
    </Show>
  );
}
