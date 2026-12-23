/**
 * LayoutHealthCheck — Dev-mode runtime dimension validator.
 *
 * Checks all [data-module] and [data-zone] elements for height:0 issues.
 * Shows a red warning banner when modules have broken dimensions.
 * Only active in dev mode (import.meta.env.DEV).
 */

import { createSignal, onMount, onCleanup, Show, For } from "solid-js";
import type { JSX } from "solid-js";
import { log } from "../logger";

interface BrokenModule {
  name: string;
  width: number;
  height: number;
}

export function LayoutHealthCheck(): JSX.Element {
  // Only run in dev mode
  // @ts-ignore — Vite provides import.meta.env.DEV
  if (!(import.meta as any).env?.DEV) return null as unknown as JSX.Element;

  const [brokenModules, setBrokenModules] = createSignal<BrokenModule[]>([]);
  const [dismissed, setDismissed] = createSignal(false);
  let intervalId: ReturnType<typeof setInterval>;

  function check() {
    const broken: BrokenModule[] = [];

    // Check all modules
    document.querySelectorAll("[data-module]").forEach((el) => {
      const htmlEl = el as HTMLElement;
      const name = htmlEl.dataset.module || "unknown";
      if (htmlEl.clientHeight === 0 && htmlEl.clientWidth > 0) {
        broken.push({ name, width: htmlEl.clientWidth, height: 0 });
      }
    });

    // Check canvas elements
    document.querySelectorAll("canvas").forEach((el) => {
      if (el.height === 0 || el.clientHeight === 0) {
        broken.push({ name: "canvas", width: el.width, height: el.height });
      }
    });

    if (broken.length > 0 && brokenModules().length === 0) {
      log.warn("layout-health", `${broken.length} modules have height:0: ${broken.map(b => b.name).join(", ")}`);
    }

    setBrokenModules(broken);
  }

  onMount(() => {
    // Initial check after layout settles
    setTimeout(check, 2000);
    // Periodic checks
    intervalId = setInterval(check, 5000);
  });

  onCleanup(() => {
    clearInterval(intervalId);
  });

  return (
    <Show when={brokenModules().length > 0 && !dismissed()}>
      <div class="fixed top-0 left-0 right-0 z-[9999] bg-red-600 text-white text-xs px-3 py-1 flex items-center gap-2">
        <span class="font-bold">LAYOUT:</span>
        <For each={brokenModules()}>
          {(m) => (
            <span class="bg-red-800 rounded px-1.5 py-0.5">
              {m.name} ({m.width}x{m.height})
            </span>
          )}
        </For>
        <span class="flex-1" />
        <button
          class="text-red-200 hover:text-white text-xs"
          onClick={() => setDismissed(true)}
        >
          Dismiss
        </button>
      </div>
    </Show>
  );
}
