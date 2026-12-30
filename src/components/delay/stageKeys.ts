import { createEffect, createSignal, on, onCleanup, onMount } from "solid-js";
import { goBack, watchBackKeys } from "../../lib/backNav";
import { resolveMenuButton, type RemoteWay, type SixButton } from "../../lib/remoteWays";

/** An OK this soon after the screen changed was meant for the screen before. */
export const OK_GUARD_MS = 1000;
/** Without the usual button, for example while no camera is found, something else is selected after this time. */
const STOPGAP_MS = 700;
/** How long a button may be switched off, for example while the camera changes, before another one is selected. */
const COMES_BACK_MS = 4000;
const TARGETS = "button:not(:disabled), select:not(:disabled), input:not(:disabled), textarea:not(:disabled), summary, a[href]";
const WINDOW = "[data-overlay], dialog[open]";
const TICK = 'input:is([type="checkbox"], [type="radio"])';
const TEXT = `textarea, input:not([type="checkbox"], [type="radio"]), [contenteditable=""], [contenteditable="true"], [contenteditable="plaintext-only"]`;

type Arrow = "left" | "right" | "up" | "down";
const arrows: Record<string, Arrow> = { ArrowLeft: "left", ArrowRight: "right", ArrowUp: "up", ArrowDown: "down" };
export type Selected = "start" | "clips" | "camera" | "stop" | "other";

interface Box { left: number; right: number; top: number; bottom: number }
const apart = (a0: number, a1: number, b0: number, b1: number) => Math.max(0, b0 - a1, a0 - b1);

/** The nearest box in one direction. Left and right stay in the same row, so a press never jumps to another part. */
export function nearestBox(from: Box, boxes: readonly Box[], arrow: Arrow): number {
  const across = arrow === "left" || arrow === "right";
  let best = -1, bestScore = Infinity;
  boxes.forEach((box, i) => {
    const gap = arrow === "left" ? from.left - box.right : arrow === "right" ? box.left - from.right
      : arrow === "up" ? from.top - box.bottom : box.top - from.bottom;
    const aside = across ? apart(from.top, from.bottom, box.top, box.bottom) : apart(from.left, from.right, box.left, box.right);
    if (gap < -2 || (across && aside > 0)) return;
    const middle = across ? 0 : Math.abs((from.left + from.right) - (box.left + box.right)) / 2;
    // The next row counts more than being right above or below, or a wide line further away would win.
    const score = gap + aside / 4 + middle / 10;
    if (score < bestScore) { best = i; bestScore = score; }
  });
  return best;
}

/**
 * The selection of a remote on every screen around the delayed video: one button is always selected, the
 * arrows move it, and Back goes to the one list in `backNav`. While the delayed video plays without a
 * menu, the keys belong to `LookBackOverlay`, and only the guard against a second OK works here.
 */
export function createStageKeys(options: {
  /** False where the screen is only a part of a page, so it never takes the keys of the rest. */
  whole: boolean;
  /** Active six-button remote layout; "Select" counts as OK only in the two experimental ways. */
  remoteWay?: () => RemoteWay;
  /** Names what is on the screen. `playing` is the picture alone, `returning` the same until Live is back, `clips` is not ours, `empty` shows nothing yet. */
  screen: () => string;
}) {
  const { screen } = options;
  const allowSelect = () => (options.remoteWay?.() ?? "as_now") !== "as_now";
  // Before the first press nobody knows whether this is a remote, so the selection shows until a mouse moves.
  const [keys, setKeys] = createSignal(true);
  const [pressed, setPressed] = createSignal(false);
  const [selected, setSelected] = createSignal<Selected>("other");
  let root: HTMLElement | undefined;
  let since = performance.now();
  /** Someone used another key since the screen changed, so they have seen it and mean the next OK. */
  let seen = false;
  /** Where the selection was last, not counting windows and the small menus. It returns there. */
  let came: HTMLElement | undefined, lostAt: number | undefined, hadWindow = false;
  let stopgap: Element | undefined, wait: ReturnType<typeof setTimeout> | undefined;
  /** A list or a text field that was reached with the arrows. For anyone else it keeps its usual keys. */
  let walkedTo: Element | undefined;
  let mouse: { x: number; y: number } | undefined;

  const ours = () => !["playing", "returning", "clips", "empty"].includes(screen());
  /** Any window over the stage: the settings, the camera, the phone, sharing, Updates and the problem report. */
  const topWindow = () => root && [...root.querySelectorAll<HTMLElement>(WINDOW)].pop();
  const settled = () => performance.now() - since >= OK_GUARD_MS;
  const inUse = (el: Element | null) => !!el && el !== document.body && el.isConnected && !el.matches(":disabled") && !el.closest("[inert]");
  const visible = (el: Element) => !el.closest("[inert]") && el.getClientRects().length > 0;

  function focus(el: HTMLElement) {
    el.focus({ preventScroll: true });
    if (keys()) el.scrollIntoView?.({ block: "nearest" });
  }
  function later(ms: number) {
    clearTimeout(wait);
    wait = setTimeout(() => { wait = undefined; keep(true); }, ms);
  }
  /** The selection moved by itself from one button to another, so an OK that is on its way was not meant for it. */
  function changedUnderTheFinger() {
    if (came) { since = performance.now(); seen = false; }
  }
  function keepInside(area: HTMLElement) {
    const active = document.activeElement, inside = !!active && area.contains(active) && inUse(active);
    if (inside && (active.matches(TARGETS) || !keys())) return true;
    // A window can focus a whole result, so it is read aloud. The arrows need the first button in it.
    const find = (from: Element) => [...from.querySelectorAll<HTMLElement>(TARGETS)].find(visible);
    const next = (inside && find(active)) || find(area);
    if (next) focus(next);
    return false;
  }
  /** Puts the selection back whenever its button went away or was switched off, and into a window that opens. */
  function keep(late = false) {
    if (!root || screen() === "clips") return;
    const area = topWindow();
    if (area) {
      // The selection moved by itself, so an OK that is on its way was not meant for it.
      if (hadWindow && !keepInside(area)) { since = performance.now(); seen = false; }
      else if (!hadWindow) keepInside(area);
      hadWindow = true;
      return;
    }
    const active = document.activeElement, closed = hadWindow;
    hadWindow = false;
    if (closed && !inUse(active) && came && inUse(came) && visible(came)) return focus(came);
    if (!ours() || screen() === "more") return;
    if (active && active !== document.body && !root.contains(active)) return;
    if (inUse(active) && active !== stopgap) { lostAt = undefined; return; }
    if (came && came !== stopgap && came.isConnected && !came.closest("[inert]")) {
      if (inUse(came)) { lostAt = undefined; return focus(came); }
      lostAt ??= performance.now();
      const left = lostAt + COMES_BACK_MS - performance.now();
      if (left > 0) return later(left);
    }
    const first = root.querySelector<HTMLElement>("[data-rf-first]:not(:disabled)");
    if (first) {
      clearTimeout(wait); wait = stopgap = undefined;
      if (first !== active) changedUnderTheFinger();
      focus(first);
    } else if (inUse(active)) return;
    else if (!late) { if (!wait) later(STOPGAP_MS); }
    else {
      const other = [...root.querySelectorAll<HTMLElement>(TARGETS)].find(el => visible(el) && !el.closest(".rf-cap-top-actions"));
      if (other) { changedUnderTheFinger(); stopgap = other; focus(other); }
    }
  }
  function move(arrow: Arrow, area: ParentNode) {
    const active = inUse(document.activeElement) ? document.activeElement : came?.isConnected ? came : null;
    const all = [...area.querySelectorAll<HTMLElement>(TARGETS)].filter(el => el !== active && visible(el));
    if (!active || !area.contains(active)) {
      const first = all.find(el => el.matches("[data-rf-first]")) ?? all[0];
      if (first) focus(first);
      return;
    }
    // The buttons of one row stay in their order, also when a narrow window puts some of them on the next line.
    const row = active.closest("[data-rf-row]"), side = arrow === "left" ? -1 : arrow === "right" ? 1 : 0;
    if (row && side) {
      const inRow = [...row.querySelectorAll<HTMLElement>(TARGETS)].filter(el => el === active || visible(el));
      const beside = inRow[inRow.indexOf(active as HTMLElement) + side];
      if (beside) { walkedTo = beside; stopgap = undefined; return focus(beside); }
    }
    const next = all[nearestBox(active.getBoundingClientRect(), all.map(el => el.getBoundingClientRect()), arrow)];
    if (!next) return;
    walkedTo = next;
    stopgap = undefined;
    focus(next);
  }
  /** OK goes through the choices of a list, and the arrows always go on to the next part. */
  function chooseNext(list: HTMLSelectElement) {
    const count = list.options.length;
    for (let i = 1; i < count; i++) {
      const at = (list.selectedIndex + i) % count;
      if (list.options[at].disabled) continue;
      list.selectedIndex = at;
      list.dispatchEvent(new Event("change", { bubbles: true }));
      return;
    }
  }
  function onKey(e: KeyboardEvent) {
    const target = e.target instanceof Element ? e.target : document.body;
    if (!root || screen() === "clips") return;
    if (target !== document.body && target !== document.documentElement && !root.contains(target)) return;
    if (e.ctrlKey || e.altKey || e.metaKey) return;
    // Nobody can mean something that is not on the screen yet.
    if (screen() === "empty") { e.preventDefault(); e.stopImmediatePropagation(); return; }
    // A window belongs to the stage even when a click left the selection nowhere.
    const area = topWindow();
    const arrow = arrows[e.key], ok = e.key === "Enter" || e.key === " " || (allowSelect() && e.key === "Select"), text = !!target.closest(TEXT);
    const back = e.key === "Escape" || e.key === "Backspace";
    if (arrow || ok || e.key === "Tab") used();
    const take = () => { e.preventDefault(); e.stopImmediatePropagation(); };
    // Stop confirmation requires the full 1 s guard even after moving with an arrow, so a rapid R+O cannot confirm by accident.
    const okAllowed = screen() === "confirm" ? settled() : (seen || settled());
    if (ok && !text && (e.repeat || !okAllowed)) return take();
    if (!ok && !back && !e.repeat) seen = true;
    if (area) return onWindowKey(e, area, take, { arrow, ok, text });
    if (!ours() || text) return;
    if (back) { take(); if (!e.repeat) goBack(e.key); return; }
    const inLiveMenu = screen() === "menu" || screen() === "confirm";
    const menu = root.querySelector<HTMLElement>(inLiveMenu ? "[data-rf-live-menu]" : ".rf-cap-more-popover");
    if (menu) {
      let step: -1 | 1 | 0 = 0;
      if (inLiveMenu && arrow) {
        const action = resolveMenuButton("as_now", screen() === "confirm" ? "confirm" : "menu", arrow as SixButton);
        step = action.kind === "prev" ? -1 : action.kind === "next" ? 1 : 0;
      } else if (arrow) {
        step = arrow === "down" || arrow === "right" ? 1 : -1;
      } else if (e.key === "Tab") {
        step = e.shiftKey ? -1 : 1;
      }
      if (!step) {
        if (ok && e.key === "Select" && document.activeElement instanceof HTMLElement) {
          take();
          document.activeElement.click();
        }
        return;
      }
      take();
      const items = [...menu.querySelectorAll<HTMLElement>(TARGETS)], at = items.indexOf(document.activeElement as HTMLElement);
      items[Math.max(0, Math.min(items.length - 1, at + step))]?.focus();
      return;
    }
    const active = document.activeElement;
    if (active instanceof HTMLSelectElement) {
      if (active !== walkedTo) return;
      if (ok) { take(); chooseNext(active); return; }
    }
    if (ok && e.key === "Select" && active instanceof HTMLElement) {
      take();
      active.click();
      return;
    }
    if (!arrow) return;
    take();
    move(arrow, root);
  }
  /** The same in every window: the selection stays inside, the arrows move it, OK presses, and Back closes. */
  function onWindowKey(e: KeyboardEvent, area: HTMLElement, take: () => void, { arrow, ok, text }: { arrow?: Arrow; ok: boolean; text: boolean }) {
    // Every window closes itself with Escape.
    if (e.key === "Escape") return;
    if (e.key === "Backspace" && !text) { take(); if (!e.repeat) goBack(e.key); return; }
    if (!arrow && !ok && e.key !== "Tab") return;
    if (!keepInside(area)) return take();
    const active = document.activeElement as HTMLElement;
    if (e.key === "Tab") {
      const all = [...area.querySelectorAll<HTMLElement>(TARGETS)].filter(visible), at = all.indexOf(active);
      take(); walkedTo = undefined;
      return focus(all[(at + (e.shiftKey ? -1 : 1) + all.length) % all.length]);
    }
    if (ok) {
      if (e.key !== "Enter" && !(allowSelect() && e.key === "Select")) return;
      if (active.matches(TICK)) { take(); active.click(); }
      else if (active === walkedTo && active instanceof HTMLSelectElement) { take(); chooseNext(active); }
      else if (e.key === "Select") { take(); active.click(); }
      return;
    }
    // A text keeps its arrows. Someone who came with the arrows can go on with up and down.
    if (text && (active !== walkedTo || arrow === "left" || arrow === "right" || active.matches("textarea"))) return;
    if (active instanceof HTMLSelectElement && active !== walkedTo) return;
    take();
    move(arrow!, area);
  }
  function used() { setKeys(true); setPressed(true); }
  function onPointer(e: PointerEvent) {
    if (e.button === 3 || e.button === 4) return; // Back and Forward. An air mouse sends them for a key.
    // Browsers also report a movement when the page changes under a mouse that lies still.
    const moved = mouse && (mouse.x !== e.clientX || mouse.y !== e.clientY);
    mouse = { x: e.clientX, y: e.clientY };
    if (moved || e.type === "pointerdown") { setKeys(false); setPressed(false); walkedTo = undefined; }
  }
  function onFocus() {
    const active = document.activeElement;
    if (active?.closest(WINDOW) && !active.matches(TARGETS)) queueMicrotask(() => keep());
    if (active instanceof HTMLElement && !active.closest(`${WINDOW}, [data-rf-live-menu], .rf-cap-more-popover`)) came = active;
    setSelected(!active ? "other" : active.matches("[data-rf-start-delay]") ? "start" : active.matches("[data-rf-review-clips]") ? "clips"
      : active.matches("[data-rf-stop]") ? "stop" : active.matches("[data-rf-change-camera]") ? "camera" : "other");
  }

  createEffect(on(screen, (now, before) => {
    if (before !== undefined) { since = performance.now(); seen = false; }
    if (now === "more") queueMicrotask(() => root?.querySelector<HTMLElement>(".rf-cap-more-popover button:not(:disabled)")?.focus({ preventScroll: true }));
    else queueMicrotask(() => keep());
  }));
  onMount(() => {
    if (!options.whole) return;
    const life = new AbortController(), signal = life.signal;
    window.addEventListener("keydown", onKey, { capture: true, signal });
    window.addEventListener("pointermove", onPointer, { capture: true, passive: true, signal });
    window.addEventListener("pointerdown", onPointer, { capture: true, passive: true, signal });
    // Also in the saved clips, so the stage shows the selection when Back returns to it.
    onCleanup(watchBackKeys(used));
    onCleanup(() => { life.abort(); clearTimeout(wait); });
  });

  return {
    /** Use as the `ref` of the screen. It comes and goes with the saved clips. */
    attach(el: HTMLElement) {
      if (!options.whole) return;
      root = el;
      const watch = new MutationObserver(() => keep());
      watch.observe(el, { childList: true, subtree: true, attributes: true, attributeFilter: ["disabled", "inert", "open"] });
      el.addEventListener("focusin", onFocus);
      queueMicrotask(() => keep());
      onCleanup(() => {
        watch.disconnect();
        clearTimeout(wait); wait = lostAt = came = undefined; hadWindow = false;
        if (root === el) root = undefined;
      });
    },
    /** Show the selection. False after a mouse or a finger was used. */
    keys,
    /** Someone really pressed a key last. */
    pressed,
    selected,
    /** What a press does has just changed by itself, so the next second belongs to the guard. */
    changed: changedUnderTheFinger,
    /** False for the first second of a screen. */
    settled,
  };
}
