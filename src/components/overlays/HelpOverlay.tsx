/**
 * HelpOverlay: hold ? or F1 to show a keyboard shortcut reference card.
 *
 * Renders a centered panel with active hotkeys and dismisses on key release.
 */

import { createSignal, Show, For, onMount, onCleanup } from "solid-js";
import type { JSX } from "solid-js";

interface ShortcutEntry {
  shortcut: string;
  label: string;
}

const SHORTCUTS: ShortcutEntry[] = [
  { shortcut: "Ctrl+Shift+R", label: "Rewind" },
  { shortcut: "Ctrl+Shift+M", label: "Add Marker" },
  { shortcut: "Ctrl+Z", label: "Undo" },
  { shortcut: "Ctrl+Shift+Z", label: "Redo" },
  { shortcut: "F5", label: "Capture Layout" },
  { shortcut: "F6", label: "Balanced Layout" },
  { shortcut: "F7", label: "Curation Layout" },
  { shortcut: "E", label: "Layout Editor" },
  { shortcut: "F2", label: "Rename Segment" },
  { shortcut: "Ctrl+E", label: "Quick Export" },
  { shortcut: "Ctrl+,", label: "Settings" },
  { shortcut: "?", label: "This Help" },
];

export function HelpOverlay(): JSX.Element {
  const [active, setActive] = createSignal(false);

  function handleKeyDown(e: KeyboardEvent) {
    // Ignore if typing in an input/textarea
    const tag = (e.target as HTMLElement).tagName;
    if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return;

    if (e.key === "?" || e.key === "F1") {
      e.preventDefault();
      setActive(true);
    }
  }

  function handleKeyUp(e: KeyboardEvent) {
    if (e.key === "?" || e.key === "F1") {
      setActive(false);
    }
  }

  onMount(() => {
    document.addEventListener("keydown", handleKeyDown);
    document.addEventListener("keyup", handleKeyUp);
  });

  onCleanup(() => {
    document.removeEventListener("keydown", handleKeyDown);
    document.removeEventListener("keyup", handleKeyUp);
  });

  return (
    <Show when={active()}>
      <div class="fixed inset-0 z-[200] bg-black/60 flex items-center justify-center backdrop-blur-sm">
        <div class="bg-surface-raised border border-border rounded-xl shadow-2xl w-80 max-w-[90vw] p-5">
          <h3 class="text-sm font-semibold text-text-primary text-center mb-4">
            Keyboard Shortcuts
          </h3>

          <div class="grid grid-cols-[auto_1fr] gap-x-4 gap-y-2">
            <For each={SHORTCUTS}>
              {(entry) => (
                <>
                  <span class="text-xs font-mono bg-surface-inset text-text-primary px-2 py-0.5 rounded text-right whitespace-nowrap">
                    {entry.shortcut}
                  </span>
                  <span class="text-xs text-text-secondary py-0.5">
                    {entry.label}
                  </span>
                </>
              )}
            </For>
          </div>

          <p class="text-[10px] text-text-secondary text-center mt-4">
            Release ? to dismiss
          </p>
        </div>
      </div>
    </Show>
  );
}
