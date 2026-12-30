import { createEffect, createSignal, on, onCleanup, onMount, Show, type JSX } from "solid-js";
import { createLeftOutLine, type LeftOut } from "../../lib/leftOut";

/** The distance to the last button and to Export. */
const GAP_PX = 12;

/**
 * "Left out: 11 seconds", for some seconds after a Rewind, in the free space between the last button and
 * Export. It takes no room of its own, so nothing moves. If the buttons need the space, it is not shown.
 */
export function LeftOutLine(props: {
  leftOut: LeftOut | null | undefined;
  /** Another text stands there now. */
  hidden: boolean;
  /** The scrolling row of buttons. */
  buttons: () => HTMLElement | undefined;
}): JSX.Element {
  let line: HTMLSpanElement | undefined;
  const [text, setText] = createSignal("");
  const [fits, setFits] = createSignal(false);
  const measure = () => {
    const row = props.buttons();
    const last = row?.lastElementChild;
    if (!row || !last || !line) return;
    const free = row.getBoundingClientRect().right - last.getBoundingClientRect().right;
    setFits(row.scrollWidth <= row.clientWidth && free >= line.offsetWidth + 2 * GAP_PX);
  };
  const control = createLeftOutLine(setText);
  createEffect(on(() => props.leftOut, (now) => control.report(now)));
  createEffect(on([text, () => props.hidden], measure));
  onMount(() => {
    const row = props.buttons();
    if (!row) return;
    // The window, and the buttons themselves, which the person chooses.
    const sizes = new ResizeObserver(measure);
    sizes.observe(row);
    const changes = new MutationObserver(measure);
    changes.observe(row, { childList: true, subtree: true, characterData: true });
    onCleanup(() => {
      sizes.disconnect();
      changes.disconnect();
    });
  });
  onCleanup(control.clear);
  return (
    <>
      {/* Always there, because a screen reader only reads changes in a place that it knows. */}
      <span aria-live="polite" aria-atomic="true" class="sr-only" data-rf-name="Left out status">{text()}</span>
      <Show when={text()}>
        <span
          ref={line}
          aria-hidden="true"
          data-rf-name="Left out"
          class="pointer-events-none absolute right-1.5 top-1/2 -translate-y-1/2 whitespace-nowrap text-[11px] text-text-secondary"
          style={{ visibility: fits() && !props.hidden ? "visible" : "hidden" }}
        >
          {text()}
        </span>
      </Show>
    </>
  );
}
