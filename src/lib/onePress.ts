/** Presses of Save closer together than this are one press: a double click, a bouncing button or a held key.
 * A slow double click takes up to 500 ms, and desktops wait up to 660 ms before a held key repeats. Someone who
 * means a second moment is slower than that. */
export const ONE_PRESS_MS = 700;
/** Nobody presses this fast on purpose. It is a key that is held down and arrives as separate presses. */
const HELD_MS = 100;

/** Tells whether a press of Save still belongs to the one before it. A lost clip is worse than two alike, so
 * anything that shows a new wish has to call `clear`: another button or key, or a Save that was refused. */
export function createPressGuard(now = () => performance.now()) {
  let from = -Infinity, seen = -Infinity;
  const recent = () => now() - from < ONE_PRESS_MS;
  return {
    recent,
    clear() { from = seen = -Infinity; },
    /** True when this press is to be ignored. That does not make the time longer, except for a held key. */
    press() {
      const again = recent(), held = now() - seen < HELD_MS;
      seen = now();
      if (!again || held) from = seen;
      return again;
    },
  };
}
