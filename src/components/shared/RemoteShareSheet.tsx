import { Show, createEffect, onCleanup } from "solid-js";
import { RemoteShareSettings } from "../settings/RemoteShareSettings";
import type { RemoteSharePort } from "../../ipc/remoteShare";

export interface RemoteShareSheetProps {
  open: boolean;
  onClose: () => void;
  port?: RemoteSharePort;
  initialTakeId?: string;
  initialTrimRevision?: number | null;
}

export function RemoteShareSheet(props: RemoteShareSheetProps) {
  createEffect(() => {
    if (!props.open) return;
    const onKey = (e: KeyboardEvent) => {
      if (document.querySelector("[data-rf-unsaved]")) return; // A question on top has its own keys.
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
        data-rf-remote-share-sheet="true"
        onClick={(e) => {
          if (e.target === e.currentTarget) props.onClose();
        }}
      >
        <section
          role="dialog"
          aria-modal="true"
          aria-label="RetakeForge Remote Sharing"
          class="flex max-h-[86vh] w-full max-w-xl flex-col overflow-hidden rounded-lg border border-border bg-surface text-left text-text-primary shadow-xl"
        >
          <header class="flex items-center justify-between border-b border-border px-4 py-3">
            <div>
              <h2 class="text-sm font-semibold text-text-primary">Remote Sharing</h2>
              <p class="text-xs text-text-secondary">
                Enroll recipient devices with a 6-digit safety code, manage E2EE releases, and inspect the audit chain.
              </p>
            </div>
            <button
              type="button"
              onClick={props.onClose}
              aria-label="Close remote sharing"
              class="rounded px-2 py-1 text-xs text-text-secondary hover:bg-surface-hover hover:text-text-primary"
            >
              Close
            </button>
          </header>
          <div class="overflow-y-auto p-4">
            <RemoteShareSettings
              port={props.port}
              defaultAllowDownload={false}
              initialTakeId={props.initialTakeId}
              initialTrimRevision={props.initialTrimRevision}
            />
          </div>
        </section>
      </div>
    </Show>
  );
}
