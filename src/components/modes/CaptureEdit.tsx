import { createStore } from "solid-js/store";
import { createSignal, createMemo, createEffect, on, onCleanup, For, Show } from "solid-js";
import { ViewportControls, type ViewportControlsValue } from "../shared/ViewportControls";
import { SegmentBrowser } from "../shared/SegmentBrowser";
import { FocusIndicator } from "../shared/FocusIndicator";
import { ModuleName } from "../shared/ModuleName";
import { TAKE_STATE } from "../shared/takeState";
import { stateLabel } from "../../lib/takeStates";
import { followRange, footageOf } from "../../lib/previewRange";
import { actionButtonTitle, keepUnchanged, visibleActionDefs } from "../../lib/actions";
import { countLabel } from "../../lib/countLabel";
import { captureActionError, NOTE_NOT_SAVED_HINT, sanitizeLogError } from "../../lib/failureMessages";
import { inspectorEmptyLabel, takeStateBadgeTitle } from "../../lib/creatorUi";
import { loadRewindSeconds, rewindHint, rewindLabel, rewindSeconds } from "../../lib/rewindSeconds";
import { ACTION_CATALOG, keysForEntry } from "../../lib/actionCatalog";
import { markerTypes, behaviorForKind, MARKER_BEHAVIOR_LABEL, type MarkerBehaviorKind } from "../../lib/markerTypes";
import { variant } from "../../lib/appearance";
import { useObsMeter } from "../../lib/useObsMeter";
import type { TakeTileData } from "../shared/TakeTile";
import { useProject } from "../../state/projectStore";
import { dispatchCommandById, pressAge, refusedCommand, useCommands, useFocusRegion, useCommandRegistry, fmtKeys } from "../../lib/commands";
import { useStreamStats } from "../../lib/useStreamStats";
import { monitorState, saveFailed } from "../../lib/recordingState";
import { effectivePaused, reconcilePauseOverride } from "../../lib/capturePause";
import { recordingSegmentId } from "../../lib/captureCommands";
import { useCaptureCommands, useCapturePreviewContext } from "../../context/CaptureCommandProvider";
import { numberOf, resolveTakeOnPage } from "../../lib/captureTarget";
import type { LeftOut } from "../../lib/leftOut";
import { LeftOutLine } from "../chrome/LeftOutLine";
import { takeKey } from "../../demo/sampleProject";
import { setAllSegsCollapsed } from "../../lib/segmentCollapse";
import { createProjectExport } from "../../lib/projectExport";
import { hasTauri } from "../../lib/globalKeymap";
import { tauriThumb } from "../../lib/thumbScheduler";
import { log } from "../../logger";
import { VideoPlayer } from "../modules/Viewport/VideoPlayer";
import { VirtualCamMonitor } from "../modules/Viewport/VirtualCamMonitor";
import { Icon } from "../shared/Icon";
import { TakePlayer, type TakePlayerApi, type PreviewState } from "../modules/Viewport/TakePlayer";
import { Timeline } from "../shared/Timeline";
import {
  itemIndex,
  playbackToStoredMs,
  storedToPlaybackMs,
  type BufferedSnapshot,
  type PlaybackItem,
  type PlaybackStatus,
} from "../../lib/playbackBuffer";
import {
  TakeTranscriptControls,
  type TranscriptSelection,
} from "../transcript/TakeTranscriptControls";

const FPS = 30; // demo assumption for frame-step nudges (1 frame ≈ 33ms)

/**
 * CaptureEdit is the primary "edit while you record" mode shell.
 * Layout structure:
 *   ┌────────────┬──────────────┐
 *   │  browser   │  viewport    │  right-stack: viewport, transport, and inspector
 *   │ (seg cards │  transport   │
 *   │ + take     │  inspector   │
 *   │  rows)     │              │
 *   ├────────────┴──────────────┤
 *   │        action bar         │
 *   └───────────────────────────┘
 *
 * The browser uses the rich SegmentBrowser variant (take rows with play button,
 * state dot, relative duration bar, and badge). Clicking a take previews it
 * locally in the viewport and inspector without mutating take state; state changes
 * happen through the ActionBar marker buttons. Viewport controls use <ViewportControls>.
 *
 * WebView2: every flex-1 child needs a flex parent with min-0 so grid height
 * resolves cleanly, using the grid-cell-flex and zone-fill helpers from styles.css.
 */

function mmss(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000));
  return `${String(Math.floor(s / 60)).padStart(2, "0")}:${String(s % 60).padStart(2, "0")}`;
}


interface MarkerRow {
  id: number;
  type: "star" | "flag";
  time: string;
  label: string;
  /** Bound behavior for this marker type, or undefined for plain `none` markers with no run action. */
  behavior?: MarkerBehaviorKind;
}

/** The note of one Take. It is saved while the person types, and when the field or the Take goes away. */
function TakeNote(props: { body: string; save: (text: string) => void }) {
  let field!: HTMLTextAreaElement;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let saved = "";
  const save = () => {
    clearTimeout(timer);
    const text = field.value.trim();
    if (text === saved) return;
    saved = text;
    props.save(text);
  };
  createEffect(() => {
    // New data comes every second. It must not write over what is being typed.
    const body = props.body;
    if (document.activeElement !== field) saved = field.value = body;
  });
  onCleanup(save);
  return (
    <textarea
      ref={field}
      aria-label="Take note"
      onInput={() => { clearTimeout(timer); timer = setTimeout(save, 1000); }}
      onBlur={save}
      class="min-h-12 w-full resize-y rounded border border-border bg-surface-inset p-2 text-[11px] text-text-primary outline-none placeholder:italic placeholder:text-text-secondary focus:border-accent"
      placeholder="Add a note for this take (e.g., 'best hook delivery, save')…"
    />
  );
}

function TakeInspector(props: {
  /** The Take that the note belongs to. */
  noteOf: string | undefined;
  note: string;
  onNote: (takeKey: string, text: string) => void;
  autosaveFailed?: boolean;
  live: boolean;
  segName: string;
  take: TakeTileData | undefined;
  transcriptSelection?: TranscriptSelection;
  transcriptDesktopAvailable: boolean;
  transcriptSourceStatus: "demo" | "loading" | "live" | "error";
  markers: MarkerRow[];
  onRename: (markerId: number, label: string) => void;
  onRunBehavior?: (markerId: number, behavior: MarkerBehaviorKind) => void;
}) {
  const [editingId, setEditingId] = createSignal<number | null>(null);
  return (
    // FIXED height (not content-driven): the inspector must never reflow the viewport
    // above it. Content scrolls inside; every section is always rendered (reserve space)
    // so switching takes cannot shift the layout.
    <div class="relative hidden h-[38%] shrink-0 flex-col gap-2.5 overflow-y-auto border-t border-border bg-surface-raised p-2.5 narrow:flex">
      <ModuleName name="Take Inspector" pos="right-2 top-2" />
      <div class="flex items-center gap-2 text-[10px] font-semibold uppercase tracking-wide text-text-secondary">
        <Show
          when={!inspectorEmptyLabel(props.take, props.live)}
          fallback={<span data-rf-name="Inspector empty" class="normal-case tracking-normal text-[11px] font-medium text-text-secondary">No Take yet</span>}
        >
          <span class="flex items-center gap-1.5">
            <Show when={props.live} fallback={<>Previewing</>}>
              <span class="h-1.5 w-1.5 rounded-full bg-danger animate-pulse-recording" /> Recording
            </Show>
          </span>
          <span class="font-mono text-[11px] normal-case tracking-normal text-text-primary">
            {props.segName}{props.take ? `, ${props.take.dur}` : ""}
          </span>
        </Show>
        {/* Keep-status pill — hidden while recording in the 'rec-front' variant (a take is labeled
            Good/Alt/Discard AFTER recording, not during; the header already reads "Recording"). */}
        <Show when={!!props.take && !(props.live && variant("recording-tag") === "rec-front")}>
          <span
            data-rf-name="Inspector state badge"
            title={takeStateBadgeTitle(props.take!.state)}
            class="ml-auto inline-flex shrink-0 items-center gap-1 rounded-full border border-accent-border bg-accent-soft px-2 py-0.5 text-[10px] font-medium normal-case tracking-normal text-accent"
          >
            <span class={`h-1.5 w-1.5 rounded-full ${TAKE_STATE[props.take!.state].dot}`} />
            {stateLabel(props.take!.state)}
          </span>
        </Show>
      </div>

      <div>
        <div class="mb-1 flex items-center text-[9px] font-semibold uppercase tracking-wide text-text-secondary">
          Note
          <span class="ml-auto normal-case tracking-normal text-text-secondary opacity-70">curator-only</span>
        </div>
        <Show
          keyed
          when={props.noteOf}
          fallback={<div class="min-h-12 rounded border border-border bg-surface-inset p-2 text-[11px] text-text-secondary">Open a Take to write a note.</div>}
        >
          {(take) => <TakeNote body={props.note} save={(text) => props.onNote(take, text)} />}
        </Show>
        <Show when={props.autosaveFailed && props.noteOf}>
          <p role="alert" data-rf-name="Note save failed" class="mt-1 text-[10px] leading-snug text-warn">
            {NOTE_NOT_SAVED_HINT}
          </p>
        </Show>
        {/* Keep publishing toggles (such as YouTube description inclusion) in Export-Prep
            rather than Capture-Edit; capture notes stay curator-only. */}
      </div>

      <TakeTranscriptControls
        selection={props.transcriptSelection}
        desktopAvailable={props.transcriptDesktopAvailable}
        sourceStatus={props.transcriptSourceStatus}
      />

      {/* Editable per-take markers — click a label to rename. Always-rendered section
          (the inspector has a fixed height, so the list scrolls without reflowing the
          viewport). */}
      <div>
        <div class="mb-1 text-[9px] font-semibold uppercase tracking-wide text-text-secondary">Markers in this take</div>
        <Show
          when={props.markers.length}
          fallback={<div class="rounded border border-border bg-surface-inset px-2 py-1.5 text-[11px] text-text-secondary">No markers yet</div>}
        >
          <div class="flex flex-col gap-0.5">
            <For each={props.markers}>
              {(m) => (
                <div class="group/mrow flex items-center gap-2 rounded px-1.5 py-1 text-[11px] hover:bg-surface-inset">
                  <span class={"inline-flex items-center " + (m.type === "star" ? "text-take-active" : "text-text-secondary")}>
                    <Icon name={m.type === "star" ? "star" : "flag"} size={11} />
                  </span>
                  <span class="shrink-0 font-mono text-[10px] text-text-secondary">{m.time}</span>
                  <Show
                    when={editingId() === m.id}
                    fallback={
                      <button
                        onClick={() => setEditingId(m.id)}
                        title="Click to rename"
                        class="min-w-0 flex-1 truncate text-left text-text-primary hover:text-accent"
                      >
                        {m.label || "(unlabeled)"}
                      </button>
                    }
                  >
                    <input
                      value={m.label}
                      ref={(el) => queueMicrotask(() => { el.focus(); el.select(); })}
                      onBlur={(e) => { props.onRename(m.id, e.currentTarget.value.trim()); setEditingId(null); }}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") { props.onRename(m.id, e.currentTarget.value.trim()); setEditingId(null); }
                        else if (e.key === "Escape") setEditingId(null);
                      }}
                      class="min-w-0 flex-1 rounded border border-accent bg-surface px-1 py-0.5 text-[11px] text-text-primary outline-none"
                    />
                  </Show>
                  {/* Run the marker's bound behavior when defined; hover-revealed like other
                      secondary row controls. */}
                  <Show when={m.behavior && props.onRunBehavior}>
                    <button
                      data-rf-name="Run marker behavior"
                      onClick={() => props.onRunBehavior!(m.id, m.behavior!)}
                      title={`Run: ${MARKER_BEHAVIOR_LABEL[m.behavior!]}`}
                      class="ml-auto shrink-0 rounded border border-border px-1.5 py-0.5 text-[9px] font-semibold uppercase tracking-wide text-text-secondary opacity-0 transition-opacity hover:border-accent-border hover:text-accent group-hover/mrow:opacity-100"
                    >
                      <Icon name="play" size={9} /> run
                    </button>
                  </Show>
                </div>
              )}
            </For>
          </div>
        </Show>
      </div>
    </div>
  );
}

interface ActionItem {
  id: string;
  icon: string;
  /** Lucide icon name (preferred; unicode `icon` is the legacy fallback). */
  lucide?: string;
  label?: string;
  title: string;
  onClick?: (event: Event) => void;
  variant?: "good" | "danger";
  active?: boolean; // toggled-ON state (e.g. Pause showing "Resume" while capture is held) — amber
  group?: number; // divider grouping (registry-driven)
  keys?: string; // pretty-printed hotkey (from the command spine) — shown per `actionbar-keys` variant
  disabled?: boolean; // no valid target right now (no stream / no take) — grayed, won't fire
  disabledReason?: string;
}

/**
 * ActionBar holds all Capture-Edit verbs (the transport is playback-only): capture controls,
 * marker/state buttons, pause, customize, and the Quick-Export split button. Built from
 * registry-driven groups; the left group scrolls horizontally when narrow while the export
 * split stays pinned on the right.
 */
function ActionBar(props: { items: ActionItem[]; onExport?: () => void; onQuickExport?: () => void; exportMsg?: string; leftOut?: LeftOut | null }) {
  let buttons: HTMLDivElement | undefined;
  // Export split button: primary click navigates to Export-Prep for review; the chevron
  // menu adds direct quick export to MP4. Uses accent tokens so ink contrast stays legible
  // across all design styles.
  const [exportMenu, setExportMenu] = createSignal(false);
  let exportToggle!: HTMLButtonElement;
  let menu!: HTMLDivElement;
  const closeMenu = () => {
    setExportMenu(false);
    exportToggle.focus({ preventScroll: true });
  };
  const menuKey = (event: KeyboardEvent) => {
    const items = Array.from(menu.querySelectorAll("button"));
    const index = items.indexOf(document.activeElement as HTMLButtonElement);
    if (event.key === "Escape" || (event.key === "Tab" && (event.shiftKey ? index === 0 : index === items.length - 1))) {
      event.preventDefault();
      closeMenu();
    } else if (event.key === "ArrowUp" || event.key === "ArrowDown") {
      event.preventDefault();
      const step = event.key === "ArrowUp" ? -1 : 1;
      items[(index + step + items.length) % items.length].focus();
    }
    // The focused menu owns these keys, including Space and Enter.
    event.stopPropagation();
  };
  createEffect(() => {
    if (!exportMenu()) return;
    menu.querySelector("button")?.focus({ preventScroll: true });
    const outside = (e: Event) => {
      if (e.target instanceof Node && !menu.contains(e.target) && !exportToggle.contains(e.target)) setExportMenu(false);
    };
    document.addEventListener("pointerdown", outside, true);
    document.addEventListener("focusin", outside);
    onCleanup(() => {
      document.removeEventListener("pointerdown", outside, true);
      document.removeEventListener("focusin", outside);
    });
  });
  // Keycap visibility on action buttons (always, hover, or help-only) from appearance settings.
  const keysMode = () => variant("actionbar-keys");
  const btn = (it: ActionItem) => (
    <button
      // Blur after click so a focused toolbar button does not capture subsequent Space or
      // Enter presses instead of letting the hotkey dispatcher handle them.
      onClick={(e) => { it.onClick?.(e); e.currentTarget.blur(); }}
      // Prevent double-firing when a focused button handles Space/Enter on keyup while the
      // document-level keydown hotkey dispatcher already ran the action (which would toggle
      // pause and immediately resume). Mouse clicks still trigger onClick normally.
      onKeyDown={(e) => { if (e.key === " " || e.key === "Spacebar" || e.key === "Enter") e.preventDefault(); }}
      disabled={it.disabled}
      title={actionButtonTitle(it)}
      class={
        "group flex shrink-0 items-center gap-1 rounded border px-2 py-1 text-[11px] " +
        (it.disabled
          ? "cursor-not-allowed border-border bg-surface-inset text-text-secondary opacity-45 "
          : it.active
            ? "border-warn bg-warn/15 text-warn hover:bg-warn/25 "
            : "border-border bg-surface-inset hover:bg-surface " +
              (it.variant === "good"
                ? "text-text-primary hover:border-success hover:text-success"
                : it.variant === "danger"
                  ? "text-text-primary hover:border-danger hover:text-danger"
                  : "text-text-primary"))
      }
    >
      <Show when={it.lucide} fallback={<span>{it.icon}</span>}>
        <Icon name={it.lucide as never} size={12} />
      </Show>
      <Show when={it.label}>
        <span>{it.label}</span>
      </Show>
      <Show when={it.keys && keysMode() !== "help"}>
        <kbd
          class={
            "rounded border border-border bg-surface px-1 text-[9px] leading-4 text-text-secondary " +
            (keysMode() === "hover" ? "hidden group-hover:inline-block" : "inline-block")
          }
        >
          {it.keys}
        </kbd>
      </Show>
    </button>
  );
  return (
    <div
      data-module="action-bar"
      class="relative flex min-w-0 items-center gap-1.5 bg-surface-raised px-3"
      style={{ "grid-area": "actionbar" }}
    >
      <ModuleName name="Action Bar" pos="right-2 top-1/2 -translate-y-1/2" />
      {/* Clip only the scrolling group. On WebKitGTK its scrollbar must stop
          before the pinned split, but the menu needs to extend above the bar. */}
      <div class="relative min-w-0 flex-1 overflow-hidden">
        <div ref={buttons} class="no-scrollbar flex items-center gap-1.5 overflow-x-auto">
          <For each={props.items}>
            {(it, i) => (
              <>
                <Show when={i() > 0 && it.group !== props.items[i() - 1].group}>
                  <div class="h-5 w-px shrink-0 bg-border" />
                </Show>
                {btn(it)}
              </>
            )}
          </For>
        </div>
        <LeftOutLine leftOut={props.leftOut} hidden={!!props.exportMsg} buttons={() => buttons} />
      </div>
      <div class="relative flex shrink-0 items-center gap-2 self-stretch">
        <Show when={props.exportMsg}>
          <span role="status" class="text-[10px] text-text-secondary">{props.exportMsg}</span>
        </Show>
        <div class="flex">
          <button
            onClick={props.onExport}
            title="Export · review and arrange the cut in Export-Prep"
            class="flex items-center gap-1.5 rounded-l border border-accent-border bg-accent px-3 py-1 text-[11px] font-semibold text-accent-contrast hover:bg-accent-hover"
          >
            <Icon name="export" size={12} /> Export
          </button>
          <button
            ref={exportToggle}
            onClick={() => setExportMenu((v) => !v)}
            on:keydown={(event) => {
              if (event.key === "Enter" || event.key === " ") event.stopPropagation();
            }}
            title="Export options"
            aria-haspopup="menu"
            aria-expanded={exportMenu()}
            class="flex items-center rounded-r border border-l-0 border-accent-border bg-accent px-1.5 py-1 text-accent-contrast hover:bg-accent-hover"
          >
            <Icon name="chevron-down" size={12} />
          </button>
        </div>
        <Show when={exportMenu()}>
          <div ref={menu} role="menu" aria-label="Export options" on:keydown={menuKey}
            class="absolute bottom-full right-0 z-[100] mb-1 w-56 overflow-hidden rounded-lg border border-border bg-surface-overlay py-1 shadow-xl">
            <button
              role="menuitem"
              onClick={() => { closeMenu(); props.onExport?.(); }}
              class="flex w-full items-start gap-2 px-3 py-1.5 text-left text-[11px] hover:bg-surface-inset focus:bg-surface-inset focus:outline-2 focus:-outline-offset-2 focus:outline-accent"
            >
              <Icon name="export" size={13} class="mt-px shrink-0 text-text-secondary" />
              <span><span class="font-medium text-text-primary">Review in Export-Prep</span><br /><span class="text-[10px] text-text-secondary">Arrange chapters and the cut, then export</span></span>
            </button>
            <button
              role="menuitem"
              onClick={() => { closeMenu(); props.onQuickExport?.(); }}
              class="flex w-full items-start gap-2 px-3 py-1.5 text-left text-[11px] hover:bg-surface-inset focus:bg-surface-inset focus:outline-2 focus:-outline-offset-2 focus:outline-accent"
            >
              <Icon name="download" size={13} class="mt-px shrink-0 text-text-secondary" />
              <span><span class="font-medium text-text-primary">Quick export to MP4…</span><br /><span class="text-[10px] text-text-secondary">Export every Good take now · pick a file</span></span>
            </button>
          </div>
        </Show>
      </div>
    </div>
  );
}

export function CaptureEdit(props: { active?: () => boolean }) {
  const proj = useProject();
  const capture = useCaptureCommands();
  // Keep-alive gate: AppFrame keeps this mode MOUNTED (hidden) across mode switches so the
  // live MSE pipeline (VideoPlayer) survives. `active` is false while another mode shows;
  // mode-owned overlays/hooks that previously died on unmount gate on it instead.
  const modeActive = () => props.active?.() ?? true;
  const segments = createMemo(() => proj.segmentRows());
  const [selectedId, setSelectedId] = createSignal<number | undefined>();
  const [openedKey, setOpenedKey] = createSignal<string | undefined>();
  const previewTakeId = createMemo(() => {
    const key = openedKey();
    return key == null ? undefined : numberOf(proj.project, key);
  });
  const setPreviewTakeId = (id: number | undefined) => {
    const take = proj.project.segments.flatMap((s) => s.takes).find((t) => t.id === id);
    setOpenedKey(take && takeKey(take));
  };
  // Preview-derived command targets are valid for the project in which this mode established
  // them. A project swap invalidates the context even if the next project reuses numeric ids;
  // deliberate navigation/selection re-arms it for the new project.
  const [targetContextProjectId, setTargetContextProjectId] = createSignal<number | undefined>(proj.project.id);
  const activateTargetContext = () => setTargetContextProjectId(proj.project.id);
  // Take playback session state and transport handle. TakePlayer is keyed by take so
  // switching takes remounts it and cancels any in-flight load.
  const [previewState, setPreviewState] = createSignal<PreviewState | undefined>();
  const [playerApi, setPlayerApi] = createSignal<TakePlayerApi | undefined>();
  // OBS Virtual Camera monitor state, lifted so the "not the recording" badge can render
  // in viewport chrome above the stats overlay.
  const [vcState, setVcState] = createSignal<string>("searching");
  // Log when the virtual-camera monitor is disabled by settings so a missing mirror feed
  // is clearly attributable in logs rather than looking like a silent failure.
  createEffect(() => {
    if (variant("live-monitor-source") !== "virtual-camera") {
      log.info("viewport", "virtual-cam monitor not mounted: live-monitor-source=gop (enable it in Settings · Appearance · Live view source)");
    }
  });
  // Active virtual-camera device name, shown in the badge so it is clear which device
  // was selected if multiple virtual cameras are installed.
  const [vcDevice, setVcDevice] = createSignal<string>("");
  // Show the camera-mirror badge briefly when the mirror goes live, then auto-hide it so
  // it does not permanently cover the viewport.
  const [vcBadgeShown, setVcBadgeShown] = createSignal(false);
  let vcBadgeTimer: ReturnType<typeof setTimeout> | undefined;
  createEffect(() => {
    if (vcState() === "live") {
      setVcBadgeShown(true);
      clearTimeout(vcBadgeTimer);
      vcBadgeTimer = setTimeout(() => setVcBadgeShown(false), 6000);
    } else {
      setVcBadgeShown(false);
    }
  });
  // The previewed take's GOP range — only in the REAL app (sim/demo have no fMP4 IPC).
  // The object identity is the <Show keyed> remount key, so it stays the same while a Take grows.
  const follow = followRange<{ take: string; projectId: number; first: number; last: number; growing: boolean; dur: number; name: string }>();
  const openedRange = () => {
      const id = previewTakeId();
      if (id == null || !hasTauri() || targetContextProjectId() !== proj.project.id) return undefined;
      for (const s of proj.project.segments) {
        const t = s.takes.find((tk) => tk.id === id);
        if (t && t.durationMs > 0) {
          return {
            take: `${proj.project.id}:${takeKey(t)}`,
            projectId: proj.project.id,
            growing: proj.project.recordingTakeId === id,
            first: t.bufferRange.firstGopIndex,
            last: t.bufferRange.lastGopIndex,
            dur: proj.takeDurationMs(t),
            name: s.label ?? `Segment ${s.id}`,
          };
        }
      }
      return undefined;
  };
  const previewRange = createMemo<ReturnType<typeof follow>>((mounted) => follow(mounted, openedRange()));
  // Whether a Take is open (previewActive) is
  // separate from whether playback is running (playWanted). In the 'select' take-click
  // variant, clicking a take loads it paused at the first frame so play/Space starts
  // playback and Esc exits; in the default 'play' variant, clicking both loads and plays.
  const [playWanted, setPlayWanted] = createSignal(false);
  const previewActive = () => previewTakeId() != null;
  const session = createMemo(
    // On another page nothing loads or plays.
    () => (previewActive() && modeActive() ? previewRange() : undefined),
    undefined,
    { equals: (a, b) => a?.key === b?.key },
  );
  createEffect(on(previewTakeId, (id) => { if (id == null) setPlayWanted(false); }));
  // An opened Take is over when its player is gone, and no other page keeps the player.
  createEffect(on(modeActive, (here) => { if (!here) setPreviewTakeId(undefined); }));
  // Resident ranges and phase belong to the active player, never to fetch progress.
  const [buffered, setBuffered] = createSignal<BufferedSnapshot | undefined>();
  const [playbackStatus, setPlaybackStatus] = createSignal<PlaybackStatus | undefined>();
  // Whether Retry can change the outcome. Media the preview cannot play as recorded (a mixed
  // audio-packet layout) stays failed however often it is reloaded, so the transport must not
  // offer Retry for it. Travels with the status from the same session-owned report.
  const [playbackRetryable, setPlaybackRetryable] = createSignal(true);
  // REAL media duration of the previewing take (metadata is ~1 GOP short — scrubber fix).
  const [previewRealDurMs, setPreviewRealDurMs] = createSignal<number | undefined>();
  // Resolved per-GOP plan for the previewing take (maps markers and hover thumbnails to the exact picture).
  const [previewPlan, setPreviewPlan] = createSignal<readonly PlaybackItem[] | undefined>();
  // Audio level of the preview session — drives the "beside" meter placement variant.
  const [previewLevel, setPreviewLevel] = createSignal(0);
  // Stale-state guard: when the preview session changes or ends, the row buttons and the
  // buffered fill must not keep showing the dead session's state.
  createEffect(on(session, () => {
    setBuffered(undefined);
    setPlaybackStatus(undefined);
    setPlaybackRetryable(true);
    setPreviewRealDurMs(undefined);
    setPreviewPlan(undefined);
    setPreviewState(undefined);
    setPreviewLevel(0);
    setPlayerApi(undefined);
  }));
  // Play button on a take row reflects preview session state:
  //  - another take: select and start its preview session
  //  - active preview while loading/buffering: cancel back to live
  //  - active preview while playing/paused/ended: toggle playback
  const playToggleTake = (segId: number, takeId: number) => {
    activateTargetContext();
    if (previewTakeId() === takeId) {
      // Selected but not playing (the 'select' take-click variant) → the button starts it.
      // With select-to-view the player is ALREADY mounted paused at the first frame, so
      // this press is the play gesture; if it's still loading, flipping playWanted makes
      // the progressive start autoplay when the first buffer lands (live-read prop).
      if (!playWanted()) {
        setPlayWanted(true);
        if (previewState() === "paused") playerApi()?.toggle();
        return;
      }
      const s = previewState();
      if (s === "loading" || s === "buffering") {
        setPreviewTakeId(undefined);
        return;
      }
      // playing → pause · paused → resume · ended → replay (toggle handles all three).
      playerApi()?.toggle();
      return;
    }
    setSelectedId(segId);
    setPreviewTakeId(takeId);
    setPlayWanted(true);
    // Drop DOM focus off the just-clicked ▶ button so the NEXT Space reaches the hotkey
    // dispatcher (and toggles the preview) instead of re-activating the focused button.
    (document.activeElement as HTMLElement | null)?.blur?.();
  };

  // Double-click ensures playback is running without toggling back to pause, since in the
  // 'play' click variant the first click may have just started playback.
  const ensurePlayTake = (segId: number, takeId: number) => {
    if (variant("take-dblclick") === "off") return;
    activateTargetContext();
    if (previewTakeId() !== takeId) {
      playToggleTake(segId, takeId);
      return;
    }
    if (!playWanted()) {
      setPlayWanted(true);
      if (previewState() === "paused") playerApi()?.toggle();
      return;
    }
    const s = previewState();
    if (s === "paused" || s === "ended") playerApi()?.toggle();
  };

  // Live stream stats (real, when running in Tauri; idle in demo). Live = actively
  // receiving an OBS stream. Once we've ever had GOPs, keep the video canvas mounted —
  // unmounting kills the MSE pipeline (per the proven VideoPlayer in the legacy module).
  const stream = useStreamStats();
  const isLive = () => stream().is_streaming; // Receiving a stream (ingesting), distinct from recording
  // Recording means assignment has been armed via Start Recording; streaming alone only
  // buffers ingest without growing takes. status === "recording" is set by project_start_recording
  // (or the sim) and cleared on stream stop.
  // The backend knows whether footage is being saved. The project can be older than that.
  const isRecording = () => stream().recording_armed ?? proj.project.status === "recording";
  const isPaused = () => effectivePaused(stream().is_paused);

  // The Take that this page shows. Everything that names a Take and every command reads it from here,
  // so that they cannot mean different ones.
  const takeOnPage = () =>
    resolveTakeOnPage({
      project: proj.project,
      openedTakeId: previewTakeId(),
      openedProjectId: targetContextProjectId(),
      recording: isRecording(),
    });
  const takeOnPageData = () => {
    const on = takeOnPage();
    if (on.kind !== "opened" && on.kind !== "recording") return undefined;
    return proj.project.segments.find((s) => s.id === on.segmentId)?.takes.find((t) => t.id === on.takeId);
  };
  const previewTake = (): TakeTileData | undefined => {
    const on = takeOnPage();
    if (on.kind !== "opened" && on.kind !== "recording") return undefined;
    return proj.takeTiles(on.segmentId).find((t) => t.takeId === on.takeId);
  };
  // Transcription is intentionally stricter than the inspector's visual fallback: only an
  // explicitly selected take creates a command target. The immutable owner travels with every
  // request, and changing it resets the child controller even if project/take numbers are reused.
  const transcriptSelection = (): TranscriptSelection | undefined => {
    const on = takeOnPage();
    if (on.kind !== "opened") return undefined;
    return {
      takeRef: { project: proj.project.id, segment: on.segmentId, take: on.takeId },
      takeOwnershipId: takeOnPageData()?.takeOwnershipId,
      recordingTake: proj.project.recordingTakeId === on.takeId,
      footage: footageOf(takeOnPageData()),
    };
  };
  // marker ticks for the previewed take's scrubber (stored positionMs → real playback picture → % of take length).
  const previewMarks = () => {
    const tk = takeOnPageData();
    const dur = previewRealDurMs() ?? tk?.durationMs ?? 0;
    if (!tk || !dur) return [];
    const plan = previewPlan();
    return tk.markers.map((m) => {
      const at = plan ? storedToPlaybackMs(plan, m.positionMs) : m.positionMs;
      return {
        pct: Math.min(100, Math.max(0, (at / dur) * 100)),
        type: m.type === "star" ? ("star" as const) : ("flag" as const),
        label: m.label ?? "",
      };
    });
  };
  // editable marker list for the inspector (id + formatted time + label).
  // Memoized so the SAME array reference is returned when the markers haven't actually changed
  // (a GOP reconcile only grows the take's duration). Without this, <For> recreated every marker
  // row every ~1s and clobbered an in-progress rename input — you couldn't keep typing.
  const previewMarkerList = createMemo<MarkerRow[]>(
    () => {
      const tk = takeOnPageData();
      if (!tk) return [];
      const plan = previewPlan();
      return tk.markers.map((m) => {
        // The marker's TYPE id doubles as the registry key (default registry ids mirror the
        // MarkerType values); a bound behavior other than "none" earns the row a run button.
        const def = markerTypes().find((d) => d.id === m.type);
        const at = plan ? storedToPlaybackMs(plan, m.positionMs) : m.positionMs;
        return {
          id: m.id,
          type: m.type === "star" ? ("star" as const) : ("flag" as const),
          time: mmss(at),
          label: m.label ?? "",
          behavior: def && def.behavior !== "none" ? def.behavior : undefined,
        };
      });
    },
    [] as MarkerRow[],
    {
      equals: (a, b) =>
        a.length === b.length &&
        a.every((r, i) => r.id === b[i].id && r.label === b[i].label && r.time === b[i].time && r.behavior === b[i].behavior),
    },
  );
  const renamePreviewMarker = (markerId: number, label: string) => {
    const t = previewTake();
    if (t?.segmentId != null && t?.takeId != null) proj.actions.setMarkerLabel(t.segmentId, t.takeId, markerId, label);
  };
  // The mic meter follows the OBS metering session rather than GOP arrival, so it stays
  // visible during pauses, brief ingest stalls, or Virtual Camera monitoring. Activate
  // whenever a live session is active and not previewing; fresh() still hides dead feeds.
  // While this mode is hidden via keep-alive, the memoized gate turns metering off cleanly.
  const meterContext = () => modeActive() && !previewActive() && (isLive() || isRecording() || isPaused());
  const obsMeter = useObsMeter(() => meterContext() && variant("audio-meter") === "overlay");
  // Trick-play on the theater scrubber: hover previews the target frame by mapping
  // timestamp proportionally inside the previewed take's GOP range.
  const [hoverThumb, setHoverThumb] = createSignal<{ cx: number; cy: number; t: number; uri?: string } | undefined>();
  // Local per-component cache — separate from thumbScheduler's shared cache (that one is keyed
  // for the filmstrip's bounded/deduped/prioritized VISIBLE-cell fetches; this is a lightweight
  // one-in-flight hover-scrub cache). Under the protocol transport its values can be blob: object
  // URLs (tauriThumb), so they need the same explicit revoke-on-unmount as the shared cache does.
  const thumbCache = new Map<number, string | null>();
  onCleanup(() => { for (const v of thumbCache.values()) if (v?.startsWith("blob:")) URL.revokeObjectURL(v); });
  let thumbInflight = false;
  const hoverScrub = (e: PointerEvent & { currentTarget: HTMLElement }) => {
    const r = e.currentTarget.getBoundingClientRect();
    const range = previewRange();
    const d = (previewRealDurMs() ?? range?.dur ?? 0);
    if (!range || !d || !r.width) return;
    const ms = Math.max(0, Math.min(d, ((e.clientX - r.left) / r.width) * d));
    const plan = previewPlan();
    const span = Math.max(0, range.last - range.first);
    const seq = plan?.length
      ? plan[itemIndex(plan as PlaybackItem[], ms, d)].seq
      : range.first + Math.round((ms / d) * span);
    const cached = thumbCache.get(seq);
    setHoverThumb({ cx: e.clientX, cy: r.top, t: ms, uri: cached ?? undefined });
    if (thumbCache.has(seq) || thumbInflight || !hasTauri()) return;
    thumbInflight = true;
    void tauriThumb(seq)
      .then((uri) => {
        thumbCache.set(seq, uri);
        setHoverThumb((h) => (h ? { ...h, uri: uri ?? h.uri } : h));
      })
      .catch(() => thumbCache.set(seq, null))
      .finally(() => { thumbInflight = false; });
  };
  // Capture pause state: combines a shared optimistic override in lib/capturePause with
  // backend stream stats so both pause and resume feel immediate across all triggers (UI
  // button, Space, and global hotkey) until the next backend poll agrees (3s safety expiry).
  createEffect(() => reconcilePauseOverride(stream().is_paused));
  // REC, or PAUSE after a press on Pause. While no video arrives, the running Take is a Take like the others.
  const rowsFor = (segmentId: number) => {
    const tiles = proj.takeTiles(segmentId);
    return isRecording() && isLive() ? tiles : tiles.map((take) => (take.recording ? { ...take, recording: false } : take));
  };
  const monitor = () =>
    monitorState({ preview: previewActive(), video: isLive(), paused: isPaused(), recording: isRecording() });
  // Active recording context: recording (not paused) while viewing the live feed.
  const recView = () => monitor() === "recording";
  // Stream-stop tail latch: StreamStopped disarms recording immediately while is_streaming
  // stays true for ~3s after the last packet, which would otherwise flash Start Recording
  // briefly right after stopping. Latch the recording-to-stopped edge until the stream drops.
  const [stopTail, setStopTail] = createSignal(false);
  // Self-expire the latch after 5s so a non-stop recording-to-draft transition (such as
  // loading a restored project while OBS is already streaming) never hides Start Recording
  // indefinitely.
  let stopTailTimer: ReturnType<typeof setTimeout> | undefined;
  const armStopTail = () => {
    setStopTail(true);
    clearTimeout(stopTailTimer);
    stopTailTimer = setTimeout(() => setStopTail(false), 5000);
  };
  onCleanup(() => clearTimeout(stopTailTimer));
  createEffect<boolean>((wasRecording) => {
    const rec = isRecording();
    if (wasRecording && !rec && isLive()) armStopTail();
    return rec;
  }, isRecording());
  createEffect(() => {
    // The stream is gone, so a future one offers Start again. After a failed save the stream goes
    // on, and Start is what the message asks for.
    if (!isLive() || saveFailed(stream().recording_stop)) setStopTail(false);
  });
  // Opening a different project must never inherit a latch or preview target. Numeric take ids
  // can be reused by another project, so retaining the selection could target unrelated media.
  createEffect(on(() => proj.project.id, () => {
    setStopTail(false);
    setPreviewTakeId(undefined);
    setPlayWanted(false);
    setTargetContextProjectId(undefined);
  }, { defer: true }));
  // Show Start Recording only on the live monitor when a stream is arriving, recording is
  // not armed, and the post-stop tail has cleared. Hide it while previewing an older take;
  // pressing Esc returns to the live monitor.
  const canStartRecording = () =>
    isLive() &&
    !isRecording() &&
    !stopTail() &&
    !previewActive() &&
    capture.status("capture.start", { source: "ui" }).available;
  const startCapture = () => {
    void capture.run("capture.start", { source: "ui" }).catch((error) => {
      log.warn("action", "Recording did not start", {
        command: "capture.start",
        error: sanitizeLogError(error),
      });
      showActionNotice(captureActionError("capture.start", error));
    });
  };
  const [hasEverStreamed, setHasEverStreamed] = createSignal(false);
  createEffect(() => {
    if (stream().gop_count > 0) setHasEverStreamed(true);
  });
  // The take being recorded RIGHT NOW = the one named by the transient recordingTakeId (corrected
  // take model: not "the last segment's active take", since many Good takes coexist). Returns the
  // {seg, take} so verbs + the timer all point at the same growing take.
  const recordingTake = (): { seg: { id: number }; take: { id: number; durationMs: number } } | undefined => {
    const id = proj.project.recordingTakeId;
    if (id == null) return undefined;
    for (const s of proj.project.segments) {
      const t = s.takes.find((tk) => tk.id === id);
      if (t) return { seg: s, take: t };
    }
    return undefined;
  };
  // Duration of the take currently being recorded (per-clip REC timer, not session elapsed).
  const currentTakeMs = () => recordingTake()?.take.durationMs ?? 0;
  // The Segment of that Take. Right after New Segment or Retry the next Take has no pictures yet, and
  // then it is the Segment where it will be.
  const contextSegName = (): string => {
    const on = takeOnPage();
    const id = on.kind === "opened" || on.kind === "recording"
      ? on.segmentId
      : on.kind === "none" && isRecording() ? recordingSegmentId(proj.project) : undefined;
    return segments().find((s) => s.id === id)?.name ?? "";
  };
  const liveStats = () => {
    const s = stream();
    const mbps = (s.bitrate_kbps / 1000).toFixed(1);
    // No recording take yet while the stream is live: "take 00:00" reads like a broken
    // timer; say what is actually happening instead (the take appears on Start/Retry).
    if (!isLive()) return "no video";
    const takePart = recordingTake()
      ? `take ${mmss(currentTakeMs())}`
      : "live · buffering";
    return `${takePart}, ${mbps} Mbps, ${countLabel(s.gop_count, "GOP")}`;
  };
  // Pipeline diagnostics line: per-stage latency sources for the live monitor, recomputed
  // on each stats poll so age stays current.
  const pipeStats = () => {
    const s = stream();
    const gopS = ((s.last_gop_assembly_us ?? 0) / 1e6).toFixed(1);
    const muxMs = ((s.last_mux_us ?? 0) / 1000).toFixed(1);
    const arrival = s.last_gop_arrival_epoch_us ?? 0;
    const ageS = arrival > 0 ? Math.max(0, (Date.now() - arrival / 1000) / 1000).toFixed(1) : "?";
    // fMP4 cache counters: hits climb on seek-back, take revisit, and assembled-cut replay
    // while mux time stays unchanged on hits.
    const hits = s.fmp4_cache_hits ?? 0;
    const misses = s.fmp4_cache_misses ?? 0;
    const cache = hits + misses > 0 ? ` · cache ${hits}/${hits + misses}` : "";
    return `gop ${gopS}s · mux ${muxMs}ms · age ${ageS}s${cache}`;
  };

  // Keyboard-focus regions: the browser owns segment-navigation keys and the viewport owns
  // frame-step keys. Browser focus is the default; clicking the viewport transfers arrow keys.
  const browserFocus = useFocusRegion("browser");
  const viewportFocus = useFocusRegion("viewport");
  // Keep-alive: claim browser focus only when this mode is visible so a hidden instance
  // does not steal keyboard focus from the active mode.
  createEffect(() => { if (modeActive()) browserFocus.activate(); });

  // Playhead (ms) for the previewed take. Starts at 0 with a real player and tracks onTime;
  // the demo, which has no player, shows a made-up place.
  const [playheadMs, setPlayheadMs] = createSignal(0);
  createEffect(() =>
    setPlayheadMs(session() || proj.sourceStatus() !== "demo" ? 0 : Math.round((previewTake()?.durMs ?? 0) * 0.35)),
  );
  const stepFrames = (frames: number) => {
    const d = previewTake()?.durMs ?? 0;
    const next = Math.max(0, Math.min(d, playheadMs() + Math.round((frames * 1000) / FPS)));
    setPlayheadMs(next);
    // Pause before seeking so frame-stepping does not fight active playback and jitter.
    playerApi()?.pause();
    playerApi()?.seekMs(next); // real frame-step when a preview session is live
  };

  // The shell receives only this target and checks it again with every command.
  const stateTarget = () => {
    const on = takeOnPage();
    return on.kind === "opened" || on.kind === "recording" ? { segmentId: on.segmentId, takeId: on.takeId } : undefined;
  };
  const noTarget = () =>
    takeOnPage().kind === "deleted"
      ? "This Take was deleted. Open another one."
      : takeOnPage().kind === "opened" ? "Play the Take first."
        : isRecording() ? "The new Take has no pictures yet." : "Open a Take first.";
  // While a Take records, a mark belongs to the picture that arrives now, and the backend knows that
  // place. In an opened Take it is the place of its player, once there is one.
  const playerReady = () => !hasTauri() || ["playing", "paused", "ended", "buffering"].includes(previewState() ?? "");
  const annotationTarget = () => {
    const on = takeOnPage();
    if (on.kind === "opened") {
      if (!playerReady()) return undefined;
      const plan = previewPlan();
      const positionMs = plan ? Math.round(playbackToStoredMs(plan, playheadMs())) : playheadMs();
      return { segmentId: on.segmentId, takeId: on.takeId, positionMs };
    }
    return on.kind !== "deleted" && isRecording() ? ("recording" as const) : undefined;
  };
  // A key that can do nothing says why, in the place where the buttons are.
  const [refusal, setRefusal] = createSignal("");
  let refusalTimer: ReturnType<typeof setTimeout> | undefined;
  const showActionNotice = (message: string) => {
    clearTimeout(refusalTimer);
    setRefusal(message);
    refusalTimer = setTimeout(() => setRefusal(""), 4500);
  };
  createEffect(on(refusedCommand, (refused) => {
    if (!modeActive() || !refused?.command.startsWith("capture.")) return;
    showActionNotice(refused.reason);
  }, { defer: true }));
  onCleanup(() => clearTimeout(refusalTimer));
  useCapturePreviewContext(() => ({
    projectId: proj.project.id,
    hidden: !modeActive(),
    stateTarget: stateTarget(),
    noTarget: noTarget(),
    annotationTarget: annotationTarget(),
    previewPlayback: {
      // Keep-alive: while another mode is showing, this hidden mode never owns Space/Pause.
      ownsPauseCommand:
        modeActive() &&
        previewTakeId() != null &&
        !!playerApi() &&
        (variant("space-scope") !== "focus" || viewportFocus.focused()),
      toggle: () => playerApi()?.toggle(),
    },
  }));
  // Pre-arm anchor display only: while recording, the growing REC take row already marks
  // where capture lands, so hide the separate anchor line:
  //  - not recording with an explicit anchor: show "new takes land here" on that segment.
  //  - not recording with no anchor: Start Recording appends according to user settings.
  //  - recording: omit the separate line while still allowing the anchor action to move capture.
  const explicitAnchor = () => {
    const id = proj.project.recordingSegmentId;
    return id != null && proj.project.segments.some((s) => s.id === id) ? id : undefined;
  };
  const anchorSegId = () => (isRecording() ? undefined : explicitAnchor());
  // Move the anchor: while recording starts a fresh take there; pre-arm updates the anchor only.
  const anchorHere = (segId: number) => (isRecording() ? proj.actions.recordHere(segId) : proj.actions.setAnchor(segId));
  // Take-level anchor ("insert after this take"): pre-arm shows the positioned indicator;
  // while recording, the new take inserts there immediately and chains the anchor forward.
  const anchorAfterTakeId = () => {
    if (isRecording()) return undefined;
    const id = proj.project.recordingInsertAfter;
    if (id == null || anchorSegId() == null) return undefined;
    return proj.project.segments.some((s) => s.id === anchorSegId() && s.takes.some((t) => t.id === id))
      ? id
      : undefined;
  };
  const anchorAfterTake = (segId: number, takeId: number) =>
    isRecording() ? proj.actions.recordAfterTake(segId, takeId) : proj.actions.setAnchorTake(segId, takeId);
  // Primary Export button navigates to Export-Prep via the registered mode command so users
  // can review the cut before writing a file.
  const registry = useCommandRegistry();
  const goExport = () => {
    log.info("action", "export → Export-Prep");
    void dispatchCommandById(registry?.commands() ?? [], "mode.export-prep", { source: "ui" });
  };
  const { run: quickExportNow, status: exportMsg, warning: exportWarning } =
    createProjectExport(proj.totalOutputMs, true);
  const actionCommand = (actionBarId: string) =>
    ACTION_CATALOG.find((entry) => entry.actionBarId === actionBarId)?.commandId;
  const actionStatus = (actionBarId: string) => {
    const commandId = actionCommand(actionBarId);
    return commandId
      ? capture.status(commandId, { source: "ui" })
      : { available: false, reason: "This action is not registered" };
  };
  // In a small window the Resume button can be out of sight, and its key can be another one.
  const pauseHint = () => {
    const entry = ACTION_CATALOG.find((e) => e.commandId === "capture.pause");
    const key = entry && keysForEntry(entry)[0];
    return key ? `Press ${fmtKeys(key)} to continue` : "Click Resume to continue";
  };
  const fireAction = (actionBarId: string, press: Event) => {
    const commandId = actionCommand(actionBarId);
    if (!commandId) return;
    void capture.run(commandId, { source: "ui", ageMs: pressAge(press) }).catch((error) => {
      log.warn("action", "Capture command not applied", {
        command: commandId,
        error: sanitizeLogError(error),
      });
      showActionNotice(captureActionError(commandId, error));
    });
  };
  void loadRewindSeconds();
  const actionItems = createMemo<ActionItem[]>((before) =>
    keepUnchanged(before, visibleActionDefs().map((d) => {
      // Resolve the button's hotkey from the unified action catalog (override or default).
      const ent = ACTION_CATALOG.find((e) => e.actionBarId === d.id);
      const keys = ent ? keysForEntry(ent).map(fmtKeys).join("/") : undefined;
      const status = actionStatus(d.id);
      return {
        id: d.id,
        group: d.group,
        icon: d.id === "pause" ? (isPaused() ? "▶" : "⏸") : d.icon,
        lucide: d.id === "pause" ? (isPaused() ? "play" : "pause") : d.lucide,
        label: d.id === "pause" ? (isPaused() ? "Resume" : "Pause") : d.id === "rewind" ? rewindLabel(rewindSeconds()) : d.label,
        title: d.id === "rewind" ? rewindHint(rewindSeconds()) : d.title,
        variant: d.variant,
        // Pause lights up amber while capture is held — the button itself shows the state
        // (was just an icon/label swap that read as "nothing happened").
        active: d.id === "pause" && isPaused(),
        onClick: (press) => fireAction(d.id, press),
        disabled: !status.available,
        disabledReason: status.reason,
        keys,
      };
    })), []);

  const moveSel = (d: number) => {
    const list = segments();
    const i = list.findIndex((s) => s.id === selectedId());
    const next = i < 0 ? list.at(d > 0 ? 0 : -1) : list[(i + d + list.length) % list.length];
    if (next) { activateTargetContext(); setSelectedId(next.id); setPreviewTakeId(undefined); }
  };
  useCommands([
    // Capture verbs are registered once at project-shell lifetime by CaptureCommandProvider.
    // This mode owns only its panel-scoped navigation/playback commands and preview context.
    // Segment Browser scope — arrows/jk navigate segments only when the browser is focused.
    { id: "capture.seg.next", title: "Next segment", group: "Segment Explorer", scope: "browser", keys: ["j", "arrowdown"], run: () => moveSel(1) },
    { id: "capture.seg.prev", title: "Previous segment", group: "Segment Explorer", scope: "browser", keys: ["k", "arrowup"], run: () => moveSel(-1) },
    // Expand/collapse all segments using the shared session-scoped collapse set.
    { id: "capture.segments.collapse-all", title: "Collapse all segments", group: "Segment Explorer", scope: "browser", keys: [], run: () => setAllSegsCollapsed(segments().map((s) => s.id), true) },
    { id: "capture.segments.expand-all", title: "Expand all segments", group: "Segment Explorer", scope: "browser", keys: [], run: () => setAllSegsCollapsed(segments().map((s) => s.id), false) },
    // Viewport scope — frame-step (navigation) only when the viewport/transport is focused.
    { id: "capture.frame.back1", title: "Back 1 frame", group: "Viewport", scope: "viewport", keys: ["arrowleft"], run: () => stepFrames(-1) },
    { id: "capture.frame.fwd1", title: "Forward 1 frame", group: "Viewport", scope: "viewport", keys: ["arrowright"], run: () => stepFrames(1) },
    { id: "capture.frame.back5", title: "Back 5 frames", group: "Viewport", scope: "viewport", keys: ["shift+arrowleft"], run: () => stepFrames(-5) },
    { id: "capture.frame.fwd5", title: "Forward 5 frames", group: "Viewport", scope: "viewport", keys: ["shift+arrowright"], run: () => stepFrames(5) },
    // Escape exits take preview from anywhere in Capture-Edit (keyboard counterpart to the
    // overlay close button). Guarded by modeActive because this mode stays mounted when hidden.
    {
      id: "capture.preview.close",
      title: "Back to live (close preview)",
      group: "Viewport",
      keys: ["escape"],
      run: () => {
        if (!modeActive()) return;
        if (previewTakeId() != null) setPreviewTakeId(undefined);
      },
    },
  ]);
  // Manual resize — the ⋯ popover "Manual resize" enters resize mode; a draggable
  // divider adjusts the right-stack column width (CSS var on the grid). Auto-exits on
  // release. Only meaningful in the 2-col (narrow:) layout.
  let gridEl: HTMLDivElement | undefined;
  const [rightW, setRightW] = createSignal(380);
  const [resizeMode, setResizeMode] = createSignal(false);
  const startResize = (e: PointerEvent) => {
    e.preventDefault();
    const onMove = (ev: PointerEvent) => {
      if (!gridEl) return;
      const r = gridEl.getBoundingClientRect();
      setRightW(Math.max(260, Math.min(620, r.right - ev.clientX)));
    };
    const onUp = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      setResizeMode(false); // auto-exit resize mode on pointer release
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
  };

  const [vp, setVp] = createStore<ViewportControlsValue>({
    size: "m",
    forceAspect: "auto",
    statsOverlay: true,
    force2Col: false,
  });
  // Force-aspect maps to CSS aspect-ratio ("auto" defaults to 16:9). Keeping the viewport
  // aspect-bound rather than stretch-to-fill prevents wasted vertical space in a tall column.
  const ASPECT_CSS: Record<ViewportControlsValue["forceAspect"], string> = {
    auto: "16 / 9",
    "16-9": "16 / 9",
    "9-16": "9 / 16",
    "1-1": "1 / 1",
  };
  const aspectRatio = () => ASPECT_CSS[vp.forceAspect];
  // "contain" the aspect-bound box inside the column: bind wide/square aspects by
  // WIDTH (fill width, derive height) and tall aspects by HEIGHT (fill height, derive
  // a narrow width) — otherwise a 9:16 box bound by width just hits the height cap and
  // reads as a near-square instead of a true portrait. 9:16 is the only tall preset.
  const aspectFit = () =>
    vp.forceAspect === "9-16" ? "h-full max-w-full" : "w-full max-h-full";
  /** The Take that was open when the press on "Back to live" began. */
  let pressedFor: number | undefined;
  // Theater mode expands the viewport band in place with position:fixed so the MSE player
  // is never reparented or unmounted. Esc or the close button exits.
  const [theater, setTheater] = createSignal(false);
  createEffect(() => {
    // Keep-alive: a hidden mode's capture-phase Esc must not swallow the visible
    // mode's Escape (it stops propagation before the dispatcher sees the key).
    if (!theater() || !modeActive()) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        setTheater(false);
      }
    };
    window.addEventListener("keydown", onKey, { capture: true });
    onCleanup(() => window.removeEventListener("keydown", onKey, { capture: true }));
  });
  // Size S/M/L right-column width presets (manual resize fine-tunes from here).
  const SIZE_W: Record<ViewportControlsValue["size"], number> = { s: 260, m: 380, l: 480 };
  return (
    <div class="flex min-h-0 flex-1 flex-col bg-surface text-text-primary">
      {/* Trick-play popup uses fixed positioning so ancestor overflow cannot clip it. */}
      <Show when={hoverThumb()}>
        {(h) => (
          <div
            data-rf-name="Trick-play thumb"
            class="pointer-events-none fixed z-[95] -translate-x-1/2 overflow-hidden rounded border border-white/30 bg-black shadow-xl"
            style={{ left: `${h().cx}px`, top: `${Math.max(4, h().cy - 112)}px` }}
          >
            <Show
              when={h().uri}
              fallback={<div class="flex h-[90px] w-[160px] items-center justify-center text-[10px] text-text-secondary">·</div>}
            >
              <img src={h().uri} alt="" class="block h-[90px] w-[160px] object-cover" />
            </Show>
            <div class="bg-black/80 px-1 py-px text-center font-mono text-[9px] text-white">{mmss(h().t)}</div>
          </div>
        )}
      </Show>
      <Show when={exportWarning()}>
        {(warning) => <p role="status" class="shrink-0 whitespace-normal break-words border-b border-warn/30 bg-surface-raised px-3 py-2 text-xs text-warn">{warning()}</p>}
      </Show>
      {/* Responsive grid: single-column stack below 600px, two columns at narrow: and above. */}
      <div
        ref={(el) => (gridEl = el)}
        style={{ "--rf-right-w": `${rightW()}px` }}
        class="relative grid min-h-0 flex-1 gap-1 bg-border p-1
          [grid-template-columns:minmax(0,1fr)] [grid-template-rows:240px_1fr_56px]
          [grid-template-areas:'right-stack'_'browser'_'actionbar']
          narrow:[grid-template-columns:minmax(0,1fr)_var(--rf-right-w,380px)] narrow:[grid-template-rows:1fr_56px]
          narrow:[grid-template-areas:'browser_right-stack'_'actionbar_actionbar']"
      >
        {/* Manual-resize divider, shown only in resize mode and hidden in theater mode. */}
        <Show when={resizeMode() && !theater()}>
          <div
            onPointerDown={startResize}
            title="Drag to resize · release to exit"
            class="absolute inset-y-1 z-30 hidden w-1.5 cursor-col-resize rounded bg-accent shadow-[0_0_8px_var(--color-accent)] narrow:block"
            style={{ right: `${rightW() - 3}px` }}
          />
          <div class="pointer-events-none absolute left-1/2 top-2 z-30 hidden -translate-x-1/2 rounded bg-accent px-2 py-0.5 text-[10px] font-medium text-white shadow narrow:block">
            Drag the divider to resize · release to exit
          </div>
        </Show>
        {/* Pass only the explicitly previewed take id as selectedTakeId so transient fallback
            changes during recording do not jump the selection ring. */}
        <SegmentBrowser
          projectId={proj.project.id}
          segments={segments()}
          takesFor={rowsFor}
          selectedId={selectedId()}
          selectedTakeId={takeOnPage().kind === "opened" ? previewTakeId() : undefined}
          onSelect={(segmentId) => { activateTargetContext(); setSelectedId(segmentId); }}
          onSelectTake={(_seg, takeId) => {
            activateTargetContext();
            setPreviewTakeId(takeId);
            setPlayWanted(variant("take-click") !== "select"); // 'select' loads paused without autoplaying
          }}
          previewTakeId={previewTakeId()}
          previewState={previewState()}
          onPlayTake={playToggleTake}
          onDblClickTake={ensurePlayTake}
          onRenameSegment={(id, name) => proj.actions.renameSegment(id, name)}
          onMoveSegment={(id, delta) => proj.actions.moveSegment(id, delta)}
          onMoveSegmentTo={(id, to) => proj.actions.moveSegmentTo(id, to)}
          onMoveTakeTo={(segId, takeId, toSeg, toIdx) => proj.actions.moveTakeTo(segId, takeId, toSeg, toIdx)}
          onDeleteTake={(segId, takeId) => {
            // Stop previewing a take we're about to remove (don't leave the viewport on a dead take).
            if (previewTakeId() === takeId) { setPreviewTakeId(undefined); setPlayWanted(false); }
            proj.actions.deleteTake(segId, takeId);
          }}
          onDeleteSegment={(id) => proj.actions.deleteSegment(id)}
          anchorSegId={anchorSegId()}
          anchorAfterTakeId={anchorAfterTakeId()}
          recordingLive={recView()}
          onAnchorHere={anchorHere}
          onAnchorAfterTake={anchorAfterTake}
          startOverlay={canStartRecording() && variant("start-rec") === "explorer"}
          onStartRecording={startCapture}
          capturePaused={isPaused()}
          autoFollow={recView()}
          focused={browserFocus.focused()}
          onActivate={browserFocus.activate}
          class="[grid-area:browser]"
        />

        {/* right stack: viewport + transport + inspector */}
        <div
          class="grid-cell-flex gap-1 bg-border"
          style={{ "grid-area": "right-stack" }}
        >
          {/* viewport + transport = one keyboard-focus region (frame-step keys). The
              focus indicator is an OVERLAY border (below) — an inset CSS outline gets
              painted over by the black viewport content; an absolutely-positioned,
              high-z, pointer-events-none border paints on top + wraps the whole region. */}
          <div
            onPointerDown={viewportFocus.activate}
            class="relative flex min-h-0 flex-1 flex-col gap-1 rounded"
          >
          <div
            class={
              "zone-fill relative items-center justify-center" +
              (variant("audio-meter") === "beside" && session() ? " pr-5" : "") +
              (theater() ? " !fixed !inset-0 !z-[90] bg-black p-4" : "")
            }
          >
            <Show when={theater()}>
              {/* Click the video area in theater mode to toggle play/pause. Sits above the
                  video and below the z-30 controls so only empty-video clicks toggle. */}
              <Show when={session()}>
                <div class="absolute inset-0 z-[6] cursor-pointer" onClick={() => playerApi()?.toggle()} />
              </Show>
              <button
                onClick={() => setTheater(false)}
                title="Exit theater (Esc)"
                class="absolute right-3 top-3 z-30 flex h-9 w-9 items-center justify-center rounded-full border border-white/40 bg-black/60 text-white shadow-lg backdrop-blur-sm hover:bg-black/80"
              >
                <Icon name="x" size={15} />
              </button>
              {/* Theater scrubber: play/pause, click-to-seek, marker ticks, and time readout
                  overlaid on the fullscreen preview. */}
              <Show when={session()}>
                <div class="absolute inset-x-6 bottom-4 z-30 flex items-center gap-3 rounded-lg bg-black/60 px-3 py-2 backdrop-blur-sm">
                  <button
                    onClick={() => playerApi()?.toggle()}
                    title={previewState() === "playing" ? "Pause" : "Play"}
                    class="flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-white/15 text-white hover:bg-accent"
                  >
                    <Icon name={previewState() === "playing" ? "pause" : previewState() === "ended" ? "replay" : "play"} size={13} />
                  </button>
                  <div
                    data-rf-name="Theater scrubber"
                    class="relative h-2 min-w-0 flex-1 cursor-pointer rounded-full bg-white/20"
                    onPointerMove={hoverScrub}
                    onPointerLeave={() => setHoverThumb(undefined)}
                    onPointerDown={(e) => {
                      const r = e.currentTarget.getBoundingClientRect();
                      const d = (previewRealDurMs() ?? previewTake()?.durMs ?? 0);
                      if (!d || !r.width) return;
                      const ms = Math.max(0, Math.min(d, ((e.clientX - r.left) / r.width) * d));
                      setPlayheadMs(Math.round(ms));
                      playerApi()?.seekMs(ms);
                    }}
                  >
                    <div
                      class="absolute inset-y-0 left-0 rounded-full bg-accent"
                      style={{ width: `${Math.min(100, (playheadMs() / Math.max(1, (previewRealDurMs() ?? previewTake()?.durMs ?? 0))) * 100)}%` }}
                    />
                    <For each={previewMarks()}>
                      {(m) => <span title={m.label} class="absolute top-1/2 h-3 w-px -translate-y-1/2 bg-white/70" style={{ left: `${m.pct}%` }} />}
                    </For>
                  </div>
                  <span class="shrink-0 font-mono text-xs text-white">
                    {mmss(playheadMs())} / {mmss((previewRealDurMs() ?? previewTake()?.durMs ?? 0))}
                  </span>
                </div>
              </Show>
            </Show>
            {/* Audio meter — "beside" variant: a TRUE gutter (the band reserves pr-5 and
                the box shrinks), never over the picture. */}
            <Show when={variant("audio-meter") === "beside" && session()}>
              <div
                data-rf-name="Audio meter"
                title="Audio level (preview)"
                class="absolute bottom-3 right-1.5 top-3 z-10 w-2 overflow-hidden rounded-full bg-surface-inset"
              >
                <div
                  class="absolute inset-x-0 bottom-0 rounded-full transition-[height] duration-75"
                  classList={{
                    "bg-success": previewLevel() < 0.6,
                    "bg-warn": previewLevel() >= 0.6 && previewLevel() < 0.85,
                    "bg-danger": previewLevel() >= 0.85,
                  }}
                  style={{ height: `${Math.round(previewLevel() * 100)}%` }}
                />
              </div>
            </Show>
            {/* viewport zone — aspect-BOUND (width:100% + aspect-ratio), centered and
                height-capped so it never overflows the column. The ⋯ controls live on the
                MODULE area (this zone-fill), not on the video box, so they sit top-right of
                the module even when the video is letterboxed. Force-aspect drives ratio. */}
            <div
              style={{ "aspect-ratio": aspectRatio() }}
              class={
                "relative flex items-center justify-center bg-black text-5xl text-text-secondary " +
                aspectFit() +
                // In theater mode the backdrop is black, so add a faint ring to delimit the frame.
                (theater() ? " ring-1 ring-white/15 shadow-[0_0_60px_rgba(0,0,0,0.7)]" : "")
              }
            >
              {/* Live video — the proven MSE/canvas player (legacy Viewport module),
                  fed the real GOP count. Once mounted we keep it mounted (unmounting
                  kills the MSE pipeline). Shown once we've ever received a stream.
                  overflow-hidden lives HERE (on the video layer), NOT on the box — the
                  box must NOT clip, or it traps the ⋯ ViewportControls popover. */}
              <Show when={hasEverStreamed()}>
                <div class="absolute inset-0 overflow-hidden">
                  <VideoPlayer
                    gopTotal={stream().gops_completed}
                    session={stream().stream_session}
                    arriving={monitor() === "live" || monitor() === "recording"}
                    seen={modeActive() && !previewActive() && !(variant("live-monitor-source") === "virtual-camera" && vcState() === "live")}
                  />
                </div>
              </Show>
              {/* Opt-in OBS Virtual Camera live monitor over the GOP player (default off).
                  The GOP pipeline remains the recording truth; hidden during take preview. */}
              <Show when={variant("live-monitor-source") === "virtual-camera" && !previewActive()}>
                <VirtualCamMonitor onState={setVcState} onDevice={setVcDevice} />
              </Show>
              {/* Camera-mirror badge positioned top-center at z-30 above the stats overlay so
                  it stays out of the center frame and names the active virtual camera device. */}
              <Show when={variant("live-monitor-source") === "virtual-camera" && !previewActive() && vcState() === "live" && vcBadgeShown()}>
                <div
                  class="pointer-events-none absolute left-1/2 top-2 z-30 flex max-w-[80%] -translate-x-1/2 items-center gap-1 truncate rounded-full bg-black/55 px-2 py-0.5 text-[9px] font-medium tracking-wide text-white/85 backdrop-blur-sm transition-opacity"
                  title={`Live preview (~100ms) from "${vcDevice() || "a virtual camera"}", not the saved recording`}
                >
                  <span class="inline-block h-1.5 w-1.5 shrink-0 rounded-full bg-white/60" />
                  <span class="truncate">{vcDevice() || "Camera mirror"} · not the recording</span>
                </div>
              </Show>
              {/* Take playback overlays the live monitor (kept mounted underneath so its MSE
                  pipeline survives). Keyed by take so clicking another take remounts and cancels. */}
              <Show when={session()} keyed>
                {(r) => (
                  <div class="absolute inset-0 z-[5] overflow-hidden">
                    <TakePlayer
                      firstSeq={r.first}
                      lastSeq={r.last}
                      durationMs={r.dur}
                      takeName={r.name}
                      onState={(state) => { if (session() === r && proj.project.id === r.projectId) setPreviewState(state); }}
                      onTime={(ms) => {
                        if (session() !== r || proj.project.id !== r.projectId) return;
                        setPlayheadMs(Math.round(ms));
                      }}
                      onBuffered={(snapshot) => { if (session() === r && proj.project.id === r.projectId) setBuffered(snapshot); }}
                      onStatus={(status, canRetry) => {
                        if (session() !== r || proj.project.id !== r.projectId) return;
                        setPlaybackStatus(status);
                        setPlaybackRetryable(canRetry);
                      }}
                      onDuration={(ms) => { if (session() === r && proj.project.id === r.projectId) setPreviewRealDurMs(ms); }}
                      onPlan={(items) => { if (session() === r && proj.project.id === r.projectId) setPreviewPlan(items); }}
                      onLevel={(level) => { if (session() === r && proj.project.id === r.projectId) setPreviewLevel(level); }}
                      onCancel={() => { if (session() === r && proj.project.id === r.projectId) setPreviewTakeId(undefined); }}
                      hasWayBack
                      ready={(api) => { if (session() === r && proj.project.id === r.projectId) setPlayerApi(() => api); }}
                      startPaused={!playWanted()}
                    />
                  </div>
                )}
              </Show>
              {/* Surface an explicit error when preview is requested for a zero-duration take
                  that has no playable range. Missing-footage takes mount TakePlayer instead. */}
              <Show when={hasTauri() && previewActive() && !previewRange()}>
                <div data-rf-name="Preview error" class="absolute inset-0 z-[6] flex flex-col items-center justify-center gap-2 bg-black/70 px-4 text-center">
                  <span class="text-xs text-danger">Can't play this take</span>
                  <span class="max-w-[300px] text-[10px] leading-snug text-gray-400">
                    It has no recorded footage (zero duration · an empty or interrupted take).
                  </span>
                  <button
                    onClick={() => setPreviewTakeId(undefined)}
                    class="rounded border border-border px-2 py-0.5 text-[11px] text-gray-300 hover:border-accent-border hover:text-white"
                  >
                    Back to live
                  </button>
                </div>
              </Show>
              {/* Capture-paused overlay makes the paused state visible even while the live
                  virtual-camera monitor continues showing motion. Uses pointer-events-none so
                  the Resume button and status controls remain interactive. */}
              <Show when={monitor() === "paused"}>
                <div data-rf-name="Capture paused" class="pointer-events-none absolute inset-0 z-[5] flex flex-col items-center justify-center gap-1.5 bg-black/45">
                  <span class="flex items-center gap-2 rounded-md border border-warn/60 bg-black/70 px-3 py-1.5 text-sm font-semibold text-warn">
                    <Icon name="pause" size={16} /> Capture paused
                  </span>
                  <span class="text-[11px] text-gray-300">{pauseHint()}</span>
                  <Show when={(stream().pause_finishing_ms ?? 0) >= 1000}>
                    <span data-rf-name="Pause saving" class="rounded bg-media-chip px-2 py-0.5 text-[11px] text-media-text">
                      Saving the last seconds...
                    </span>
                  </Show>
                </div>
              </Show>
              {/* The picture underneath is the last one that arrived. */}
              <Show when={monitor() === "no-video" && hasEverStreamed()}>
                <div data-rf-name="No video" class="pointer-events-none absolute inset-0 z-[5] flex flex-col items-center justify-center bg-media-scrim px-4 text-center">
                  <span class="rounded-md bg-media-chip px-3 py-1.5 text-sm text-media-text">
                    {isRecording()
                      ? "No video arrives from OBS. Nothing is being recorded."
                      : "The stream stopped. Start streaming in OBS."}
                  </span>
                </div>
              </Show>
              {/* Live audio meter fed by the backend OBS metering session. Rendered only while
                  data is fresh so a dead mic never shows a stuck bar; hidden during preview. */}
              <Show when={meterContext() && variant("audio-meter") === "overlay" && obsMeter.fresh()}>
                <div
                  data-rf-name="Audio meter"
                  title="Audio level (live, from OBS)"
                  class="absolute bottom-2 right-1.5 top-2 z-10 w-1.5 overflow-hidden rounded-full bg-black/50"
                >
                  <div
                    class="absolute inset-x-0 bottom-0 rounded-full transition-[height] duration-75"
                    classList={{
                      "bg-success": obsMeter.level() < 0.6,
                      "bg-warn": obsMeter.level() >= 0.6 && obsMeter.level() < 0.85,
                      "bg-danger": obsMeter.level() >= 0.85,
                    }}
                    style={{ height: `${Math.round(obsMeter.level() * 100)}%` }}
                  />
                </div>
              </Show>
              <ModuleName name="Viewport" pos="left-1/2 top-2 -translate-x-1/2" />
              {/* Start Recording — "viewport overlay" placement variant (start-rec axis). */}
              <Show when={canStartRecording() && variant("start-rec") === "viewport"}>
                <div class="absolute inset-0 z-20 flex items-center justify-center">
                  <button
                    data-rf-name="Start recording"
                    onClick={startCapture}
                    class="flex items-center gap-2 rounded-lg border border-danger/40 bg-black/60 px-4 py-2.5 text-sm font-semibold text-danger shadow-lg backdrop-blur-sm transition-colors hover:bg-danger/25"
                    title="Begin recording · start organizing the incoming stream into takes (streaming alone only buffers)"
                  >
                    <span class="inline-block h-2.5 w-2.5 rounded-full bg-danger animate-pulse-recording" />
                    Start Recording
                  </button>
                </div>
              </Show>
              {/* Honest recording indicator — a pulsing ● REC shows whenever GOPs are arriving,
                  so you can tell it's recording even while the video is still black/buffering. */}
              {/* Previewing a take: PREVIEW. Recording: REC. Recording but paused: PAUSED, no blink.
                  Receiving but not recording: LIVE. Nothing arrives: NO VIDEO. */}
              <div data-rf-name="Viewport status" class="absolute left-1.5 top-1.5 z-10 flex items-center gap-1.5 rounded bg-black/55 px-2 py-0.5 text-xs text-white backdrop-blur-sm">
                <Show
                  when={!previewActive()}
                  fallback={
                    <button
                      data-rf-name="Back to live"
                      onPointerDown={() => { pressedFor = previewTakeId(); }}
                      onClick={(e) => {
                        // A press that began on another Take does not close this one. Keys have no such beginning.
                        if (e.detail === 0 || pressedFor === previewTakeId()) setPreviewTakeId(undefined);
                      }}
                      title="Back to live (Esc)"
                      class="flex items-center gap-1 font-medium text-text-secondary hover:text-white"
                    >
                      PREVIEW <span class="rounded bg-white/15 px-1 text-[9px] font-semibold tracking-wide">ESC</span> <Icon name="x" size={11} class="opacity-80" />
                    </button>
                  }
                >
                  {/* Paused is checked OUTSIDE isRecording() so it ALWAYS shows when capture is
                      held — the badge used to be nested inside isRecording(), so if the project
                      status wasn't "recording" (the live-data disconnect) pausing showed "LIVE"
                      and looked like a no-op. */}
                  <Show
                    when={monitor() !== "paused"}
                    fallback={<span class="flex items-center gap-1.5 font-semibold text-warn"><Icon name="pause" size={11} /> PAUSED</span>}
                  >
                    <Show
                      when={monitor() === "recording"}
                      fallback={
                        <span class="flex items-center gap-1.5 font-medium text-text-secondary">
                          <span class="inline-block h-2 w-2 rounded-full bg-text-secondary" /> {isLive() ? "LIVE" : "NO VIDEO"}
                        </span>
                      }
                    >
                      <span class="inline-block h-2 w-2 rounded-full bg-danger animate-pulse-recording" />
                      <span class="font-medium text-danger">REC</span>
                    </Show>
                  </Show>
                </Show>
                <Show when={contextSegName()}><span class="opacity-80">· {contextSegName()}</span></Show>
              </div>
              {/* Idle placeholder glyph — only before any stream has arrived. */}
              <Show when={!hasEverStreamed()}><Icon name="play" size={28} /></Show>
              <Show when={vp.statsOverlay}>
                <div class="absolute bottom-1.5 left-1.5 z-10 rounded bg-black/50 px-1.5 py-1 font-mono text-[10px] leading-tight text-gray-200 backdrop-blur-sm">
                  <div class="flex items-center gap-1.5">
                    <span
                      class="inline-block h-1.5 w-1.5 rounded-full"
                      classList={{ "bg-success": isLive(), "bg-text-secondary": !isLive() }}
                    />
                    <span class="text-gray-200">
                      {hasEverStreamed() ? liveStats() : "idle · no stream"}
                    </span>
                  </div>
                  {/* Pipeline diagnostics: gop = encoder GOP duration (keyframe interval floor),
                      mux = fMP4 mux time, age = delay between newest GOP arrival and UI poll. */}
                  <Show when={isLive()}>
                    <div data-rf-name="Pipeline stats" class="mt-0.5 text-gray-400">
                      {pipeStats()}
                    </div>
                  </Show>
                </div>
              </Show>
            </div>
            {/* Viewport controls anchored to the module's top-right rather than the video box.
                Hidden in theater mode, where only the exit button is shown. */}
            <Show when={!theater()}>
              <ViewportControls
                value={vp}
                onChange={(k, val) => {
                  setVp(k as keyof ViewportControlsValue, val as never);
                  // Size presets the column width; manual resize fine-tunes from there.
                  if (k === "size") setRightW(SIZE_W[val as ViewportControlsValue["size"]]);
                }}
                onManualResize={() => setResizeMode(true)}
                onFullscreen={() => setTheater((v) => !v)}
                force2ColScope="project"
              />
            </Show>
          </div>
            <Timeline
              scale="take"
              live={recView()}
              take={previewTake()}
              playheadMs={playheadMs()}
              marks={previewMarks()}
              onStep={stepFrames}
              canStart={canStartRecording() && variant("start-rec") === "transport"}
              onStart={startCapture}
              idleNote={
                canStartRecording() && stream().recording_stop?.cause === "stream_ended"
                  ? "Video is back. Press Start Recording to go on."
                  : undefined
              }
              playing={previewState() === "playing"}
              ended={previewState() === "ended"}
              onPlayPause={() => playerApi()?.toggle()}
              onSeek={(ms) => {
                setPlayheadMs(ms);
                playerApi()?.seekMs(ms);
              }}
              onHover={hoverScrub}
              onHoverLeave={() => setHoverThumb(undefined)}
              bufferedRanges={session() ? buffered()?.ranges : undefined}
              playbackStatus={session() ? playbackStatus() : undefined}
              canRetry={session() ? playbackRetryable() : true}
              onRetry={() => playerApi()?.retry?.()}
              realDurationMs={session() ? previewRealDurMs() : undefined}
            />
            <FocusIndicator focused={viewportFocus.focused()} label="Viewport" />
          </div>
          <TakeInspector
            live={recView()}
            segName={contextSegName()}
            noteOf={previewTake()?.key}
            note={takeOnPageData()?.notes[0]?.body ?? ""}
            onNote={(key, text) => {
              const id = numberOf(proj.project, key);
              const segment = proj.project.segments.find((s) => s.takes.some((t) => t.id === id));
              if (segment) proj.actions.setTakeNote(segment.id, id, text);
            }}
            autosaveFailed={Boolean(stream().autosave_failed)}
            take={previewTake()}
            transcriptSelection={transcriptSelection()}
            transcriptDesktopAvailable={hasTauri()}
            transcriptSourceStatus={proj.sourceStatus()}
            markers={previewMarkerList()}
            onRename={renamePreviewMarker}
            onRunBehavior={(markerId, kind) => {
              const t = previewTake();
              if (t?.segmentId == null || t?.takeId == null) return;
              const behavior = behaviorForKind(kind, markerId);
              if (behavior) proj.actions.executeMarker(t.segmentId, t.takeId, markerId, behavior);
            }}
          />
        </div>

        <ActionBar items={actionItems()} onExport={goExport} onQuickExport={quickExportNow} exportMsg={refusal() || exportMsg()} leftOut={stream().left_out} />
      </div>
    </div>
  );
}
