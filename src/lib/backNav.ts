export interface BackHandlerEntry {
  active: () => boolean;
  handle: () => boolean;
}

const stack: BackHandlerEntry[] = [];
let listenerAttached = false;

function hasActiveEntry(): boolean {
  return stack.some(entry => entry.active());
}

function pushSentinel() {
  if (typeof window === "undefined" || typeof window.history?.pushState !== "function") return;
  const state = window.history.state;
  if (state && typeof state === "object" && (state as { rfBack?: unknown }).rfBack === true) return;
  try {
    const next = state && typeof state === "object" ? { ...state, rfBack: true } : { rfBack: true };
    window.history.pushState(next, "");
  } catch {
    // Ignore history restrictions in sandboxed contexts.
  }
}

function onPopState() {
  for (let i = stack.length - 1; i >= 0; i--) {
    if (stack[i].handle()) {
      if (hasActiveEntry()) pushSentinel();
      return;
    }
  }
}

export function syncBackSentinel() {
  if (hasActiveEntry()) pushSentinel();
}

export function registerBackHandler(entry: BackHandlerEntry): () => void {
  if (typeof window !== "undefined" && !listenerAttached) {
    listenerAttached = true;
    window.addEventListener("popstate", onPopState);
  }
  stack.push(entry);
  syncBackSentinel();
  return () => {
    const idx = stack.indexOf(entry);
    if (idx >= 0) stack.splice(idx, 1);
  };
}
