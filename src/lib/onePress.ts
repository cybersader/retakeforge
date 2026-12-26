/** Presses of Save closer together than this are one press: a double click, a bouncing button or a held key.
 * A slow double click takes up to 500 ms, and desktops wait up to 660 ms before a held key repeats. Someone who
 * means a second moment is slower than that. */
export const ONE_PRESS_MS = 700;
/** The picture itself moves on by less than this between two such presses. */
const SAME_MOMENT_MS = 2000;

/** Tells whether a press still belongs to the one before it. `part` names what would be saved and `atMs` where it
 * lies, so a press after someone chose something else always counts. */
export function createPressGuard(now = () => performance.now()) {
  let last = { at: -Infinity, part: "", atMs: 0 };
  return (part: string, atMs = 0) => {
    const before = last;
    last = { at: now(), part, atMs };
    return last.at - before.at < ONE_PRESS_MS && part === before.part && Math.abs(atMs - before.atMs) < SAME_MOMENT_MS;
  };
}
