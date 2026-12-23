import { invoke } from "@tauri-apps/api/core";
import { For, Show, createResource, createSignal } from "solid-js";
import type { MediaBackendId } from "../../types";

interface BackendStatus {
  id: MediaBackendId;
  compiledIn: boolean;
  available: boolean;
  experimental: boolean;
  reason: string | null;
  transcriptAudio: boolean;
}

const LABELS: Record<MediaBackendId, string> = {
  "ffmpeg-cli": "FFmpeg program (default)",
  "ffmpeg-builtin": "FFmpeg built in",
  artcraft: "ArtCraft",
};

export function MediaBackendSettings(props: {
  selected?: MediaBackendId;
  save: (backend: MediaBackendId) => Promise<void>;
}) {
  const [backends] = createResource(async () => {
    try {
      return await invoke<BackendStatus[]>("media_backend_registry");
    } catch {
      return null;
    }
  });
  const [saving, setSaving] = createSignal(false);
  const [note, setNote] = createSignal("");
  const select = async (backend: BackendStatus) => {
    if (saving() || !props.selected || props.selected === backend.id || !backend.available) return;
    setSaving(true);
    setNote("");
    try {
      await props.save(backend.id);
      setNote("Saved");
    } catch {
      setNote("Could not save the media backend.");
    } finally {
      setSaving(false);
    }
  };

  return (
    <div class="flex flex-col gap-3">
      <p class="text-xs text-text-secondary">
        Choose what RetakeForge uses for MP4 export and thumbnails. If the chosen backend cannot finish a job, RetakeForge tries the FFmpeg program.
      </p>
      <p class="text-xs text-text-secondary">Transcript audio still uses the FFmpeg program to preserve timing evidence.</p>
      <Show when={!backends.loading} fallback={<p role="status" class="text-sm text-text-secondary">Checking available backends…</p>}>
        <Show when={backends()} fallback={<p role="status" class="text-sm text-text-secondary">Could not check available media backends.</p>}>
          {(availableBackends) => (
            <fieldset aria-label="Media backend" class="divide-y divide-border rounded border border-border bg-surface-inset" disabled={saving() || !props.selected}>
              <For each={availableBackends()}>
                {(backend) => (
                  <label class="flex gap-3 px-3 py-2.5">
                    <input
                      type="radio"
                      name="media-backend"
                      class="mt-0.5 self-start accent-accent"
                      disabled={!backend.available}
                      checked={props.selected === backend.id}
                      onClick={(event) => {
                        // The persisted preference owns the selection, even if saving fails.
                        event.preventDefault();
                        void select(backend);
                      }}
                    />
                    <span>
                      <span class={backend.available ? "text-sm text-text-primary" : "text-sm text-text-secondary"}>
                        {LABELS[backend.id]}{backend.experimental ? " (Experimental)" : ""}
                      </span>
                      <Show when={!backend.available && backend.reason}>
                        <span class="block text-xs text-text-secondary">{backend.reason}</span>
                      </Show>
                      <Show when={backend.experimental}>
                        <span class="block text-xs text-text-secondary">The final chapter can end a few tens of milliseconds late. Audio timestamps can differ by less than 1 ms.</span>
                      </Show>
                    </span>
                  </label>
                )}
              </For>
            </fieldset>
          )}
        </Show>
      </Show>
      <Show when={!props.selected}>
        <p role="status" class="text-xs text-text-secondary">Waiting for desktop settings.</p>
      </Show>
      <Show when={note()}><p role="status" class="text-xs text-text-secondary">{note()}</p></Show>
    </div>
  );
}
