import { batch, createRenderEffect, createMemo, createSignal, onCleanup, untrack } from "solid-js";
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
  const spent = new Map<HintName, number>(), reading = new Map<HintName, number>();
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
  function retire(name: HintName) {
    untrack(() => {
      const i = names.indexOf(name), before = flags();
      if (before[i] === "0") write(before.slice(0, i) + "1" + before.slice(i + 1));
    });
  }
  return {
    learned(name: HintName) {
      // Pressing Play is all its hint asks for, so the words go at once.
      if (name === "play") return retire(name);
      // A press that only revealed the directions does not prove anyone read them. A drag hides
      // its prompt on pointer down, before the edge has moved far enough to count.
      const from = reading.get(name);
      if (from === undefined && name !== "drag") return;
      if ((spent.get(name) ?? 0) + (from === undefined ? 0 : performance.now() - from) >= 500) retire(name);
    },
    again() {
      batch(() => { reset(n => n + 1); spent.clear(); reading.clear(); write(fresh); });
    },
    /** Call once per slot. Return no name while another message takes its place. */
    during(place: () => HintName | undefined) {
      const showing = createMemo(() => {
        const name = visible() ? place() : undefined;
        return name && flags()[names.indexOf(name)] === "0" ? name : undefined;
      });
      createRenderEffect(() => {
        const name = showing(), current = generation();
        if (!name) return;
        const limit = name === "play" ? 6000 : name === "drag" ? 8000 : 20_000;
        const before = spent.get(name) ?? 0, from = performance.now();
        reading.set(name, from);
        const timer = setTimeout(() => retire(name), limit - before);
        onCleanup(() => {
          clearTimeout(timer);
          reading.delete(name);
          if (current === generation()) spent.set(name, before + performance.now() - from);
        });
      });
      return showing;
    },
  };
}
export type Hints = ReturnType<typeof createHints>;
