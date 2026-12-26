/**
 * Back must never leave or reload the app. A mouse side button, Alt+Left, a Back key and a swipe
 * all end up in the browser history, so one extra entry always lies on top of the page. Going back
 * only removes that entry, the page stays, and the entry is put back at once.
 */

/** Returns true when it used the press. Otherwise the handler registered before it gets a turn. */
export type BackHandler = () => boolean;

const handlers: BackHandler[] = [];
let installed = false;

function coverHistory() {
  const state: unknown = window.history.state;
  if (state && typeof state === "object" && (state as { rfBack?: unknown }).rfBack === true) return;
  try {
    window.history.pushState({ ...(state as object | null), rfBack: true }, "");
  } catch {
    // Ignore history restrictions in sandboxed contexts.
  }
}

function onPopState(event: PopStateEvent) {
  // Only Forward can arrive on the extra entry.
  if ((event.state as { rfBack?: unknown } | null)?.rfBack === true) return;
  coverHistory();
  goBack();
}

/** For a screen whose remote also sends Back as Escape or Backspace. */
export function goBack() {
  for (let i = handlers.length - 1; i >= 0; i--) {
    if (handlers[i]()) return;
  }
}

/**
 * Browsers can skip the extra entry, because no person's action created it, and then a first Back does
 * nothing. So take the side buttons and the Back keys here, which also keeps them out of the history.
 * Other ways back, for example a swipe, still arrive as `popstate`.
 */
function onSideButton(event: MouseEvent) {
  if (event.button !== 3 && event.button !== 4) return;
  event.preventDefault();
  if (event.button === 3) goBack();
}

function onBackKey(event: KeyboardEvent) {
  // On a Mac, Option and Left moves by a word in a text.
  const altLeft = event.key === "ArrowLeft" && event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey &&
    !/mac/i.test(navigator.platform);
  // While delayed video plays, a Back key belongs to the remote control of the picture.
  const backKey = (event.key === "BrowserBack" || event.key === "GoBack") && !document.querySelector(".lb");
  if (!altLeft && !backKey) return;
  event.preventDefault();
  event.stopImmediatePropagation();
  if (!event.repeat) goBack();
}

const TEXT_FIELD = 'textarea, input:not([type]), input:is([type="text"], [type="search"], [type="url"], [type="email"], [type="password"], [type="tel"], [type="number"])';

/** The delayed picture fills the capture screen. Only a window on top of it has text to copy. */
function onPicture(target: Element) {
  return !!target.closest(".rf-capture") && !target.closest('dialog, [role="dialog"]');
}

/** Text fields and selected text keep their menu with copy. Everywhere else it would offer Back and Reload. */
function onContextMenu(event: MouseEvent) {
  const target = event.target instanceof Element ? event.target : undefined;
  const field = target?.closest<HTMLInputElement | HTMLTextAreaElement>(TEXT_FIELD);
  if (field ? !field.disabled : (target as HTMLElement | undefined)?.isContentEditable) return;
  const selection = window.getSelection();
  if (target && !onPicture(target) && selection?.toString() && selection.containsNode(target, true)) return;
  event.preventDefault();
}

/** Call once, before the first screen is drawn. */
export function installNavigationGuard() {
  if (installed || typeof window === "undefined" || !window.history) return;
  installed = true;
  coverHistory();
  window.addEventListener("popstate", onPopState);
  window.addEventListener("mouseup", onSideButton, true);
  window.addEventListener("keydown", onBackKey, true);
  window.addEventListener("contextmenu", onContextMenu, true);
}

export function registerBackHandler(handler: BackHandler): () => void {
  handlers.push(handler);
  return () => {
    const index = handlers.indexOf(handler);
    if (index >= 0) handlers.splice(index, 1);
  };
}
