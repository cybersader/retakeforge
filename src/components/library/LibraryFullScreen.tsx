import type { Hints } from "../../lib/hint";
import { createEffect, createSignal, For, on, onCleanup, onMount, Show } from "solid-js";
import { reviewSpeeds, type PrivateReviewController } from "../../lib/privateReview";
import { clipScreenHint, resolveFullScreenClipButton, type RemoteWay } from "../../lib/remoteWays";
import { pointerMoved, type RemoteKey } from "./libraryRemote";

/** The controls leave the picture free again after this long without a key. */
const CONTROLS_MS = 5000;
const NOTICE_MS = 1800;

export interface FullScreenKeys {
  /** Returns true when it used the key. */
  key(key: RemoteKey, repeat: boolean): boolean;
  /** Returns true when Back was consumed inside full-screen playback (clip menu or -10 s rewind). */
  back(): boolean;
  focus(): void;
}

export interface LibraryFullScreenProps {
  hints: Hints;
  covered: boolean;
  controller: PrivateReviewController;
  remoteWay?: () => RemoteWay;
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
  onRewind10s?: () => void;
  onExitFullScreen?: () => void;
  onClipMenuChange?: (open: boolean) => void;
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
  const way = () => props.remoteWay?.() ?? "as_now";
  const [shown, setShown] = createSignal(true);
  const [inButtons, setInButtons] = createSignal(false);
  const [clipMenuOpen, setClipMenuOpen] = createSignal(false);
  const [notice, setNotice] = createSignal("");
  let stage!: HTMLDivElement;
  let row!: HTMLDivElement;
  let menuList: HTMLDivElement | undefined;
  let menuLeave: HTMLButtonElement | undefined;
  let hideTimer: ReturnType<typeof setTimeout> | undefined;
  let noticeTimer: ReturnType<typeof setTimeout> | undefined;

  /** A picture that stands still keeps its controls, because the next step is written there. */
  const mayHide = () => c.playing() && !props.problem && !clipMenuOpen();
  const visible = () => shown() || !mayHide();
  const focusPicture = () => stage.focus({ preventScroll: true });
  function setMenu(open: boolean) {
    setClipMenuOpen(open);
    props.onClipMenuChange?.(open);
    if (open) queueMicrotask(() => menuLeave?.focus({ preventScroll: true }));
    else focusPicture();
  }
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
  createEffect(on(c.selectedId, () => { setNotice(""); setMenu(false); wake(); }));
  createEffect(on(c.playing, playing => {
    if (playing) setNotice(text => text === "Paused" ? "" : text);
    // At its end a clip stops too, but nobody paused it.
    else if (!props.ended && !props.problem && !c.loading() && c.currentTimeMs() < c.activeEndMs() - 150) say("Paused");
  }, { defer: true }));
  createEffect(on(() => props.ended, () => setNotice(""), { defer: true }));

  const buttons = () => [...row.querySelectorAll<HTMLButtonElement>("button")];
  const menuButtons = () => menuList ? [...menuList.querySelectorAll<HTMLButtonElement>("button")] : [];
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
  function rewindClip() {
    const before = c.currentTimeMs();
    const start = c.activeStartMs();
    props.onRewind10s?.();
    say(before - 10_000 <= start + 50 ? "Start of clip" : "10 s back");
  }
  const currentFocus = (): "clip_menu" | "buttons" | "picture" =>
    clipMenuOpen() ? "clip_menu" : buttons().includes(document.activeElement as HTMLButtonElement) ? "buttons" : "picture";

  const lesson = props.hints.during(() => props.covered || !visible() || props.problem || props.ended || clipMenuOpen() ? undefined : inButtons() ? "buttons" : "clip");
  function back(): boolean {
    const action = resolveFullScreenClipButton(way(), currentFocus(), "back");
    if (action.kind === "close_clip_menu") {
      setMenu(false);
      wake();
      return true;
    }
    if (action.kind === "rewind_clip_10s") {
      if (inButtons()) focusPicture();
      rewindClip();
      wake();
      return true;
    }
    return false;
  }
  function key(pressed: RemoteKey, repeat: boolean) {
    const shownBefore = lesson();
    wake();
    const focus = currentFocus();
    const action = resolveFullScreenClipButton(way(), focus, pressed);
    if (focus === "clip_menu") {
      if (action.kind === "press_button") return false;
      if (action.kind === "move_button") {
        const all = menuButtons();
        const at = all.indexOf(document.activeElement as HTMLButtonElement);
        all[Math.max(0, Math.min(all.length - 1, at + action.direction))]?.focus();
        return true;
      }
      if (action.kind === "close_clip_menu") { setMenu(false); return true; }
      return true;
    }
    if (focus === "buttons") {
      if (action.kind === "press_button") { props.hints.learned("buttons"); return false; }
      if (action.kind === "focus_picture") { props.hints.learned("buttons"); focusPicture(); return true; }
      if (action.kind === "open_clip_menu") { props.hints.learned("buttons"); setMenu(true); return true; }
      if (action.kind === "move_button") {
        const all = buttons();
        const at = all.indexOf(document.activeElement as HTMLButtonElement);
        const next = all[at + action.direction];
        if (next) { props.hints.learned("buttons"); next.focus(); }
        return true;
      }
      return true;
    }
    if (document.activeElement !== stage) focusPicture();
    // A held key must not race through the clips.
    if (repeat) return true;
    if (shownBefore === "clip") props.hints.learned("clip");
    switch (action.kind) {
      case "toggle_play":
        if (props.problem) props.onRetry();
        else props.onToggle();
        return true;
      case "prev_clip": change(false); return true;
      case "next_clip": change(true); return true;
      case "focus_buttons": toButtons(); return true;
      case "open_clip_menu": setMenu(true); return true;
      default: return true;
    }
  }
  onMount(() => {
    props.bind({
      key,
      back,
      focus: () => {
        if (clipMenuOpen()) menuLeave?.focus({ preventScroll: true });
        else if (!row.contains(document.activeElement)) focusPicture();
      },
    });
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
      props.onClipMenuChange?.(false);
      props.bind(undefined);
    });
  });

  const progress = () => {
    const length = c.activeEndMs() - c.activeStartMs();
    return length > 0 ? Math.max(0, Math.min(100, (c.currentTimeMs() - c.activeStartMs()) / length * 100)) : 0;
  };
  const hint = () => clipScreenHint(way(), {
    inButtons: inButtons(),
    inClipMenu: clipMenuOpen(),
    problem: Boolean(props.problem),
    ended: props.ended,
    playing: c.playing(),
    fromPage: props.fromPage,
  });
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
        <Show when={message() && !clipMenuOpen()}>
          <div class="rf-full-message" role={props.problem ? "alert" : "status"}>{message()}</div>
        </Show>
        <Show when={clipMenuOpen()}>
          <div class="rf-live-menu rf-clip-menu" data-rf-clip-menu="true" role="dialog" aria-modal="true" aria-label="Clip menu"
            onClick={e => { if (e.target === e.currentTarget) setMenu(false); }}>
            <div ref={menuList} class="rf-live-menu-list">
              <button ref={menuLeave} type="button" data-rf-clip-menu-list="true" onClick={() => { setMenu(false); props.onExitFullScreen?.(); }}>
                {props.fromPage ? "Back to the page" : "All clips"}
              </button>
              <button type="button" data-rf-clip-menu-keep="true" onClick={() => setMenu(false)}>
                Keep watching
              </button>
              <p class="rf-live-menu-hint">{hint()}</p>
            </div>
          </div>
        </Show>
        <div class="rf-full-bar" inert={!visible() || clipMenuOpen()}>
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
