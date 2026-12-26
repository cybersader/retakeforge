import { createEffect, createSignal, on, onCleanup, onMount } from "solid-js";
import { goBack } from "../../lib/backNav";

/** An OK this soon after the screen changed was meant for the screen before. */
export const OK_GUARD_MS = 1000;
/** Without the usual button, for example while no camera is found, something else is selected after this time. */
const STOPGAP_MS = 700;
const TARGETS = "button:not(:disabled), select:not(:disabled), a[href]";
const WINDOW = "[data-overlay], dialog[open]";
const TEXT = 'textarea, input, [contenteditable=""], [contenteditable="true"], [contenteditable="plaintext-only"]';

type Arrow = "left" | "right" | "up" | "down";
const arrows: Record<string, Arrow> = { ArrowLeft: "left", ArrowRight: "right", ArrowUp: "up", ArrowDown: "down" };
export type Selected = "start" | "clips" | "choice" | "stop" | "other";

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
    const score = gap + 2 * aside + middle / 10;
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
  /** Names what is on the screen. `playing` is the picture alone, `clips` is not ours. */
  screen: () => string;
  /** Left or right on the start button. Returns false when there is nothing to pick. */
  pickDelay: (arrow: "left" | "right") => boolean;
}) {
  const { screen } = options;
  // Before the first press nobody knows whether this is a remote, so the selection shows until a mouse moves.
  const [keys, setKeys] = createSignal(true);
  const [pressed, setPressed] = createSignal(false);
  const [selected, setSelected] = createSignal<Selected>("other");
  let root: HTMLElement | undefined;
  let since = performance.now();
  /** Someone used another key since the screen changed, so they have seen it and mean the next OK. */
  let seen = false;
  let stopgap: Element | undefined, wait: ReturnType<typeof setTimeout> | undefined;
  /** A list that was reached with the arrows. For anyone else it keeps its usual keys. */
  let walkedTo: Element | undefined;
  let mouse: { x: number; y: number } | undefined;

  const ours = () => screen() !== "playing" && screen() !== "clips";
  const windowOpen = () => !!document.querySelector(WINDOW);
  const settled = () => performance.now() - since >= OK_GUARD_MS;
  const inUse = (el: Element | null) => !!el && el !== document.body && el.isConnected && !el.matches(":disabled") && !el.closest("[inert]");
  const visible = (el: Element) => !el.closest("[inert]") && el.getClientRects().length > 0;

  function focus(el: HTMLElement) {
    el.focus({ preventScroll: true });
    el.scrollIntoView?.({ block: "nearest" });
  }
  /** Puts the selection back whenever its button went away or was switched off. */
  function keep() {
    if (!root || !ours() || screen() === "more" || windowOpen()) return;
    const active = document.activeElement;
    if (active && active !== document.body && !root.contains(active)) return;
    if (inUse(active) && active !== stopgap) return;
    const first = root.querySelector<HTMLElement>("[data-rf-first]:not(:disabled)");
    if (first) {
      clearTimeout(wait); wait = stopgap = undefined;
      focus(first);
    } else if (!wait && !inUse(active)) wait = setTimeout(() => {
      wait = undefined;
      if (!root || !ours() || screen() === "more" || windowOpen() || inUse(document.activeElement)) return;
      const other = [...root.querySelectorAll<HTMLElement>(TARGETS)].find(el => visible(el) && !el.closest(".rf-cap-top-actions"));
      if (other) { stopgap = other; focus(other); }
    }, STOPGAP_MS);
  }
  function move(arrow: Arrow, area: ParentNode) {
    const active = document.activeElement;
    const all = [...area.querySelectorAll<HTMLElement>(TARGETS)].filter(el => el !== active && visible(el) &&
      // The start button picks the delay with left and right, so these are not stops on the way.
      !el.closest("[data-rf-duration]"));
    if (!inUse(active)) {
      const first = all.find(el => el.matches("[data-rf-first]")) ?? all[0];
      if (first) focus(first);
      return;
    }
    const next = all[nearestBox(active!.getBoundingClientRect(), all.map(el => el.getBoundingClientRect()), arrow)];
    if (!next) return;
    walkedTo = next;
    stopgap = undefined;
    focus(next);
  }
  function choose(list: HTMLSelectElement, step: number, around = false) {
    const count = list.options.length;
    for (let i = 1; i <= count; i++) {
      let at = list.selectedIndex + step * i;
      if (around) at = (at + count) % count;
      const option = list.options[at];
      if (!option) return;
      if (option.disabled) continue;
      if (at === list.selectedIndex) return;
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
    const arrow = arrows[e.key], ok = e.key === "Enter" || e.key === " ", text = !!target.closest(TEXT);
    const back = e.key === "Escape" || e.key === "Backspace";
    if (arrow || ok || back || e.key === "Tab") { setKeys(true); setPressed(true); }
    const take = () => { e.preventDefault(); e.stopImmediatePropagation(); };
    if (ok && !text && (e.repeat || !(seen || settled()))) return take();
    if (!ok && !back && !e.repeat) seen = true;
    if (!ours() || text) return;
    if (windowOpen()) {
      // Every window closes itself with Escape.
      if (e.key === "Backspace") { take(); if (!e.repeat) goBack(); return; }
      const area = root.querySelector("dialog[open]");
      if (arrow && area?.contains(document.activeElement)) { take(); move(arrow, area); }
      return;
    }
    if (back) { take(); if (!e.repeat) goBack(); return; }
    const menu = root.querySelector<HTMLElement>(screen() === "menu" ? "[data-rf-live-menu]" : ".rf-cap-more-popover");
    if (menu) {
      const forward = arrow === "down" || arrow === "right" || (e.key === "Tab" && !e.shiftKey);
      if (!forward && !arrow && e.key !== "Tab") return;
      take();
      const items = [...menu.querySelectorAll<HTMLElement>(TARGETS)], at = items.indexOf(document.activeElement as HTMLElement);
      items[Math.max(0, Math.min(items.length - 1, at + (forward ? 1 : -1)))]?.focus();
      return;
    }
    const active = document.activeElement;
    if (active instanceof HTMLSelectElement) {
      if (active !== walkedTo) return;
      if (ok || arrow === "left" || arrow === "right") { take(); choose(active, arrow === "left" ? -1 : 1, ok); return; }
    }
    if (!arrow) return;
    take();
    if ((arrow === "left" || arrow === "right") && active?.matches("[data-rf-start-delay]") && options.pickDelay(arrow)) return;
    move(arrow, root);
  }
  function onPointer(e: PointerEvent) {
    // Browsers also report a movement when the page changes under a mouse that lies still.
    const moved = mouse && (mouse.x !== e.clientX || mouse.y !== e.clientY);
    mouse = { x: e.clientX, y: e.clientY };
    if (moved || e.type === "pointerdown") { setKeys(false); setPressed(false); walkedTo = undefined; }
  }
  function onFocus() {
    const active = document.activeElement;
    setSelected(!active ? "other" : active.matches("[data-rf-start-delay]") ? "start" : active.matches("[data-rf-review-clips]") ? "clips"
      : active.matches("[data-rf-stop]") ? "stop" : active === walkedTo && active instanceof HTMLSelectElement ? "choice" : "other");
  }

  createEffect(on(screen, (now, before) => {
    if (before !== undefined) { since = performance.now(); seen = false; }
    if (now === "more") queueMicrotask(() => root?.querySelector<HTMLElement>(".rf-cap-more-popover button:not(:disabled)")?.focus({ preventScroll: true }));
    else queueMicrotask(keep);
  }));
  onMount(() => {
    if (!options.whole) return;
    const life = new AbortController(), signal = life.signal;
    window.addEventListener("keydown", onKey, { capture: true, signal });
    window.addEventListener("pointermove", onPointer, { capture: true, passive: true, signal });
    window.addEventListener("pointerdown", onPointer, { capture: true, passive: true, signal });
    onCleanup(() => { life.abort(); clearTimeout(wait); });
  });

  return {
    /** Use as the `ref` of the screen. It comes and goes with the saved clips. */
    attach(el: HTMLElement) {
      if (!options.whole) return;
      root = el;
      const watch = new MutationObserver(keep);
      watch.observe(el, { childList: true, subtree: true, attributes: true, attributeFilter: ["disabled", "inert"] });
      el.addEventListener("focusin", onFocus);
      queueMicrotask(keep);
      onCleanup(() => { watch.disconnect(); if (root === el) root = undefined; });
    },
    /** Show the selection. False after a mouse or a finger was used. */
    keys,
    /** Someone really pressed a key last. */
    pressed,
    selected,
    /** False for the first second of a screen. */
    settled,
  };
}
