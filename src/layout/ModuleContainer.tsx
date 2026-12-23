/**
 * ModuleContainer — Wrapper for each module in a zone.
 *
 * Reads the module's current variant from LayoutProvider.
 * Adds data-module attribute for debugging.
 * In Layout Editor mode, shows a header bar with the module name.
 */

import { Show } from "solid-js";
import type { JSX } from "solid-js";
import { useLayout } from "../context/LayoutProvider";
import type { ModuleId } from "../context/types";
import { MODULE_REGISTRY } from "../context/types";

export interface ModuleContainerProps {
  moduleId: ModuleId;
  children: JSX.Element;
}

export function ModuleContainer(props: ModuleContainerProps): JSX.Element {
  const layout = useLayout();

  const variant = () => layout.moduleVariants()[props.moduleId] ?? "full";
  const info = () => MODULE_REGISTRY[props.moduleId];

  return (
    <Show when={variant() !== "hidden"}>
      <div
        class="relative flex flex-col min-h-0 flex-1"
        data-module={props.moduleId}
        data-variant={variant()}
      >
        {/* Layout Editor header */}
        <Show when={layout.layoutEditorActive()}>
          <div class="flex items-center justify-between h-6 px-2 bg-accent/10 border-b border-accent/30 text-xs text-accent font-medium shrink-0">
            <span>{info()?.label ?? props.moduleId}</span>
            <span class="opacity-60">{variant()}</span>
          </div>
        </Show>

        {/* Module content */}
        <div class="module-content">
          {props.children}
        </div>
      </div>
    </Show>
  );
}
