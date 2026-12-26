import { Show, createEffect, onCleanup } from "solid-js";
import { UpdateSettings } from "../settings/UpdateSettings";
import type { UpdaterPort } from "../../ipc/updater";

export interface UpdateSheetProps {
  open: boolean;
  onClose: () => void;
  port?: UpdaterPort;
}

export function UpdateSheet(props: UpdateSheetProps) {
  createEffect(() => {
    if (!props.open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        props.onClose();
      }
    };
    window.addEventListener("keydown", onKey, true);
    onCleanup(() => window.removeEventListener("keydown", onKey, true));
  });

  return (
    <Show when={props.open}>
      <div
        class="fixed inset-0 z-50 grid place-items-center bg-surface-scrim p-4"
        data-overlay="true"
        data-rf-update-sheet="true"
        onClick={(e) => {
          if (e.target === e.currentTarget) props.onClose();
        }}
      >
        <section
          role="dialog"
          aria-modal="true"
          aria-label="RetakeForge Updates"
          class="flex max-h-[86vh] w-full max-w-xl flex-col overflow-hidden rounded-lg border border-border bg-surface text-left text-text-primary shadow-xl"
        >
          <header class="flex items-center justify-between border-b border-border px-4 py-3">
            <div>
              <h2 class="text-sm font-semibold text-text-primary">Updates</h2>
              <p class="text-xs text-text-secondary">
                RetakeForge never updates by itself. You choose when to check, download and install.
              </p>
            </div>
            <button
              type="button"
              onClick={props.onClose}
              aria-label="Close updates"
              class="rounded px-2 py-1 text-xs text-text-secondary hover:bg-surface-hover hover:text-text-primary"
            >
              Close
            </button>
          </header>
          <div class="overflow-y-auto p-4">
            <UpdateSettings port={props.port} />
          </div>
        </section>
      </div>
    </Show>
  );
}
