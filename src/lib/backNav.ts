/**
 * Back must never leave or reload the app. A mouse side button, Alt+Left, a Back key and a swipe
 * all end up in the browser history, so one extra entry always lies on top of the page. Going back
 * only removes that entry, the page stays, and the entry is put back at once.
 */

/** Returns true when it used the press. Otherwise the handler registered before it gets a turn. */
export type BackHandler = () => boolean;

const handlers: BackHandler[] = [];
const keyWatchers = new Set<() => void>();
let installed = false;

/**
 * Some remotes and air mice send one press in two forms, for example a Back key and the side button. The form
 * that comes first acts. Another form shortly after belongs to the same press. The same form again is a new press.
 */
const SAME_PRESS_MS = 300;
let last: { form: string; at: number } | undefined;
function secondForm(form: string) {
  const now = performance.now();
  if (last && last.form !== form && now - last.at < SAME_PRESS_MS) return true;
  last = { form, at: now };
  return false;
}
/** The other form can also come when the button is let go. */
function letGo(form: string) {
  if (last?.form === form) last.at = performance.now();
}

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
  if (!secondForm("history")) goBack();
}

/** For Back keys that a screen has to read itself, such as Escape and Backspace. */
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
let sideButtonDown = false;
function onSideButton(event: MouseEvent) {
  if (event.button !== 3 && event.button !== 4) return;
  event.preventDefault();
  if (event.button !== 3) return;
  const down = event.type === "mousedown";
  // Act when it goes down, together with a key of the same press. Some hosts only report that it was let go.
  if (down || !sideButtonDown) {
    if (!secondForm("button")) goBack();
  } else letGo("button");
  sideButtonDown = down;
}

function backForm(event: KeyboardEvent) {
  // Some remotes only fill in the code.
  if (event.key === "BrowserBack" || event.key === "GoBack" || event.code === "BrowserBack") return "BrowserBack";
  if (event.key === "Escape") return "Escape";
  if (event.key === "Backspace" && !(event.target instanceof Element && event.target.closest(TEXT_FIELD))) return "Backspace";
}
function onBackKeyUp(event: KeyboardEvent) {
  const form = backForm(event);
  if (form) letGo(form);
}

function onBackKey(event: KeyboardEvent) {
  // On a Mac, Option and Left moves by a word in a text.
  const altLeft = event.key === "ArrowLeft" && event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey &&
    !/mac/i.test(navigator.platform);
  const form = altLeft ? "Alt+Left" : event.ctrlKey || event.altKey || event.metaKey ? undefined : backForm(event);
  if (!form) return;
  for (const watcher of keyWatchers) watcher();
  const again = !event.repeat && secondForm(form);
  // Escape and Backspace mean other things in a window or a text, so the screen reads them itself.
  if (!again && (form === "Escape" || form === "Backspace")) return;
  event.preventDefault();
  event.stopImmediatePropagation();
  if (!again && !event.repeat) goBack();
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
  window.addEventListener("mousedown", onSideButton, true);
  window.addEventListener("mouseup", onSideButton, true);
  window.addEventListener("keyup", onBackKeyUp, true);
  window.addEventListener("keydown", onBackKey, true);
  window.addEventListener("contextmenu", onContextMenu, true);
}

/** Tells when a Back key was used, in whatever form. Most of them never reach the screen. */
export function watchBackKeys(watcher: () => void): () => void {
  keyWatchers.add(watcher);
  return () => { keyWatchers.delete(watcher); };
}

export function registerBackHandler(handler: BackHandler): () => void {
  handlers.push(handler);
  return () => {
    const index = handlers.indexOf(handler);
    if (index >= 0) handlers.splice(index, 1);
  };
}
