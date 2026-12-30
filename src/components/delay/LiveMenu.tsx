import { createEffect, onCleanup, onMount, Show } from "solid-js";
import type { Hints } from "../../lib/hint";
import { backKey } from "../../lib/backNav";
import { menuHint, remoteWayRules, type RemoteWay } from "../../lib/remoteWays";

/** Long enough to read, short enough that a forgotten menu does not cover practice. */
export const MENU_CLOSES_MS = 20_000;

const SAME_PRESS_MS = 300;

/**
 * Some remotes and air mice send one press of Back in two forms, for example a key and the side button. The first
 * opens or closes the menu, and the second must not undo that. It belongs to the same press while the key is down
 * and for a moment after. The same form again is always a new press.
 */
export function createMenuPress() {
  let last: { form: string; down: boolean; at: number } | undefined;
  onMount(() => {
    const letGo = (event: KeyboardEvent) => {
      if (last?.down && last.form === (backKey(event) ?? event.key)) last = { ...last, down: false, at: performance.now() };
    };
    window.addEventListener("keyup", letGo, true);
    onCleanup(() => window.removeEventListener("keyup", letGo, true));
  });
  return {
    /** Back acted on Live Delay in this form. */
    used(form: string) { last = { form, down: form !== "button" && form !== "history", at: performance.now() }; },
    isSecondForm: (form: string) => !!last && last.form !== form && (last.down || performance.now() - last.at < SAME_PRESS_MS),
  };
}

/** The small menu over Live Delay. The delayed video goes on behind it. */
export function LiveMenu(props: {
  /** Undefined offers the saved clips. Otherwise it says why not, never how many there are. */
  clipsNote: string | undefined;
  /** The live picture in the corner, if somebody keeps it there. */
  live?: "shown" | "away";
  onLive?: () => void;
  remoteWay?: RemoteWay;
  confirmStop?: boolean;
  onAskStop?: () => void;
  /** True if Playback Undo was offered when this menu opened. */
  undoOffered?: boolean;
  undoActive?: () => boolean;
  onUndo?: () => void;
  hints: Hints;
  reveal: () => void;
  onKeep: () => void;
  onClips: () => void;
  onStop: () => void;
}) {
  const way = () => props.remoteWay ?? "as_now";
  const rules = () => remoteWayRules(way());
  const hint = props.hints.during(() => props.confirmStop ? undefined : "menu");
  let keep: HTMLButtonElement | undefined;
  let confirmKeep: HTMLButtonElement | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  function restart() {
    clearTimeout(timer);
    timer = setTimeout(() => props.onKeep(), MENU_CLOSES_MS);
  }
  createEffect(() => { props.clipsNote; props.confirmStop; restart(); });
  createEffect(() => {
    if (props.confirmStop) queueMicrotask(() => confirmKeep?.focus({ preventScroll: true }));
    else queueMicrotask(() => keep?.focus({ preventScroll: true }));
  });
  onMount(() => {
    (props.confirmStop ? confirmKeep : keep)?.focus({ preventScroll: true });
    // Key presses are taken before they get here, so count from when a key is let go.
    const life = new AbortController(), options = { capture: true, passive: true, signal: life.signal };
    for (const type of ["keyup", "pointermove", "pointerdown"] as const) window.addEventListener(type, restart, options);
    onCleanup(() => { life.abort(); clearTimeout(timer); });
  });
  return (
    <div class="rf-live-menu" data-rf-live-menu="true" data-rf-confirm-stop-open={props.confirmStop ? "true" : undefined}
      role="dialog" aria-modal="true" aria-label={props.confirmStop ? "Stop Live Delay?" : "Live Delay menu"}
      onClick={e => { if (e.target === e.currentTarget) props.onKeep(); }}>
      <Show when={props.confirmStop} fallback={
        <div class="rf-live-menu-list" onFocusIn={e => { if (e.target !== keep) props.hints.learned("menu"); }}>
          <Show when={rules().undoInMenu && props.undoOffered}>
            <button type="button" data-rf-menu-undo="true" onClick={() => {
              if (props.undoActive?.()) props.onUndo?.();
              else props.onKeep();
            }}>
              {props.undoActive?.() ? "Undo" : "Undo expired"}
            </button>
          </Show>
          <button ref={keep} type="button" data-rf-first="true" data-rf-menu-keep="true" onClick={() => { props.hints.learned("menu"); props.onKeep(); }}>Keep watching</button>
          <Show when={props.clipsNote === undefined} fallback={<p data-rf-menu-note="true">{props.clipsNote}</p>}>
            <button type="button" data-rf-menu-clips="true" onClick={() => props.onClips()}>
              Saved clips
              <small>Live Delay leaves this screen while you watch them. The camera keeps running.</small>
            </button>
          </Show>
          <Show when={props.live}>{now =>
            <button type="button" data-rf-menu-live="true" onClick={() => props.onLive?.()}>{now() === "shown" ? "Hide the live picture" : "Show the live picture"}</button>}
          </Show>
          <button type="button" data-rf-menu-stop="true" onClick={() => rules().confirmStop ? props.onAskStop?.() : props.onStop()}>
            Stop Live Delay
            <small>This goes back to the start screen. Your saved clips stay saved.</small>
          </button>
          <button type="button" data-rf-hints-again="true" onClick={() => { props.onKeep(); props.hints.again(); props.reveal(); }}>Show the hints again</button>
          <p class="rf-live-menu-hint" style={{ visibility: hint() ? "visible" : "hidden" }}>{menuHint(false)}</p>
        </div>
      }>
        <div class="rf-live-menu-list">
          <h2 class="rf-live-menu-title">Stop Live Delay?</h2>
          <button ref={confirmKeep} type="button" data-rf-first="true" data-rf-confirm-keep="true" onClick={() => props.onKeep()}>Keep watching</button>
          <button type="button" data-rf-confirm-stop="true" onClick={() => props.onStop()}>
            Stop
            <small>This goes back to the start screen. Your saved clips stay saved.</small>
          </button>
          <p class="rf-live-menu-hint">{menuHint(true)}</p>
        </div>
      </Show>
    </div>
  );
}
