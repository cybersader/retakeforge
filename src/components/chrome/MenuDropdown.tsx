/**
 * MenuDropdown — Reusable absolutely-positioned dropdown container.
 *
 * Renders below its trigger with surface-raised background, border, and shadow.
 */

import { Show } from "solid-js";
import type { JSX } from "solid-js";

export interface MenuDropdownProps {
  /** Whether the dropdown is visible */
  open: boolean;
  /** Menu items */
  children: JSX.Element;
}

export function MenuDropdown(props: MenuDropdownProps): JSX.Element {
  return (
    <Show when={props.open}>
      <div
        class="absolute top-full left-0 mt-0.5 py-1 rounded-md z-[100]"
        style={{
          "min-width": "220px",
          background: "var(--token-surface-raised)",
          border: "1px solid var(--token-border)",
          "box-shadow": "0 8px 24px rgba(0,0,0,0.3)",
        }}
        role="menu"
        onClick={(e: MouseEvent) => e.stopPropagation()}
      >
        {props.children}
      </div>
    </Show>
  );
}
