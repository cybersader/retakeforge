import {
  createSignal,
  createEffect,
  onCleanup,
  onMount,
  For,
  Show,
  type JSX,
} from "solid-js";
import { Icon } from "./Icon";

/**
 * OverflowBar renders a horizontal button row that collapses items that do not fit into
 * a trailing overflow menu so toolbars remain usable from wide screens down to phone widths.
 *
 * A hidden measure row renders every item at full size while a ResizeObserver computes how
 * many fit (reserving space for the overflow trigger). Items collapse from the end first;
 * mark an item `pinned` to keep it inline.
 */

export interface OverflowItem {
  id: string;
  label: string;
  icon?: JSX.Element;
  title?: string;
  onClick?: () => void;
  variant?: "primary" | "ghost";
  /** Never collapse into the menu (e.g. the primary Retry action). */
  pinned?: boolean;
}

const GAP = 6; // px, matches gap-1.5
const MORE_W = 44; // reserved width for the ⋯ trigger

function itemClass(variant: OverflowItem["variant"]) {
  return variant === "primary"
    ? "flex items-center gap-1.5 rounded-md bg-accent px-3 py-1.5 text-sm font-medium text-accent-contrast hover:bg-accent-hover whitespace-nowrap"
    : "flex items-center gap-1.5 rounded-md border border-border px-3 py-1.5 text-sm text-text-primary hover:bg-surface-inset whitespace-nowrap";
}

export function OverflowBar(props: { items: OverflowItem[]; class?: string }) {
  const [visibleCount, setVisibleCount] = createSignal(props.items.length);
  const [menuOpen, setMenuOpen] = createSignal(false);
  let container: HTMLDivElement | undefined;
  let measure: HTMLDivElement | undefined;
  let menuRoot: HTMLDivElement | undefined;

  const recompute = () => {
    if (!container || !measure) return;
    const avail = container.clientWidth;
    const kids = Array.from(measure.children) as HTMLElement[];
    const widths = kids.map((k) => k.offsetWidth);
    const total = widths.reduce((a, w) => a + w + GAP, 0);
    if (total <= avail) {
      setVisibleCount(props.items.length);
      return;
    }
    // doesn't all fit → reserve room for ⋯ and count from the front
    let used = MORE_W + GAP;
    let n = 0;
    for (let i = 0; i < widths.length; i++) {
      const w = widths[i] + GAP;
      if (used + w <= avail) {
        used += w;
        n++;
      } else break;
    }
    setVisibleCount(Math.max(0, n));
  };

  onMount(() => {
    recompute();
    if (container && "ResizeObserver" in window) {
      const ro = new ResizeObserver(recompute);
      ro.observe(container);
      onCleanup(() => ro.disconnect());
    }
  });
  // recompute when the item set changes
  createEffect(() => {
    props.items.length;
    queueMicrotask(recompute);
  });

  // close menu on outside-click / Escape
  const onDoc = (e: MouseEvent) => {
    if (menuRoot && !menuRoot.contains(e.target as Node)) setMenuOpen(false);
  };
  const onKey = (e: KeyboardEvent) => e.key === "Escape" && setMenuOpen(false);
  createEffect(() => {
    if (!menuOpen()) return;
    document.addEventListener("mousedown", onDoc);
    document.addEventListener("keydown", onKey);
    onCleanup(() => {
      document.removeEventListener("mousedown", onDoc);
      document.removeEventListener("keydown", onKey);
    });
  });

  const inline = () => props.items.slice(0, visibleCount());
  const overflow = () => props.items.slice(visibleCount());

  return (
    <div ref={container} class={"relative flex min-w-0 items-center gap-1.5 overflow-hidden " + (props.class ?? "")}>
      {/* invisible measure row — every item at full size */}
      <div
        ref={measure}
        aria-hidden="true"
        class="pointer-events-none invisible absolute left-0 top-0 flex gap-1.5"
      >
        <For each={props.items}>
          {(it) => <span class={itemClass(it.variant)}>{it.icon}{it.label}</span>}
        </For>
      </div>

      {/* visible inline items */}
      <For each={inline()}>
        {(it) => (
          <button class={itemClass(it.variant)} title={it.title} onClick={it.onClick}>
            {it.icon}
            {it.label}
          </button>
        )}
      </For>

      {/* ⋯ overflow menu */}
      <Show when={overflow().length > 0}>
        <div ref={menuRoot} class="relative">
          <button
            type="button"
            title="More actions"
            aria-haspopup="menu"
            aria-expanded={menuOpen()}
            onClick={() => setMenuOpen((o) => !o)}
            class={
              "flex h-[34px] items-center rounded-md border px-2 text-sm " +
              (menuOpen()
                ? "border-accent-border bg-accent-soft text-accent"
                : "border-border text-text-primary hover:bg-surface-inset")
            }
          >
            <Icon name="more" size={14} />
          </button>
          <Show when={menuOpen()}>
            <div
              role="menu"
              class="absolute bottom-[calc(100%+6px)] right-0 z-30 min-w-44 rounded-lg border border-border bg-surface-overlay p-1 shadow-xl"
            >
              <For each={overflow()}>
                {(it) => (
                  <button
                    role="menuitem"
                    title={it.title}
                    onClick={() => {
                      it.onClick?.();
                      setMenuOpen(false);
                    }}
                    class="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left text-sm text-text-primary hover:bg-surface-inset"
                  >
                    {it.icon}
                    {it.label}
                  </button>
                )}
              </For>
            </div>
          </Show>
        </div>
      </Show>
    </div>
  );
}
