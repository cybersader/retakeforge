/**
 * SettingsModal: tabbed settings modal replacing the legacy SettingsPanel.
 *
 * Tabs: General, Buffer, Hotkeys, Appearance.
 * Reads from useAppState().appSettings() and saves via invoke("update_settings").
 */

import { createSignal, Show, For, Switch, Match, createEffect } from "solid-js";
import type { JSX } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { useAppState } from "../../context/AppStateProvider";
import { useLayout } from "../../context/LayoutProvider";
import { log } from "../../logger";
import type { AppSettings, LayoutOrientation } from "../../types";

type SettingsTab = "general" | "buffer" | "hotkeys" | "appearance";

interface Props {
  open: boolean;
  onClose: () => void;
}

export function SettingsModal(props: Props): JSX.Element {
  const app = useAppState();
  const layoutCtx = useLayout();

  const [activeTab, setActiveTab] = createSignal<SettingsTab>("general");
  const [saving, setSaving] = createSignal(false);
  const [error, setError] = createSignal("");

  // --- Local editable copies of settings ---
  const [rewindSeconds, setRewindSeconds] = createSignal(10);
  const [autoSave, setAutoSave] = createSignal(true);
  const [autoSaveInterval, setAutoSaveInterval] = createSignal(60);
  const [confirmDiscard, setConfirmDiscard] = createSignal(true);
  const [maxBufferSeconds, setMaxBufferSeconds] = createSignal(30);
  const [showThumbnails, setShowThumbnails] = createSignal(true);
  const [layoutOrientation, setLayoutOrientation] = createSignal("HV");

  // Sync local state when modal opens
  createEffect(() => {
    if (props.open) {
      const s = app.appSettings();
      setRewindSeconds(s.default_rewind_seconds);
      setAutoSaveInterval(s.auto_save_interval_seconds);
      setAutoSave(s.auto_save_interval_seconds > 0);
      setMaxBufferSeconds(s.max_buffer_seconds);
      setShowThumbnails(s.show_thumbnails);
      setLayoutOrientation(s.layout_orientation);
      setError("");
    }
  });

  // --- Save ---
  async function handleSave() {
    setSaving(true);
    setError("");
    try {
      const current = app.appSettings();
      const updated: AppSettings = {
        ...current,
        default_rewind_seconds: rewindSeconds(),
        max_buffer_seconds: maxBufferSeconds(),
        show_thumbnails: showThumbnails(),
        auto_save_interval_seconds: autoSave() ? autoSaveInterval() : 0,
        layout_orientation: layoutOrientation(),
      };
      await invoke<AppSettings>("update_settings", { settings: updated });
      layoutCtx.setOrientation(layoutOrientation() as LayoutOrientation);
      log.info("settings", "saved from modal", {
        rewind: updated.default_rewind_seconds,
        buffer: updated.max_buffer_seconds,
      });
      props.onClose();
    } catch (e) {
      log.error("settings", `save failed: ${e}`);
      setError(`Failed to save: ${e}`);
    } finally {
      setSaving(false);
    }
  }

  function handleBackdropClick(e: MouseEvent) {
    if (e.target === e.currentTarget) {
      props.onClose();
    }
  }

  const tabs: { id: SettingsTab; label: string }[] = [
    { id: "general", label: "General" },
    { id: "buffer", label: "Buffer" },
    { id: "hotkeys", label: "Hotkeys" },
    { id: "appearance", label: "Appearance" },
  ];

  const hotkeys = [
    { action: "Rewind", shortcut: app.appSettings().hotkey_rewind },
    { action: "Add Marker", shortcut: app.appSettings().hotkey_marker },
    { action: "Undo", shortcut: "Ctrl+Z" },
    { action: "Redo", shortcut: "Ctrl+Shift+Z" },
    { action: "Capture Layout", shortcut: "F5" },
    { action: "Balanced Layout", shortcut: "F6" },
    { action: "Curation Layout", shortcut: "F7" },
    { action: "Layout Editor", shortcut: "E" },
    { action: "Rename Segment", shortcut: "F2" },
    { action: "Help Overlay", shortcut: "?" },
  ];

  const orientations: { id: string; label: string; desc: string }[] = [
    { id: "HV", label: "HV", desc: "Horizontal primary, vertical secondary" },
    { id: "VH", label: "VH", desc: "Vertical primary, horizontal secondary" },
    { id: "VV", label: "VV", desc: "Vertical both axes" },
  ];

  return (
    <Show when={props.open}>
      <div
        class="fixed inset-0 z-50 bg-black/50 flex items-center justify-center"
        onClick={handleBackdropClick}
      >
        <div class="bg-surface-raised border border-border rounded-xl shadow-2xl max-w-lg w-full mx-4 flex flex-col max-h-[85vh]">
          {/* Header */}
          <div class="flex items-center justify-between px-5 pt-4 pb-2 shrink-0">
            <h2 class="text-sm font-semibold text-text-primary">Settings</h2>
            <button
              class="w-6 h-6 flex items-center justify-center rounded text-text-secondary hover:text-text-primary hover:bg-surface-inset transition-colors"
              onClick={() => props.onClose()}
            >
              ×
            </button>
          </div>

          {/* Tab bar */}
          <div class="flex gap-0 px-5 border-b border-border shrink-0">
            <For each={tabs}>
              {(tab) => (
                <button
                  class="px-3 py-2 text-xs font-medium border-b-2 transition-colors"
                  classList={{
                    "border-accent text-accent": activeTab() === tab.id,
                    "border-transparent text-text-secondary hover:text-text-primary": activeTab() !== tab.id,
                  }}
                  onClick={() => setActiveTab(tab.id)}
                >
                  {tab.label}
                </button>
              )}
            </For>
          </div>

          {/* Tab content */}
          <div class="flex-1 overflow-y-auto px-5 py-4">
            <Switch>
              {/* ============ General ============ */}
              <Match when={activeTab() === "general"}>
                <div class="space-y-5">
                  {/* Rewind duration */}
                  <div>
                    <label class="block text-xs text-text-secondary mb-1.5">
                      Default rewind duration
                    </label>
                    <div class="flex items-center gap-3">
                      <input
                        type="range"
                        min="1"
                        max="30"
                        step="1"
                        value={rewindSeconds()}
                        onInput={(e) => setRewindSeconds(Number(e.currentTarget.value))}
                        class="flex-1 accent-accent"
                      />
                      <span class="text-xs text-text-primary w-8 text-right tabular-nums">
                        {rewindSeconds()}s
                      </span>
                    </div>
                  </div>

                  {/* Auto-save */}
                  <div>
                    <label class="flex items-center gap-2 cursor-pointer mb-2">
                      <input
                        type="checkbox"
                        checked={autoSave()}
                        onChange={(e) => setAutoSave(e.currentTarget.checked)}
                        class="accent-accent"
                      />
                      <span class="text-xs text-text-primary">Auto-save session</span>
                    </label>
                    <Show when={autoSave()}>
                      <div class="flex items-center gap-3 ml-5">
                        <label class="text-xs text-text-secondary shrink-0">Every</label>
                        <input
                          type="range"
                          min="15"
                          max="300"
                          step="15"
                          value={autoSaveInterval()}
                          onInput={(e) => setAutoSaveInterval(Number(e.currentTarget.value))}
                          class="flex-1 accent-accent"
                        />
                        <span class="text-xs text-text-primary w-10 text-right tabular-nums">
                          {autoSaveInterval()}s
                        </span>
                      </div>
                    </Show>
                  </div>

                  {/* Confirm before discard */}
                  <label class="flex items-center gap-2 cursor-pointer">
                    <input
                      type="checkbox"
                      checked={confirmDiscard()}
                      onChange={(e) => setConfirmDiscard(e.currentTarget.checked)}
                      class="accent-accent"
                    />
                    <span class="text-xs text-text-primary">Confirm before discarding segments</span>
                  </label>
                </div>
              </Match>

              {/* ============ Buffer ============ */}
              <Match when={activeTab() === "buffer"}>
                <div class="space-y-5">
                  {/* Max buffer duration */}
                  <div>
                    <label class="block text-xs text-text-secondary mb-1.5">
                      Max buffer duration
                    </label>
                    <div class="flex items-center gap-3">
                      <input
                        type="range"
                        min="10"
                        max="120"
                        step="5"
                        value={maxBufferSeconds()}
                        onInput={(e) => setMaxBufferSeconds(Number(e.currentTarget.value))}
                        class="flex-1 accent-accent"
                      />
                      <span class="text-xs text-text-primary w-10 text-right tabular-nums">
                        {maxBufferSeconds()}s
                      </span>
                    </div>
                    <p class="text-[10px] text-text-secondary mt-1">
                      Approximately {Math.round(maxBufferSeconds() * 1)} MB at 8 Mbps
                    </p>
                  </div>

                  {/* Show thumbnails */}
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
              </Match>

              {/* ============ Hotkeys ============ */}
              <Match when={activeTab() === "hotkeys"}>
                <div class="space-y-3">
                  <p class="text-[10px] text-text-secondary">
                    Hotkey customization coming soon. Current shortcuts:
                  </p>
                  <div class="grid grid-cols-[1fr_auto] gap-x-6 gap-y-1.5">
                    <For each={hotkeys}>
                      {(hk) => (
                        <>
                          <span class="text-xs text-text-primary">{hk.action}</span>
                          <span class="text-xs text-text-secondary font-mono bg-surface-inset px-2 py-0.5 rounded text-right">
                            {hk.shortcut}
                          </span>
                        </>
                      )}
                    </For>
                  </div>
                </div>
              </Match>

              {/* ============ Appearance ============ */}
              <Match when={activeTab() === "appearance"}>
                <div class="space-y-5">
                  {/* Layout orientation */}
                  <div>
                    <label class="block text-xs text-text-secondary mb-1.5">
                      Layout orientation
                    </label>
                    <div class="flex gap-2">
                      <For each={orientations}>
                        {(o) => (
                          <button
                            class="px-3 py-2 rounded-lg border text-left flex-1 transition-colors"
                            classList={{
                              "border-accent bg-accent/10": layoutOrientation() === o.id,
                              "border-border bg-surface-inset hover:border-accent/50": layoutOrientation() !== o.id,
                            }}
                            onClick={() => setLayoutOrientation(o.id)}
                          >
                            <div class="text-xs font-medium text-text-primary">{o.label}</div>
                            <div class="text-[10px] text-text-secondary mt-0.5">{o.desc}</div>
                          </button>
                        )}
                      </For>
                    </div>
                  </div>

                  {/* Theme info */}
                  <div class="bg-surface-inset rounded-lg p-3 text-xs text-text-secondary">
                    Theme follows your system preference (dark/light). Custom themes coming in a future update.
                  </div>
                </div>
              </Match>
            </Switch>
          </div>

          {/* Error */}
          <Show when={error()}>
            <div class="px-5 pb-2">
              <p class="text-xs text-danger">{error()}</p>
            </div>
          </Show>

          {/* Footer */}
          <div class="flex gap-2 justify-end px-5 py-3 border-t border-border shrink-0">
            <button
              class="px-3 py-1.5 text-xs font-medium rounded-md bg-surface-inset text-text-primary border border-border hover:bg-border transition-colors"
              onClick={() => props.onClose()}
            >
              Cancel
            </button>
            <button
              class="px-4 py-1.5 text-xs font-medium rounded-md bg-accent text-accent-contrast hover:bg-accent-hover disabled:opacity-40 disabled:cursor-not-allowed transition-colors"
              disabled={saving()}
              onClick={handleSave}
            >
              {saving() ? "Saving..." : "Save"}
            </button>
          </div>
        </div>
      </div>
    </Show>
  );
}
