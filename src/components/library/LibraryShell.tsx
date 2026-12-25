import { createEffect, createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { hasTauriDiagHost } from "../../ipc/diag";
import { hasTauriRemoteShareHost, type RemoteSharePort } from "../../ipc/remoteShare";
import { registerBackHandler, syncBackSentinel } from "../../lib/backNav";
import { flightRecorder } from "../../lib/flightRecorder";
import { IssueCaptureSheet } from "../shared/IssueCaptureSheet";
import { RemoteShareSheet } from "../shared/RemoteShareSheet";
import { ArrowLeft, ChevronLeft, Eye, Info, Package, RefreshCw, Wrench } from "./LibraryIcons";
import {
  clipTitle,
  createLiveLibrarySource,
  filterLibraryTakes,
  type LibraryFilterState,
  type LibrarySource,
} from "../../lib/librarySource";
import { createReviewPacks } from "../../lib/packs";
import type { PrivateReviewController } from "../../lib/privateReview";
import { backToCameraDisabled } from "../../lib/reviewPlayback";
import { createTakeMeta } from "../../lib/takeMeta";
import { createTakeThumbs } from "../../lib/takeThumbs";
import { LibraryGallery } from "./LibraryGallery";
import { LibraryInspector, type InspectorTab } from "./LibraryInspector";
import { KeepStatusPill } from "./LibraryMetaEditor";
import { LibraryPlayer, type SeekTarget } from "./LibraryPlayer";

export type LibraryViewMode = "library" | "watch" | "forge";

export interface LibraryShellProps {
  controller: PrivateReviewController;
  source?: LibrarySource;
  initialMode?: LibraryViewMode;
  remoteSharePort?: RemoteSharePort;
  onBack: () => void;
}

export function LibraryShell(props: LibraryShellProps) {
  const source = props.source ?? createLiveLibrarySource();
  const packs = createReviewPacks(props.controller, source.packs, source.packPort);
  const meta = createTakeMeta(props.controller, source.metaPort);
  const thumbs = createTakeThumbs(props.controller, source.thumbPort);
  const c = packs.player;

  const [mode, setMode] = createSignal<LibraryViewMode>(props.initialMode ?? "library");
  const [inspectorTab, setInspectorTab] = createSignal<InspectorTab>("queue");
  const [watchInfoOpen, setWatchInfoOpen] = createSignal(false);
  const [query, setQuery] = createSignal("");
  const [filterState, setFilterState] = createSignal<LibraryFilterState>("all");
  const [activeQueueIds, setActiveQueueIds] = createSignal<readonly string[] | null>(null);
  const [posters, setPosters] = createSignal<Map<string, string>>(new Map());
  const [metaDirty, setMetaDirty] = createSignal(false);
  const [seekTarget, setSeekTarget] = createSignal<SeekTarget | null>(null);
  const [issueSheetOpen, setIssueSheetOpen] = createSignal(false);
  const [remoteShareTarget, setRemoteShareTarget] = createSignal<{
    takeId: string;
    trimRevision: number | null;
  } | null>(null);
  const [moreMenuOpen, setMoreMenuOpen] = createSignal(false);
  const canRemoteShare = () =>
    source.capabilities?.exportRelease !== false &&
    (Boolean(props.remoteSharePort) || hasTauriRemoteShareHost());
  let seekSeq = 0;
  let lastMetaTakesKey = "";
  let exportTrigger: HTMLButtonElement | undefined;

  packs.watch();
  createEffect(() => {
    if (c.availability() !== "ready") {
      setMoreMenuOpen(false);
      if (issueSheetOpen()) {
        flightRecorder.recordAction("sheet_revoked");
        setIssueSheetOpen(false);
      }
      if (remoteShareTarget()) {
        flightRecorder.recordAction("sheet_revoked");
        setRemoteShareTarget(null);
      }
      lastMetaTakesKey = "";
      thumbs.clearMemory();
      setPosters(new Map());
      return;
    }
    const key = c
      .takes()
      .map(t => t.take_id)
      .join(",");
    if (key !== lastMetaTakesKey) {
      lastMetaTakesKey = key;
      void meta.refresh();
    }
  });
  onMount(() => {
    const life = new AbortController();
    window.addEventListener(
      "keydown",
      event => {
        if ((event.ctrlKey || event.metaKey) && event.shiftKey && event.code === "KeyI" && !event.altKey) {
          event.preventDefault();
          if (!event.repeat && c.availability() === "ready") {
            setIssueSheetOpen(true);
          }
        }
      },
      { signal: life.signal },
    );
    onCleanup(() => life.abort());
  });
  onCleanup(() => {
    meta.close();
    thumbs.close();
    setPosters(new Map());
  });

  const allNumbers = createMemo(() => new Map(c.takes().map((take, i, all) => [take.take_id, all.length - i])));
  const packDirty = () => packs.active().some(slot => slot.dirty());
  const exportOpen = () => c.preparingExport() || !!c.preparedExport();
  const surfaceLocked = () =>
    c.navigationDisabled() || packs.summaryOpen() || exportOpen() || packDirty() || metaDirty() || meta.saving();

  const visibleTakes = createMemo(() =>
    filterLibraryTakes(packs.clips(), {
      query: query(),
      state: filterState(),
      numbers: allNumbers(),
      source,
      metaForTake: takeId => meta.bodyFor(takeId),
      packTextForTake: takeId =>
        packs
          .active()
          .map(slot => {
            const data = slot.annotation(takeId)?.data;
            return data ? Object.values(data).filter(v => typeof v === "string").join(" ") : "";
          })
          .join(" "),
    }),
  );

  const queueClips = createMemo(() => {
    const all = packs.clips();
    const ids = activeQueueIds();
    if (!ids) return all;
    const set = new Set(ids);
    const narrowed = all.filter(t => set.has(t.take_id));
    return narrowed.length ? narrowed : all;
  });

  const queueController: PrivateReviewController = {
    ...c,
    navigationDisabled: () => c.navigationDisabled() || metaDirty() || meta.saving(),
    hasPrev: () => {
      if (!activeQueueIds()) return c.hasPrev();
      const items = queueClips();
      const idx = items.findIndex(t => t.take_id === c.selectedId());
      return idx > 0;
    },
    hasNext: () => {
      if (!activeQueueIds()) return c.hasNext();
      const items = queueClips();
      const idx = items.findIndex(t => t.take_id === c.selectedId());
      return idx >= 0 && idx < items.length - 1;
    },
    prevTake: () => {
      if (queueController.navigationDisabled()) return false;
      if (!activeQueueIds()) return c.prevTake();
      const items = queueClips();
      const idx = items.findIndex(t => t.take_id === c.selectedId());
      if (idx <= 0) return false;
      return c.selectTake(items[idx - 1].take_id);
    },
    nextTake: () => {
      if (queueController.navigationDisabled()) return false;
      if (!activeQueueIds()) return c.nextTake();
      const items = queueClips();
      const idx = items.findIndex(t => t.take_id === c.selectedId());
      if (idx < 0 || idx >= items.length - 1) return false;
      return c.selectTake(items[idx + 1].take_id);
    },
    playbackEnded: () =>
      props.controller.playbackEnded(
        packs.editorOpen() || metaDirty() || meta.saving(),
        () => queueController.nextTake(),
      ),
  };

  const selectedIndexInQueue = createMemo(() => {
    const id = c.selectedId();
    if (!id) return -1;
    return queueClips().findIndex(t => t.take_id === id);
  });

  createEffect(() => {
    if (c.preparedExport()) {
      setMode("forge");
      setInspectorTab("export");
    }
  });

  createEffect(() => {
    if (c.trimOpen() && mode() === "library") {
      setMode("forge");
    }
  });

  const canPopWithinLibrary = () =>
    Boolean(remoteShareTarget()) || issueSheetOpen() || moreMenuOpen() || watchInfoOpen() || mode() !== "library";

  onMount(() => {
    const unregister = registerBackHandler({
      active: canPopWithinLibrary,
      handle: () => {
        if (remoteShareTarget()) {
          setRemoteShareTarget(null);
          return true;
        }
        if (issueSheetOpen()) {
          setIssueSheetOpen(false);
          return true;
        }
        if (moreMenuOpen()) {
          setMoreMenuOpen(false);
          return true;
        }
        if (watchInfoOpen()) {
          setWatchInfoOpen(false);
          return true;
        }
        if (mode() !== "library" && !surfaceLocked()) {
          returnToLibrary();
          return true;
        }
        return false;
      },
    });
    onCleanup(unregister);
  });

  createEffect(() => {
    if (canPopWithinLibrary()) syncBackSentinel();
  });

  function capturePoster(takeId: string, dataUrl: string) {
    setPosters(prev => {
      if (prev.get(takeId) === dataUrl) return prev;
      const next = new Map(prev);
      next.set(takeId, dataUrl);
      return next;
    });
  }

  function openTake(
    takeId: string,
    targetMode: "watch" | "forge" = "watch",
    queueIds: readonly string[] | null = null,
    preserveSeek = false,
  ) {
    if (surfaceLocked()) return;
    if (!preserveSeek) setSeekTarget(null);
    const fromLibrary = mode() === "library";
    setActiveQueueIds(queueIds);
    setMode(targetMode);
    if (fromLibrary || c.selectedId() !== takeId || !c.mediaGrant()) {
      void c.selectTake(takeId);
    }
  }

  function requestSeek(takeId: string, atMs: number) {
    setSeekTarget({ takeId, atMs, seq: ++seekSeq });
  }

  function openTakeAtMoment(takeId: string, atMs: number, queueIds: readonly string[] | null = null) {
    if (surfaceLocked()) return;
    requestSeek(takeId, atMs);
    openTake(takeId, "watch", queueIds, true);
  }

  function consumeSeek(seq: number) {
    setSeekTarget(prev => (prev && prev.seq === seq ? null : prev));
  }

  function returnToLibrary() {
    if (surfaceLocked()) return;
    setSeekTarget(null);
    setActiveQueueIds(null);
    setMode("library");
  }

  function enterForge(tab?: InspectorTab) {
    if (exportOpen() || packs.summaryOpen() || packDirty() || metaDirty() || meta.saving()) return;
    setMode("forge");
    if (tab) setInspectorTab(tab);
  }

  function bindMenu(menu: HTMLDivElement) {
    const events = new AbortController();
    const outside = (event: Event) => {
      if (!menu.contains(event.target as Node)) packs.setMenuOpen(false);
    };
    document.addEventListener("pointerdown", outside, { signal: events.signal });
    document.addEventListener("focusin", outside, { signal: events.signal });
    onCleanup(() => events.abort());
  }

  const renderPacksMenu = () => (
    <>
      <Show when={c.availability() === "ready" && packs.available()}>
        <div
          ref={bindMenu}
          class="relative"
          onKeyDown={e => {
            if (e.key !== "Escape" || !packs.menuOpen()) return;
            e.stopPropagation();
            packs.setMenuOpen(false);
            e.currentTarget.querySelector("button")?.focus();
          }}
        >
          <button
            type="button"
            disabled={packs.summaryConfirming()}
            aria-expanded={packs.menuOpen()}
            onClick={() => packs.setMenuOpen(!packs.menuOpen())}
            class="inline-flex h-8 items-center gap-1.5 rounded-lg border border-hairline bg-surface-subtle px-2.5 text-xs font-medium text-text-primary transition-colors hover:border-hairline-strong hover:bg-surface-hover aria-expanded:border-accent-border aria-expanded:bg-accent-soft aria-expanded:text-accent-text disabled:opacity-40"
          >
            <Package class="h-3.5 w-3.5" aria-hidden="true" />
            <span>Packs</span>
          </button>
          <Show when={packs.menuOpen()}>
            <div class="fixed inset-x-4 z-30 mt-1.5 rounded-xl border border-hairline-strong bg-surface-raised p-3 shadow-2xl sm:absolute sm:inset-x-auto sm:right-0 sm:w-68 sm:max-w-[75vw]">
              <For each={packs.slots}>
                {slot => (
                  <Show when={slot.info()}>
                    {info => (
                      <label class="flex items-start gap-3 text-xs text-text-primary">
                        <input
                          type="checkbox"
                          role="switch"
                          class="mt-0.5 accent-accent"
                          checked={info().enabled}
                          disabled={slot.toggling() || packs.locked() || packs.summaryConfirming()}
                          onChange={e => {
                            const enabled = e.currentTarget.checked;
                            e.currentTarget.checked = info().enabled;
                            void slot.setEnabled(enabled);
                          }}
                        />
                        <span>
                          <span class="font-medium text-text-primary">{info().name}</span>
                          <span class="mt-0.5 block text-[11px] text-text-secondary">{info().summary}</span>
                        </span>
                      </label>
                    )}
                  </Show>
                )}
              </For>
            </div>
          </Show>
        </div>
      </Show>
      <Show when={c.availability() === "ready" && packs.unsupported()}>
        <span class="text-xs text-text-tertiary" data-rf-packs-unsupported="true">Packs work only on Linux for now</span>
      </Show>
      <Show when={c.availability() === "ready" && !packs.available() && packs.discoveryBusy()}>
        <button
          type="button"
          onClick={() => void packs.syncAvailability()}
          class="inline-flex h-8 items-center gap-1.5 rounded-lg border border-hairline bg-surface-subtle px-2.5 text-xs font-medium text-text-primary hover:bg-surface-hover"
        >
          <RefreshCw class="h-3.5 w-3.5" aria-hidden="true" />
          <span>Retry packs</span>
        </button>
      </Show>
      <Show when={c.availability() === "ready"}>
        <div
          class="relative"
          data-rf-library-more-menu="true"
          onKeyDown={e => {
            if (e.key !== "Escape" || !moreMenuOpen()) return;
            e.stopPropagation();
            setMoreMenuOpen(false);
          }}
        >
          <button
            type="button"
            data-rf-library-more-trigger="true"
            aria-label="More options"
            aria-haspopup="menu"
            aria-expanded={moreMenuOpen()}
            title="More options"
            onClick={() => setMoreMenuOpen(open => !open)}
            class="inline-flex h-8 w-8 items-center justify-center rounded-lg border border-hairline bg-surface-subtle text-text-secondary transition-colors hover:border-hairline-strong hover:bg-surface-hover hover:text-text-primary aria-expanded:border-hairline-strong aria-expanded:bg-surface-hover aria-expanded:text-text-primary"
          >
            <svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true" class="h-3.5 w-3.5">
              <circle cx="3.2" cy="8" r="1.25" />
              <circle cx="8" cy="8" r="1.25" />
              <circle cx="12.8" cy="8" r="1.25" />
            </svg>
          </button>
          <Show when={moreMenuOpen()}>
            <div
              role="menu"
              class="fixed inset-x-4 z-30 mt-1.5 rounded-xl border border-hairline-strong bg-surface-raised p-1.5 shadow-2xl sm:absolute sm:inset-x-auto sm:right-0 sm:w-56"
            >
              <button
                type="button"
                role="menuitem"
                data-rf-library-report-issue="true"
                onClick={() => {
                  setMoreMenuOpen(false);
                  setIssueSheetOpen(true);
                }}
                class="flex w-full items-center justify-between gap-3 rounded-lg px-2.5 py-2 text-left text-xs font-medium text-text-primary hover:bg-surface-hover"
              >
                <span>Report last 60s issue</span>
                <span class="text-[10px] text-text-secondary">Ctrl+Shift+I</span>
              </button>
            </div>
          </Show>
        </div>
      </Show>
    </>
  );

  return (
    <main class="fixed inset-0 flex flex-col overflow-hidden bg-surface text-text-primary rf-shell-surface">
      <Show
        when={c.availability() === "ready"}
        fallback={
          <div class="flex h-full flex-col">
            <header class="flex items-center justify-between border-b border-hairline px-5 py-3">
              <div>
                <h1 class="text-base font-semibold text-text-primary">Library</h1>
                <p class="text-xs text-text-secondary">{source.subtitle}</p>
              </div>
              <button
                type="button"
                disabled={backToCameraDisabled(packs)}
                onClick={() => {
                  meta.close();
                  thumbs.close();
                  packs.close();
                  props.onBack();
                }}
                class="inline-flex h-8 items-center gap-1.5 rounded-lg border border-hairline-strong bg-surface-subtle px-3 text-xs font-medium text-text-primary hover:bg-surface-hover disabled:opacity-40"
              >
                <ArrowLeft class="h-3.5 w-3.5" aria-hidden="true" />
                <span>{source.backLabel}</span>
              </button>
            </header>
            <div class="m-auto p-6 text-center">
              <p role="status" class="text-sm text-text-secondary">
                {c.blockMessage() || "Private review is unavailable."}
              </p>
            </div>
          </div>
        }
      >
        <Show
          when={mode() !== "library"}
          fallback={
            <LibraryGallery
              packs={packs}
              meta={meta}
              thumbs={thumbs}
              source={source}
              takes={visibleTakes()}
              allNumbers={allNumbers()}
              posters={posters()}
              query={query()}
              onQueryChange={setQuery}
              filterState={filterState()}
              onFilterStateChange={setFilterState}
              onOpenTake={(id, queueIds) => openTake(id, "watch", queueIds)}
              onOpenMoment={(id, atMs, queueIds) => openTakeAtMoment(id, atMs, queueIds)}
              onPlayQueue={(id, queueIds) => openTake(id, "watch", queueIds)}
              onBack={() => {
                meta.close();
                thumbs.close();
                props.onBack();
              }}
              backDisabled={backToCameraDisabled(packs)}
              interactionLocked={surfaceLocked()}
              packsMenu={renderPacksMenu}
            />
          }
        >
          <div class="flex h-full min-h-0 flex-col">
            <header data-fr="library-header" class="relative z-30 flex flex-wrap items-center gap-2 border-b border-hairline bg-surface-raised/90 px-4 py-2 backdrop-blur-md">
              <button
                type="button"
                disabled={surfaceLocked()}
                onClick={returnToLibrary}
                class="inline-flex h-8 items-center gap-1 rounded-lg border border-hairline bg-surface-subtle px-2.5 text-xs font-medium text-text-primary hover:border-hairline-strong hover:bg-surface-hover disabled:opacity-35"
              >
                <ChevronLeft class="h-3.5 w-3.5" aria-hidden="true" />
                <span>Library</span>
              </button>

              <div class="min-w-[140px] flex-1 overflow-hidden px-1">
                <div class="flex items-center gap-2">
                  <strong class="truncate text-sm font-semibold text-text-primary">
                    {c.selectedTake()
                      ? clipTitle(
                          c.selectedTake()!,
                          allNumbers().get(c.selectedTake()!.take_id) ?? 0,
                          source,
                          meta.bodyFor(c.selectedTake()!.take_id),
                        )
                      : "Library"}
                  </strong>
                  <Show when={c.selectedTake()}>
                    {take => <KeepStatusPill status={meta.bodyFor(take().take_id).keep_status} />}
                  </Show>
                  <Show when={selectedIndexInQueue() >= 0 && queueClips().length > 0}>
                    <span class="rf-num shrink-0 text-xs text-text-tertiary">
                      {selectedIndexInQueue() + 1} of {queueClips().length}
                    </span>
                  </Show>
                </div>
              </div>

              <div
                role="group"
                aria-label="View mode"
                class="inline-flex items-center gap-0.5 rounded-lg border border-hairline bg-surface-subtle p-0.5"
              >
                <button
                  type="button"
                  aria-pressed={mode() === "watch"}
                  disabled={surfaceLocked()}
                  onClick={() => setMode("watch")}
                  class="inline-flex h-7 items-center gap-1.5 rounded-md px-2.5 text-xs font-medium text-text-secondary hover:text-text-primary aria-pressed:bg-surface-active aria-pressed:text-text-primary disabled:opacity-40"
                >
                  <Eye class="h-3.5 w-3.5" aria-hidden="true" />
                  <span>Watch</span>
                </button>
                <button
                  type="button"
                  aria-pressed={mode() === "forge"}
                  disabled={packs.summaryOpen() || packDirty() || metaDirty() || meta.saving()}
                  onClick={() => setMode("forge")}
                  class="inline-flex h-7 items-center gap-1.5 rounded-md px-2.5 text-xs font-medium text-text-secondary hover:text-text-primary aria-pressed:bg-surface-active aria-pressed:text-text-primary disabled:opacity-40"
                >
                  <Wrench class="h-3.5 w-3.5" aria-hidden="true" />
                  <span>Forge</span>
                </button>
              </div>

              <Show when={mode() === "watch"}>
                <button
                  type="button"
                  aria-pressed={watchInfoOpen()}
                  onClick={() => setWatchInfoOpen(!watchInfoOpen())}
                  class="inline-flex h-8 items-center gap-1.5 rounded-lg border border-hairline bg-surface-subtle px-2.5 text-xs font-medium text-text-primary hover:border-hairline-strong hover:bg-surface-hover aria-pressed:border-accent-border aria-pressed:bg-accent-soft aria-pressed:text-accent-text"
                >
                  <Info class="h-3.5 w-3.5" aria-hidden="true" />
                  <span>Clip Info</span>
                </button>
              </Show>

              {renderPacksMenu()}

              <button
                type="button"
                disabled={backToCameraDisabled(packs)}
                onClick={() => {
                  meta.close();
                  thumbs.close();
                  packs.close();
                  props.onBack();
                }}
                class="inline-flex h-8 items-center gap-1.5 rounded-lg border border-hairline-strong bg-surface-subtle px-3 text-xs font-medium text-text-primary hover:bg-surface-hover disabled:opacity-40"
              >
                <ArrowLeft class="h-3.5 w-3.5" aria-hidden="true" />
                <span>{source.backLabel}</span>
              </button>
            </header>

            <div class="flex min-h-0 flex-1 flex-col overflow-y-auto pb-16 lg:flex-row lg:overflow-hidden lg:pb-0">
              <section class="flex shrink-0 flex-col p-4 lg:min-h-0 lg:min-w-0 lg:flex-1" aria-label="Watch saved clips">
                <Show
                  when={!packs.noMatches() && c.mediaGrant()}
                  keyed
                  fallback={
                    <div class="m-auto space-y-3 py-16 text-center text-text-secondary">
                      <p role="status">
                        {packs.noMatches()
                          ? "No clips match this filter"
                          : c.loading()
                            ? "Opening clips…"
                            : !c.error()
                              ? "No saved clips yet."
                              : c.error()}
                      </p>
                      <Show when={packs.noMatches()}>
                        <button
                          type="button"
                          disabled={packs.active().some(slot => slot.locked())}
                          onClick={packs.clearFilters}
                          class="inline-flex h-8 items-center gap-1.5 rounded-lg border border-hairline-strong bg-surface-subtle px-3 text-xs font-medium text-text-primary hover:bg-surface-hover disabled:opacity-40"
                        >
                          Clear filter
                        </button>
                      </Show>
                    </div>
                  }
                >
                  {_grant => (
                    <LibraryPlayer
                      packs={packs}
                      meta={meta}
                      thumbs={thumbs}
                      metaDirty={metaDirty()}
                      controller={queueController}
                      source={source}
                      mode={mode() === "forge" ? "forge" : "watch"}
                      seekTarget={seekTarget}
                      onSeekConsumed={consumeSeek}
                      onEnterForge={enterForge}
                      onPosterCaptured={capturePoster}
                      exportTriggerRef={el => (exportTrigger = el)}
                    />
                  )}
                </Show>
              </section>

              <Show when={mode() === "forge" || watchInfoOpen()}>
                <LibraryInspector
                  packs={packs}
                  meta={meta}
                  queue={queueClips()}
                  source={source}
                  mode={mode() === "forge" ? "forge" : "watch"}
                  tab={inspectorTab()}
                  tabsDisabled={surfaceLocked()}
                  onTabChange={setInspectorTab}
                  onSeek={atMs => {
                    const id = c.selectedId();
                    if (id) requestSeek(id, atMs);
                  }}
                  onMetaDirtyChange={setMetaDirty}
                  onOpenForgeDetails={() => enterForge("details")}
                  allNumbers={allNumbers()}
                  getExportTrigger={() => exportTrigger}
                  onShareRemote={
                    canRemoteShare()
                      ? (takeId, trimRevision) => setRemoteShareTarget({ takeId, trimRevision })
                      : undefined
                  }
                />
              </Show>
            </div>
          </div>
        </Show>
      </Show>
      <Show when={c.availability() === "ready" && issueSheetOpen()}>
        <IssueCaptureSheet
          open={true}
          launcher={hasTauriDiagHost() ? "replay" : "browser_sandbox"}
          onClose={() => setIssueSheetOpen(false)}
        />
      </Show>
      <Show when={c.availability() === "ready" && remoteShareTarget()}>
        {target => (
          <RemoteShareSheet
            open={true}
            port={props.remoteSharePort}
            initialTakeId={target().takeId}
            initialTrimRevision={target().trimRevision}
            onClose={() => setRemoteShareTarget(null)}
          />
        )}
      </Show>
    </main>
  );
}
