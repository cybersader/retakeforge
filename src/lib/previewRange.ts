/** The footage that a player was opened with. */
export interface PreviewRange {
  /** The Take, whatever footage it has. */
  take: string;
  key: string;
  first: number;
  last: number;
  growing: boolean;
}

/** Which footage a Take has, for whoever keeps something that was made from it. */
export function footageOf(take: { bufferRange: { firstGopIndex: number; lastGopIndex: number } } | undefined): string | undefined {
  return take && `${take.bufferRange.firstGopIndex}-${take.bufferRange.lastGopIndex}`;
}

/**
 * Tells when an opened Take needs a new player. A Take that records grows every second and keeps its
 * player. Undo, Redo and Rewind move the ends of a Take that does not record, or make one shorter, and
 * then the player would go on showing footage that is not in it.
 */
export function followRange<T extends Omit<PreviewRange, "key">>(): (
  mounted: (T & { key: string }) | undefined,
  now: T | undefined,
) => (T & { key: string }) | undefined {
  let seen: T | undefined;
  return (mounted, now) => {
    const before = seen;
    seen = now;
    if (!now) return undefined;
    const same =
      mounted && before && before.take === now.take && before.first === now.first &&
      (before.last === now.last || (before.growing && now.last > before.last));
    return same ? mounted : { ...now, key: `${now.take}:${now.first}-${now.last}` };
  };
}
