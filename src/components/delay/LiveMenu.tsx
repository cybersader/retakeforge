import { createEffect, onCleanup, onMount, Show } from "solid-js";

/** Long enough to read, short enough that a forgotten menu does not cover practice. */
export const MENU_CLOSES_MS = 20_000;

/** The small menu that Back opens over Live Delay. The delayed video goes on behind it. */
export function LiveMenu(props: {
  /** Undefined offers the saved clips. Otherwise it says why not, never how many there are. */
  clipsNote: string | undefined;
  onKeep: () => void;
  onClips: () => void;
  onStop: () => void;
}) {
  let keep!: HTMLButtonElement;
  let timer: ReturnType<typeof setTimeout> | undefined;
  function restart() {
    clearTimeout(timer);
    timer = setTimeout(() => props.onKeep(), MENU_CLOSES_MS);
  }
  createEffect(() => { props.clipsNote; restart(); });
  onMount(() => {
    keep.focus({ preventScroll: true });
    // Key presses are taken before they get here, so count from when a key is let go.
    const life = new AbortController(), options = { capture: true, passive: true, signal: life.signal };
    for (const type of ["keyup", "pointermove", "pointerdown"] as const) window.addEventListener(type, restart, options);
    onCleanup(() => { life.abort(); clearTimeout(timer); });
  });
  return (
    <div class="rf-live-menu" data-rf-live-menu="true" role="dialog" aria-modal="true" aria-label="Live Delay menu"
      onClick={e => { if (e.target === e.currentTarget) props.onKeep(); }}>
      <div class="rf-live-menu-list">
        <button ref={keep} type="button" data-rf-first="true" data-rf-menu-keep="true" onClick={() => props.onKeep()}>Keep watching</button>
        <Show when={props.clipsNote === undefined} fallback={<p data-rf-menu-note="true">{props.clipsNote}</p>}>
          <button type="button" data-rf-menu-clips="true" onClick={() => props.onClips()}>
            Saved clips
            <small>Live Delay leaves this screen while you watch them. The camera keeps running.</small>
          </button>
        </Show>
        <button type="button" data-rf-menu-stop="true" onClick={() => props.onStop()}>
          Stop Live Delay
          <small>This goes back to the start screen. Your saved clips stay saved.</small>
        </button>
        <p class="rf-live-menu-hint">Up or down moves, OK chooses. Back closes this menu.</p>
      </div>
    </div>
  );
}
