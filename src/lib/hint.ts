import { batch, createEffect, createMemo, createSignal, onCleanup, untrack } from "solid-js";
import type { StartSettings } from "../ipc/startSettings";

// One fixed flag per lesson in replay-settings.json. Never reorder or reuse a position.
const names = ["play", "drag", "picture", "start", "end", "whole", "save", "other", "menu", "stop",
  "gallery", "clip", "buttons"] as const;
export type HintName = typeof names[number];
const fresh = "0000000000000";

/** Owned by the stage, so closing the bar or menu only pauses the time spent reading. */
export function createHints(settings?: StartSettings, visible = () => true) {
  const [local, setLocal] = createSignal(fresh);
  const [generation, reset] = createSignal(0);
  const left = new Map<HintName, number>();
  // A slow first read may arrive after someone learned a hint. Both answers still count.
  const flags = () => {
    const stored = settings?.get("learnedHints") ?? fresh;
    return [...local()].map((bit, i) => bit === "1" ? bit : stored[i]).join("");
  };
  function write(value: string) {
    setLocal(value);
    // A hint must never overwrite an unreadable file or dismiss its warning.
    if (settings && !settings.unreadable()) settings.set("learnedHints", value);
  }
  function learned(name: HintName) {
    untrack(() => {
      const i = names.indexOf(name), before = flags();
      if (before[i] === "0") write(before.slice(0, i) + "1" + before.slice(i + 1));
    });
  }
  return {
    learned,
    again() {
      batch(() => { reset(n => n + 1); left.clear(); write(fresh); });
    },
    /** Call once per slot. Return no name while another message takes its place. */
    during(place: () => HintName | undefined) {
      const showing = createMemo(() => {
        const name = visible() ? place() : undefined;
        return name && flags()[names.indexOf(name)] === "0" ? name : undefined;
      });
      createEffect(() => {
        const name = showing(), current = generation();
        if (!name) return;
        const ms = left.get(name) ?? (name === "play" ? 6000 : name === "drag" ? 8000 : 20_000);
        const from = performance.now(), timer = setTimeout(() => learned(name), ms);
        onCleanup(() => {
          clearTimeout(timer);
          if (current === generation()) left.set(name, ms - (performance.now() - from));
        });
      });
      return showing;
    },
  };
}
export type Hints = ReturnType<typeof createHints>;
