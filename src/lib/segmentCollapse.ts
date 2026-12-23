/**
 * segmentCollapse holds session-scoped per-segment collapse state at module level so
 * per-card chevrons, header expand/collapse-all controls, and CaptureEdit keyboard commands
 * share the same set.
 */
import { createSignal } from "solid-js";

export const [collapsedSegs, setCollapsedSegs] = createSignal<Set<number>>(new Set());

export const isSegCollapsed = (id: number) => collapsedSegs().has(id);

export function toggleSegCollapse(id: number): void {
  setCollapsedSegs((prev) => {
    const n = new Set(prev);
    if (n.has(id)) n.delete(id);
    else n.add(id);
    return n;
  });
}

/** All-at-once: collapsed=true adds every id, false clears the whole set. */
export function setAllSegsCollapsed(ids: number[], collapsed: boolean): void {
  if (collapsed) setCollapsedSegs(new Set(ids));
  else setCollapsedSegs(new Set<number>());
}

/** True only when there is something to expand (every id currently collapsed). */
export function allSegsCollapsed(ids: number[]): boolean {
  return ids.length > 0 && ids.every((id) => collapsedSegs().has(id));
}
