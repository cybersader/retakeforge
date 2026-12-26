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

function onPopState() {
  coverHistory();
  for (let i = handlers.length - 1; i >= 0; i--) {
    if (handlers[i]()) return;
  }
}

const TEXT_FIELD = 'textarea, input:not([type]), input:is([type="text"], [type="search"], [type="url"], [type="email"], [type="password"], [type="tel"], [type="number"])';

/** Text fields keep their menu with cut, copy and paste. Everywhere else it would offer Back and Reload. */
function onContextMenu(event: MouseEvent) {
  const target = event.target instanceof Element ? event.target : undefined;
  const field = target?.closest<HTMLInputElement | HTMLTextAreaElement>(TEXT_FIELD);
  if (field ? !field.disabled && !field.readOnly : (target as HTMLElement | undefined)?.isContentEditable) return;
  event.preventDefault();
}

/** Call once, before the first screen is drawn. */
export function installNavigationGuard() {
  if (installed || typeof window === "undefined" || !window.history) return;
  installed = true;
  coverHistory();
  window.addEventListener("popstate", onPopState);
  window.addEventListener("contextmenu", onContextMenu, true);
}

export function registerBackHandler(handler: BackHandler): () => void {
  handlers.push(handler);
  return () => {
    const index = handlers.indexOf(handler);
    if (index >= 0) handlers.splice(index, 1);
  };
}
