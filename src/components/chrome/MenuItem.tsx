/**
 * MenuItem: reusable menu item for dropdown menus.
 *
 * Supports label, hotkey hint, separator, checked state, and disabled state.
 */

import { Show } from "solid-js";
import type { JSX } from "solid-js";

export interface MenuItemProps {
  /** Display label */
  label: string;
  /** Keyboard shortcut hint (e.g., "Ctrl+N") */
  hotkey?: string;
  /** Click handler */
  onClick?: () => void;
  /** Whether the item is disabled */
  disabled?: boolean;
  /** Render as a horizontal separator instead */
  separator?: boolean;
  /** Show checkmark before label */
  checked?: boolean;
}

export function MenuItem(props: MenuItemProps): JSX.Element {
  if (props.separator) {
    return (
      <div
        class="mx-1 my-1"
        style={{
          height: "1px",
          background: "var(--token-border)",
        }}
      />
    );
  }

  return (
    <div
      class="flex items-center gap-3 px-2 py-1 rounded text-xs cursor-pointer select-none transition-colors"
      classList={{
        "opacity-40 cursor-default": !!props.disabled,
        "hover:bg-accent/10": !props.disabled,
      }}
      onClick={(e: MouseEvent) => {
        e.stopPropagation();
        if (!props.disabled) props.onClick?.();
      }}
      role="menuitem"
      aria-disabled={props.disabled}
    >
      {/* Checkmark column (fixed width for alignment) */}
      <span class="w-3 text-accent text-[11px] shrink-0 text-center">
        <Show when={props.checked}>{"✓"}</Show>
      </span>

      {/* Label */}
      <span class="flex-1 text-text-primary truncate">
        {props.label}
      </span>

      {/* Hotkey hint */}
      <Show when={props.hotkey}>
        <span class="text-text-secondary text-[10px] font-mono shrink-0 ml-4">
          {props.hotkey}
        </span>
      </Show>
    </div>
  );
}
