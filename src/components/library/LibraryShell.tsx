import { createHints, type Hints } from "../../lib/hint";
import { batch, createEffect, createMemo, createSignal, For, on, onCleanup, onMount, Show, untrack } from "solid-js";
import { hasTauriDiagHost } from "../../ipc/diag";
import { hasTauriRemoteShareHost, type RemoteSharePort } from "../../ipc/remoteShare";
import { goBack, registerBackHandler } from "../../lib/backNav";
import { closeWindow, holdWindowOpen } from "../../lib/closeGuard";
import { flightRecorder } from "../../lib/flightRecorder";
import { fmtKeys } from "../../lib/commands";
import { IssueCaptureSheet } from "../shared/IssueCaptureSheet";
import { RemoteShareSheet } from "../shared/RemoteShareSheet";
import { ArrowLeft, ChevronLeft, Eye, Info, Maximize, Package, RefreshCw, Wrench } from "./LibraryIcons";
import {
  clipTitle,
  createLiveLibrarySource,
  filterLibraryTakes,
  type LibraryFilterState,
  type LibrarySource,
} from "../../lib/librarySource";
import { createReviewPacks } from "../../lib/packs";
import type { DetailsDraft, NoteDraft, PrivateReviewController } from "../../lib/privateReview";
import { backToCameraDisabled } from "../../lib/reviewPlayback";
import { createTakeMeta } from "../../lib/takeMeta";
import { createTakeThumbs } from "../../lib/takeThumbs";
import { LibraryFullScreen, type FullScreenKeys } from "./LibraryFullScreen";
import { LibraryGallery, type GalleryKeys } from "./LibraryGallery";
import { LibraryInspector, type InspectorTab } from "./LibraryInspector";
import { KeepStatusPill, type DetailsEditor } from "./LibraryMetaEditor";
import { LibraryPlayer, type PlayerHandle, type SeekTarget } from "./LibraryPlayer";
import { closesContextMenu, isTextField, keepsItsKeys, remoteInUse, remoteKey, SCREEN_CHANGE_HOLD_MS, windowOnTop } from "./libraryRemote";
import type { RemoteWay } from "../../lib/remoteWays";
import { UnsavedDialog } from "./UnsavedDialog";

export type LibraryViewMode = "library" | "watch" | "forge";

export type UnsavedPart = "details" | "trim" | "note";
const partName: Record<UnsavedPart, string> = { details: "the details", trim: "the trim", note: "the note" };
const everything: readonly UnsavedPart[] = ["details", "trim", "note"];
/** The trim stays with the clip when only the side panel changes. */
const panelOnly: readonly UnsavedPart[] = ["details", "note"];
const listed = (parts: readonly UnsavedPart[]) => {
  const names = parts.map(part => partName[part]);
  return names.length < 2 ? names.join() : `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`;
};

export interface LibraryShellProps {
  hints?: Hints;
  controller: PrivateReviewController;
  source?: LibrarySource;
  initialMode?: LibraryViewMode;
  remoteSharePort?: RemoteSharePort;
  remoteWay?: () => RemoteWay;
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
  const metaDirty = () => !!c.detailsDraft();
  let detailsEditor: DetailsEditor | undefined;
  const [resumedDetails, setResumedDetails] = createSignal<DetailsDraft>();
  const [resumedNote, setResumedNote] = createSignal<NoteDraft>();
  const [resumeLater, setResumeLater] = createSignal(false);
  /** Someone wants to leave, and `parts` would be lost. */
  const [leaving, setLeaving] = createSignal<{ parts: readonly UnsavedPart[]; then: () => void }>();
  /** The question whose "Save and leave" is still running. */
  const [settling, setSettling] = createSignal<object>();
  const [leaveProblem, setLeaveProblem] = createSignal("");
  const [seekTarget, setSeekTarget] = createSignal<SeekTarget | null>(null);
  const [issueSheetOpen, setIssueSheetOpen] = createSignal(false);
  const [remoteShareTarget, setRemoteShareTarget] = createSignal<{
    takeId: string;
    trimRevision: number | null;
  } | null>(null);
  const [moreMenuOpen, setMoreMenuOpen] = createSignal(false);
  const [clipMenuOpen, setClipMenuOpen] = createSignal(false);
  const canRemoteShare = () =>
    source.capabilities?.exportRelease !== false &&
    (Boolean(props.remoteSharePort) || hasTauriRemoteShareHost());
  /** Creator Mode keeps its own page and keys. */
  const forTv = source.kind === "dvr";
  const hints = props.hints ?? createHints();
  /** An open menu or export question. It stays visible, keeps its keys and takes Back first. */
  const panelOpen = () => moreMenuOpen() || packs.menuOpen() || packs.summaryOpen() || exportOpen();
  const couch = () => forTv && remoteInUse() && !panelOpen();
  /** The clip fills the screen. It was opened from all clips, or from the page of the clip. */
  const [full, setFull] = createSignal<"clips" | "page">();
  const [playedOut, setPlayedOut] = createSignal(false);
  /** Only while the clip stands at its end, not after someone moved in it or opened it again. */
  const clipEnded = createMemo(() => playedOut() && c.currentTimeMs() >= c.activeEndMs() - 250);
  const [playProblem, setPlayProblem] = createSignal("");
  const [pictureReady, setPictureReady] = createSignal(false);
  let pageMode: LibraryViewMode = "watch";
  /** A button is pressed for the remote right now, so its clip opens in full screen. */
  let remotePress = false;
  let galleryKeys: GalleryKeys | undefined;
  let fullKeys: FullScreenKeys | undefined;
  let player: PlayerHandle | undefined;
  let screen!: HTMLElement;
  let fullButton: HTMLButtonElement | undefined;
  let closedBack: HTMLButtonElement | undefined;
  let seekSeq = 0;
  let lastMetaTakesKey = "";
  let exportTrigger: HTMLButtonElement | undefined;

  packs.watch();
  createEffect(() => {
    if (c.availability() !== "ready") {
      setMoreMenuOpen(false);
      setLeaving(undefined);
      setFull(undefined);
      // The controller keeps it now. Here it could no longer be asked about, so nobody could leave.
      setResumedNote(undefined);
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

  const allNumbers = createMemo(() => {
    const items = [
      ...c.takes().map(t => ({ take_id: t.take_id, created_at_utc: t.created_at_utc })),
      ...c.brokenTakes().map(b => ({ take_id: b.take_id, created_at_utc: b.created_at_utc ?? "" })),
    ].sort((a, b) => {
      const ta = a.created_at_utc ? Date.parse(a.created_at_utc) : 0;
      const tb = b.created_at_utc ? Date.parse(b.created_at_utc) : 0;
      return tb - ta || b.take_id.localeCompare(a.take_id);
    });
    return new Map(items.map((item, i, all) => [item.take_id, all.length - i]));
  });
  /** Text that waits for its pack to load counts too. */
  const packDirty = () => !!resumedNote() || packs.active().some(slot => slot.dirty());
  const exportOpen = () => c.preparingExport() || !!c.preparedExport();
  /** An unsaved trim alone does not count here. The buttons stay on and ask about it. */
  const navigationBusy = () => c.hasUnsavedTrim()
    ? props.controller.navigationDisabled() || packs.summaryConfirming()
    : c.navigationDisabled();
  const surfaceLocked = () => navigationBusy() || packs.summaryOpen() || exportOpen() || meta.saving();

  const unsaved = (parts: readonly UnsavedPart[]) => parts.filter(part =>
    part === "details" ? metaDirty() : part === "trim" ? c.hasUnsavedTrim() : packDirty());
  const anyUnsaved = createMemo(() => unsaved(everything).length > 0);

  /** Do it now, or ask first if something would be lost. */
  function leave(then: () => void, parts = everything) {
    if (!unsaved(parts).length) return then();
    setLeaveProblem("");
    setLeaving({ parts, then });
  }
  const stay = () => setLeaving(undefined);
  function finishLeaving(ask: { then: () => void }) {
    if (leaving() !== ask) return;
    setLeaving(undefined);
    ask.then();
  }
  // A save that was already running when the question came up has finished well.
  createEffect(() => {
    const ask = leaving();
    if (!ask || settling() === ask || leaveProblem() || c.availability() !== "ready" || unsaved(ask.parts).length) return;
    untrack(() => finishLeaving(ask));
  });
  async function saveAndLeave() {
    const ask = leaving();
    if (!ask || settling() === ask) return;
    setSettling(ask);
    setLeaveProblem("");
    const reason = await saveUnsaved(ask.parts, () => leaving() === ask);
    if (leaving() !== ask) return;
    batch(() => {
      setSettling(undefined);
      if (reason === undefined) return;
      // If the clip changed elsewhere, its latest trim has replaced this one, and the reason says so.
      const kept = unsaved(ask.parts).length > 0;
      setLeaveProblem(kept ? `Your changes could not be saved. They are still here. ${reason}`.trim() : reason);
    });
    if (reason === undefined) finishLeaving(ask);
  }
  /** Undefined when everything is saved, otherwise the reason. */
  async function saveUnsaved(parts: readonly UnsavedPart[], current: () => boolean): Promise<string | undefined> {
    const waiting = unsaved(parts);
    if (waiting.includes("details") && !await detailsEditor?.save()) return detailsEditor?.problem() ?? "";
    if (waiting.includes("note")) {
      if (resumedNote()) return "The note is still loading. Wait a moment, then try again.";
      for (const slot of packs.active()) {
        if (!current()) return "";
        if (slot.dirty() && !await slot.editor()?.save()) return slot.editor()?.problem() ?? slot.error();
      }
    }
    if (!current()) return ""; // The person stayed or left meanwhile, so the rest is not ours to save.
    if (waiting.includes("trim") && !await c.saveTrim()) return c.error() || c.trimNotice();
  }
  function leaveWithoutSaving() {
    const ask = leaving();
    if (!ask) return;
    const waiting = unsaved(ask.parts);
    // In one step. Leaving halfway would let the rest of it reach the next clip.
    batch(() => {
      // A save that hangs would still hold the clip, so give it up as well.
      if (ask.parts.includes("details")) meta.abandonSave();
      if (ask.parts.includes("trim")) c.discardTrim();
      if (waiting.includes("details")) {
        detailsEditor?.discard();
        c.setDetailsDraft(undefined);
      }
      if (waiting.includes("note")) {
        setResumedNote(undefined);
        packs.active().forEach(slot => { if (slot.dirty()) slot.dismiss(false); });
      }
    });
    finishLeaving(ask);
  }
  packs.askBeforeLeavingNote(then => leave(then, ["note"]));
  createEffect(() => {
    if (!anyUnsaved()) return;
    onCleanup(holdWindowOpen(() => leave(() => void closeWindow())));
  });

  createEffect(() => {
    const slot = packs.active().find(s => s.dirty()), note = slot?.unsavedNote(), take_id = c.selectedId();
    c.setNoteDraft(slot && note && take_id ? { pack_id: slot.pack.id, take_id, ...note } : resumedNote());
  });
  const keptWork = () => c.availability() === "ready" && !resumeLater() && !c.loading() && (c.takes().length > 0 || c.savedCount() === 0) ? c.keptWork() : undefined;
  const keptClipExists = () => c.takes().some(t => t.take_id === c.keptWork()?.take_id);
  function continueKeptWork() {
    const work = c.resumeWork();
    if (!work) return;
    setResumedDetails(work.details);
    setResumedNote(work.note);
    setActiveQueueIds(null);
    setSeekTarget(null);
    if (work.details || work.note) setInspectorTab("details");
    setMode("forge");
  }
  // Used once. A later visit to the clip starts from what is saved.
  createEffect(() => { if (c.detailsDraft()) setResumedDetails(undefined); });
  // Notes load after the clips do, and choosing a clip closes its note. The text belongs to its own clip only.
  createEffect(() => {
    const note = resumedNote();
    const slot = note && c.mediaGrant()?.take_id === note.take_id && packs.active().find(s => s.pack.id === note.pack_id);
    if (note && slot) slot.resumeNote(note, () => setResumedNote(undefined));
  });

  function leaveLibrary() {
    leave(() => {
      meta.close();
      thumbs.close();
      packs.close();
      props.onBack();
    });
  }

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
    navigationDisabled: () => navigationBusy() || meta.saving(),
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
      if (anyUnsaved()) {
        leave(() => void queueController.prevTake());
        return false;
      }
      if (!activeQueueIds()) return c.prevTake();
      const items = queueClips();
      const idx = items.findIndex(t => t.take_id === c.selectedId());
      if (idx <= 0) return false;
      return c.selectTake(items[idx - 1].take_id);
    },
    nextTake: () => {
      if (queueController.navigationDisabled()) return false;
      if (anyUnsaved()) {
        leave(() => void queueController.nextTake());
        return false;
      }
      if (!activeQueueIds()) return c.nextTake();
      const items = queueClips();
      const idx = items.findIndex(t => t.take_id === c.selectedId());
      if (idx < 0 || idx >= items.length - 1) return false;
      return c.selectTake(items[idx + 1].take_id);
    },
    playbackEnded: () => {
      const next = props.controller.playbackEnded(
        packs.editorOpen() || metaDirty() || meta.saving() || clipMenuOpen(),
        () => queueController.nextTake(),
      );
      if (!next) setPlayedOut(true);
      return next;
    },
  };
  createEffect(on(c.selectedId, () => setPlayedOut(false)));
  createEffect(() => { if (c.playing()) setPlayedOut(false); });

  const selectedIndexInQueue = createMemo(() => {
    const id = c.selectedId();
    if (!id) return -1;
    return queueClips().findIndex(t => t.take_id === id);
  });

  /** Every clip has a player of its own, so what the last one reported is over with it. */
  function bindPlayer(handle: PlayerHandle | undefined) {
    player = handle;
    if (!handle) batch(() => { setPlayProblem(""); setPictureReady(false); });
  }
  const shownTitle = () => {
    const take = c.selectedTake();
    return take ? clipTitle(take, allNumbers().get(take.take_id) ?? 0, source, meta.bodyFor(take.take_id)) : "Library";
  };
  const shownPoster = () => {
    const take = c.selectedTake();
    return take && (thumbs.posterFor(take.take_id, take.trim_start_ms, take.trim_end_ms) ?? posters().get(take.take_id));
  };
  createEffect(() => {
    const take = c.selectedTake();
    if (full() && take) thumbs.ensurePoster(take.take_id, take.trim_start_ms, take.trim_end_ms);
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

  /** Back also holds OK, but Escape and Backspace do not bring the large layout. People at a keyboard use them too. */
  let goingBack = false;
  onMount(() => {
    const unregister = registerBackHandler(() => {
      goingBack = true;
      try { return back(); } finally { goingBack = false; }
    });
    onCleanup(unregister);
  });
  function back(): boolean {
    if (c.availability() !== "ready") {
      leaveLibrary();
      return true;
    }
    if (leaving()) {
      stay();
      return true;
    }
    if (keptWork()) {
      setResumeLater(true);
      return true;
    }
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
    if (forTv && packs.menuOpen()) {
      packs.setMenuOpen(false);
      return true;
    }
    if (packs.summaryOpen()) {
      packs.active().forEach(slot => void slot.summary.cancel());
      return true;
    }
    if (exportOpen()) {
      if (!c.exporting()) {
        void c.cancelExport();
        exportTrigger?.focus();
      }
      return true;
    }
    if (full()) {
      if (fullKeys?.back()) return true;
      if (full() === "page") showPage();
      else returnToLibrary();
      return true;
    }
    // In Forge the panel belongs to the page, and this button is not there.
    if (mode() === "watch" && watchInfoOpen()) {
      setWatchInfoOpen(false);
      return true;
    }
    if (mode() !== "library") {
      returnToLibrary();
      return true;
    }
    if (!backToCameraDisabled(packs)) {
      if (couch()) hints.learned("gallery");
      leaveLibrary();
    }
    return true;
  }

  const question = createMemo(() => !!leaving() || !!keptWork());
  const covered = () => question() || issueSheetOpen() || !!remoteShareTarget() || panelOpen();
  let holdOkUntil = 0;
  /** Whatever lies in front of the person now. */
  const place: (() => unknown)[] = [mode, full, clipMenuOpen, question, c.availability, createMemo(panelOpen), issueSheetOpen, () => !!remoteShareTarget()];
  createEffect(on(place, () => {
    if (remoteInUse() || goingBack) holdOkUntil = performance.now() + SCREEN_CHANGE_HOLD_MS;
  }));
  // A short clip can end within that second. Then the screen offers OK, so OK has to work (unless Clip menu is open).
  createEffect(() => { if (clipEnded() && !clipMenuOpen()) holdOkUntil = 0; });
  // Something is always chosen while a remote is in use, and never behind an open window.
  createEffect(on([couch, ...place], () => {
    if (!couch()) {
      const now = document.activeElement;
      if (forTv && !full() && now instanceof HTMLElement && now.closest(".rf-clip-scroll") && screen.contains(now)) now.blur();
      return;
    }
    queueMicrotask(() => {
      if (!screen.isConnected || !couch() || windowOnTop(screen)) return;
      if (c.availability() !== "ready") closedBack?.focus();
      else if (full()) fullKeys?.focus();
      else if (mode() === "library") galleryKeys?.focus();
      else if (!screen.contains(document.activeElement)) fullButton?.focus();
    });
  }));
  onMount(() => {
    const life = new AbortController();
    // Before anything on the page, so that a second OK can be held back.
    window.addEventListener("keydown", event => {
      const key = remoteKey(event);
      if (!key || key === "back" || event.defaultPrevented || keepsItsKeys(event.target)) return;
      const used = () => {
        event.preventDefault();
        event.stopImmediatePropagation();
      };
      if (forTv && key === "ok" && (event.repeat || performance.now() < holdOkUntil)) return used();
      const free = !windowOnTop(screen) && !panelOpen() && c.availability() === "ready";
      if (free && full()) {
        if (fullKeys?.key(key, event.repeat)) used();
      } else if (free && mode() === "library") {
        if (galleryKeys?.key(key, event.repeat)) used();
      } else if (forTv && free && key !== "ok" && !screen.contains(document.activeElement)) {
        fullButton?.focus();
        used();
      }
      // The browser presses a button only with Enter. Some remotes send another key for OK.
      if (forTv && key === "ok" && event.key !== "Enter" && !event.defaultPrevented && document.activeElement instanceof HTMLButtonElement) {
        used();
        document.activeElement.click();
      }
    }, { capture: true, signal: life.signal });
    // After everything on the page, because an open menu or note closes first.
    window.addEventListener("keydown", event => {
      if (remoteKey(event) !== "back" || closesContextMenu(event)) return;
      if (event.defaultPrevented || isTextField(event.target) || windowOnTop(screen)) return;
      // An open note has its own Escape.
      if (event.key === "Escape" && packs.editorOpen()) return;
      event.preventDefault();
      if (event.repeat) return;
      goBack();
    }, { signal: life.signal });
    onCleanup(() => life.abort());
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
    // In one step, or the page would show for a moment before the full screen.
    batch(() => {
      if (remotePress && forTv) fillScreen("clips");
      setActiveQueueIds(queueIds);
      setMode(targetMode);
      if (fromLibrary || c.selectedId() !== takeId || !c.mediaGrant()) {
        void c.selectTake(takeId);
      }
    });
  }
  function pressForRemote(button: HTMLButtonElement) {
    remotePress = true;
    try { button.click(); } finally { remotePress = false; }
  }
  /** Nothing of the page may stay open behind the clip. */
  function fillScreen(from: "clips" | "page") {
    setMoreMenuOpen(false);
    packs.setMenuOpen(false);
    setFull(from);
  }

  function showFullScreen() {
    if (surfaceLocked()) return;
    // The question about unsaved work comes first, so nothing is waiting to be saved in full screen.
    leave(() => batch(() => {
      if (c.trimOpen()) c.toggleTrim();
      packs.active().forEach(slot => { if (slot.drawerOpen()) slot.dismiss(false); });
      pageMode = mode();
      setMode("watch");
      fillScreen("page");
    }));
  }
  function showPage() {
    batch(() => {
      setMode(full() === "page" ? pageMode : "watch");
      setFull(undefined);
    });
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
    leave(() => {
      if (c.trimOpen()) c.toggleTrim(); // An open trim would bring the clip back at once.
      setSeekTarget(null);
      batch(() => {
        setActiveQueueIds(null);
        setMode("library");
        setFull(undefined);
      });
    });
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
                          disabled={slot.toggling() || packs.locked() || packs.summaryConfirming() || slot.dirty()}
                          onChange={e => {
                            const enabled = e.currentTarget.checked;
                            e.currentTarget.checked = info().enabled;
                            void slot.setEnabled(enabled);
                          }}
                        />
                        <span>
                          <span class="font-medium text-text-primary">{info().name}</span>
                          <span class="mt-0.5 block text-[11px] text-text-secondary">{info().summary}</span>
                          <Show when={slot.dirty() || c.hasUnsavedTrim()}>
                            <span class="mt-1 block text-[11px] text-text-secondary">
                              {slot.dirty() ? "Save or cancel your note first." : "Save or discard your trim first."}
                            </span>
                          </Show>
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
                <span>Report a problem</span>
                <span class="text-[10px] text-text-secondary">{fmtKeys("mod+shift+i")}</span>
              </button>
            </div>
          </Show>
        </div>
      </Show>
    </>
  );

  return (
    <main ref={screen} data-rf-library="true" data-couch={couch() ? "true" : undefined} class="fixed inset-0 flex flex-col overflow-hidden bg-surface text-text-primary rf-shell-surface">
      <Show
        when={c.availability() === "ready"}
        fallback={
          <div class="rf-closed flex h-full flex-col">
            <header class="flex items-center justify-between border-b border-hairline px-5 py-3">
              <div>
                <h1 class="text-base font-semibold text-text-primary">Library</h1>
                <p class="text-xs text-text-secondary">{source.subtitle}</p>
              </div>
              <button
                ref={el => (closedBack = el)}
                type="button"
                disabled={backToCameraDisabled(packs)}
                onClick={leaveLibrary}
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
              hints={hints} covered={covered()}
              packs={packs}
              meta={meta}
              thumbs={thumbs}
              source={source}
              takes={visibleTakes()}
              brokenTakes={c.brokenTakes()}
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
              couch={couch()}
              bindKeys={keys => { galleryKeys = keys; }}
              onRemotePress={pressForRemote}
            />
          }
        >
          <div class="flex h-full min-h-0 flex-col">
            <header data-fr="library-header" inert={!!full()} class="relative z-30 flex flex-wrap items-center gap-1.5 border-b border-hairline bg-surface-raised/90 px-3 py-1.5 backdrop-blur-md lg:gap-2 lg:px-4 lg:py-2">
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
                    {shownTitle()}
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
                  onClick={() => leave(() => setMode("watch"), panelOnly)}
                  class="inline-flex h-7 items-center gap-1.5 rounded-md px-2.5 text-xs font-medium text-text-secondary hover:text-text-primary aria-pressed:bg-surface-active aria-pressed:text-text-primary disabled:opacity-40"
                >
                  <Eye class="h-3.5 w-3.5" aria-hidden="true" />
                  <span>Watch</span>
                </button>
                <button
                  type="button"
                  aria-pressed={mode() === "forge"}
                  disabled={packs.summaryOpen() || meta.saving()}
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

              <Show when={forTv}>
                <button
                  ref={el => (fullButton = el)}
                  type="button"
                  disabled={surfaceLocked() || !c.selectedTake()}
                  onClick={showFullScreen}
                  class="inline-flex h-8 items-center gap-1.5 rounded-lg border border-hairline bg-surface-subtle px-2.5 text-xs font-medium text-text-primary hover:border-hairline-strong hover:bg-surface-hover disabled:opacity-40"
                >
                  <Maximize class="h-3.5 w-3.5" aria-hidden="true" />
                  <span>Full screen</span>
                </button>
              </Show>

              {renderPacksMenu()}

              <button
                type="button"
                disabled={backToCameraDisabled(packs)}
                onClick={leaveLibrary}
                class="inline-flex h-8 items-center gap-1.5 rounded-lg border border-hairline-strong bg-surface-subtle px-3 text-xs font-medium text-text-primary hover:bg-surface-hover disabled:opacity-40"
              >
                <ArrowLeft class="h-3.5 w-3.5" aria-hidden="true" />
                <span>{source.backLabel}</span>
              </button>
            </header>

            <div class="flex min-h-0 flex-1 flex-col overflow-hidden md:flex-row">
              <section class="flex min-h-0 min-w-0 flex-1 flex-col p-2.5 md:p-3 lg:p-4" aria-label="Watch saved clips">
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
                      full={!!full()}
                      bindPlayer={bindPlayer}
                      onProblem={setPlayProblem}
                      onLeave={goBack}
                      onPicture={() => setPictureReady(true)}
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
                      beforeLeaving={leave}
                      onPosterCaptured={capturePoster}
                      exportTriggerRef={el => (exportTrigger = el)}
                    />
                  )}
                </Show>
              </section>

              <Show when={!full() && (mode() === "forge" || watchInfoOpen())}>
                <LibraryInspector
                  packs={packs}
                  meta={meta}
                  queue={queueClips()}
                  source={source}
                  mode={mode() === "forge" ? "forge" : "watch"}
                  tab={inspectorTab()}
                  tabsDisabled={surfaceLocked()}
                  onTabChange={tab => {
                    if (tab !== inspectorTab()) leave(() => setInspectorTab(tab), panelOnly);
                  }}
                  onSelectTake={takeId => leave(() => void c.selectTake(takeId))}
                  onSeek={atMs => {
                    const id = c.selectedId();
                    if (id) requestSeek(id, atMs);
                  }}
                  onDetailsDraft={c.setDetailsDraft}
                  bindDetails={editor => { detailsEditor = editor; }}
                  resumed={resumedDetails()}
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
            <Show when={full()}>
              <LibraryFullScreen
                hints={hints} covered={covered()}
                controller={queueController}
                remoteWay={forTv ? props.remoteWay : undefined}
                title={shownTitle()}
                position={selectedIndexInQueue() + 1}
                count={queueClips().length}
                poster={pictureReady() ? undefined : shownPoster()}
                problem={c.loading() ? "" : playProblem() || c.error()}
                ended={clipEnded()}
                fromPage={full() === "page"}
                byAge={!activeQueueIds() && !packs.groups()}
                onToggle={() => player?.toggle()}
                onRewind10s={() => player?.rewind10s()}
                onExitFullScreen={() => { if (full() === "page") showPage(); else returnToLibrary(); }}
                onClipMenuChange={setClipMenuOpen}
                onRetry={() => { const id = c.selectedId(); if (id) void c.selectTake(id); }}
                onShowPage={showPage}
                bind={keys => { fullKeys = keys; }}
              />
            </Show>
          </div>
        </Show>
      </Show>
      <Show when={c.availability() === "ready" && leaving()}>
        {ask => {
          const busy = () => settling() === ask() || meta.saving() || c.savingTrim();
          // A save that never answers must not hold the person here.
          const [slow, setSlow] = createSignal(false);
          createEffect(() => {
            if (!busy()) return;
            const timer = setTimeout(() => setSlow(true), 5000);
            onCleanup(() => { clearTimeout(timer); setSlow(false); });
          });
          return (
            <UnsavedDialog
              title="Save your changes?"
              text={unsaved(ask().parts).length
                ? `You have not saved ${listed(unsaved(ask().parts))} of this clip yet.`
                : "This clip was changed somewhere else."}
              problem={slow()
                ? "Saving takes longer than usual. You can wait, stay, or leave now. If you leave, the changes may be lost."
                : leaveProblem()}
              onEscape={stay}
              choices={[
                { label: "Save and leave", main: true, disabled: busy, onChoose: () => void saveAndLeave() },
                { label: "Leave without saving", disabled: () => busy() && !slow(), onChoose: leaveWithoutSaving },
                { label: "Stay", safe: true, onChoose: stay },
              ]}
            />
          );
        }}
      </Show>
      <Show when={c.availability() === "ready" && !leaving() && keptWork()}>
        {work => (
          <UnsavedDialog
            title="Your unsaved changes are still here"
            text={`The saved clips closed before you saved ${listed(everything.filter(part => work()[part]))} of a clip. ${keptClipExists()
              ? "You can continue where you stopped."
              : "That clip is no longer in the Library, so these changes cannot be saved."}`}
            onEscape={() => setResumeLater(true)}
            choices={[
              ...(keptClipExists() ? [{ label: "Continue", main: true, safe: true, onChoose: continueKeptWork }] : []),
              { label: "Discard changes", onChoose: c.forgetKeptWork },
              { label: "Not now", safe: !keptClipExists(), onChoose: () => setResumeLater(true) },
            ]}
          />
        )}
      </Show>
      <Show when={c.availability() === "ready" && issueSheetOpen()}>
        <IssueCaptureSheet
          open={true}
          launcher={hasTauriDiagHost() ? (source.kind === "creator" ? "studio" : "replay") : "browser_sandbox"}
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
