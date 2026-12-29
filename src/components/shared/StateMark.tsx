import { Show } from "solid-js";
import type { TakeState } from "../../types/primitives";
import { TAKE_STATE } from "./takeState";
import { variant } from "../../lib/appearance";
import { Icon, type IconName } from "./Icon";

const STATE_ICON: Record<TakeState, IconName> = {
  active: "check",
  alternative: "record",
  discarded: "x",
  superseded: "replay",
  abandoned: "ban",
};

/**
 * StateMark — the per-take state indicator, as an appearance variant
 * (Settings → Appearance → "Take-state glyphs"):
 *   off → a colored dot (color only).
 *   on  → a colored SVG icon (shape + color) so the state reads reliably across fonts
 *         without relying on hue (WCAG 1.4.1).
 */
export function StateMark(props: { state: TakeState; class?: string }) {
  const st = () => TAKE_STATE[props.state];
  return (
    <Show
      when={variant("state-glyph") === "on"}
      fallback={<span class={`h-2 w-2 shrink-0 rounded-full ${st().dot} ${props.class ?? ""}`} />}
    >
      <span class={`inline-flex h-2.5 w-2.5 shrink-0 items-center justify-center ${st().text} ${props.class ?? ""}`}>
        <Icon name={STATE_ICON[props.state]} size={10} strokeWidth={2.5} />
      </span>
    </Show>
  );
}
