import { createEffect, For, onCleanup, Show } from "solid-js";

export interface UnsavedChoice {
  label: string;
  onChoose: () => void;
  disabled?: () => boolean;
  /** Has the focus first. Pick the answer that cannot lose anything. */
  safe?: boolean;
  main?: boolean;
}

/** One question about work that is not saved. Escape and Back give the answer that changes nothing. */
export function UnsavedDialog(props: {
  title: string;
  text: string;
  problem?: string;
  /** Read once. */
  choices: readonly UnsavedChoice[];
  onEscape: () => void;
}) {
  let dialog!: HTMLDialogElement;
  const focusSafe = () => dialog.querySelector<HTMLElement>("[data-safe]")?.focus();
  // The button that failed was switched off meanwhile, so the keyboard needs a place again.
  createEffect(() => { if (props.problem) focusSafe(); });
  const before = document.activeElement as HTMLElement | null;
  onCleanup(() => queueMicrotask(() => { if (before?.isConnected) before.focus(); }));
  return (
    <dialog
      ref={element => {
        dialog = element;
        queueMicrotask(() => {
          if (!element.isConnected) return;
          element.showModal();
          focusSafe();
        });
      }}
      data-overlay="true"
      data-rf-unsaved="true"
      aria-labelledby="rf-unsaved-title"
      aria-describedby="rf-unsaved-text"
      onCancel={event => { event.preventDefault(); props.onEscape(); }}
      // The page behind has its own keys, for example Escape to close a note.
      on:keydown={event => {
        event.stopPropagation();
        if (event.key !== "Escape") return;
        event.preventDefault();
        props.onEscape();
      }}
      class="m-auto w-[min(480px,92vw)] rounded-xl border border-hairline-strong bg-surface-raised p-5 text-left text-text-primary shadow-2xl backdrop:bg-media-scrim"
    >
      <h2 id="rf-unsaved-title" class="text-base font-semibold">{props.title}</h2>
      <p id="rf-unsaved-text" class="mt-2 text-sm text-text-secondary">{props.text}</p>
      <Show when={props.problem}>
        <p role="alert" class="mt-3 rounded-lg border border-danger/40 bg-surface-subtle p-2.5 text-sm text-danger">
          {props.problem}
        </p>
      </Show>
      <div class="mt-5 flex flex-wrap justify-end gap-2">
        <For each={props.choices}>
          {choice => (
            <button
              type="button"
              disabled={choice.disabled?.()}
              data-safe={choice.safe ? "" : undefined}
              onClick={() => choice.onChoose()}
              class={`inline-flex h-9 items-center rounded-lg px-3 text-sm font-medium disabled:opacity-40 ${
                choice.main
                  ? "bg-accent text-accent-contrast hover:bg-accent-hover"
                  : "border border-hairline-strong bg-surface-subtle text-text-primary hover:bg-surface-hover"
              }`}
            >
              {choice.label}
            </button>
          )}
        </For>
      </div>
    </dialog>
  );
}
