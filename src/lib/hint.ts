import { createEffect, createSignal, onCleanup } from "solid-js";

/** A hint that teaches one thing and then goes for good. `learned` says that someone has done it. Otherwise it goes
 * after it has been on the screen for `limitMs` in all. It is only remembered until Replay closes. */
export function createHint(text: string, limitMs: number) {
  const [over, setOver] = createSignal(false);
  let left = limitMs;
  return {
    learned: () => { setOver(true); },
    /** Call once in the component that has a place for the hint. The text is empty whenever it must not show. */
    during(when: () => boolean) {
      const shows = () => !over() && when();
      createEffect(() => {
        if (!shows()) return;
        const from = performance.now(), timer = setTimeout(() => setOver(true), left);
        onCleanup(() => { clearTimeout(timer); left -= performance.now() - from; });
      });
      return () => shows() ? text : "";
    },
  };
}
export type Hint = ReturnType<typeof createHint>;
