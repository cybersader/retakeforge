import type { Hints } from "../../lib/hint";
import { createEffect, createSignal, For, on, onCleanup, onMount, Show } from "solid-js";
import { reviewSpeeds, type PrivateReviewController } from "../../lib/privateReview";
import { pointerMoved, type RemoteKey } from "./libraryRemote";

/** The controls leave the picture free again after this long without a key. */
const CONTROLS_MS = 5000;
const NOTICE_MS = 1800;

export interface FullScreenKeys {
  /** Returns true when it used the key. */
  key(key: RemoteKey, repeat: boolean): boolean;
  focus(): void;
}

export interface LibraryFullScreenProps {
  hints: Hints;
  covered: boolean;
  controller: PrivateReviewController;
  title: string;
  /** From 1, or 0 while no clip is chosen. */
  position: number;
  count: number;
  /** A still of this clip until its video has a picture. */
  poster?: string;
  problem: string;
  /** The clip played to its end and no other clip follows by itself. */
  ended: boolean;
  /** Back leads to the page and not to all clips. */
  fromPage: boolean;
  /** The first clip in the list is the newest and the last one is the oldest. */
  byAge: boolean;
  onToggle: () => void;
  onRetry: () => void;
  onShowPage: () => void;
  bind: (keys: FullScreenKeys | undefined) => void;
}

/**
 * A saved clip on the whole screen, for a remote. It can only play clips. The video itself stays in the page
 * below and is only made larger, so this draws what lies behind and in front of it.
 */
export function LibraryFullScreen(props: LibraryFullScreenProps) {
  const c = props.controller;
  const [shown, setShown] = createSignal(true);
  const [inButtons, setInButtons] = createSignal(false);
  const [notice, setNotice] = createSignal("");
  let stage!: HTMLDivElement;
  let row!: HTMLDivElement;
  let hideTimer: ReturnType<typeof setTimeout> | undefined;
  let noticeTimer: ReturnType<typeof setTimeout> | undefined;

  /** A picture that stands still keeps its controls, because the next step is written there. */
  const mayHide = () => c.playing() && !props.problem;
  const visible = () => shown() || !mayHide();
  const focusPicture = () => stage.focus({ preventScroll: true });
  function wake() {
    clearTimeout(hideTimer);
    setShown(true);
    hideTimer = setTimeout(() => {
      setShown(false);
      if (mayHide()) focusPicture();
    }, CONTROLS_MS);
  }
  function say(text: string) {
    clearTimeout(noticeTimer);
    setNotice(text);
    noticeTimer = setTimeout(() => setNotice(""), NOTICE_MS);
  }
  createEffect(on(mayHide, may => { if (may) wake(); }, { defer: true }));
  createEffect(on(c.selectedId, () => { setNotice(""); wake(); }));
  createEffect(on(c.playing, playing => {
    if (playing) setNotice(text => text === "Paused" ? "" : text);
    // At its end a clip stops too, but nobody paused it.
    else if (!props.ended && !props.problem && !c.loading() && c.currentTimeMs() < c.activeEndMs() - 150) say("Paused");
  }, { defer: true }));
  createEffect(on(() => props.ended, () => setNotice(""), { defer: true }));

  const buttons = () => [...row.querySelectorAll<HTMLButtonElement>("button")];
  function toButtons() {
    (row.querySelector<HTMLButtonElement>('[data-speed][aria-pressed="true"]') ?? buttons()[0])?.focus();
  }
  function change(next: boolean) {
    if (next ? c.hasNext() : c.hasPrev()) {
      void (next ? c.nextTake() : c.prevTake());
    } else if (props.count > 0) {
      say(props.count === 1 ? "This is the only clip."
        : props.byAge ? `This is the ${next ? "oldest" : "newest"} clip.` : `This is the ${next ? "last" : "first"} clip.`);
    }
  }
  const lesson = props.hints.during(() => props.covered || !visible() || props.problem || props.ended ? undefined : inButtons() ? "buttons" : "clip");
  function key(pressed: RemoteKey, repeat: boolean) {
    const shownBefore = lesson();
    wake();
    const at = buttons().indexOf(document.activeElement as HTMLButtonElement);
    if (at >= 0) {
      const next = pressed === "left" ? buttons()[at - 1] : pressed === "right" ? buttons()[at + 1] : undefined;
      if (pressed === "ok" || pressed === "up" || next) props.hints.learned("buttons");
      if (pressed === "ok") return false; // The button does it.
      if (pressed === "up") focusPicture();
      else next?.focus();
      return true;
    }
    if (document.activeElement !== stage) focusPicture();
    // A held key must not race through the clips.
    if (repeat) return true;
    if (shownBefore === "clip") props.hints.learned("clip");
    if (pressed === "ok") {
      if (props.problem) props.onRetry();
      else props.onToggle();
    } else if (pressed === "left" || pressed === "right") change(pressed === "right");
    else toButtons();
    return true;
  }
  onMount(() => {
    props.bind({ key, focus: () => { if (!row.contains(document.activeElement)) focusPicture(); } });
    focusPicture();
    const life = new AbortController();
    window.addEventListener("pointermove", event => {
      if (event.pointerType === "touch" || pointerMoved(event)) wake();
    }, { signal: life.signal });
    window.addEventListener("pointerdown", wake, { signal: life.signal });
    onCleanup(() => {
      life.abort();
      clearTimeout(hideTimer);
      clearTimeout(noticeTimer);
      props.bind(undefined);
    });
  });

  const progress = () => {
    const length = c.activeEndMs() - c.activeStartMs();
    return length > 0 ? Math.max(0, Math.min(100, (c.currentTimeMs() - c.activeStartMs()) / length * 100)) : 0;
  };
  const back = () => props.fromPage ? "Back returns to the page." : "Back shows all clips.";
  const hint = () => {
    if (inButtons()) return "Left or right moves, OK chooses. Up returns to the picture.";
    if (props.problem) return `OK tries again. Left or right changes the clip. ${back()}`;
    if (props.ended) return `OK plays it again. ${back()}`;
    return `OK ${c.playing() ? "pauses" : "plays"}. Left or right changes the clip. Down goes to the buttons. ${back()}`;
  };
  const message = () => {
    if (props.problem) return props.problem;
    if (notice()) return notice();
    if (!props.ended) return "";
    if (c.hasNext()) return "The clip has ended.";
    return props.byAge && props.count > 1 ? "That was the oldest clip." : "That was the last clip.";
  };

  return (
    <>
      <div class="rf-full-behind" aria-hidden="true">
        <Show when={props.poster}>{src => <img src={src()} alt="" draggable={false} />}</Show>
      </div>
      <div class="rf-full" data-rf-full-screen="true" data-controls={visible() ? "shown" : "hidden"}>
        <div ref={stage} tabindex="-1" class="rf-full-stage" role="group" aria-label={`${props.title} fills the screen`} />
        <Show when={message()}>
          <div class="rf-full-message" role={props.problem ? "alert" : "status"}>{message()}</div>
        </Show>
        <div class="rf-full-bar" inert={!visible()}>
          <div class="rf-full-line" aria-hidden="true"><i style={{ width: `${progress()}%` }} /></div>
          <div class="rf-full-words">
            <strong class="rf-num">
              {props.title}<Show when={props.position > 0}>, {props.position} of {props.count}</Show>
            </strong>
            <span style={{ visibility: props.problem || props.ended || lesson() ? "visible" : "hidden" }}>{hint()}</span>
          </div>
          <div
            ref={row}
            class="rf-full-buttons"
            role="group"
            aria-label="Playback"
            onFocusIn={() => setInButtons(true)}
            onFocusOut={() => setInButtons(false)}
          >
            <button type="button" onClick={() => props.problem ? props.onRetry() : props.onToggle()}>
              {props.problem ? "Try again" : c.playing() ? "Pause" : "Play"}
            </button>
            <span class="rf-full-speeds" role="group" aria-label="Playback speed">
              <For each={[...reviewSpeeds].reverse()}>
                {speed => (
                  <button type="button" class="rf-num" data-speed={speed} aria-pressed={c.speed() === speed} onClick={() => c.setSpeed(speed)}>
                    {speed}x
                  </button>
                )}
              </For>
            </span>
            <button type="button" onClick={() => c.setAutoAdvance(!c.autoAdvance())}>
              {c.autoAdvance() ? "Next clip plays by itself" : "Stops after each clip"}
            </button>
            <button type="button" class="rf-full-page" onClick={() => props.onShowPage()}>Show the page</button>
          </div>
        </div>
      </div>
    </>
  );
}
