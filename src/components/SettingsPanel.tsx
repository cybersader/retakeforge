import { createSignal, Show } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { log } from "../logger";
import type { AppSettings } from "../types";

// Re-export for backward compat
export type { AppSettings };

interface Props {
  settings: AppSettings;
  onClose: () => void;
  onSave: (settings: AppSettings) => void;
}

export function SettingsPanel(props: Props) {
  const [rewindSeconds, setRewindSeconds] = createSignal(props.settings.default_rewind_seconds);
  const [bufferSeconds, setBufferSeconds] = createSignal(props.settings.max_buffer_seconds);
  const [showThumbnails, setShowThumbnails] = createSignal(props.settings.show_thumbnails);
  const [saving, setSaving] = createSignal(false);
  const [error, setError] = createSignal("");

  async function handleSave() {
    setSaving(true);
    setError("");
    try {
      const updated: AppSettings = {
        ...props.settings, // Preserve fields not shown in this panel
        default_rewind_seconds: rewindSeconds(),
        max_buffer_seconds: bufferSeconds(),
        show_thumbnails: showThumbnails(),
      };
      const result = await invoke<AppSettings>("update_settings", { settings: updated });
      log.info("settings", "saved", { rewind: result.default_rewind_seconds, buffer: result.max_buffer_seconds });
      props.onSave(result);
    } catch (e) {
      log.error("settings", `save failed: ${e}`);
      setError(`Failed to save: ${e}`);
    } finally {
      setSaving(false);
    }
  }

  return (
    <div class="fixed inset-0 bg-black/50 flex items-center justify-center z-50" onClick={() => props.onClose()}>
      <div
        class="bg-surface-raised border border-border rounded-lg shadow-xl w-80 max-w-[90vw] p-5"
        onClick={(e) => e.stopPropagation()}
      >
        <h2 class="text-sm font-semibold text-text-primary mb-4">Settings</h2>

        {/* Default Rewind Duration */}
        <div class="mb-4">
          <label class="block text-xs text-text-secondary mb-1">
            Default rewind duration
          </label>
          <div class="flex items-center gap-2">
            <input
              type="range"
              min="1"
              max="30"
              step="1"
              value={rewindSeconds()}
              onInput={(e) => setRewindSeconds(Number(e.currentTarget.value))}
              class="flex-1 accent-accent"
            />
            <span class="text-xs text-text-primary w-8 text-right">{rewindSeconds()}s</span>
          </div>
        </div>

        {/* Max Buffer Duration */}
        <div class="mb-4">
          <label class="block text-xs text-text-secondary mb-1">
            Max buffer duration
          </label>
          <div class="flex items-center gap-2">
            <input
              type="range"
              min="10"
              max="120"
              step="5"
              value={bufferSeconds()}
              onInput={(e) => setBufferSeconds(Number(e.currentTarget.value))}
              class="flex-1 accent-accent"
            />
            <span class="text-xs text-text-primary w-10 text-right">{bufferSeconds()}s</span>
          </div>
        </div>

        {/* Show Thumbnails */}
        <div class="mb-4">
          <label class="flex items-center gap-2 cursor-pointer">
            <input
              type="checkbox"
              checked={showThumbnails()}
              onChange={(e) => setShowThumbnails(e.currentTarget.checked)}
              class="accent-accent"
            />
            <span class="text-xs text-text-primary">Show thumbnails on timeline</span>
          </label>
        </div>

        {/* Hotkey display (read-only for now) */}
        <div class="mb-4 border-t border-border pt-3">
          <p class="text-xs text-text-secondary mb-2">Keyboard shortcuts</p>
          <div class="grid grid-cols-2 gap-1 text-xs">
            <span class="text-text-secondary">Rewind</span>
            <span class="text-text-primary text-right">{props.settings.hotkey_rewind}</span>
            <span class="text-text-secondary">Set marker</span>
            <span class="text-text-primary text-right">{props.settings.hotkey_marker}</span>
            <span class="text-text-secondary">Undo</span>
            <span class="text-text-primary text-right">Ctrl+Z</span>
            <span class="text-text-secondary">Redo</span>
            <span class="text-text-primary text-right">Ctrl+Shift+Z</span>
          </div>
        </div>

        {/* Error message */}
        <Show when={error()}>
          <p class="text-xs text-danger mb-2">{error()}</p>
        </Show>

        {/* Buttons */}
        <div class="flex gap-2 justify-end">
          <button
            class="px-3 py-1.5 text-xs font-medium rounded-md bg-surface-inset text-text-primary border border-border hover:bg-border transition-colors duration-150"
            onClick={() => props.onClose()}
          >
            Cancel
          </button>
          <button
            class="px-3 py-1.5 text-xs font-medium rounded-md bg-accent text-accent-contrast hover:bg-accent-hover disabled:opacity-40 transition-colors duration-150"
            disabled={saving()}
            onClick={handleSave}
          >
            {saving() ? "Saving..." : "Save"}
          </button>
        </div>
      </div>
    </div>
  );
}
