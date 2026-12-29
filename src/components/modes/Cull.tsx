import { createSignal, createMemo, For, Show } from "solid-js";
import { TakeTile, type TakeTileData } from "../shared/TakeTile";
import { Icon } from "../shared/Icon";
import { type CullGroupView } from "../../demo/sampleProject";
import { useProject } from "../../state/projectStore";
import { useCommands } from "../../lib/commands";
import type { TakeState } from "../../types/primitives";

/**
 * Cull — Darktable-style triage. Segments are groups; each group's takes are a
 * responsive auto-fill grid of <TakeTile>s. Top bar filters the working set by
 * state and controls tile size.
 *
 * Reuses the shared <TakeTile> at scale (grid) — the same tile Review uses in its
 * sidebar — proving the component holds up grid-heavy.
 */

// Decorative per-segment color chips are intentionally omitted.

const SIZE = {
  s: "[grid-template-columns:repeat(auto-fill,minmax(140px,1fr))] gap-1.5",
  m: "[grid-template-columns:repeat(auto-fill,minmax(200px,1fr))] gap-2",
  l: "[grid-template-columns:repeat(auto-fill,minmax(280px,1fr))] gap-2.5",
} as const;
type Size = keyof typeof SIZE;

const FILTERS = ["all", "active", "alternative", "discarded"] as const;
type Filter = (typeof FILTERS)[number];

export function Cull() {
  const proj = useProject();
  const [size, setSize] = createSignal<Size>("m");
  const [filter, setFilter] = createSignal<Filter>("all");

  const visibleTakes = (g: CullGroupView) =>
    filter() === "all" ? g.takes : g.takes.filter((t) => t.state === filter());

  // ── multi-select (Darktable-style triage) ──────────────────────────────────
  const [selected, setSelected] = createSignal<Set<number>>(new Set());
  let anchor: number | undefined; // range-select anchor
  // flattened visible take order + a takeId → segmentId lookup (for batch actions)
  const flat = createMemo(() =>
    proj.cullGroups().flatMap((g) => visibleTakes(g)).filter((t) => t.takeId != null),
  );
  const segOf = createMemo(() => new Map(flat().map((t) => [t.takeId!, t.segmentId!] as [number, number])));

  const clickTile = (t: TakeTileData, e: MouseEvent) => {
    const id = t.takeId;
    if (id == null) return;
    if (e.metaKey || e.ctrlKey) {
      setSelected((s) => { const n = new Set(s); n.has(id) ? n.delete(id) : n.add(id); return n; });
      anchor = id;
    } else if (e.shiftKey && anchor != null) {
      const ids = flat().map((x) => x.takeId!);
      const a = ids.indexOf(anchor), b = ids.indexOf(id);
      if (a >= 0 && b >= 0) setSelected(new Set(ids.slice(Math.min(a, b), Math.max(a, b) + 1)));
    } else {
      setSelected(new Set([id]));
      anchor = id;
    }
  };
  const clearSel = () => setSelected(new Set<number>());
  const applyState = (state: TakeState) => {
    const segs = segOf();
    for (const id of selected()) { const seg = segs.get(id); if (seg != null) proj.actions.setTakeState(seg, id, state); }
    clearSel();
  };
  const setActiveSel = () => {
    const ids = [...selected()];
    if (ids.length === 1) { const seg = segOf().get(ids[0]); if (seg != null) proj.actions.setTakeState(seg, ids[0], "active"); }
    clearSel();
  };

  // Triage commands (bare keys — registered only while Cull is mounted).
  useCommands([
    { id: "cull.filter.all", title: "Show all takes", group: "Cull", keys: ["1"], run: () => setFilter("all") },
    { id: "cull.filter.active", title: "Show active", group: "Cull", keys: ["2"], run: () => setFilter("active") },
    { id: "cull.filter.alt", title: "Show alternatives", group: "Cull", keys: ["3"], run: () => setFilter("alternative") },
    { id: "cull.filter.disc", title: "Show discarded", group: "Cull", keys: ["4"], run: () => setFilter("discarded") },
    { id: "cull.size.s", title: "Tile size: small", group: "Cull", keys: ["s"], run: () => setSize("s") },
    { id: "cull.size.m", title: "Tile size: medium", group: "Cull", keys: ["m"], run: () => setSize("m") },
    { id: "cull.size.l", title: "Tile size: large", group: "Cull", keys: ["l"], run: () => setSize("l") },
    { id: "cull.sel.active", title: "Set selected active (if 1)", group: "Cull", keys: ["a"], run: setActiveSel },
    { id: "cull.sel.alt", title: "Mark selected alternative", group: "Cull", keys: ["g"], run: () => applyState("alternative") },
    { id: "cull.sel.discard", title: "Discard selected", group: "Cull", keys: ["d"], run: () => applyState("discarded") },
    { id: "cull.sel.clear", title: "Clear selection", group: "Cull", keys: ["escape"], run: clearSel },
  ]);

  return (
    <div class="flex min-h-0 flex-1 flex-col bg-surface text-text-primary">
      {/* mode context strip: filters + size */}
      <div class="flex shrink-0 flex-wrap items-center gap-3 border-b border-border px-3 py-1.5">
        <div class="flex items-center gap-1">
          <span class="mr-1 text-[10px] uppercase tracking-wide text-text-secondary">Show</span>
          <For each={FILTERS}>
            {(f) => (
              <button
                onClick={() => setFilter(f)}
                class={
                  "rounded-full px-2.5 py-0.5 text-xs capitalize " +
                  (filter() === f
                    ? "bg-accent text-accent-contrast"
                    : "border border-border text-text-secondary hover:text-text-primary")
                }
              >
                {f}
              </button>
            )}
          </For>
        </div>

        <div class="flex-1" />

        <div class="inline-flex gap-px rounded bg-surface-inset p-0.5">
          <For each={["s", "m", "l"] as Size[]}>
            {(s) => (
              <button
                onClick={() => setSize(s)}
                class={
                  "rounded-[3px] px-2 py-0.5 text-xs font-medium uppercase " +
                  (size() === s ? "bg-accent text-accent-contrast" : "text-text-secondary hover:text-text-primary")
                }
              >
                {s}
              </button>
            )}
          </For>
        </div>
      </div>

      {/* scrollable segment groups */}
      <div class="min-h-0 flex-1 overflow-y-auto">
        <For each={proj.cullGroups()}>
          {(g) => (
            <section class="border-b border-border last:border-b-0">
              <div class="group sticky top-0 z-10 flex items-center gap-2 bg-surface-raised/95 px-3 py-2 backdrop-blur">

                <span class="text-sm font-medium text-text-primary">{g.name}</span>
                <span class="rounded-full bg-surface-inset px-1.5 text-[10px] text-text-secondary">
                  {visibleTakes(g).length}/{g.takes.length}
                </span>
                <div class="flex-1" />
                <div class="flex items-center gap-0.5 opacity-0 transition-opacity group-hover:opacity-100">
                  <button
                    title="Move segment up"
                    onClick={() => proj.actions.moveSegment(g.segmentId, -1)}
                    class="rounded px-1 text-text-secondary hover:bg-surface-inset hover:text-text-primary"
                  >
                    ▲
                  </button>
                  <button
                    title="Move segment down"
                    onClick={() => proj.actions.moveSegment(g.segmentId, 1)}
                    class="rounded px-1 text-text-secondary hover:bg-surface-inset hover:text-text-primary"
                  >
                    ▼
                  </button>
                </div>
              </div>
              <div class={"grid p-3 " + SIZE[size()]}>
                <For each={visibleTakes(g)}>
                  {(t) => (
                    <TakeTile
                      take={t}
                      selected={t.takeId != null && selected().has(t.takeId)}
                      onClick={(e) => clickTile(t, e)}
                    />
                  )}
                </For>
              </div>
            </section>
          )}
        </For>
      </div>

      {/* batch action bar — appears when takes are selected */}
      <Show when={selected().size > 0}>
        <div class="flex shrink-0 items-center gap-2 border-t border-border bg-surface-raised px-3 py-2">
          <span class="text-sm text-text-primary">{selected().size} selected</span>
          <div class="flex-1" />
          <Show when={selected().size === 1}>
            <button onClick={setActiveSel} class="inline-flex items-center gap-1.5 rounded-md bg-accent px-3 py-1.5 text-sm font-medium text-accent-contrast hover:bg-accent-hover">
              <Icon name="star" size={13} /> Set active <span class="font-mono text-[10px] opacity-70">A</span>
            </button>
          </Show>
          <button onClick={() => applyState("alternative")} class="rounded-md border border-border px-3 py-1.5 text-sm text-text-primary hover:bg-surface-inset">
            Alternative <span class="font-mono text-[10px] text-text-secondary">G</span>
          </button>
          <button onClick={() => applyState("discarded")} class="inline-flex items-center gap-1.5 rounded-md border border-border px-3 py-1.5 text-sm text-text-primary hover:bg-surface-inset">
            <Icon name="trash" size={13} /> Discard <span class="font-mono text-[10px] text-text-secondary">D</span>
          </button>
          <button onClick={clearSel} class="rounded-md px-3 py-1.5 text-sm text-text-secondary hover:text-text-primary">
            Clear <span class="font-mono text-[10px]">Esc</span>
          </button>
        </div>
      </Show>
    </div>
  );
}
