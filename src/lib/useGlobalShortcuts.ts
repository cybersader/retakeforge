import { createEffect, createMemo, onCleanup, onMount } from "solid-js";
import {
  dispatchCommand,
  dispatchCommandById,
  type Command,
} from "./commands";
import { useCommandRegistry } from "./commands";
import { dedupeCommands, resolveCommand } from "./commandList";
import { isTypingTarget } from "./useHotkey";
import { log } from "../logger";
import {
  globalBindings,
  globalComboFor,
  toAccelerator,
  setBindResults,
  hasTauri,
  type GlobalBindResult,
} from "./globalKeymap";

export { hasTauri };

interface FocusGuardDocument {
  hasFocus: () => boolean;
  activeElement: Element | null;
  querySelector: (selectors: string) => Element | null;
}

/**
 * OS-global delivery ignores whatever external app owns focus. When RetakeForge itself is
 * focused, however, the same typing and overlay guards as ordinary in-app dispatch apply.
 * Focused-panel scope deliberately does not apply to OS-global delivery.
 */
export function focusedGlobalGuardReason(
  command: Command,
  doc: FocusGuardDocument = document,
): string | undefined {
  if (!doc.hasFocus()) return undefined;
  if (isTypingTarget(doc.activeElement)) return "Finish typing before running this action";
  const overlay = doc.querySelector("[data-overlay]");
  if (!overlay) return undefined;
  const scope = overlay.getAttribute("data-overlay") || null;
  if (!scope || command.group !== scope) return "Close the active overlay before running this action";
  return undefined;
}

/**
 * Bridges the OS-level global hotkeys to the command registry. Both global and local id
 * dispatch resolve the same last registration. Persisted unknown/ineligible ids are omitted
 * from the OS registration set, but stay visible in Settings so the user can remove them.
 */
export function useGlobalShortcuts() {
  const reg = useCommandRegistry();
  if (!hasTauri()) return;

  // Rust → resolve and run the canonical command.
  onMount(async () => {
    const { listen } = await import("@tauri-apps/api/event");
    const un = await listen<{ id: string; atMs: number }>("forge-command", (event) => {
      const { id, atMs } = event.payload;
      // Both sides read the clock of this computer.
      const invocation = { source: "global" as const, ageMs: Math.max(0, Date.now() - atMs) };
      const commands = reg?.commands() ?? [];
      const command = resolveCommand(commands, id);
      if (!command) {
        void dispatchCommandById(commands, id, invocation);
        return;
      }
      const blocked = focusedGlobalGuardReason(command);
      if (blocked) {
        log.warn("global", blocked, {
          combo: globalComboFor(id) ?? "unknown",
          command: id,
        });
        return;
      }
      void dispatchCommand(command, invocation);
    });
    // The desktop (not us) changed a portal-owned key: adopt the re-derived set.
    const unChanged = await listen<GlobalBindResult[]>("forge-global-shortcuts-changed", (event) => {
      setBindResults(byId(event.payload ?? []));
    });
    onCleanup(() => {
      un();
      unChanged();
    });
  });

  // Re-register only when the persisted keymap OR the canonical eligible-id/title set changes.
  // Ordinary mode mount churn does not touch the desktop, but a new explicit-false override does
  // immediately release/block that id rather than leaving a stale OS claim behind.
  const globalCommandSnapshot = createMemo(
    () => {
      const commands = dedupeCommands(reg?.commands() ?? []).filter(
        (command) => command.globalEligible !== undefined || command.id in globalBindings(),
      );
      const signature = commands
        .map((command) => `${command.id}:${command.globalEligible === true ? "1" : "0"}:${command.title}`)
        .join("\n");
      return { commands, signature };
    },
    undefined,
    { equals: (a, b) => a?.signature === b?.signature },
  );
  createEffect(() => {
    const binds = globalBindings();
    const commands = globalCommandSnapshot().commands;
    void apply(
      binds,
      (id) => resolveCommand(commands, id)?.title ?? id,
      (id) => resolveCommand(commands, id)?.globalEligible === true,
    );
  });
}

const byId = (results: GlobalBindResult[]): Record<string, GlobalBindResult> => {
  const out: Record<string, GlobalBindResult> = {};
  for (const result of results) out[result.id] = result;
  return out;
};

async function apply(
  binds: Record<string, string>,
  labelFor: (id: string) => string,
  eligible: (id: string) => boolean,
) {
  try {
    const { invoke } = await import("@tauri-apps/api/core");
    const bindings = Object.entries(binds)
      .filter(([id, combo]) => typeof combo === "string" && eligible(id))
      .map(([id, combo]) => ({
        id,
        accelerator: toAccelerator(combo),
        label: labelFor(id),
      }));
    const results = await invoke<GlobalBindResult[]>("set_global_shortcuts", { bindings });
    setBindResults(byId(results));
  } catch (error) {
    log.warn("global", "set_global_shortcuts failed", { error: String(error) });
  }
}
