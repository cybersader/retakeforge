import { Show } from "solid-js";
import type { TakeState } from "../../types/primitives";
import { TAKE_STATE } from "./takeState";
import { variant } from "../../lib/appearance";

/**
 * StateMark — the per-take state indicator, as an appearance variant
 * (Settings → Appearance → "Take-state glyphs"):
 *   off → a colored dot (color only).
 *   on  → a colored GLYPH (shape + color) so the state reads without relying on hue
 *         (WCAG 1.4.1 — never encode meaning in color alone). Single source for every
 *         state mark so all modes stay consistent.
 */
export function StateMark(props: { state: TakeState; class?: string }) {
  const st = () => TAKE_STATE[props.state];
  return (
    <Show
      when={variant("state-glyph") === "on"}
      fallback={<span class={`h-2 w-2 shrink-0 rounded-full ${st().dot} ${props.class ?? ""}`} />}
    >
      <span class={`inline-flex h-2.5 w-2.5 shrink-0 items-center justify-center text-[10px] leading-none ${st().text} ${props.class ?? ""}`}>
        {st().glyph}
      </span>
    </Show>
  );
}
