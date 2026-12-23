import { Show } from "solid-js";
import { useModuleLabels } from "../../lib/commands";

/**
 * ModuleName overlays a module's canonical UI name when View > Module names is enabled
 * (for example, `SegmentBrowser` displays "Segment Browser").
 *
 * Rendered only when the toggle is active rather than on hover so labels do not cover
 * controls during ordinary use. Place inside a `position:relative` root; pointer-events-none
 * keeps clicks unobstructed, and `pos` overrides the default top-left placement.
 */
export function ModuleName(props: { name: string; pos?: string }) {
  const labels = useModuleLabels();
  return (
    <Show when={labels.on()}>
      <div
        class={
          // Neutral high-contrast chip (text-primary on the overlay surface + an accent ring) —
          // guaranteed-contrast on every style; the accent border keeps the "label" pop.
          "pointer-events-none absolute z-40 rounded border border-accent bg-surface-overlay px-1.5 py-0.5 text-[9px] font-semibold uppercase tracking-wide text-text-primary shadow " +
          (props.pos ?? "left-1.5 top-1.5")
        }
      >
        {props.name}
      </div>
    </Show>
  );
}
