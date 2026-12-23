import { Show } from "solid-js";
import { variant } from "../../lib/appearance";

/**
 * FocusIndicator marks the keyboard-focused panel. The style is controlled by the
 * Settings > Appearance > "Focus indicator" variant:
 *   bar    - left-edge accent bar
 *   border - overlay border around the panel (default and fallback)
 *
 * Place inside a `position:relative` panel root; pointer-events-none prevents blocking clicks.
 * Module names are shown separately by the module-labels overlay.
 */
export function FocusIndicator(props: { focused: boolean; label?: string }) {
  const v = () => variant("focus");
  return (
    <Show when={props.focused}>
      <Show
        when={v() === "bar"}
        fallback={<div class="rf-focus-border pointer-events-none absolute inset-0 z-20 rounded border border-accent/80" />}
      >
        <div class="rf-focus-bar pointer-events-none absolute inset-y-0 left-0 z-20 w-0.5 rounded-l bg-accent" />
      </Show>
    </Show>
  );
}
