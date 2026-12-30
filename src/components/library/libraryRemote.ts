import { createSignal } from "solid-js";

/** After a screen change, OK presses nothing for this long. A double press or a held key must not act on the new screen. */
export const SCREEN_CHANGE_HOLD_MS = 1000;
/** A cursor that only trembles, or a page that moves below it, is not a person at the mouse. */
const POINTER_MOVE_PX = 6;

const TEXT_FIELD = "textarea, select, [contenteditable], input:not([type=checkbox], [type=radio], [type=button])";

export type RemoteKey = "up" | "down" | "left" | "right" | "ok" | "back";

export function remoteKey(event: Pick<KeyboardEvent, "key" | "ctrlKey" | "metaKey" | "altKey" | "shiftKey" | "isComposing">): RemoteKey | undefined {
  if (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey || event.isComposing) return;
  switch (event.key) {
    case "ArrowUp": return "up";
    case "ArrowDown": return "down";
    case "ArrowLeft": return "left";
    case "ArrowRight": return "right";
    case "Enter": case "Select": return "ok";
    case "Escape": case "Backspace": return "back";
  }
}

const inside = (target: EventTarget | null, selector: string) => target instanceof Element && !!target.closest(selector);
/** Text fields, sliders and menus use the arrows and OK themselves. */
export const keepsItsKeys = (target: EventTarget | null) => inside(target, `${TEXT_FIELD}, [role="slider"], [role="menu"], [data-own-arrows]`);
/** In a text field, Backspace deletes and Escape belongs to the field. */
export const isTextField = (target: EventTarget | null) => inside(target, TEXT_FIELD);

/** A window on top of the page owns every key. Ignore an ancestor container wrapping `within`. */
export const windowOnTop = (within?: Element) =>
  [...document.querySelectorAll("dialog[open], [data-overlay]")].some(
    el => !within || (!el.contains(within) && el !== within),
  );

/**
 * True after a key of a remote, false after the mouse. The saved clips can open because of a key press,
 * so this listens from the start and not only while they are open.
 */
const [remoteInUse, setRemoteInUse] = createSignal(false);
export { remoteInUse, setRemoteInUse };
let pointerFrom: { x: number; y: number } | undefined;
/** Where a menu of the right mouse button opened, while it may still be open. */
let contextMenu: { x: number; y: number } | undefined;
/** Someone who walks with Tab uses a keyboard. Their Enter opens the page of today. */
let tabbed = false;

/** Right after a context menu, Escape only closes that menu. */
export function closesContextMenu(event: KeyboardEvent) {
  const closes = !!contextMenu && event.key === "Escape";
  contextMenu = undefined;
  return closes;
}

/** True when the mouse really moved since the last key, or since the last time this was true. */
export function pointerMoved(event: Pick<PointerEvent, "screenX" | "screenY">) {
  if (!pointerFrom) {
    pointerFrom = { x: event.screenX, y: event.screenY };
    return false;
  }
  if (Math.hypot(event.screenX - pointerFrom.x, event.screenY - pointerFrom.y) < POINTER_MOVE_PX) return false;
  pointerFrom = { x: event.screenX, y: event.screenY };
  return true;
}

if (typeof window !== "undefined") {
  const options = { capture: true, passive: true };
  window.addEventListener("keydown", event => {
    if (event.key === "Tab") {
      tabbed = true;
      return void setRemoteInUse(false);
    }
    pointerFrom = undefined;
    if (keepsItsKeys(event.target)) return;
    // Typed letters and Space say nothing about a remote.
    const key = remoteKey(event);
    if (key && key !== "ok" && key !== "back") {
      tabbed = false;
      setRemoteInUse(true);
    }
    // Inside the saved clips, OK decides this itself.
    else if (key === "ok" && !tabbed && !document.activeElement?.closest("dialog, main[data-rf-library]")) setRemoteInUse(true);
  }, options);
  // `backNav` takes the press of a real Back key for itself, but not its release.
  window.addEventListener("keyup", event => {
    if (event.key !== "BrowserBack" && event.key !== "GoBack" && event.code !== "BrowserBack") return;
    pointerFrom = undefined;
    tabbed = false;
    setRemoteInUse(true);
  }, options);
  window.addEventListener("pointermove", event => {
    // An open menu keeps the mouse for itself. Browsers also report moves without any movement.
    if (contextMenu && Math.hypot(event.screenX - contextMenu.x, event.screenY - contextMenu.y) >= POINTER_MOVE_PX) contextMenu = undefined;
    if (remoteInUse() && event.pointerType !== "touch" && pointerMoved(event)) setRemoteInUse(false);
  }, options);
  // After the click has reached its button. A layout that changes earlier would move the button away.
  window.addEventListener("click", event => {
    contextMenu = undefined;
    if (event.detail === 0) return; // Enter on a button is a click too.
    tabbed = false;
    if (remoteInUse()) setTimeout(() => setRemoteInUse(false));
  }, options);
  // Most places have no menu. By the end of the event that is decided, so this does not listen on the way in.
  window.addEventListener("contextmenu", event => {
    contextMenu = event.defaultPrevented ? undefined : { x: event.screenX, y: event.screenY };
  });
}

export interface Box { left: number; right: number; top: number; bottom: number }

/** Boxes in reading order, as the rows a person sees. */
export function visualRows<T extends Box>(boxes: readonly T[]): T[][] {
  const rows: T[][] = [];
  for (const box of boxes) {
    const row = rows[rows.length - 1];
    if (row && box.top < row[0].bottom && box.bottom > row[0].top) row.push(box);
    else rows.push([box]);
  }
  return rows;
}

/**
 * The index an arrow leads to, or undefined at the edge. Left and right follow the reading order. Up and down
 * go to the nearest clip in the next row, measured from `column`, so a short row does not change the column.
 */
export function nextInGrid(boxes: readonly Box[], from: number, key: "up" | "down" | "left" | "right", column: number): number | undefined {
  if (key === "left") return from > 0 ? from - 1 : undefined;
  if (key === "right") return from < boxes.length - 1 ? from + 1 : undefined;
  const rows = visualRows(boxes.map(({ left, right, top, bottom }, index) => ({ left, right, top, bottom, index })));
  const row = rows[rows.findIndex(items => items.some(item => item.index === from)) + (key === "up" ? -1 : 1)];
  if (!row) return;
  const distance = (box: Box) => Math.abs((box.left + box.right) / 2 - column);
  return row.reduce((best, box) => distance(box) < distance(best) ? box : best).index;
}
