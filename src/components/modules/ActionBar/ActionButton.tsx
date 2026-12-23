/**
 * ActionButton — Reusable styled button for the Action Bar.
 *
 * Full mode: icon + label. Compact mode: icon only with tooltip.
 */

import type { JSX } from "solid-js";
import { Show } from "solid-js";

interface ActionButtonProps {
  label: string;
  icon?: string;
  color: string;
  onClick: () => void;
  compact?: boolean;
  disabled?: boolean;
}

/**
 * Color presets for consistent styling:
 * - "accent": blue action button
 * - "warning": orange/yellow
 * - "success": green
 * - "danger": red
 * - "neutral": surface bg with border
 * - "muted": subtle, text-secondary
 */
const COLOR_CLASSES: Record<string, { bg: string; hover: string; text: string }> = {
  accent: {
    bg: "bg-accent",
    hover: "hover:bg-accent-hover",
    text: "text-white",
  },
  warning: {
    bg: "bg-amber-600",
    hover: "hover:bg-amber-700",
    text: "text-white",
  },
  success: {
    bg: "bg-success",
    hover: "hover:bg-success-hover",
    text: "text-white",
  },
  danger: {
    bg: "bg-danger",
    hover: "hover:bg-danger/80",
    text: "text-white",
  },
  neutral: {
    bg: "bg-surface-inset",
    hover: "hover:bg-border",
    text: "text-text-primary",
  },
  muted: {
    bg: "bg-transparent",
    hover: "hover:bg-surface-inset",
    text: "text-text-secondary",
  },
};

export function ActionButton(props: ActionButtonProps): JSX.Element {
  const colors = () => COLOR_CLASSES[props.color] ?? COLOR_CLASSES.neutral;

  return (
    <button
      class={`flex items-center gap-1 rounded transition-all text-xs font-medium disabled:opacity-30 disabled:cursor-not-allowed shrink-0 active:scale-95 ${
        colors().bg
      } ${colors().hover} ${colors().text} ${
        props.compact ? "px-1.5 py-1" : "px-2.5 py-1"
      } ${props.color === "neutral" ? "border border-border" : ""}`}
      onClick={props.onClick}
      disabled={props.disabled}
      title={props.compact ? props.label : undefined}
    >
      <Show when={props.icon}>
        <span class="text-xs">{props.icon}</span>
      </Show>
      <Show when={!props.compact}>
        <span>{props.label}</span>
      </Show>
    </button>
  );
}
