import { createSignal, createEffect, onCleanup, Show } from "solid-js";
import { useModuleLabels } from "../../lib/commands";

/**
 * ModuleHoverName complements the ModuleName badges when the module-labels overlay is on:
 * hovering any element with `data-rf-name="..."` displays a floating label at the cursor
 * for fine-grained parts without cluttering the UI with persistent badges.
 *
 * Mount once at the app shell. Walks up to the nearest `[data-rf-name]` ancestor.
 */
export function ModuleHoverName() {
  const labels = useModuleLabels();
  const [info, setInfo] = createSignal<{ x: number; y: number; name: string } | null>(null);

  createEffect(() => {
    if (!labels.on()) {
      setInfo(null);
      return;
    }
    const onMove = (e: MouseEvent) => {
      const el = (e.target as HTMLElement | null)?.closest?.("[data-rf-name]");
      const name = el?.getAttribute("data-rf-name");
      setInfo(name ? { x: e.clientX, y: e.clientY, name } : null);
    };
    document.addEventListener("mousemove", onMove);
    onCleanup(() => document.removeEventListener("mousemove", onMove));
  });

  return (
    <Show when={info()}>
      {(i) => (
        <div
          class="pointer-events-none fixed z-[60] rounded bg-accent px-1.5 py-0.5 text-[10px] font-semibold tracking-wide text-white shadow-lg"
          style={{ left: `${i().x + 12}px`, top: `${i().y + 14}px` }}
        >
          {i().name}
        </div>
      )}
    </Show>
  );
}
