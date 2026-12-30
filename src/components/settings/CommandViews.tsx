import { For, Show, createSignal, type JSX } from "solid-js";
import {
  ACTION_CATALOG,
  markersForEntry,
  keysForEntry,
  barVisibleForEntry,
  feedsForEntry,
  type CatalogEntry,
} from "../../lib/actionCatalog";
import { setActionVisible } from "../../lib/actions";
import { STAGE_SHORT, STAGE_LABEL, markerTypes } from "../../lib/markerTypes";
import { stateLabel, TAKE_STATE_DEFS, PROJECTION_LABEL, type TakeStateDef } from "../../lib/takeStates";
import { fmtKeys } from "../../lib/commands";
import { Icon } from "../shared/Icon";

/**
 * CommandViews renders the Settings > Actions toolkit view.
 * Users inspect and edit tools as they appear in the app (the action bar, take keep-status
 * chips, and the marker palette) with a single shared inspector card. Selecting a tool
 * highlights its related representations across the sections.
 */
export function CommandViews(props: {
  onJump: (tab: string) => void; // jump to a surface's dedicated editor tab
  capturingId: string | null; // commandId currently capturing a new key (owned by ForgeSettings)
  beginCapture: (id: string | null) => void;
}) {
  // Selection can be either an action or a button-less automatic take-state so every
  // visible chip is inspectable. States with a bound action select that action; automatic
  // states select themselves and display read-only explanation facets in the inspector.
  type Sel = { kind: "action"; key: string } | { kind: "state"; key: string };
  const [sel, setSel] = createSignal<Sel>({ kind: "action", key: ACTION_CATALOG[0]?.key ?? "" });
  const setSelectedKey = (key: string) => setSel({ kind: "action", key });
  const selectedEntry = () => { const s = sel(); return s.kind === "action" ? ACTION_CATALOG.find((e) => e.key === s.key) : undefined; };
  const selectedState = () => { const s = sel(); return s.kind === "state" ? TAKE_STATE_DEFS.find((d) => d.key === s.key) : undefined; };

  // Highlight related faces by selection rather than pointer hover: clicking a tool rings
  // its matching bar chip, take-state, and marker across sections without dimming the panel
  // on every pointer pass.
  const focusEntry = () => selectedEntry();
  const litCls = (lit: boolean) =>
    "transition-all " + (lit ? "border-accent ring-1 ring-accent " : "border-border hover:border-accent ");

  // Visibility toggle confirmation with Undo: announces added/removed buttons and briefly
  // pulses newly added buttons in the preview bar so changes are clear and reversible.
  const [justToggled, setJustToggled] = createSignal<{ id: string; label: string; shown: boolean } | null>(null);
  let toggleTimer: ReturnType<typeof setTimeout> | undefined;
  const toggleVisible = (e: CatalogEntry, visible: boolean) => {
    setActionVisible(e.actionBarId!, visible);
    setJustToggled({ id: e.actionBarId!, label: e.label, shown: visible });
    clearTimeout(toggleTimer);
    toggleTimer = setTimeout(() => setJustToggled(null), 8000);
  };
  const undoToggle = () => {
    const t = justToggled();
    if (t) setActionVisible(t.id, !t.shown);
    setJustToggled(null);
  };

  // Editable hotkey pill (shared with the inspector).
  const KeyPill = (e: CatalogEntry) => {
    const capturing = () => props.capturingId === e.commandId;
    const keys = () => keysForEntry(e); // reactive — updates live when a binding changes
    return (
      <button
        onClick={(ev) => { ev.stopPropagation(); props.beginCapture(capturing() ? null : e.commandId); }}
        title="Click to rebind · Esc cancels"
        class={
          "rounded border px-1.5 py-0.5 text-[10px] font-medium " +
          (capturing()
            ? "border-accent bg-accent-soft text-accent"
            : keys().length
              ? "border-border bg-surface text-text-primary hover:border-accent"
              : "border-dashed border-border bg-surface text-text-secondary hover:border-accent")
        }
      >
        {capturing() ? "press a key…" : keys().length ? keys().map(fmtKeys).join(" / ") : "＋ key"}
      </button>
    );
  };

  // Marker glyph chips for an entry (colored by the marker type).
  const MarkerChips = (e: CatalogEntry, onClick?: () => void) => (
    <Show when={markersForEntry(e).length} fallback={<span class="text-[10px] text-text-secondary opacity-40">·</span>}>
      <span class="flex flex-wrap items-center gap-1" onClick={onClick} classList={{ "cursor-pointer": !!onClick }}>
        <For each={markersForEntry(e)}>
          {(m) => (
            <span class="inline-flex items-center gap-1 rounded border border-border bg-surface px-1.5 py-0.5 text-[10px]" title={`Marker: ${m.label}`}>
              <span style={{ color: m.color }}>{m.glyph}</span>
              <span class="text-text-secondary">{m.label}</span>
            </span>
          )}
        </For>
      </span>
    </Show>
  );

  const FeedChips = (e: CatalogEntry) => (
    <Show when={feedsForEntry(e).length} fallback={<span class="text-[10px] text-text-secondary opacity-40">·</span>}>
      <span class="flex flex-wrap gap-1">
        <For each={feedsForEntry(e)}>
          {(s) => <span title={STAGE_LABEL[s]} class="rounded bg-accent-soft px-1 py-0.5 text-[9px] font-semibold uppercase tracking-wide text-accent">{STAGE_SHORT[s]}</span>}
        </For>
      </span>
    </Show>
  );

  const BarToggle = (e: CatalogEntry) => (
    <Show when={e.actionBarId} fallback={<span class="text-[10px] text-text-secondary opacity-40">·</span>}>
      <button
        onClick={(ev) => { ev.stopPropagation(); toggleVisible(e, !barVisibleForEntry(e)); }}
        title="Show / hide this button on the Action bar"
        class={
          "rounded-full border px-2 py-0.5 text-[10px] font-medium " +
          (barVisibleForEntry(e) ? "border-accent-border bg-accent-soft text-accent" : "border-border bg-surface text-text-secondary")
        }
      >
        {barVisibleForEntry(e) ? "● shown" : "○ hidden"}
      </button>
    </Show>
  );

  const StateBadge = (e: CatalogEntry): JSX.Element =>
    e.setsState ? (
      <button onClick={(ev) => { ev.stopPropagation(); props.onJump("states"); }} title="This writes a take keep-status · edit in Take states" class="rounded border border-border bg-surface px-1.5 py-0.5 text-[10px] text-text-secondary hover:border-accent">
        → {stateLabel(e.setsState)}
      </button>
    ) : (<></>);

  // A label↔value row used inside the inspector.
  const Facet = (label: string, value: JSX.Element, hint?: string) => (
    <div class="flex items-center justify-between gap-3 border-b border-border/50 py-1.5 last:border-0">
      <span class="shrink-0 text-xs text-text-secondary" title={hint}>{label}</span>
      <span class="flex flex-wrap items-center justify-end gap-1.5">{value}</span>
    </div>
  );

  // ONE inspector — every face of an action in a single card.
  const Inspector = (e: CatalogEntry): JSX.Element => (
    <div class="rounded-xl border border-border bg-surface-inset p-3.5">
      <div class="mb-2 flex items-center gap-2.5">
        <span class="grid h-9 w-9 place-items-center rounded-lg bg-accent-soft text-lg text-accent">{e.icon}</span>
        <div class="min-w-0">
          <div class="truncate text-base font-semibold text-text-primary">{e.label}</div>
          <div class="text-[10px] uppercase tracking-wider text-text-secondary opacity-60">{e.group} action</div>
        </div>
      </div>
      <div class="flex flex-col">
        {Facet("Hotkey", KeyPill(e), "Click to rebind")}
        {Facet("On the action bar", BarToggle(e))}
        {Facet("As a marker", MarkerChips(e, () => props.onJump("markers")))}
        {Facet("Sets take state", e.setsState ? StateBadge(e) : <span class="text-[10px] text-text-secondary opacity-30">·</span>)}
        {Facet("Feeds (derived)", FeedChips(e), "Which workflow stages consume it — derived from the behavior")}
      </div>
    </div>
  );

  // Find the catalog entry that WRITES a given take-state (for the take-row keycaps).
  const entryForState = (key: string) => ACTION_CATALOG.find((e) => e.setsState === key);

  // How each AUTOMATIC state gets filed (no button writes it directly).
  const STATE_SET_BY: Record<string, string> = {
    active: "Every new take is born in this state.",
    alternative: "Retry files the prior take here, as a kept backup.",
    superseded: "Filed when a newer take replaced this one.",
    abandoned: "Rewind files the seconds it leaves out here. They stay on the disk.",
    discarded: "Discard files a take here.",
  };
  // Grayed-out value for facets that don't apply to an automatic state.
  const NA = (msg: string) => <span class="text-[10px] italic text-text-secondary opacity-50">{msg}</span>;

  // Inspector card for a button-less automatic take-state: uses the same card layout with
  // inapplicable facets grayed out and a note explaining how the state is assigned automatically.
  const StateInspector = (s: TakeStateDef): JSX.Element => (
    <div class="rounded-xl border border-border bg-surface-inset p-3.5">
      <div class="mb-2 flex items-center gap-2.5">
        <span class={"grid h-9 w-9 place-items-center rounded-lg bg-surface text-lg " + s.text}>{s.glyph}</span>
        <div class="min-w-0">
          <div class="truncate text-base font-semibold text-text-primary">{stateLabel(s.key)}</div>
          <div class="text-[10px] uppercase tracking-wider text-text-secondary opacity-60">take state · automatic</div>
        </div>
      </div>
      <div class="flex flex-col">
        {Facet("Set by", <span class="text-right text-[11px] text-text-primary">{STATE_SET_BY[s.key] ?? "Filed by the system."}</span>)}
        {Facet("Lands in output", <span class="text-[11px] text-text-primary">{PROJECTION_LABEL[s.projection]}</span>)}
        {Facet("Hotkey", NA("none · not a button"))}
        {Facet("On the action bar", NA("not a button"))}
        {Facet("Rename", <button onClick={() => props.onJump("states")} class="rounded border border-border bg-surface px-1.5 py-0.5 text-[10px] text-text-secondary hover:border-accent">Take states →</button>, "The label is yours to change; how it's filed is not")}
      </div>
      <p class="mt-2 text-[10px] leading-snug text-text-secondary opacity-70">
        No button sets this directly · it's how the app files takes when you use the other actions.
      </p>
    </div>
  );

  return (
    <div class="grid grid-cols-1 gap-3 compact:grid-cols-[1fr_18rem]">
      <div class="flex flex-col gap-3">
        <p class="text-[11px] leading-relaxed text-text-secondary">
          Your tools, as they appear in the app. Click one to highlight <b class="text-text-primary">everywhere it
          lives</b> (its button · key · marker · state) and edit its faces in the card.
        </p>
        {/* the action bar, as it appears */}
        <section class="rounded-lg border border-border bg-surface-inset p-2.5">
          <div class="mb-2 flex items-center justify-between">
            <span class="text-[10px] font-semibold uppercase tracking-wider text-text-secondary">The action bar</span>
            <button onClick={() => props.onJump("actions")} class="text-[10px] text-accent hover:underline">arrange →</button>
          </div>
          <div class="flex flex-wrap gap-1.5">
            <For each={ACTION_CATALOG.filter((e) => e.actionBarId && barVisibleForEntry(e))}>
              {(e) => (
                <span class="group/chip relative inline-flex">
                  <button
                    onClick={() => setSelectedKey(e.key)}
                    class={
                      "flex items-center gap-1.5 rounded-md border px-2 py-1 " +
                      (selectedEntry()?.key === e.key ? "bg-accent-soft " : "bg-surface ") +
                      litCls(selectedEntry()?.key === e.key) +
                      (justToggled()?.shown && justToggled()?.id === e.actionBarId ? " animate-pulse border-accent ring-1 ring-accent" : "")
                    }
                  >
                    <span class="text-sm">{e.icon}</span>
                    <span class="text-xs text-text-primary">{e.label}</span>
                    <Show when={keysForEntry(e).length}><kbd class="rounded border border-border bg-surface-inset px-1 text-[9px] text-text-secondary">{keysForEntry(e).map(fmtKeys).join("/")}</kbd></Show>
                  </button>
                  {/* Hover close button lets users hide a shown action directly from the bar,
                      mirroring the add chips in the hidden row below. */}
                  <button
                    onClick={(ev) => { ev.stopPropagation(); toggleVisible(e, false); }}
                    title="Remove this button from the action bar"
                    aria-label="Remove this button from the action bar"
                    class="absolute -right-1.5 -top-1.5 hidden h-4 w-4 items-center justify-center rounded-full border border-border bg-surface text-text-secondary shadow group-hover/chip:flex hover:border-danger hover:text-danger"
                  >
                    <Icon name="x" size={10} />
                  </button>
                </span>
              )}
            </For>
          </div>
          <Show when={ACTION_CATALOG.some((e) => e.actionBarId && !barVisibleForEntry(e))}>
            <div class="mt-2 flex flex-wrap items-center gap-1.5 border-t border-border pt-2">
              <span class="text-[9px] uppercase tracking-wider text-text-secondary opacity-60">hidden</span>
              <For each={ACTION_CATALOG.filter((e) => e.actionBarId && !barVisibleForEntry(e))}>
                {(e) => <button onClick={() => toggleVisible(e, true)} title="Add this button to the Action bar" class="flex items-center gap-1 rounded-md border border-dashed border-border px-2 py-0.5 text-[10px] text-text-secondary hover:border-accent hover:text-text-primary">{e.label}<Icon name="plus" size={10} class="text-accent" /></button>}
              </For>
            </div>
          </Show>
          <Show when={justToggled()}>
            {(t) => (
              <div class="mt-2 flex items-center justify-between gap-2 rounded-md border border-accent-border bg-accent-soft px-2 py-1 text-[10px]">
                <span class="text-text-primary">
                  <b>{t().label}</b> {t().shown ? "added to" : "removed from"} the action bar
                </span>
                <button onClick={undoToggle} class="shrink-0 font-semibold text-accent hover:underline">
                  Undo
                </button>
              </div>
            )}
          </Show>
        </section>
        {/* a take, with its keep-status chips */}
        <section class="rounded-lg border border-border bg-surface-inset p-2.5">
          <div class="mb-2 flex items-center justify-between">
            <span class="text-[10px] font-semibold uppercase tracking-wider text-text-secondary">A take · keep-status</span>
            <button onClick={() => props.onJump("states")} class="text-[10px] text-accent hover:underline">states →</button>
          </div>
          <div class="flex flex-wrap gap-2">
            <For each={TAKE_STATE_DEFS}>
              {(s: TakeStateDef) => {
                const ent = entryForState(s.key);
                // Every chip is selectable: with a bound action → select the action; an automatic
                // state → select the state itself (the inspector explains how it's filed).
                const lit = () => (!!ent && focusEntry()?.setsState === s.key) || selectedState()?.key === s.key;
                return (
                  <button
                    onClick={() => (ent ? setSelectedKey(ent.key) : setSel({ kind: "state", key: s.key }))}
                    class={"flex items-center gap-1.5 rounded-md border bg-surface px-2 py-1 " + litCls(lit())}
                  >
                    <span class={"text-sm " + s.text}>{s.glyph}</span>
                    <span class="text-xs text-text-primary">{stateLabel(s.key)}</span>
                    <Show when={ent && keysForEntry(ent).length}><kbd class="rounded border border-border bg-surface-inset px-1 text-[9px] text-text-secondary">{keysForEntry(ent!).map(fmtKeys).join("/")}</kbd></Show>
                  </button>
                );
              }}
            </For>
          </div>
        </section>
        {/* the marker palette */}
        <section class="rounded-lg border border-border bg-surface-inset p-2.5">
          <div class="mb-2 flex items-center justify-between">
            <span class="text-[10px] font-semibold uppercase tracking-wider text-text-secondary">Markers · drop these</span>
            <button onClick={() => props.onJump("markers")} class="text-[10px] text-accent hover:underline">markers →</button>
          </div>
          <div class="flex flex-wrap gap-2">
            <For each={markerTypes()}>
              {(m) => {
                const ent = () => ACTION_CATALOG.find((e) => e.markerBehavior === m.behavior);
                const lit = () => { const f = focusEntry(); return !!f?.markerBehavior && f.markerBehavior === m.behavior; };
                return (
                  <button
                    onClick={() => { const e = ent(); e ? setSelectedKey(e.key) : props.onJump("markers"); }}
                    class={"flex items-center gap-1.5 rounded-md border bg-surface px-2 py-1 " + litCls(lit())}
                  >
                    <span style={{ color: m.color }}>{m.glyph}</span>
                    <span class="text-xs text-text-primary">{m.label}</span>
                  </button>
                );
              }}
            </For>
          </div>
        </section>
      </div>
      {/* the selected tool's full card — an action's faces, or an automatic state's grayed card */}
      <div class="compact:sticky compact:top-0 compact:self-start">
        <div class="mb-1 text-[10px] uppercase tracking-wider text-text-secondary opacity-60">selected tool</div>
        <Show
          when={selectedEntry()}
          fallback={
            <Show when={selectedState()} fallback={<div class="rounded-xl border border-dashed border-border p-4 text-center text-xs text-text-secondary">Click any tool to see all its faces.</div>}>
              {StateInspector(selectedState()!)}
            </Show>
          }
        >
          {Inspector(selectedEntry()!)}
        </Show>
      </div>
    </div>
  );
}
