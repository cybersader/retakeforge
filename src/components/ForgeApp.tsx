import { createSignal, createEffect, onMount, onCleanup, Show } from "solid-js";
import { WorkspacePicker } from "./WorkspacePicker";
import { AppFrame } from "./AppFrame";
import type { ProjectSource } from "../state/projectStore";
import { log } from "../logger";

/**
 * ForgeApp — top-level flow for the new UI: WorkspacePicker (front door) until a
 * project is opened, then the AppFrame mode shell. The brand in AppFrame returns
 * here. `source` (the Tauri-backed ProjectSource under `?data=live`) is threaded to
 * AppFrame unchanged.
 *
 * The opened-project id isn't wired into the store yet — every project opens the
 * same store (demo / seeded). When workspace/project CRUD lands, `onOpen(id)` will
 * load that project (storage.rs) before mounting AppFrame.
 */
const OPENED_KEY = "rf-opened-project";
// Hygiene: the short-lived auto-reopen build stored this in localStorage — remove the
// stale key so it can't resurface if the storage choice ever changes again.
try { localStorage.removeItem(OPENED_KEY); } catch { /* private mode */ }
const readOpened = () => {
  try { const v = sessionStorage.getItem(OPENED_KEY); return v != null ? Number(v) : undefined; } catch { return undefined; }
};
const writeOpened = (id: number | undefined) => {
  try { if (id == null) sessionStorage.removeItem(OPENED_KEY); else sessionStorage.setItem(OPENED_KEY, String(id)); } catch { /* private mode */ }
};

export function ForgeApp(props: { source?: ProjectSource }) {
  // Show the project picker on every app launch so the user chooses which project to open,
  // including any recovered project card, instead of auto-opening silently. Keep the opened id
  // in sessionStorage only so a mid-session webview reload stays in the active project while
  // a full app restart still opens on the picker. Diagnostic mount logs track unexpected reloads.
  const [opened, setOpenedRaw] = createSignal<number | undefined>(readOpened());
  const [openNotice, setOpenNotice] = createSignal<string | undefined>();
  const setOpened = (id: number | undefined, notice?: string) => {
    setOpenNotice(notice);
    writeOpened(id);
    setOpenedRaw(id);
  };
  onMount(() => log.info("forge", `ForgeApp MOUNTED (opened restored = ${opened() ?? "undefined"})`));
  onCleanup(() => log.info("forge", "ForgeApp CLEANUP (being torn down / reloaded)"));
  createEffect(() => log.info("forge", `opened := ${opened() ?? "undefined"}`));
  return (
    <Show
      when={opened() != null}
      fallback={<WorkspacePicker onOpen={(id, notice) => setOpened(id, notice)} />}
    >
      <AppFrame
        source={props.source}
        initialNotice={openNotice()}
        onDismissInitialNotice={() => setOpenNotice(undefined)}
        onHome={() => { log.warn("forge", "onHome() → setOpened(undefined) [brand clicked?]"); setOpened(undefined); }}
        onOpenProject={(id) => setOpened(id)}
      />
    </Show>
  );
}
