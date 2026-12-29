import { createStore } from "solid-js/store";
import { ViewportControls, type ViewportControlsValue } from "../shared/ViewportControls";
import { OverflowBar, type OverflowItem } from "../shared/OverflowBar";
import { Icon } from "../shared/Icon";
import { useProject } from "../../state/projectStore";
import { useCommands } from "../../lib/commands";

/**
 * Compare: side-by-side A/B take comparison with synced playback:
 *   ┌──────────┬──────────┐
 *   │  view A  │  view B  │   each pane has its own viewport + controls
 *   ├──────────┼──────────┤
 *   │  time A  │  time B  │   synced timelines
 *   ├──────────┴──────────┤
 *   │   action bar        │   play both / swap / pick winner / close
 *   └─────────────────────┘
 * Stacks A-over-B on phone widths. Reuses <ViewportControls> and <OverflowBar>.
 *
 * Compare is a sub-workflow launched as a scoped overlay from Review (A = active take,
 * B = auditioned take) rather than a top-level peer mode. `props.onClose` dismisses the
 * overlay, and picking a winner closes it too. A/B/Esc/`\` are registered in group="Compare"
 * so they fire while the overlay is open while the parent mode's keys stay suppressed.
 * Props default to the standalone demo so it renders without a host.
 */

function Pane(props: {
  area: string;
  label: string;
  accent: "success" | "accent";
  sub: string;
}) {
  const [vp, setVp] = createStore<ViewportControlsValue>({
    size: "m", forceAspect: "auto", statsOverlay: false, force2Col: false,
  });
  const border = props.accent === "success" ? "border-l-success" : "border-l-accent";
  return (
    <div class="grid-cell-flex" style={{ "grid-area": props.area }}>
      <div class="relative flex flex-1 items-center justify-center bg-black text-4xl text-text-secondary">
        <div class={`absolute left-2 top-2 rounded border-l-[3px] bg-black/60 px-2 py-0.5 text-xs text-white backdrop-blur-sm ${border}`}>
          {props.label}
        </div>
        <Icon name="play" size={28} />
        <span class="absolute bottom-2 right-2 rounded bg-black/60 px-2 py-0.5 font-mono text-[10px] text-text-secondary">
          00:18 / {props.sub}
        </span>
        <ViewportControls
          value={vp}
          onChange={(k, val) => setVp(k as keyof ViewportControlsValue, val as never)}
          onFullscreen={() => {}}
          show={{ force2Col: false, manualResize: false }}
        />
      </div>
    </div>
  );
}

function Timeline(props: { area: string; label: string; accent: "success" | "accent"; class?: string }) {
  const border = props.accent === "success" ? "border-l-success" : "border-l-accent";
  return (
    <div
      class={`flex flex-col gap-1 border-l-[3px] bg-surface-raised px-2.5 py-1.5 ${border} ${props.class ?? ""}`}
      style={{ "grid-area": props.area }}
    >
      <span class="text-[9px] font-semibold uppercase tracking-wide text-text-secondary">{props.label}</span>
      <div class="relative h-4 flex-1 rounded bg-surface-inset">
        <div class="absolute left-0 top-0 h-full w-2/5 rounded bg-accent/40" />
        <div class="absolute left-2/5 top-[-2px] h-[20px] w-0.5 bg-white" />
      </div>
    </div>
  );
}

export function Compare(props?: {
  seg?: number;
  takeA?: number;
  takeB?: number;
  onClose?: () => void;
}) {
  const proj = useProject();
  const seg = () => props?.seg ?? proj.project.segments[0]?.id ?? 0;
  const tiles = () => proj.takeTiles(seg());
  const activeId = () => tiles().find((t) => t.current)?.takeId;
  const takeA = () => props?.takeA ?? activeId() ?? tiles()[0]?.takeId ?? 0;
  const takeB = () =>
    props?.takeB ?? tiles().find((t) => t.takeId !== takeA())?.takeId ?? 0;
  const tileOf = (id: number) => tiles().find((t) => t.takeId === id);
  const dur = (id: number) => tileOf(id)?.dur ?? "00:00";

  const close = () => props?.onClose?.();
  const keepActive = (takeId: number) => {
    proj.actions.setTakeState(seg(), takeId, "active");
    close(); // picking a winner is decisive → dismiss the overlay
  };

  useCommands([
    { id: "compare.keepA", title: "Keep A active", group: "Compare", keys: ["a"], run: () => keepActive(takeA()) },
    { id: "compare.keepB", title: "Keep B active", group: "Compare", keys: ["b"], run: () => keepActive(takeB()) },
    { id: "compare.close", title: "Close compare", group: "Compare", keys: ["escape", "\\"], run: close },
  ]);

  const actions = (): OverflowItem[] => [
    { id: "play", label: "Play both", icon: <Icon name="play" size={13} />, variant: "primary", title: "Play both synced" },
    { id: "swap", label: "Swap A/B", icon: <Icon name="swap" size={13} />, title: "Swap A/B" },
    { id: "winA", label: `Keep A (${dur(takeA())})`, icon: <Icon name="star" size={13} />, title: "Set A as active take (A)", onClick: () => keepActive(takeA()) },
    { id: "winB", label: `Keep B (${dur(takeB())})`, icon: <Icon name="star" size={13} />, title: "Set B as active take (B)", onClick: () => keepActive(takeB()) },
    { id: "close", label: "Close", icon: <Icon name="x" size={13} />, title: "Exit compare (Esc)", onClick: close },
  ];

  return (
    <div class="flex min-h-0 flex-1 flex-col bg-surface text-text-primary">
      <div class="flex shrink-0 items-center gap-3 border-b border-border px-3 py-1.5">
        <span class="text-xs text-text-secondary">
          Compare A and B, synced
        </span>
        <div class="flex-1" />
        <button
          onClick={close}
          title="Close compare (Esc)"
          aria-label="Close compare"
          class="flex items-center justify-center rounded border border-border p-1 text-text-secondary hover:text-text-primary"
        >
          <Icon name="x" size={12} />
        </button>
      </div>

      <div
        class="grid min-h-0 flex-1 gap-1 bg-border p-1
          [grid-template-columns:minmax(0,1fr)] [grid-template-rows:minmax(0,1fr)_minmax(0,1fr)_56px_56px]
          [grid-template-areas:'viewA'_'viewB'_'timeA'_'actionbar']
          narrow:[grid-template-columns:1fr_1fr] narrow:[grid-template-rows:minmax(0,1fr)_72px_56px]
          narrow:[grid-template-areas:'viewA_viewB'_'timeA_timeB'_'actionbar_actionbar']"
      >
        <Pane area="viewA" label="A" accent="success" sub={dur(takeA())} />
        <Pane area="viewB" label="B" accent="accent" sub={dur(takeB())} />
        <Timeline area="timeA" label="Take A timeline (synced)" accent="success" />
        <Timeline area="timeB" label="Take B timeline (synced)" accent="accent" class="hidden narrow:flex" />

        <div class="flex items-center bg-surface-raised px-3" style={{ "grid-area": "actionbar" }}>
          <OverflowBar items={actions()} class="w-full" />
        </div>
      </div>
    </div>
  );
}
