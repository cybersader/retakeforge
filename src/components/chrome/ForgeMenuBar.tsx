import { createSignal, createEffect, onCleanup, For, Show } from "solid-js";
import { theme, setTheme } from "../../lib/theme";
import { useModuleLabels, fmtKeys } from "../../lib/commands";
import { effectiveKeys } from "../../lib/keymap";

/**
 * ForgeMenuBar provides the File, Edit, View, and Help menus for the app shell.
 * Settings lives under Edit, the module-names overlay and theme live under View,
 * and keyboard shortcuts live under Help.
 *
 * Click a menu to open; while one is open, hovering a sibling switches to it. Click
 * outside or press Esc to close. Items show a checkmark for toggles and platform shortcuts.
 */
type MenuItem =
  | { kind: "divider" }
  | { kind: "item"; label: string; shortcut?: string; run?: () => void; disabled?: boolean; checked?: boolean };

export function ForgeMenuBar(props: {
  onSettings: () => void;
  onShortcuts: () => void;
  onReportIssue?: () => void;
  onHome?: () => void;
}) {
  const [open, setOpen] = createSignal<string | null>(null);
  const labels = useModuleLabels();

  // close on outside-click / Esc (only while a menu is open)
  createEffect(() => {
    if (!open()) return;
    const onDoc = () => setOpen(null);
    const onEsc = (e: KeyboardEvent) => { if (e.key === "Escape") setOpen(null); };
    document.addEventListener("click", onDoc);
    document.addEventListener("keydown", onEsc);
    onCleanup(() => {
      document.removeEventListener("click", onDoc);
      document.removeEventListener("keydown", onEsc);
    });
  });

  const MENUS = (): Array<{ name: string; items: MenuItem[] }> => [
    {
      name: "File",
      items: [
        // Return to the project picker from File in addition to clicking the brand mark.
        { kind: "item", label: "Back to projects", run: () => props.onHome?.() },
        { kind: "divider" },
        { kind: "item", label: "New Project", disabled: true },
        { kind: "item", label: "Export…", disabled: true },
      ],
    },
    {
      name: "Edit",
      items: [
        { kind: "item", label: "Undo", shortcut: "mod+z", disabled: true },
        { kind: "item", label: "Redo", shortcut: "mod+shift+z", disabled: true },
        { kind: "divider" },
        { kind: "item", label: "Settings…", shortcut: "mod+,", run: () => props.onSettings() },
      ],
    },
    {
      name: "View",
      items: [
        { kind: "item", label: "Module names", shortcut: effectiveKeys("view.module-labels.toggle", [])[0], checked: labels.on(), run: () => labels.toggle() },
        { kind: "divider" },
        { kind: "item", label: "Theme: Dark", checked: theme() === "dark", run: () => setTheme("dark") },
        { kind: "item", label: "Theme: Light", checked: theme() === "light", run: () => setTheme("light") },
        { kind: "item", label: "Theme: System", checked: theme() === "system", run: () => setTheme("system") },
        { kind: "divider" },
        { kind: "item", label: "Appearance settings…", run: () => props.onSettings() },
      ],
    },
    {
      name: "Help",
      items: [
        { kind: "item", label: "Keyboard shortcuts", shortcut: effectiveKeys("app.help", ["?", "f1"])[0], run: () => props.onShortcuts() },
        { kind: "item", label: "Report issue (last 60s)...", shortcut: "mod+shift+i", run: () => props.onReportIssue?.() },
        { kind: "divider" },
        { kind: "item", label: "About RetakeForge", disabled: true },
      ],
    },
  ];

  return (
    <nav class="flex items-center" onClick={(e) => e.stopPropagation()}>
      <For each={MENUS()}>
        {(m) => (
          <div class="relative">
            <button
              onClick={() => setOpen(open() === m.name ? null : m.name)}
              onMouseEnter={() => open() && setOpen(m.name)}
              class={
                "rounded px-1.5 py-1 text-xs standard:px-2 " +
                (open() === m.name
                  ? "bg-surface-inset text-text-primary"
                  : "text-text-secondary hover:bg-surface-inset hover:text-text-primary")
              }
            >
              {m.name}
            </button>
            <Show when={open() === m.name}>
              <div class="absolute left-0 top-full z-[100] mt-0.5 min-w-[210px] rounded-md border border-border bg-surface-raised py-1 shadow-xl">
                <For each={m.items}>
                  {(it) =>
                    it.kind === "divider" ? (
                      <div class="my-1 h-px bg-border" />
                    ) : (
                      <button
                        disabled={it.disabled}
                        onClick={() => {
                          if (it.disabled) return;
                          it.run?.();
                          setOpen(null);
                        }}
                        class={
                          "flex w-full items-center gap-3 px-3 py-1.5 text-left text-xs " +
                          (it.disabled ? "cursor-default text-text-secondary/40" : "text-text-primary hover:bg-surface-inset")
                        }
                      >
                        <span class="w-3 text-accent">{it.checked ? "✓" : ""}</span>
                        <span class="flex-1">{it.label}</span>
                        <Show when={it.shortcut}>
                          <span class="font-mono text-[10px] text-text-secondary">{fmtKeys(it.shortcut!)}</span>
                        </Show>
                      </button>
                    )
                  }
                </For>
              </div>
            </Show>
          </div>
        )}
      </For>
    </nav>
  );
}
