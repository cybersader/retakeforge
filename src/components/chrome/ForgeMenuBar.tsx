import { createSignal, createEffect, onCleanup, For, Show } from "solid-js";
import { theme, setTheme } from "../../lib/theme";
import {
  dispatchCommandById,
  fmtKeys,
  useCommandRegistry,
  useModuleLabels,
} from "../../lib/commands";
import { buildForgeMenus } from "../../lib/creatorUi";
import { Icon } from "../shared/Icon";

export { buildForgeMenus, type MenuItem, type MenuSection } from "../../lib/creatorUi";

export function ForgeMenuBar(props: {
  onHome?: () => void;
  undoBlocked?: boolean;
  undoReason?: string;
  inExportPrep?: boolean;
}) {
  const [open, setOpen] = createSignal<string | null>(null);
  const labels = useModuleLabels();
  const registry = useCommandRegistry();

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

  const dispatch = (id: string) => {
    void dispatchCommandById(registry?.commands() ?? [], id, { source: "ui" });
  };

  const MENUS = () =>
    buildForgeMenus({
      commands: registry?.commands() ?? [],
      dispatch,
      onHome: props.onHome,
      undoBlocked: props.undoBlocked,
      undoReason: props.undoReason,
      inExportPrep: props.inExportPrep,
      moduleLabelsOn: labels.on(),
      toggleModuleLabels: () => labels.toggle(),
      currentTheme: theme(),
      setTheme,
    });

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
                        aria-disabled={it.disabled || it.softDisabled}
                        title={it.title}
                        onClick={() => {
                          if (it.disabled) return;
                          it.run?.();
                          setOpen(null);
                        }}
                        class={
                          "flex w-full items-center gap-3 px-3 py-1.5 text-left text-xs " +
                          (it.disabled
                            ? "cursor-default text-text-secondary/40"
                            : it.softDisabled
                              ? "cursor-not-allowed text-text-secondary/50 hover:bg-surface-inset"
                              : "text-text-primary hover:bg-surface-inset")
                        }
                      >
                        <span class="inline-flex w-3 items-center justify-center text-accent">
                          <Show when={it.checked}>
                            <Icon name="check" size={11} />
                          </Show>
                        </span>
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
