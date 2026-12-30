import { createStore } from "solid-js/store";
import { createSignal, createMemo, For, Show } from "solid-js";
import { ViewportControls, type ViewportControlsValue } from "../shared/ViewportControls";
import { OverflowBar, type OverflowItem } from "../shared/OverflowBar";
import { TakeTile, type TakeTileData } from "../shared/TakeTile";
import { Icon } from "../shared/Icon";
import { Compare } from "./Compare";
import { useProject } from "../../state/projectStore";
import { useCommands } from "../../lib/commands";


/**
 * Review: single-take deep-view mode layout:
 *   ┌────────┬──────────────┬────────┐
 *   │ takes  │  viewport    │  meta  │  takes = segment-scoped peer takes
 *   │ sidebar│  transport   │  rail  │  meta  = tags / notes / state
 *   └────────┴──────────────┴────────┘
 * Stacks to one column below ~600px.
 *
 * Compare (A/B two takes) is a sub-workflow of Review rather than a peer mode.
 * It opens as a scoped overlay (`\` or the Compare action, with A = active take
 * and B = focused take) over the Review body. While open, `data-overlay="Compare"`
 * scopes shortcuts so only Compare's keys fire while Review's keys stay suppressed.
 *
 * Reuses <ViewportControls> (viewport style/sizing only, no layout controls)
 * and <OverflowBar>.
 */

const TAGS = ["b-roll ready", "needs trim", "favorite"];

function TakesSidebar(props: {
  takes: TakeTileData[];
  focused: number | undefined;
  onFocus: (id: number) => void;
}) {
  const proj = useProject();
  return (
    <div class="grid-cell-flex bg-surface-raised" style={{ "grid-area": "takes" }}>
      <div class="flex items-center justify-between border-b border-border px-2.5 py-2">
        <span class="text-xs text-text-secondary">
          Takes in <span class="font-medium text-text-primary">Intro</span>
        </span>
        <span class="rounded-full bg-surface-inset px-1.5 text-[10px] text-text-secondary">{props.takes.length}</span>
      </div>
      <div class="module-content gap-1.5 overflow-y-auto p-2">
        <For each={props.takes}>
          {(t) => (
            <TakeTile
              take={t}
              focused={t.takeId === props.focused}
              onClick={() => {
                if (t.takeId != null) props.onFocus(t.takeId);
                if (t.segmentId != null && t.takeId != null)
                  proj.actions.setTakeState(t.segmentId, t.takeId, "active");
              }}
            />
          )}
        </For>
      </div>
    </div>
  );
}

function MetaRail() {
  return (
    <div class="grid-cell-flex gap-3 overflow-y-auto bg-surface-raised p-3" style={{ "grid-area": "rail" }}>
      <div>
        <div class="mb-1 text-xs font-semibold uppercase tracking-wide text-text-secondary">Segment</div>
        <div class="text-sm text-text-primary">Intro</div>
      </div>
      <div>
        <div class="mb-1.5 text-xs font-semibold uppercase tracking-wide text-text-secondary">Tags</div>
        <div class="flex flex-wrap gap-1.5">
          <For each={TAGS}>
            {(t) => (
              <span class="rounded-full border border-accent-border bg-accent-soft px-2 py-0.5 text-xs text-accent">
                {t}
              </span>
            )}
          </For>
          <button class="rounded-full border border-dashed border-border px-2 py-0.5 text-xs text-text-secondary hover:border-accent-border hover:text-accent">
            ＋ add
          </button>
        </div>
      </div>
      <div>
        <div class="mb-1.5 text-xs font-semibold uppercase tracking-wide text-text-secondary">Note</div>
        <div class="min-h-16 rounded-md border border-border bg-surface-inset p-2 text-sm text-text-secondary">
          Re-record the opening line. Stumbled on the product name.
        </div>
      </div>
    </div>
  );
}

function Transport() {
  const btn = "flex h-8 items-center justify-center rounded px-2 text-text-primary hover:bg-surface-inset";
  return (
    <div class="flex shrink-0 items-center gap-1.5 bg-surface-raised px-2 py-1.5">
      <button class={btn} title="Previous take (K)">◂ K</button>
      <button class="flex h-9 w-9 items-center justify-center rounded-full bg-accent text-accent-contrast hover:bg-accent-hover" title="Play / pause">▶</button>
      <button class={btn} title="Next take (J)">J ▸</button>
      <div class="mx-2 h-1.5 flex-1 overflow-hidden rounded-full bg-surface-inset">
        <div class="h-full w-1/3 rounded-full bg-accent" />
      </div>
      <span class="font-mono text-xs text-text-secondary">00:15 / 00:47</span>
    </div>
  );
}

export function Review() {
  const proj = useProject();
  // Review is scoped to one Segment, the first of the project.
  const segment = () => proj.project.segments[0];
  const takes = createMemo(() => { const s = segment(); return s ? proj.takeTiles(s.id) : []; });
  // Nothing is chosen until the person chooses it: A and D change what is in the video.
  const [focusedId, setFocusedId] = createSignal<number | undefined>();
  const focused = () => takes().find((t) => t.takeId === focusedId())?.takeId;
  const heading = () => {
    const take = takes().find((t) => t.takeId === focused());
    const name = segment()?.label ?? `Segment ${segment()?.id}`;
    return take ? `${name}, Take ${take.n}` : "Choose a Take";
  };
  const activeId = () => takes().find((t) => t.current)?.takeId;
  const moveFocus = (d: number) => {
    const list = takes();
    const i = list.findIndex((t) => t.takeId === focused());
    const next = i < 0 ? list.at(d > 0 ? 0 : -1) : list[(i + d + list.length) % list.length];
    if (next?.takeId != null) setFocusedId(next.takeId);
  };
  const onFocused = (state: "active" | "discarded" | "alternative") => {
    const id = focused();
    const on = segment();
    if (on && id != null) proj.actions.setTakeState(on.id, id, state);
  };

  // Compare sub-workflow: B = focused take, A = active take. If focus is already on
  // the active take, fall back to the next distinct take so A ≠ B.
  const [compareB, setCompareB] = createSignal<number | null>(null);
  const openCompare = () => {
    const a = activeId();
    const f = focused();
    if (f == null) return;
    let b: number | null = f;
    if (b === a) b = takes().find((t) => t.takeId !== a)?.takeId ?? null;
    if (b != null) setCompareB(b);
  };

  // Review commands (segment-scoped take audition + launch Compare).
  useCommands([
    { id: "review.next", title: "Next take", group: "Review", keys: ["j"], run: () => moveFocus(1) },
    { id: "review.prev", title: "Previous take", group: "Review", keys: ["k"], run: () => moveFocus(-1) },
    { id: "review.active", title: "Set focused take active", group: "Review", keys: ["a"], run: () => onFocused("active") },
    { id: "review.alt", title: "Mark focused as alternative", group: "Review", keys: ["shift+a"], run: () => onFocused("alternative") },
    { id: "review.discard", title: "Discard focused take", group: "Review", keys: ["d"], run: () => onFocused("discarded") },
    { id: "review.compare", title: "Compare focused take with active", group: "Review", keys: ["\\"], run: openCompare },
  ]);

  const actions = (): OverflowItem[] => [
    { id: "active", label: "Set active", icon: <Icon name="star" size={13} />, variant: "primary", title: "Set as active take (A)", onClick: () => onFocused("active") },
    { id: "compare", label: "Compare", icon: <Icon name="swap" size={13} />, title: "Compare focused take with active (\\)", onClick: openCompare },
    { id: "split", label: "Split", icon: <Icon name="cut" size={13} />, title: "Split take (S)" },
    { id: "tag", label: "Tag", icon: <Icon name="tag" size={13} />, title: "Add tag (T)" },
    { id: "note", label: "Note", icon: <Icon name="pencil" size={13} />, title: "Add note (N)" },
    { id: "discard", label: "Discard", icon: <Icon name="trash" size={13} />, title: "Discard take (D)", onClick: () => onFocused("discarded") },
  ];

  const [vp, setVp] = createStore<ViewportControlsValue>({
    size: "m",
    forceAspect: "auto",
    statsOverlay: false,
    force2Col: false,
  });
  return (
    <div class="relative flex min-h-0 flex-1 flex-col bg-surface text-text-primary">
      <div class="flex shrink-0 items-center gap-3 border-b border-border px-3 py-1.5">
        <span class="text-xs text-text-secondary">{heading()} · <span class="font-mono">J/K</span> across takes · <span class="font-mono">\</span> compare</span>
        <div class="flex-1" />
        <OverflowBar items={actions()} class="max-w-[60%] justify-end" />
      </div>

      <div
        class="grid min-h-0 flex-1 gap-1 bg-border p-1
          [grid-template-columns:minmax(0,1fr)] [grid-template-rows:auto_1fr_auto]
          [grid-template-areas:'viewport'_'takes'_'rail']
          narrow:[grid-template-columns:160px_minmax(0,1fr)_300px] narrow:[grid-template-rows:minmax(0,1fr)]
          narrow:[grid-template-areas:'takes_viewport_rail']"
      >
        <TakesSidebar takes={takes()} focused={focused()} onFocus={setFocusedId} />

        {/* viewport column */}
        <div class="grid-cell-flex gap-1 bg-border" style={{ "grid-area": "viewport" }}>
          <div class="zone-fill">
            <div class="relative flex flex-1 items-center justify-center bg-black text-5xl text-text-secondary">
              <div class="absolute left-1.5 top-1.5 rounded bg-black/55 px-2 py-0.5 text-xs text-white backdrop-blur-sm">
                Review, {heading()}
              </div>
              <Icon name="play" size={32} />
              <Show when={vp.statsOverlay}>
                <div class="absolute bottom-1.5 left-1.5 rounded bg-black/50 px-1.5 py-1 font-mono text-[10px] text-gray-200 backdrop-blur-sm">
                  00:15 / 00:47
                </div>
              </Show>
              <ViewportControls
                value={vp}
                onChange={(k, val) => setVp(k as keyof ViewportControlsValue, val as never)}
                onFullscreen={() => {}}
                show={{ force2Col: false, manualResize: false }}
              />
            </div>
          </div>
          <Transport />
        </div>

        <MetaRail />
      </div>

      {/* Compare sub-workflow — scoped overlay over the Review body */}
      <Show when={compareB() != null}>
        <div data-overlay="Compare" class="absolute inset-0 z-40 flex flex-col bg-surface/95 backdrop-blur-sm">
          <Compare
            seg={segment()?.id}
            takeA={activeId()}
            takeB={compareB()!}
            onClose={() => setCompareB(null)}
          />
        </div>
      </Show>
    </div>
  );
}
