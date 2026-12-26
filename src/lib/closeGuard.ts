import { hasTauri } from "./globalKeymap";

/**
 * Keep the window open while something is not saved. Use it only for that time: the desktop host
 * waits for this page before it closes the window, so nobody should have to wait without a reason.
 */
export function holdWindowOpen(onClose: () => void): () => void {
  let released = false;
  let unlisten: (() => void) | undefined;
  const beforeUnload = (event: BeforeUnloadEvent) => {
    event.preventDefault();
    event.returnValue = true; // WebView2 and older WebKit still need this.
  };
  window.addEventListener("beforeunload", beforeUnload);
  if (hasTauri()) {
    void import("@tauri-apps/api/window")
      .then(({ getCurrentWindow }) => getCurrentWindow().onCloseRequested(event => {
        if (released) return;
        event.preventDefault();
        onClose();
      }))
      .then(stop => { if (released) stop(); else unlisten = stop; })
      .catch(error => console.error("Could not hold the window open", error));
  }
  return () => {
    released = true;
    window.removeEventListener("beforeunload", beforeUnload);
    unlisten?.();
  };
}

export async function closeWindow() {
  if (!hasTauri()) return window.close();
  const { getCurrentWindow } = await import("@tauri-apps/api/window");
  await getCurrentWindow().destroy();
}
