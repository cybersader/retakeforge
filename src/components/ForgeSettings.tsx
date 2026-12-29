import { createSignal, createEffect, onCleanup, For, Show } from "solid-js";
import { theme, setTheme, type Theme } from "../lib/theme";
import { VARIANT_AXES, variant, setVariant, CUSTOM_TOKENS, customToken, setCustomToken, resetCustomTokens } from "../lib/appearance";
import { TAKE_STATE_DEFS, stateLabel, setStateLabel, resetStateLabels, PROJECTION_LABEL } from "../lib/takeStates";
import { actionDefsOrdered, isActionVisible, setActionVisible, moveAction, moveActionTo, resetActions } from "../lib/actions";
import { makeDrag } from "../lib/useDrag";
import { Icon } from "./shared/Icon";
import { markerTypes, updateMarkerType, addMarkerType, removeMarkerType, resetMarkerTypes, feedsFor, MARKER_BEHAVIOR_LABEL, STAGE_SHORT, STAGE_LABEL, WORKFLOW_STAGES, type MarkerBehaviorKind } from "../lib/markerTypes";
import { commandUnavailableReason, useCommandRegistry, fmtKeys } from "../lib/commands";
import { dedupeCommands } from "../lib/commandList";
import { effectiveKeys, hasOverride, setBinding, resetBinding, resetAll, conflictsFor } from "../lib/keymap";
import { isGlobal, globalComboFor, setGlobal, clearGlobal, globalBindings, bindResults, setBindResults, globalBackend, hasTauri, toAccelerator, type GlobalBindResult } from "../lib/globalKeymap";
import { log } from "../logger";
import { sanitizeLogError, settingsActionError } from "../lib/failureMessages";
import { CommandViews } from "./settings/CommandViews";
import { AutomationSettings } from "./settings/AutomationSettings";
import { MediaBackendSettings } from "./settings/MediaBackendSettings";
import { RemoteShareSettings } from "./settings/RemoteShareSettings";
import { UpdateSettings } from "./settings/UpdateSettings";
import type { MediaBackendId } from "../types";
import { ACTION_CATALOG, markersForEntry } from "../lib/actionCatalog";
import { eventCombo, globalEventCombo, isModifierKey } from "../lib/useHotkey";

/** Deprecated local list kept in sync with isModifierKey; prefer the shared helper. */
const IS_MODIFIER = (k: string) => isModifierKey(k);

/**
 * ForgeSettings provides the main settings modal (distinct from the legacy
 * modals/SettingsModal). Opened from AppFrame via the gear button or Cmd/Ctrl+,.
 */
type Tab = "overview" | "appearance" | "states" | "actions" | "markers" | "hotkeys" | "automation" | "buffer" | "general" | "media" | "sharing" | "updates";
const TABS: Array<{ id: Tab; label: string }> = [
  { id: "overview", label: "Actions" },
  { id: "appearance", label: "Appearance" },
  { id: "states", label: "Take states" },
  { id: "actions", label: "Action bar" },
  { id: "markers", label: "Markers" },
  { id: "hotkeys", label: "Hotkeys" },
  { id: "automation", label: "Automation" },
  { id: "buffer", label: "Buffer" },
  { id: "general", label: "General" },
  { id: "media", label: "Media backend" },
  { id: "sharing", label: "Sharing" },
  { id: "updates", label: "Updates" },
];
const BEHAVIOR_KINDS = Object.keys(MARKER_BEHAVIOR_LABEL) as MarkerBehaviorKind[];
const THEMES: Theme[] = ["dark", "light", "system"];

// Appearance variant-axis groups, in a preferred display order. Derived from VARIANT_AXES so a
// NEW axis whose group is not in the preferred order still renders (appended) instead of silently
// vanishing — the old hardcoded list dropped any axis whose group name did not match exactly.
const APPEARANCE_GROUP_ORDER = ["Design system", "Behavior (experimental)", "Take rows", "Viewport", "Chrome"];
const appearanceGroups = (): string[] => {
  const all = Array.from(new Set(VARIANT_AXES.map((a) => a.group)));
  const ordered = APPEARANCE_GROUP_ORDER.filter((g) => all.includes(g));
  const extra = all.filter((g) => !APPEARANCE_GROUP_ORDER.includes(g));
  return [...ordered, ...extra];
};

export function ForgeSettings(props: { open: boolean; onClose: () => void; initialTab?: string; captureActive?: boolean }) {
  const reg = useCommandRegistry();
  const [tab, setTab] = createSignal<Tab>("overview");
  // Deep-link: openers (help overlay's "customize" links, etc.) can land on a specific tab.
  createEffect(() => {
    if (props.open && props.initialTab && TABS.some((t) => t.id === props.initialTab)) {
      setTab(props.initialTab as Tab);
    }
  });
  const [capturingId, setCapturingId] = createSignal<string | null>(null);
  // Separate capture for the GLOBAL (OS-level) combo — a command can have a different
  // in-app vs global bind. `global:<id>` while capturing a global combo.
  const [capturingGlobalId, setCapturingGlobalId] = createSignal<string | null>(null);

  // While capturing a new binding, intercept keydown in the CAPTURE phase so the
  // command dispatcher (bubble phase) never fires. Esc cancels; modifier-only is
  // ignored (wait for the real key); else save the override.
  createEffect(() => {
    const id = capturingId();
    if (!id) return;
    const onCapture = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();
      if (e.key === "Escape") return setCapturingId(null);
      if (IS_MODIFIER(e.key)) return; // keep waiting for the non-modifier key
      setBinding(id, [eventCombo(e)]);
      setCapturingId(null);
    };
    document.addEventListener("keydown", onCapture, true);
    onCleanup(() => document.removeEventListener("keydown", onCapture, true));
  });

  // Same capture flow for OS-global combos, writing to lib/globalKeymap.
  // Uses globalEventCombo rather than eventCombo so physical Control and Meta stay distinct
  // (the `mod` shorthand would register a Super press as Control on Linux).
  //
  // WebKitGTK on KDE delivers the modifier's own keydown (e.key "Super") but then reports
  // metaKey=false on the following letter keydown, so capturing Meta+Shift+F would otherwise
  // drop Meta. Track physically held modifiers from keydown/keyup pairs and union them in.
  createEffect(() => {
    const id = capturingGlobalId();
    if (!id) return;
    const held = new Set<string>();
    const HELD_TOKENS: Record<string, string> = {
      control: "ctrl", shift: "shift", alt: "alt",
      meta: "meta", super: "meta", os: "meta", hyper: "meta",
    };
    const trackHeld = (e: KeyboardEvent, add: boolean) => {
      const token = HELD_TOKENS[e.key.toLowerCase()];
      if (!token) return;
      if (add) held.add(token);
      else held.delete(token);
    };
    const onCapture = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();
      trackHeld(e, true);
      if (e.key === "Escape") return setCapturingGlobalId(null);
      if (IS_MODIFIER(e.key)) return; // keep waiting for the non-modifier key
      // Union the event's own flags with what we saw physically held: the event may
      // under-report (see above), and stale held entries can only add modifiers that
      // were genuinely pressed during this capture.
      const tokens = new Set(globalEventCombo(e).split("+").filter(Boolean));
      for (const token of held) tokens.add(token);
      // setGlobal normalizes to canonical order (modifiers first, key last); the raw
      // union could be "shift+f+meta", which the backend reads as modifier-only.
      setGlobal(id, [...tokens].join("+"));
      setCapturingGlobalId(null);
    };
    const onKeyUp = (e: KeyboardEvent) => trackHeld(e, false);
    const clearHeld = () => held.clear();
    document.addEventListener("keydown", onCapture, true);
    document.addEventListener("keyup", onKeyUp, true);
    window.addEventListener("blur", clearHeld);
    onCleanup(() => {
      document.removeEventListener("keydown", onCapture, true);
      document.removeEventListener("keyup", onKeyUp, true);
      window.removeEventListener("blur", clearHeld);
    });
  });

  const activeCmds = () => reg?.commands() ?? [];
  // Action-bar drag-to-reorder using the shared pointer drag helper with a drop line.
  // Up/down buttons remain for keyboard and step-by-step reordering.
  const [dragActionId, setDragActionId] = createSignal<string | undefined>();
  const [actionDropAt, setActionDropAt] = createSignal<number | undefined>();
  let actionListEl: HTMLDivElement | undefined;
  const actionDropIndex = (y: number) => {
    const rows = [...(actionListEl?.querySelectorAll("[data-action-row]") ?? [])] as HTMLElement[];
    let idx = rows.length;
    for (let i = 0; i < rows.length; i++) {
      const r = rows[i].getBoundingClientRect();
      if (y < r.top + r.height / 2) { idx = i; break; }
    }
    return idx;
  };
  // Pixel position for the overlay drop line: the boundary ABOVE row `at` (or below the
  // last row). Rows never move during drag (the line is absolute), so offsetTop is stable.
  const dropLineTop = () => {
    const at = actionDropAt();
    const rows = [...(actionListEl?.querySelectorAll("[data-action-row]") ?? [])] as HTMLElement[];
    if (at == null || !rows.length) return 0;
    if (at >= rows.length) {
      const last = rows[rows.length - 1];
      return last.offsetTop + last.offsetHeight + 1;
    }
    return Math.max(0, rows[at].offsetTop - 3);
  };
  const actionDrag = (id: string) =>
    makeDrag({
      onStart: () => setDragActionId(id),
      onMove: (st) => setActionDropAt(actionDropIndex(st.y)),
      onEnd: (_st, cancelled) => {
        const at = actionDropAt();
        setDragActionId(undefined);
        setActionDropAt(undefined);
        if (cancelled || at == null) return;
        const ord = actionDefsOrdered().map((d) => d.id);
        const from = ord.indexOf(id);
        moveActionTo(id, at > from ? at - 1 : at);
      },
    });
  // Backend AppSettings: the Buffer and General pages edit persisted settings via
  // get_settings/update_settings. Desktop-only; demo/sim renders an explanation instead.
  const [appSettings, setAppSettings] = createSignal<Record<string, unknown> | undefined>();
  const [dataDir, setDataDir] = createSignal("");
  const [settingsNote, setSettingsNote] = createSignal("");
  createEffect(() => {
    if (!props.open || !hasTauri() || appSettings()) return;
    void import("@tauri-apps/api/core").then(async ({ invoke }) => {
      try {
        setAppSettings(await invoke("get_settings"));
        setDataDir(await invoke<string>("get_data_dir"));
      } catch (e) {
        log.warn("settings", "Settings not loaded", {
          command: "get_settings",
          error: sanitizeLogError(e),
        });
        setSettingsNote(settingsActionError("load", e));
      }
    });
  });
  let settingsSaveQueue: Promise<void> = Promise.resolve();
  const saveAppSetting = (patch: Record<string, unknown>, note = "Saved"): Promise<void> => {
    const next = { ...(appSettings() ?? {}), ...patch };
    setAppSettings(next);
    setSettingsNote("");
    const operation = settingsSaveQueue.catch(() => undefined).then(async () => {
      try {
        const { invoke } = await import("@tauri-apps/api/core");
        await invoke("update_settings", { settings: next });
        setSettingsNote(note);
      } catch (e) {
        log.warn("settings", "Settings not saved", {
          command: "update_settings",
          error: sanitizeLogError(e),
        });
        setSettingsNote(settingsActionError("save", e));
        throw e;
      }
    });
    settingsSaveQueue = operation.catch(() => undefined);
    return operation;
  };
  // Portal (Wayland) global keys are owned by the desktop, so there is no in-app rebind to
  // offer; clicking the global chip opens the desktop's shortcut settings instead.
  //
  // ShortcutsChanged from the portal is unreliable on KDE (no signal after the dialog closes),
  // so after configure() resolves we re-apply the persisted set and re-derive every chip from
  // the desktop's response. Failures are surfaced in the UI instead of only logged.
  const [configureNote, setConfigureNote] = createSignal<string | null>(null);
  const openDesktopShortcutSettings = async () => {
    setConfigureNote(null);
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      await invoke("configure_global_shortcuts");
      // Refresh chip states from the desktop once the dialog closes: because KDE may not
      // emit ShortcutsChanged, re-apply the eligible persisted bindings and read the result.
      const commands = dedupeCommands(activeCmds());
      const bindings = Object.entries(globalBindings())
        .filter(([id, combo]) => {
          const cmd = commands.find((c) => c.id === id);
          if (typeof combo !== "string") return false;
          // Same rule as useGlobalShortcuts.apply: explicit-false stays off, otherwise
          // eligible-by-default when the id is actually persisted as a global bind.
          return cmd ? cmd.globalEligible !== false : true;
        })
        .map(([id, combo]) => ({
          id,
          accelerator: toAccelerator(combo),
          label: commands.find((c) => c.id === id)?.title ?? id,
        }));
      const results = await invoke<GlobalBindResult[]>("set_global_shortcuts", { bindings });
      setBindResults(Object.fromEntries(results.map((r) => [r.id, r])));
    } catch (e) {
      log.warn("global", "Desktop shortcut settings not opened", {
        command: "configure_global_shortcuts",
        error: sanitizeLogError(e),
      });
      setConfigureNote(settingsActionError("shortcuts", e));
    }
  };
  // Hotkeys search and area grouping for navigating commands across pages.
  const [keyFilter, setKeyFilter] = createSignal("");
  const filteredCmds = () => {
    const q = keyFilter().trim().toLowerCase();
    // Dedupe by id using the same strict last-handler rule as dispatch. Omitted global
    // eligibility inherits; an explicit false remains a deliberate global-dispatch block.
    const list = dedupeCommands(activeCmds());
    if (!q) return list;
    return list.filter((c) => {
      const keys = effectiveKeys(c.id, c.keys).map(fmtKeys).join(" ");
      return `${c.title} ${c.group} ${keys}`.toLowerCase().includes(q);
    });
  };
  const cmdGroups = () => {
    const seen: string[] = [];
    for (const c of filteredCmds()) if (!seen.includes(c.group)) seen.push(c.group);
    return seen;
  };
  // Orphan global binds: a persisted OS-level bind that renders NO row at all (the whole row,
  // remove control included, lives inside the command <For>, and the global cluster inside a
  // `<Show when={c.globalEligible}>`), so the combo stayed claimed with no way to free it.
  // Only truly unknown ids are orphans. A registered command with an explicit ineligible
  // override stays on its normal row with a clear blocked-state explanation and remove control.
  // Corrupt storage is a third path: `rf-global-keymap` is JSON.parse'd with no shape check
  // (globalKeymap.ts), and fmtKeys calls `.split` on the value, so a non-string entry would
  // throw here and take the whole Hotkeys page down. Drop those instead.
  const orphanGlobals = (): Array<[string, string]> => {
    const known = new Set(dedupeCommands(activeCmds()).map((c) => c.id));
    const q = keyFilter().trim().toLowerCase();
    return Object.entries(globalBindings())
      .filter(([id, combo]) => typeof combo === "string" && !known.has(id))
      .filter(([id, combo]) => !q || `${id} ${fmtKeys(combo)}`.toLowerCase().includes(q))
      .sort((a, b) => a[0].localeCompare(b[0]));
  };

  // Settings search query, declared before the Esc handler that clears it.
  const [query, setQuery] = createSignal("");

  // Esc closes (unless mid-capture, which the capture-phase handler consumes first, or a
  // live search query, which Esc clears first — one Esc to clear, one to close).
  createEffect(() => {
    if (!props.open) return;
    const onEsc = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || capturingId()) return;
      if (query().trim()) { setQuery(""); return; }
      props.onClose();
    };
    document.addEventListener("keydown", onEsc);
    onCleanup(() => document.removeEventListener("keydown", onEsc));
  });

  // Settings search index: combines appearance axes, the live command registry, and a
  // static list for non-axis pages so users can jump straight to a setting's tab.
  type Hit = { name: string; hint: string; tab: Tab; keys?: string };
  const STATIC_HITS: Hit[] = [
    { name: "Theme · dark, light, system", hint: "Switch between dark and light mode", tab: "appearance", keys: "theme dark light system mode appearance" },
    { name: "Custom colors", hint: "Build your own color scheme (accent, surfaces, text)", tab: "appearance", keys: "custom color colours accent palette surface background" },
    { name: "Actions overview", hint: "How actions, markers, take states and hotkeys tie together", tab: "overview", keys: "actions overview catalog command spine taxonomy" },
    { name: "Take state labels", hint: "Rename Good / Alternative / Discarded and friends", tab: "states", keys: "take state good alternative discarded superseded abandoned rename label keep status ships" },
    { name: "Action bar buttons", hint: "Show, hide, and reorder the action bar buttons", tab: "actions", keys: "action bar buttons toolbar reorder hide show retry new segment pause mark" },
    { name: "Markers", hint: "Marker types, behaviors, and which stages they feed", tab: "markers", keys: "marker flag chapter note highlight cut behavior taxonomy feeds" },
    { name: "Keyboard shortcuts", hint: "View and rebind hotkeys, including global ones", tab: "hotkeys", keys: "hotkey shortcut keyboard keybinding rebind global keys" },
    { name: "Automation", hint: "OBS check and monitor follow scene switching", tab: "automation", keys: "automation obs scene switcher monitor follow advanced diagnostic probe websocket version scenes" },
    { name: "Buffer length", hint: "How much recent video is kept in memory", tab: "buffer", keys: "buffer length memory seconds rewind ring rolling" },
    { name: "Media backend", hint: "Choose FFmpeg or ArtCraft", tab: "media", keys: "advanced ffmpeg artcraft codec export thumbnails" },
    { name: "General", hint: "App-wide preferences", tab: "general", keys: "general preferences app misc" },
    { name: "Updates", hint: "See if there is a newer version, and choose Stable, Beta or Alpha", tab: "updates", keys: "updates update channel stable beta alpha version" },
  ];
  const searchHits = (): Hit[] => {
    const q = query().trim().toLowerCase();
    if (!q) return [];
    const axisHits: Hit[] = VARIANT_AXES.map((a) => ({ name: a.label, hint: a.description, tab: "appearance" as Tab, keys: a.key }));
    // command registry → every bindable verb lands you on the Hotkeys page
    const cmdHits: Hit[] = (reg?.commands() ?? []).map((c) => ({ name: c.title, hint: `Shortcut · ${c.group}`, tab: "hotkeys" as Tab, keys: `${c.id} ${c.group}` }));
    const all = [...STATIC_HITS, ...axisHits, ...cmdHits];
    const seen = new Set<string>();
    return all.filter((h) => {
      const hay = `${h.name} ${h.hint} ${h.keys ?? ""}`.toLowerCase();
      if (!hay.includes(q)) return false;
      const k = `${h.tab}:${h.name}`;
      if (seen.has(k)) return false;
      seen.add(k);
      return true;
    }).slice(0, 40);
  };
  const tabLabel = (t: Tab) => TABS.find((x) => x.id === t)?.label ?? t;
  const gotoHit = (h: Hit) => { setTab(h.tab); setQuery(""); };

  return (
    <Show when={props.open}>
      <div data-overlay class="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-6" onClick={props.onClose}>
        <div
          class="relative flex h-[78vh] max-h-[660px] w-full max-w-5xl overflow-hidden rounded-xl border border-border bg-surface-overlay shadow-2xl"
          onClick={(e) => e.stopPropagation()}
        >
          {/* tabs rail — scrolls on its own. The modal is overflow-hidden, so once the tab list
              outgrows a short window (roughly under 490px of viewport height with 9 tabs) the
              last tabs are clipped away with no scrollbar and no keyboard path to them. */}
          <div class="flex w-44 shrink-0 flex-col gap-0.5 overflow-y-auto border-r border-border bg-surface-raised p-2">
            <div class="px-2 py-1.5 text-sm font-semibold text-text-primary">Settings</div>
            {/* Settings search input to jump across pages. */}
            <input
              type="search"
              value={query()}
              onInput={(e) => setQuery(e.currentTarget.value)}
              placeholder="Search settings…"
              class="mx-1 mb-1.5 rounded border border-border bg-surface-inset px-2 py-1 text-xs text-text-primary outline-none placeholder:text-text-secondary focus:border-accent"
            />
            <For each={TABS}>
              {(t) => (
                <button
                  onClick={() => { setTab(t.id); setQuery(""); }}
                  class={
                    "rounded px-2 py-1.5 text-left text-sm " +
                    (tab() === t.id && !query().trim() ? "bg-accent-soft text-accent" : "text-text-secondary hover:bg-surface-inset hover:text-text-primary")
                  }
                >
                  {t.label}
                </button>
              )}
            </For>
          </div>

          {/* panel — scroll area starts BELOW the ✕ (mt-11 clears its 36px + offset) so the
              scrollbar track never runs under the close button. */}
          <div class="mt-11 flex-1 overflow-y-auto px-5 pb-5">
            {/* Search results replace the active page content while a query is entered. */}
            <Show when={query().trim()}>
              <h3 class="mb-3 text-sm font-semibold text-text-primary">Results for “{query().trim()}”</h3>
              <Show
                when={searchHits().length}
                fallback={<p class="text-sm text-text-secondary">No settings match. Try “theme”, “hotkey”, “buffer”, or “marker”.</p>}
              >
                <div class="flex flex-col gap-1.5">
                  <For each={searchHits()}>
                    {(h) => (
                      <button
                        onClick={() => gotoHit(h)}
                        class="flex items-center gap-3 rounded-md border border-border bg-surface-inset px-3 py-2 text-left hover:border-accent-border"
                      >
                        <div class="min-w-0 flex-1">
                          <div class="truncate text-sm text-text-primary">{h.name}</div>
                          <div class="truncate text-xs text-text-secondary">{h.hint}</div>
                        </div>
                        <span class="shrink-0 rounded bg-surface-overlay px-1.5 py-0.5 text-[10px] font-medium text-text-secondary">{tabLabel(h.tab)}</span>
                      </button>
                    )}
                  </For>
                </div>
              </Show>
            </Show>

            <Show when={!query().trim()}>
            <Show when={tab() === "overview"}>
              <h3 class="mb-3 text-sm font-semibold text-text-primary">Actions · how it all ties together</h3>
              <CommandViews onJump={(t) => setTab(t as Tab)} capturingId={capturingId()} beginCapture={(id) => setCapturingId(id)} />
            </Show>

            <Show when={tab() === "appearance"}>
              <h3 class="mb-3 text-sm font-semibold text-text-primary">Appearance</h3>
              <div class="flex items-center justify-between">
                <div>
                  <div class="text-sm text-text-primary">Theme</div>
                  <div class="text-xs text-text-secondary">System follows your OS setting.</div>
                </div>
                <div class="inline-flex gap-px rounded bg-surface-inset p-0.5">
                  <For each={THEMES}>
                    {(t) => (
                      <button
                        onClick={() => setTheme(t)}
                        class={
                          "rounded-[3px] px-3 py-1 text-xs font-medium capitalize " +
                          (theme() === t ? "bg-accent text-accent-contrast" : "text-text-secondary hover:text-text-primary")
                        }
                      >
                        {t}
                      </button>
                    )}
                  </For>
                </div>
              </div>

              {/* Experimental style variants — A/B design choices live (rf-appearance).
                  Standing convention: appearance choices ship here, never hardcoded. */}
              {/* Variant axes grouped by area, ordered with the most frequently changed groups first. */}
              <For each={appearanceGroups()}>
                {(grp) => (
                  <Show when={VARIANT_AXES.some((a) => a.group === grp)}>
                    <div class="mt-6 border-t border-border pt-4">
                      <h4 class="text-xs font-semibold uppercase tracking-wide text-text-secondary">{grp}</h4>
                      <p class="mb-3 text-xs text-text-secondary">Switchable live; pick what you like in practice.</p>
                      <div class="flex flex-col gap-4">
                        <For each={VARIANT_AXES.filter((a) => a.group === grp)}>
                          {(ax) => (
                            <Show
                              when={ax.key === "style"}
                              fallback={
                                <div class="flex items-center justify-between gap-3">
                                  <div class="min-w-0">
                                    <div class="text-sm text-text-primary">{ax.label}</div>
                                    <div class="text-xs text-text-secondary">{ax.description}</div>
                                  </div>
                                  <div class="inline-flex shrink-0 gap-px rounded bg-surface-inset p-0.5">
                                    <For each={ax.options}>
                                      {(opt) => (
                                        <button
                                          onClick={() => setVariant(ax.key, opt.value)}
                                          class={
                                            "rounded-[3px] px-3 py-1 text-xs font-medium " +
                                            (variant(ax.key) === opt.value
                                              ? "bg-accent text-accent-contrast"
                                              : "text-text-secondary hover:text-text-primary")
                                          }
                                        >
                                          {opt.label}
                                        </button>
                                      )}
                                    </For>
                                  </div>
                                </div>
                              }
                            >
                              {/* The DESIGN STYLE picker is a gallery of LIVE-PREVIEW cards: each
                                  card sets data-style on itself so the CSS cascade paints its real
                                  palette (no duplicated hex). Selected = outer accent ring (in the
                                  app's own accent, not the card's). Grows nicely as styles are added. */}
                              <div>
                                <div class="text-sm text-text-primary">{ax.label}</div>
                                <div class="mb-2 text-xs text-text-secondary">{ax.description.split(".")[0]}.</div>
                                <div class="grid grid-cols-2 gap-2 compact:grid-cols-3">
                                  <For each={ax.options}>
                                    {(opt) => (
                                      <button
                                        onClick={() => setVariant("style", opt.value)}
                                        title={opt.label}
                                        class={
                                          "overflow-hidden rounded-lg border-2 text-left transition-colors " +
                                          (variant("style") === opt.value ? "border-accent" : "border-border hover:border-accent-border")
                                        }
                                      >
                                        {/* swatches read the RAW --token-* vars inline (not bg-accent
                                            etc.): Tailwind's --color-* are substituted once at :root, so
                                            a nested data-style override of --token-* only shows through if
                                            referenced directly. */}
                                        <div data-style={opt.value} class="p-2" style={{ "background-color": "var(--token-surface)" }}>
                                          <div class="mb-1.5 flex gap-1">
                                            <span class="h-5 w-5 shrink-0 rounded" style={{ "background-color": "var(--token-accent)" }} />
                                            <span class="h-5 flex-1 rounded" style={{ "background-color": "var(--token-surface-raised)", border: "1px solid var(--token-border)" }} />
                                            <span class="h-5 w-5 shrink-0 rounded" style={{ "background-color": "var(--token-surface-inset)", border: "1px solid var(--token-border)" }} />
                                          </div>
                                          <div class="flex items-center gap-1 rounded px-1.5 py-1" style={{ "background-color": "var(--token-surface-inset)" }}>
                                            <span class="h-1.5 w-1.5 shrink-0 rounded-full" style={{ "background-color": "var(--token-take-active)" }} />
                                            <span class="text-[10px]" style={{ color: "var(--token-text-primary)" }}>Aa</span>
                                            <span class="text-[9px]" style={{ color: "var(--token-text-secondary)" }}>subtle</span>
                                          </div>
                                          <div class="mt-1.5 truncate text-[10px] font-medium" style={{ color: "var(--token-text-primary)" }}>{opt.label.split(" (")[0]}</div>
                                        </div>
                                      </button>
                                    )}
                                  </For>
                                </div>
                              </div>
                            </Show>
                          )}
                        </For>
                      </div>
                    </div>
                  </Show>
                )}
              </For>

              {/* Custom appearance editor shown when Design style is "Custom". Core tokens
                  apply live and persist; take-state, tag, and alert colors remain canonical. */}
              <Show when={variant("style") === "custom"}>
                <div class="mt-6 border-t border-accent-border pt-4">
                  <div class="mb-3 flex items-center justify-between">
                    <div>
                      <h4 class="text-xs font-semibold uppercase tracking-wide text-accent">Custom colors</h4>
                      <p class="text-xs text-text-secondary">Your own look · applies live · state &amp; tag colors stay fixed (they mean something).</p>
                    </div>
                    <button onClick={() => resetCustomTokens()} class="shrink-0 rounded border border-border px-2 py-0.5 text-xs text-text-secondary hover:text-text-primary">Reset</button>
                  </div>
                  <div class="grid grid-cols-1 gap-2 compact:grid-cols-2">
                    <For each={CUSTOM_TOKENS}>
                      {(tk) => (
                        <label class="flex items-center justify-between gap-3 rounded border border-border bg-surface-inset px-2 py-1.5">
                          <span class="text-xs text-text-primary">{tk.label}</span>
                          <span class="flex items-center gap-2">
                            <span class="font-mono text-[10px] text-text-secondary">{customToken(tk.key)}</span>
                            <input
                              type="color"
                              value={customToken(tk.key)}
                              onInput={(e) => setCustomToken(tk.key, e.currentTarget.value)}
                              class="h-6 w-8 shrink-0 cursor-pointer rounded border border-border bg-transparent p-0"
                            />
                          </span>
                        </label>
                      )}
                    </For>
                  </div>
                </div>
              </Show>
            </Show>

            <Show when={tab() === "states"}>
              <h3 class="mb-1 text-sm font-semibold text-text-primary">Take states</h3>
              <p class="mb-4 text-xs text-text-secondary">
                Rename what each keep-status is called in the UI. The backend <span class="font-mono">key</span> and
                how the state <b>projects into the final output</b> are fixed; the name is yours. (Custom states
                will be addable here as the taxonomy lands.)
              </p>
              <div class="flex flex-col gap-2">
                <For each={TAKE_STATE_DEFS}>
                  {(d) => (
                    <div class="flex items-center gap-3 rounded border border-border bg-surface-inset px-3 py-2">
                      <span class={`flex h-6 w-6 shrink-0 items-center justify-center rounded-full text-sm ${d.text}`}>{d.glyph}</span>
                      <input
                        value={stateLabel(d.key)}
                        onInput={(e) => setStateLabel(d.key, e.currentTarget.value)}
                        placeholder={d.label}
                        class="min-w-0 flex-1 rounded border border-border bg-surface px-2 py-1 text-sm text-text-primary outline-none focus:border-accent"
                      />
                      <span class="shrink-0 font-mono text-[10px] text-text-secondary" title="backend code key (stable)">{d.key}</span>
                      <span class="shrink-0 rounded-full border border-border px-2 py-0.5 text-[10px] text-text-secondary" title="How this state lands in the assembled output (fixed)">
                        {PROJECTION_LABEL[d.projection]}
                      </span>
                    </div>
                  )}
                </For>
              </div>
              <button
                onClick={() => resetStateLabels()}
                class="mt-3 rounded border border-border px-2 py-0.5 text-xs text-text-secondary hover:text-text-primary"
              >
                Reset names
              </button>
            </Show>

            <Show when={tab() === "actions"}>
              <h3 class="mb-1 text-sm font-semibold text-text-primary">Action bar</h3>
              <p class="mb-4 text-xs text-text-secondary">
                Show, hide, and reorder the buttons in the capture Action Bar. Each action's
                behavior is fixed; the layout is yours. (Custom actions + per-mode layouts land here
                as the taxonomy grows.)
              </p>
              {/* Position the drop line absolutely so inserting it does not shift flex rows
                  and skew drop-target measurements. */}
              <div class="relative flex flex-col gap-1" ref={actionListEl}>
                <For each={actionDefsOrdered()}>
                  {(d) => (
                    <>
                      <div
                        data-action-row
                        class={
                          "flex items-center gap-3 rounded border border-border px-3 py-1.5 " +
                          (isActionVisible(d.id) ? "bg-surface-inset" : "bg-surface-inset/40 opacity-60") +
                          (dragActionId() === d.id ? " opacity-40" : "")
                        }
                      >
                        <span
                          onPointerDown={actionDrag(d.id)}
                          title="Drag to reorder"
                          class="shrink-0 cursor-grab touch-none text-text-secondary hover:text-text-primary active:cursor-grabbing"
                        >
                          <Icon name="grip" size={13} />
                        </span>
                        <span class="w-5 shrink-0 text-center">{d.icon}</span>
                        <span class="min-w-0 flex-1 text-sm text-text-primary">{d.label}</span>
                        <div class="flex shrink-0 flex-col leading-none">
                          <button onClick={() => moveAction(d.id, -1)} title="Move up" class="px-1 text-[9px] text-text-secondary hover:text-accent">▲</button>
                          <button onClick={() => moveAction(d.id, 1)} title="Move down" class="px-1 text-[9px] text-text-secondary hover:text-accent">▼</button>
                        </div>
                        {/* Fixed width so Hide/Show label length does not shift the arrow column. */}
                        <button
                          onClick={() => setActionVisible(d.id, !isActionVisible(d.id))}
                          class={"w-14 shrink-0 rounded border px-2 py-0.5 text-center text-[11px] " + (isActionVisible(d.id) ? "border-border text-text-secondary hover:text-text-primary" : "border-accent-border bg-accent-soft text-accent")}
                        >
                          {isActionVisible(d.id) ? "Hide" : "Show"}
                        </button>
                      </div>
                    </>
                  )}
                </For>
                <Show when={dragActionId() != null && actionDropAt() != null}>
                  <div
                    class="pointer-events-none absolute inset-x-0 z-10 h-0.5 rounded-full bg-accent"
                    style={{ top: `${dropLineTop()}px` }}
                  />
                </Show>
              </div>
              <button
                onClick={() => resetActions()}
                class="mt-3 rounded border border-border px-2 py-0.5 text-xs text-text-secondary hover:text-text-primary"
              >
                Reset
              </button>
            </Show>

            <Show when={tab() === "markers"}>
              <h3 class="mb-1 text-sm font-semibold text-text-primary">Markers</h3>
              <p class="mb-4 text-xs leading-relaxed text-text-secondary">
                Each row is a marker type · a flag you drop at a point in time. Set how it
                <b class="text-text-primary"> looks</b>, what it's <b class="text-text-primary">called</b>,
                and the one thing it <b class="text-text-primary">does</b> when you drop it. The
                <b class="text-text-primary"> stages it feeds</b> light up automatically from that
                behavior (read-only · you change them by changing the behavior, not by setting them).
              </p>
              {/* subtle column headers so each box reads clearly */}
              <div class="mb-1.5 flex items-center gap-2 px-2 text-[9px] font-semibold uppercase tracking-wider text-text-secondary">
                <span class="w-8 shrink-0 text-center">Icon</span>
                <span class="w-7 shrink-0 text-center">Color</span>
                <span class="min-w-0 flex-1">Name</span>
                <span class="w-44 shrink-0">Does · behavior</span>
                <span class="w-40 shrink-0 text-right">Feeds · derived</span>
                <span class="w-5 shrink-0" />
              </div>
              <div class="flex flex-col gap-1.5">
                <For each={markerTypes()}>
                  {(m) => (
                    <div class="flex items-center gap-2 rounded border border-border bg-surface-inset px-2 py-1.5">
                      <input
                        value={m.glyph}
                        onInput={(e) => updateMarkerType(m.id, { glyph: e.currentTarget.value })}
                        title="Glyph"
                        class="w-8 shrink-0 rounded border border-border bg-surface px-1 py-1 text-center text-sm outline-none focus:border-accent"
                      />
                      <input
                        type="color"
                        value={m.color}
                        onInput={(e) => updateMarkerType(m.id, { color: e.currentTarget.value })}
                        title="Color"
                        class="h-7 w-7 shrink-0 cursor-pointer rounded border border-border bg-surface"
                      />
                      <input
                        value={m.label}
                        onInput={(e) => updateMarkerType(m.id, { label: e.currentTarget.value })}
                        title="Name shown in the UI"
                        class="min-w-0 flex-1 rounded border border-border bg-surface px-2 py-1 text-sm text-text-primary outline-none focus:border-accent"
                      />
                      <select
                        value={m.behavior}
                        onChange={(e) => updateMarkerType(m.id, { behavior: e.currentTarget.value as MarkerBehaviorKind })}
                        title="The one thing dropping this marker DOES"
                        class="w-44 shrink-0 rounded border border-border bg-surface px-1.5 py-1 text-xs text-text-primary outline-none focus:border-accent"
                      >
                        <For each={BEHAVIOR_KINDS}>{(k) => <option value={k}>{MARKER_BEHAVIOR_LABEL[k]}</option>}</For>
                      </select>
                      {/* Feeds = DERIVED from behavior (read-only) — these light up to SHOW where the
                          marker is used; you change them by changing the behavior, not by toggling. */}
                      <div class="flex w-40 shrink-0 justify-end gap-1" title="Derived from the behavior · you can't set these directly">
                        <For each={WORKFLOW_STAGES}>
                          {(s) => (
                            <span
                              title={feedsFor(m.behavior).includes(s) ? STAGE_LABEL[s] + " · fed by this behavior" : STAGE_LABEL[s] + " · not fed"}
                              class={
                                "rounded px-1.5 py-0.5 text-[9px] font-semibold uppercase tracking-wide " +
                                (feedsFor(m.behavior).includes(s)
                                  ? "bg-accent-soft text-accent"
                                  : "bg-surface text-text-secondary opacity-30")
                              }
                            >
                              {STAGE_SHORT[s]}
                            </span>
                          )}
                        </For>
                      </div>
                      <Show when={m.custom} fallback={<span class="w-5 shrink-0" />}>
                        <button onClick={() => removeMarkerType(m.id)} title="Remove custom flag" aria-label="Remove custom flag" class="flex w-5 shrink-0 items-center justify-center text-text-secondary hover:text-danger">
                          <Icon name="x" size={12} />
                        </button>
                      </Show>
                    </div>
                  )}
                </For>
              </div>
              <div class="mt-3 flex gap-2">
                <button onClick={() => addMarkerType()} class="rounded border border-accent-border bg-accent-soft px-2 py-0.5 text-xs text-accent hover:brightness-110">+ Add custom flag</button>
                <button onClick={() => resetMarkerTypes()} class="rounded border border-border px-2 py-0.5 text-xs text-text-secondary hover:text-text-primary">Reset</button>
              </div>
            </Show>

            <Show when={tab() === "hotkeys"}>
              <div class="mb-3 flex items-center justify-between gap-3">
                <h3 class="shrink-0 text-sm font-semibold text-text-primary">Hotkeys</h3>
                <input
                  type="text"
                  value={keyFilter()}
                  onInput={(e) => setKeyFilter(e.currentTarget.value)}
                  placeholder="Filter by name, area, or key…"
                  class="min-w-0 flex-1 rounded border border-border bg-surface-inset px-2 py-1 text-xs text-text-primary outline-none placeholder:text-text-secondary/60 focus:border-accent"
                />
                <button
                  onClick={() => resetAll()}
                  class="shrink-0 rounded border border-border px-2 py-0.5 text-xs text-text-secondary hover:text-text-primary"
                >
                  Reset all
                </button>
              </div>
              <p class="mb-3 text-xs text-text-secondary">
                Click a binding to rebind (press the new key, Esc to cancel). Active for the
                current context. <kbd class="rounded border border-border bg-surface-inset px-1">?</kbd> shows them as an overlay.
                Capture, OBS, and Automation actions also offer <span class="text-success">+ global</span>, an OS-level
                hotkey that fires even while OBS is focused (and that a macro pad or Stream Deck can
                send, including F13 to F24). Green = registered; <span class="text-danger">red</span> = {
                  globalBackend() === "portal"
                    ? "your desktop declined it or has no key for it (hover the chip for why)."
                    : "the combo is already taken by another app, pick another."
                }
              </p>
              {/* Wayland: the desktop, not RetakeForge, grants and stores global keys, so the
                  approval prompt and the rebind live over there. Shown only once we know we
                  are on that backend (a native apply must not carry Wayland copy). */}
              <Show when={globalBackend() === "portal"}>
                <p class="mb-3 rounded border border-border bg-surface-inset px-2.5 py-2 text-xs leading-relaxed text-text-secondary">
                  On Wayland your desktop owns global keys: the first time you add one it asks
                  you to approve it, and later changes happen in your desktop's shortcut
                  settings.
                </p>
              </Show>
              <Show when={orphanGlobals().length}>
                {/* Rendered as a bordered CALLOUT, not as another command group: these rows sit
                    above the grouped list but are not part of it, and a bare group-style heading
                    made that boundary invisible (it read as a first group named "Unlisted"). */}
                <div class="mb-5 rounded border border-warn/40 bg-warn/5 px-3 py-2.5">
                  <div class="flex items-baseline justify-between gap-3">
                    <h4 class="shrink-0 text-[10px] font-semibold uppercase tracking-wide text-warn">
                      Unlisted global keys
                    </h4>
                    <span class="shrink-0 text-[10px] text-text-secondary">
                      {orphanGlobals().length === 1 ? "1 key" : `${orphanGlobals().length} keys`}
                    </span>
                  </div>
                  {/* Plural, and it stops short of "the command no longer exists": all the app
                      knows is that no row in the list owns the key. Two ways to land here (a stale
                      id, or a command that is not promotable) and the copy has to be true of both.
                      "below", not "above": the callout renders before the grouped list. */}
                  <p class="mt-1 text-xs leading-relaxed text-text-secondary">
                    These keys are claimed system-wide but have no row in the list below, so this
                    is the only place to change them. Remove one to free its key.
                  </p>
                  <div class="mt-2.5 flex flex-col border-t border-warn/25 pt-0.5">
                    <For each={orphanGlobals()}>
                      {([id, combo]) => (
                        <div class="flex items-center justify-between gap-3 border-b border-warn/15 py-1.5 text-sm last:border-b-0">
                          <span class="min-w-0 truncate font-mono text-xs text-text-secondary">{id}</span>
                          <span class="flex shrink-0 items-center gap-1.5">
                            <span
                              title="This OS-level key is still claimed by RetakeForge"
                              class="rounded border border-warn/50 bg-warn/10 px-1.5 py-0.5 font-mono text-[10px] text-warn"
                            >
                              {"global " + fmtKeys(combo)}
                            </span>
                            <button
                              onClick={() => clearGlobal(id)}
                              title="Remove this global hotkey and free the key"
                              class="rounded border border-border px-2 py-0.5 text-[10px] text-text-secondary hover:border-danger/60 hover:text-danger"
                            >
                              Remove
                            </button>
                          </span>
                        </div>
                      )}
                    </For>
                  </div>
                </div>
              </Show>
              <div class="flex flex-col gap-0.5">
                <Show when={configureNote()}>
                  <p class="rounded border border-danger/50 bg-danger/10 px-2 py-1 text-xs text-danger">{configureNote()}</p>
                </Show>
                <Show when={filteredCmds().length === 0 && orphanGlobals().length === 0}>
                  <p class="py-4 text-center text-xs text-text-secondary">No hotkeys match "{keyFilter()}".</p>
                </Show>
                <For each={cmdGroups()}>
                  {(grp) => (
                    <>
                      <h4 class="mt-4 border-b border-border pb-1 text-[10px] font-semibold uppercase tracking-wide text-text-secondary first:mt-0">
                        {grp}
                      </h4>
                <For each={filteredCmds().filter((c) => c.group === grp)}>
                  {(c) => {
                    const keys = () => effectiveKeys(c.id, c.keys);
                    const combo = () => keys()[0];
                    const conflicts = () =>
                      capturingId() === c.id || !combo() ? [] : conflictsFor(combo()!, c.id, activeCmds());
                    // Link to other settings pages that expose the same command (action bar,
                    // marker, or take state).
                    const faces = () => {
                      const e = ACTION_CATALOG.find((x) => x.commandId === c.id);
                      if (!e) return [] as Array<{ tab: Tab; label: string }>;
                      const out: Array<{ tab: Tab; label: string }> = [];
                      if (e.actionBarId) out.push({ tab: "actions", label: "bar" });
                      if (markersForEntry(e).length) out.push({ tab: "markers", label: "marker" });
                      if (e.setsState) out.push({ tab: "states", label: "state" });
                      return out;
                    };
                    // Global-bind result for this row. On the portal (Wayland) backend the
                    // desktop owns the key, so the chip shows ITS key text and clicking it
                    // opens the desktop's shortcut settings instead of capturing in-app.
                    const gres = () => bindResults()[c.id];
                    const gPortal = () => gres()?.backend === "portal";
                    const gDesktopKeys = () => {
                      const d = gres()?.triggerDescription;
                      return typeof d === "string" && d.trim() ? d : undefined;
                    };
                    const gPortalTitle = () => {
                      const r = gres();
                      const base = r?.configurable
                        ? "Managed by your desktop · click to open your desktop's shortcut settings"
                        : "Managed by your desktop";
                      // Denied / unassigned in the desktop's settings: keep the reason visible
                      // (the red state alone doesn't say WHY, and there is no in-app fix).
                      return r && r.ok === false && r.error ? `${r.error} · ${base}` : base;
                    };
                    const unavailableReason = () =>
                      commandUnavailableReason(c, { source: "settings" });
                    const globalBlockedReason = () =>
                      c.globalEligible === false
                        ? "This command explicitly blocks global dispatch"
                        : undefined;
                    return (
                      <div class="flex items-center justify-between gap-3 border-b border-border/40 py-1.5 text-sm">
                        <span class="flex min-w-0 items-center gap-1.5 truncate text-text-primary">
                          <span class="truncate">{c.title}</span>
                          <For each={faces()}>
                            {(f) => (
                              <button
                                onClick={() => setTab(f.tab)}
                                title={"Also configurable as a " + f.label + " · open that page"}
                                class="shrink-0 rounded border border-border bg-surface-inset px-1 py-px text-[9px] text-text-secondary hover:border-accent hover:text-accent"
                              >
                                {f.label} →
                              </button>
                            )}
                          </For>
                          <Show when={unavailableReason()}>
                            {(reason) => (
                              <span
                                title={reason()}
                                class="shrink-0 rounded border border-warn/45 bg-warn/10 px-1 py-px text-[9px] text-warn"
                              >
                                currently unavailable
                              </span>
                            )}
                          </Show>
                          <Show when={conflicts().length}>
                            <span class="ml-2 inline-flex items-center gap-1 text-[10px] text-warn"><Icon name="alert" size={11} /> conflicts</span>
                          </Show>
                        </span>
                        <span class="flex shrink-0 items-center gap-1">
                          <button
                            onClick={() => setCapturingId(capturingId() === c.id ? null : c.id)}
                            title={capturingId() === c.id ? "Press the new key, or click again / Esc to cancel" : "In-app binding (fires while RetakeForge is focused). Click then press a key to rebind."}
                            class={
                              "rounded border px-2 py-0.5 font-mono text-[11px] " +
                              (capturingId() === c.id
                                ? "animate-pulse border-accent bg-accent-soft text-accent"
                                : "border-border bg-surface-inset text-text-secondary hover:border-accent-border hover:text-text-primary")
                            }
                          >
                            {capturingId() === c.id ? "press a key · Esc" : combo() ? fmtKeys(combo()!) : "unbound"}
                          </button>
                          <Show when={hasOverride(c.id)}>
                            <button
                              onClick={() => resetBinding(c.id)}
                              title="Reset to default"
                              class="rounded px-1 text-[11px] text-text-secondary hover:text-accent"
                            >
                              <Icon name="replay" size={11} />
                            </button>
                          </Show>
                          {/* OS registration and current RetakeForge availability are separate.
                              A persisted explicit-ineligible override stays visible but is never
                              registered or dispatched globally. */}
                          <Show when={c.globalEligible || isGlobal(c.id)}>
                            <Show
                              when={globalBlockedReason()}
                              fallback={
                                <Show
                                  when={isGlobal(c.id)}
                                  fallback={
                                    <button
                                      onClick={() => setCapturingGlobalId(capturingGlobalId() === c.id ? null : c.id)}
                                      title={capturingGlobalId() === c.id ? "Press the new key, or click again / Esc to cancel" : "Make this a GLOBAL hotkey · fires even while another app (OBS) is focused"}
                                      class={
                                        "rounded border border-dashed px-1.5 py-0.5 text-[10px] " +
                                        (capturingGlobalId() === c.id
                                          ? "animate-pulse border-accent bg-accent-soft text-accent"
                                          : "border-border text-text-secondary hover:border-accent-border hover:text-accent")
                                      }
                                    >
                                      {capturingGlobalId() === c.id ? "press a key · Esc" : "+ global"}
                                    </button>
                                  }
                                >
                                  <button
                                    onClick={() => {
                                      if (gPortal()) return void openDesktopShortcutSettings();
                                      setCapturingGlobalId(capturingGlobalId() === c.id ? null : c.id);
                                    }}
                                    title={
                                      capturingGlobalId() === c.id
                                        ? "Press the new key, or click again / Esc to cancel"
                                        : gPortal()
                                          ? gPortalTitle()
                                          : !gres()
                                            ? "Saved globally, but not registered with the desktop"
                                            : !gres()!.ok
                                              ? `${gres()!.error ?? `Global ${globalComboFor(c.id)} was rejected`} · click to rebind`
                                              : "Registered with the desktop · current action availability is shown beside the command name"
                                    }
                                    class={
                                      "rounded border px-1.5 py-0.5 font-mono text-[10px] " +
                                      (capturingGlobalId() === c.id
                                        ? "animate-pulse border-accent bg-accent-soft text-accent"
                                        : !gres()
                                          ? "border-border bg-surface-inset text-text-secondary"
                                          : !gres()!.ok
                                            ? "border-danger/60 bg-danger/10 text-danger"
                                            : "border-success/50 bg-success/10 text-success")
                                    }
                                  >
                                    {capturingGlobalId() === c.id
                                      ? "press a key · Esc"
                                      : `${gres()?.ok ? "registered" : "not registered"} · global ${
                                          gDesktopKeys() ??
                                          (globalComboFor(c.id) ? fmtKeys(globalComboFor(c.id)!) : "")
                                        }`}
                                  </button>
                                  <button
                                    onClick={() => clearGlobal(c.id)}
                                    title="Remove global hotkey (stays as an in-app binding)"
                                    aria-label="Remove global hotkey"
                                    class="inline-flex items-center rounded p-1 text-text-secondary hover:text-danger"
                                  >
                                    <Icon name="x" size={11} />
                                  </button>
                                </Show>
                              }
                            >
                              {(reason) => (
                                <>
                                  <span
                                    title={reason()}
                                    class="rounded border border-danger/60 bg-danger/10 px-1.5 py-0.5 text-[10px] text-danger"
                                  >
                                    global blocked
                                  </span>
                                  <button
                                    onClick={() => clearGlobal(c.id)}
                                    title="Remove this saved global key"
                                    aria-label="Remove this saved global key"
                                    class="inline-flex items-center rounded p-1 text-text-secondary hover:text-danger"
                                  >
                                    <Icon name="x" size={11} />
                                  </button>
                                </>
                              )}
                            </Show>
                          </Show>
                        </span>
                      </div>
                    );
                  }}
                </For>
                    </>
                  )}
                </For>
              </div>
            </Show>

            {/* Automation reads the shared AppSettings snapshot only to explain persistence.
                Monitor mapping verification owns its atomic backend write. */}
            <Show when={tab() === "automation"}>
              <AutomationSettings
                appSettings={appSettings()}
                capturingId={capturingId}
                beginCapture={setCapturingId}
                capturingGlobalId={capturingGlobalId}
                beginGlobalCapture={setCapturingGlobalId}
                onJump={(t) => {
                  // Titles are "Switch OBS to scene N", so "scene" isolates the slot rows.
                  if (t === "hotkeys") setKeyFilter("scene");
                  setTab(t as Tab);
                }}
              />
            </Show>

            <Show when={tab() === "buffer"}>
              <h3 class="mb-3 text-sm font-semibold text-text-primary">Buffer</h3>
              <Show
                when={hasTauri()}
                fallback={<p class="text-sm text-text-secondary">Buffer settings live in the desktop app (nothing is being recorded in the demo/sim).</p>}
              >
                <div class="flex flex-col gap-5">
                  <div class="flex items-center justify-between gap-3">
                    <div class="min-w-0">
                      <div class="text-sm text-text-primary">Rolling window</div>
                      <div class="text-xs text-text-secondary">
                        How much recent footage stays in memory for instant rewind/preview (about 30 MB per
                        30 s at 8 Mbit/s). Recordings are NOT limited by this: every recorded take is
                        kept on disk. Applies on the next launch.
                      </div>
                    </div>
                    <div class="inline-flex shrink-0 gap-px rounded bg-surface-inset p-0.5">
                      <For each={[30, 60, 120, 300]}>
                        {(secs) => (
                          <button
                            onClick={() => void saveAppSetting({ max_buffer_seconds: secs }, "Saved · applies on next launch")}
                            class={
                              "rounded-[3px] px-3 py-1 text-xs font-medium " +
                              (Number(appSettings()?.max_buffer_seconds) === secs
                                ? "bg-accent text-accent-contrast"
                                : "text-text-secondary hover:text-text-primary")
                            }
                          >
                            {secs < 60 ? `${secs}s` : `${secs / 60}min`}
                          </button>
                        )}
                      </For>
                    </div>
                  </div>
                  <div class="flex items-center justify-between gap-3">
                    <div class="min-w-0">
                      <div class="text-sm text-text-primary">Rewind keeps footage</div>
                      <div class="text-xs text-text-secondary">
                        Non-destructive (default): rewinding keeps everything. The old take stays as a
                        kept part. Destructive: rewound footage is dropped from the buffer.
                      </div>
                    </div>
                    <div class="inline-flex shrink-0 gap-px rounded bg-surface-inset p-0.5">
                      <For each={[{ v: "non-destructive", l: "Keep (recommended)" }, { v: "destructive", l: "Drop" }]}>
                        {(o) => (
                          <button
                            onClick={() => void saveAppSetting({ rewind_mode: o.v })}
                            class={
                              "rounded-[3px] px-3 py-1 text-xs font-medium " +
                              (appSettings()?.rewind_mode === o.v
                                ? "bg-accent text-accent-contrast"
                                : "text-text-secondary hover:text-text-primary")
                            }
                          >
                            {o.l}
                          </button>
                        )}
                      </For>
                    </div>
                  </div>
                  <div class="flex items-center justify-between gap-3">
                    <div class="min-w-0">
                      <div class="text-sm text-text-primary">Default rewind jump</div>
                      <div class="text-xs text-text-secondary">How far the Rewind verb jumps back.</div>
                    </div>
                    <div class="inline-flex shrink-0 gap-px rounded bg-surface-inset p-0.5">
                      <For each={[5, 10, 15, 30]}>
                        {(secs) => (
                          <button
                            onClick={() => void saveAppSetting({ default_rewind_seconds: secs })}
                            class={
                              "rounded-[3px] px-3 py-1 text-xs font-medium " +
                              (Number(appSettings()?.default_rewind_seconds) === secs
                                ? "bg-accent text-accent-contrast"
                                : "text-text-secondary hover:text-text-primary")
                            }
                          >
                            {secs}s
                          </button>
                        )}
                      </For>
                    </div>
                  </div>
                  <Show when={settingsNote()}>
                    <p
                      role={settingsNote().startsWith("Could not") ? "alert" : "status"}
                      class={settingsNote().startsWith("Could not") ? "text-xs text-danger" : "text-xs text-success"}
                    >
                      {settingsNote()}
                    </p>
                  </Show>
                </div>
              </Show>
            </Show>

            <Show when={tab() === "media"}>
              <h3 class="mb-3 text-sm font-semibold text-text-primary">Media backend</h3>
              <Show when={hasTauri()} fallback={<p class="text-sm text-text-secondary">Media backends are available in the desktop app.</p>}>
                <MediaBackendSettings
                  selected={appSettings() ? ((appSettings()?.media_backend ?? "ffmpeg-cli") as MediaBackendId) : undefined}
                  save={async (backend) => {
                    const { invoke } = await import("@tauri-apps/api/core");
                    const saved = await invoke<MediaBackendId>("set_media_backend", { backend });
                    setAppSettings((current) => ({ ...current, media_backend: saved }));
                  }}
                />
              </Show>
            </Show>

            <Show when={tab() === "general"}>
              <h3 class="mb-3 text-sm font-semibold text-text-primary">General</h3>
              <Show
                when={hasTauri()}
                fallback={<p class="text-sm text-text-secondary">General settings live in the desktop app.</p>}
              >
                <div class="flex flex-col gap-5">
                  <div class="flex items-center justify-between gap-3">
                    <div class="min-w-0">
                      <div class="text-sm text-text-primary">Pause starts a new segment</div>
                      <div class="text-xs text-text-secondary">
                        When ON, resuming after a pause begins a fresh segment instead of continuing the
                        current one.
                      </div>
                    </div>
                    <div class="inline-flex shrink-0 gap-px rounded bg-surface-inset p-0.5">
                      <For each={[{ v: false, l: "Continue" }, { v: true, l: "New segment" }]}>
                        {(o) => (
                          <button
                            onClick={() => void saveAppSetting({ pause_creates_segment: o.v })}
                            class={
                              "rounded-[3px] px-3 py-1 text-xs font-medium " +
                              (Boolean(appSettings()?.pause_creates_segment) === o.v
                                ? "bg-accent text-accent-contrast"
                                : "text-text-secondary hover:text-text-primary")
                            }
                          >
                            {o.l}
                          </button>
                        )}
                      </For>
                    </div>
                  </div>
                  <div class="flex items-center justify-between gap-3">
                    <div class="min-w-0">
                      <div class="text-sm text-text-primary">Start Recording target</div>
                      <div class="text-xs text-text-secondary">
                        When you hit Start Recording, add a new take to the last segment, or open a fresh
                        segment each time. (Use New Segment to start a section on purpose.)
                      </div>
                    </div>
                    <div class="inline-flex shrink-0 gap-px rounded bg-surface-inset p-0.5">
                      <For each={[{ v: false, l: "Append take" }, { v: true, l: "New segment" }]}>
                        {(o) => (
                          <button
                            onClick={() => void saveAppSetting({ start_recording_new_segment: o.v })}
                            class={
                              "rounded-[3px] px-3 py-1 text-xs font-medium " +
                              (Boolean(appSettings()?.start_recording_new_segment) === o.v
                                ? "bg-accent text-accent-contrast"
                                : "text-text-secondary hover:text-text-primary")
                            }
                          >
                            {o.l}
                          </button>
                        )}
                      </For>
                    </div>
                  </div>
                  <div>
                    <div class="text-sm text-text-primary">Your files</div>
                    <div class="text-xs text-text-secondary">
                      Everything is plain files you can back up or sync: projects (one JSON each), recorded
                      footage spools, and the autosave.
                    </div>
                    <code class="mt-1.5 block select-all break-all rounded border border-border bg-surface-inset px-2 py-1.5 text-[11px] text-text-secondary">
                      {dataDir() || "…"}
                    </code>
                  </div>
                  <div>
                    <div class="text-sm text-text-primary">OBS connection</div>
                    <div class="text-xs text-text-secondary">
                      Lives in the OBS chip (top-right of the app bar): connect, start/stop stream and
                      recording. The WebSocket address is localhost:4455 (the OBS default).
                    </div>
                  </div>
                  <Show when={settingsNote()}>
                    <p
                      role={settingsNote().startsWith("Could not") ? "alert" : "status"}
                      class={settingsNote().startsWith("Could not") ? "text-xs text-danger" : "text-xs text-success"}
                    >
                      {settingsNote()}
                    </p>
                  </Show>
                </div>
              </Show>
            </Show>
            <Show when={tab() === "sharing"}>
              <h3 class="mb-3 text-sm font-semibold text-text-primary">Remote Sharing</h3>
              <RemoteShareSettings defaultAllowDownload={true} />
            </Show>
            <Show when={tab() === "updates"}>
              <h3 class="text-sm font-semibold text-text-primary">Updates</h3>
              <p class="mb-3 text-xs text-text-secondary">RetakeForge never updates by itself. You choose when to check, download and install.</p>
              <UpdateSettings />
            </Show>
            </Show>
          </div>

          <button
            onClick={props.onClose}
            class="absolute right-2 top-2 grid h-9 w-9 place-items-center rounded-md text-base text-text-secondary hover:bg-surface-inset hover:text-text-primary"
            title="Close (Esc)"
            aria-label="Close settings"
          >
            <Icon name="x" size={16} />
          </button>
        </div>
      </div>
    </Show>
  );
}
