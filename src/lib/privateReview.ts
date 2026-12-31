import { batch, createSignal } from "solid-js";
import { reviewMediaUrl, reviewPortLive, type ReviewPort } from "../ipc/review";
import type { Hex } from "../types/delayLoop";
import { closedOnTv, confirmsPrivateDisplay, type BrokenTakeDto, type ExportPrepared, type ReviewReply, type ReviewRequest, type ReviewTakeDto } from "../types/review";
import type { LibraryProblem } from "../types/save";
import type { MetaBody } from "../types/takeMeta";
import { libraryProblem } from "./clipLibrary";
import type { Span } from "./saveSpan";
import { dragTrim, keepStep, nudgeTrim, savedTrim, trimAt, type Cuts, type TrimEdge, type TrimLimits } from "./trimCuts";

type ExportReceipt = { filename: string; exportedDurationMs: number; trimmed: boolean; exportLocation: string };

/** What a person typed about a clip and has not saved. */
export interface DetailsDraft {
  take_id: Hex;
  base_revision: string;
  base_body: MetaBody;
  body: MetaBody;
  /** Typed into its field, but not added yet. */
  tag: string;
  marker_label: string;
}
/** Text of an open pack note. Only the pack can read it. */
export interface NoteDraft {
  pack_id: string;
  take_id: Hex;
  /** The saved note this text started from. */
  base_revision: string;
  data: Record<string, unknown>;
}
/** Unsaved work of a clip that closed before anyone could answer. Held in memory only. */
export interface KeptWork {
  take_id: Hex;
  details?: DetailsDraft;
  note?: NoteDraft;
  trim?: { start_ms: number; end_ms: number; base_revision: string };
}

type Grant = Extract<ReviewReply, { kind: "media_grant" }>;
type Availability = "unknown" | "initializing" | "ready" | "blocked" | "disabled";
export const reviewSpeeds = [0.25, 0.5, 1] as const;

// Saved two-track fMP4 uses AAC-LC and carries the encoder's profile in avcC.
// The writer puts the video configuration first. Bound the header probe.
export function reviewMime(data: ArrayBuffer) {
  const init = new Uint8Array(data, 0, Math.min(data.byteLength, 4096));
  const avc = init.findIndex((byte, i) => byte === 0x61 && init[i + 1] === 0x76 &&
    init[i + 2] === 0x63 && init[i + 3] === 0x43 && init[i + 4] === 1);
  if (avc < 0 || avc + 8 > init.length) throw new Error("Missing saved AVC configuration");
  const codec = Array.from(init.subarray(avc + 5, avc + 8), byte => byte.toString(16).padStart(2, "0")).join("");
  return `video/mp4; codecs="avc1.${codec},mp4a.40.2"`;
}

export function createPrivateReview(port: ReviewPort = reviewPortLive, onRevoked?: (released: Promise<void>) => void) {
  const [availability, setAvailability] = createSignal<Availability>("unknown");
  // Separate from availability: Updates and pairing need a private display, not a clip library.
  const [displayPrivate, setDisplayPrivate] = createSignal(false);
  const [tvClosed, setTvClosed] = createSignal(false);
  const [problem, setProblem] = createSignal<LibraryProblem>();
  const [savedCount, setSavedCount] = createSignal(0);
  const [minTrimMs, setMinTrimMs] = createSignal(0);
  const [blockMessage, setBlockMessage] = createSignal("");
  const [takes, setTakes] = createSignal<ReviewTakeDto[]>([]);
  const [brokenTakes, setBrokenTakes] = createSignal<BrokenTakeDto[]>([]);
  const [selectedId, setSelectedId] = createSignal<Hex>();
  const selectedIndex = () => takes().findIndex(t => t.take_id === selectedId());
  const selectedTake = () => takes()[selectedIndex()] as ReviewTakeDto | undefined;
  const [mediaGrant, setMediaGrant] = createSignal<Grant | null>(null);
  const mediaUrl = () => {
    const grant = mediaGrant();
    return grant ? reviewMediaUrl(grant.media_token, grant.take_id) : undefined;
  };
  const [loading, setLoading] = createSignal(false);
  const [error, setError] = createSignal("");
  const [trimError, setTrimError] = createSignal("");
  const [savingTrim, setSavingTrim] = createSignal(false);
  const [trimNotice, setTrimNotice] = createSignal("");
  const [autoAdvance, setAutoAdvance] = createSignal(true);
  const [speed, setSpeed] = createSignal<typeof reviewSpeeds[number]>(1);
  const [playing, setPlaying] = createSignal(false);
  const [currentTimeMs, setCurrentTimeMs] = createSignal(0);
  const [trimOpen, setTrimOpen] = createSignal(false);
  const [draftStartMs, setStart] = createSignal(0);
  const [draftEndMs, setEnd] = createSignal(0);
  const activeStartMs = () => trimOpen() ? draftStartMs() : selectedTake()?.trim_start_ms ?? 0;
  const activeEndMs = () => trimOpen() ? draftEndMs() : selectedTake()?.trim_end_ms ?? 0;
  /** Where the open clip can be cut. Unknown until the library has read the file. */
  const [cuts, setKnownCuts] = createSignal<{ take_id: Hex; cuts: Cuts }>();
  const trimLimits = () => {
    const take = selectedTake(), known = cuts();
    return take && known?.take_id === take.take_id && known.cuts.length
      ? { cuts: known.cuts, durationMs: take.duration_ms, minMs: minTrimMs() } : undefined;
  };
  const draft = (): Span => ({ start_ms: draftStartMs(), end_ms: draftEndMs() });
  const hasUnsavedTrim = () => {
    const take = selectedTake();
    return !!take && (draftStartMs() !== take.trim_start_ms || draftEndMs() !== take.trim_end_ms);
  };
  const [detailsDraft, setDetailsDraft] = createSignal<DetailsDraft>();
  const [noteDraft, setNoteDraft] = createSignal<NoteDraft>();
  const [keptWork, setKeptWork] = createSignal<KeptWork>();
  const [preparedExport, setPreparedExport] = createSignal<ExportPrepared>();
  const [consentChecked, setConsentChecked] = createSignal(false);
  const [preparingExport, setPreparingExport] = createSignal(false);
  const [exporting, setExporting] = createSignal(false);
  const navigationDisabled = () => savingTrim() || exporting();
  const [exportReceipt, setExportReceipt] = createSignal<ExportReceipt>();
  const [exportError, setExportError] = createSignal("");
  const [openingExportFolder, setOpeningExportFolder] = createSignal(false);
  const [openFolderError, setOpenFolderError] = createSignal("");
  let exportSeq = 0;
  let pendingPrepare: Promise<ReviewReply> | undefined;
  let cancelling: Promise<void> | undefined;
  let openSeq = 0, session = 0;
  let availabilityTask: Promise<boolean> | undefined;
  let galleryOpen = false;
  /** A TV was the only screen when the clips were opened. A second one that joins it closes them. */
  let openedOnTv = false;
  let onlyTv = false;
  let mediaTask: Promise<void> | undefined;

  // Rust owns a single grant. Queue closes behind issued opens, and never let a
  // subsequent session open until the preceding close has completed.
  function queueMedia(run: () => Promise<void>) {
    const task = mediaTask ? mediaTask.then(run) : run();
    mediaTask = task;
    void task.then(() => { if (mediaTask === task) mediaTask = undefined; });
    return task;
  }
  const closeMedia = () => queueMedia(async () => {
    const epoch = session;
    const reply = await step({ op: "close_media" });
    // A transport failure is not confirmation that the native grant was revoked.
    if (epoch === session && reply.kind !== "closed") {
      unavailable("blocked", "Could not confirm that private playback closed.", true);
    }
  });

  function resetDraft(take?: ReviewTakeDto) {
    setStart(take?.trim_start_ms ?? 0);
    setEnd(take?.trim_end_ms ?? 0);
  }
  function select(take?: ReviewTakeDto) {
    void cancelExport();
    setMediaGrant(null);
    setPlaying(false);
    setSelectedId(take?.take_id);
    setCurrentTimeMs(take?.trim_start_ms ?? 0);
    setTrimOpen(false);
    resetDraft(take);
    setTrimNotice("");
    setTrimError("");
    setError("");
  }
  /** The private screen can close at any moment, for example when a TV starts to mirror it. */
  function keepWork() {
    const take = selectedTake(), details = detailsDraft(), note = noteDraft();
    if (!take || !(details || note || hasUnsavedTrim())) return;
    setKeptWork({ take_id: take.take_id, details, note,
      trim: hasUnsavedTrim() ? { start_ms: draftStartMs(), end_ms: draftEndMs(), base_revision: take.trim_revision } : undefined });
  }
  /** Open that clip again with the work as it was. Nothing is saved by this. */
  function resumeWork(): KeptWork | undefined {
    const work = keptWork();
    if (!work || availability() !== "ready" || navigationDisabled()) return;
    const take = takes().find(t => t.take_id === work.take_id);
    if (!take) return;
    void selectTake(work.take_id);
    batch(() => {
      if (work.trim && work.trim.base_revision !== take.trim_revision) {
        const seconds = (ms: number) => (ms / 1000).toFixed(1);
        setTrimNotice(`The trim of this clip was changed somewhere else, so the latest trim is shown. Your trim was from ${
          seconds(work.trim.start_ms)} to ${seconds(work.trim.end_ms)} seconds.`);
      } else if (work.trim) {
        setTrimOpen(true);
        setStart(work.trim.start_ms);
        setEnd(Math.min(take.duration_ms, work.trim.end_ms));
      }
      setKeptWork(undefined);
    });
    fitDraft();
    return work;
  }
  function clear(state: Availability, message = "", onTv = false) {
    keepWork();
    galleryOpen = false;
    session++;
    openSeq++;
    availabilityTask = undefined;
    batch(() => {
      setAvailability(state);
      setDisplayPrivate(onTv);
      setTvClosed(onTv);
      setProblem(undefined);
      setBlockMessage(message);
      setSavedCount(0);
      setMinTrimMs(0);
      setTakes([]);
      setBrokenTakes([]);
      select();
      setDetailsDraft(undefined);
      setNoteDraft(undefined);
      setLoading(false);
      setSavingTrim(false);
    });
  }

  function unavailable(state: Availability, message = "", closing = false, onTv = false) {
    const revoke = galleryOpen;
    clear(state, message, onTv);
    if (revoke) {
      const released = releaseReview(closing);
      onRevoked?.(released);
    }
  }
  function revokePrivacy(code: "mirrored_display" | "tv_only_screen" | "playback_active" | "denied", message: string, closing = false) {
    if (code === "tv_only_screen" && tvClosed()) return; // Nothing new. Keep what is on screen.
    const fallback = code === "playback_active" ? "Stop playback before opening private review." :
      "Private review is unavailable on this display.";
    unavailable("blocked", message || fallback, closing, code === "tv_only_screen");
  }
  async function stepDetailed(request: ReviewRequest): Promise<{ reply: ReviewReply; lost: boolean }> {
    const epoch = session, seq = openSeq;
    let reply: ReviewReply;
    // Transport exceptions can contain a private URL or a local library path.
    try { reply = await port.step(request); }
    catch {
      return {
        reply: { kind: "rejected", code: "storage_error", message: "Could not reach the saved clips." },
        lost: true,
      };
    }
    if (epoch !== session) return { reply, lost: false };
    // A superseded open can be denied for cancellation. Display-wide blocks
    // still apply to every selection in this session.
    const superseded = request.op === "open_media" && seq !== openSeq;
    const closing = request.op === "close_media";
    if (reply.kind === "disabled") {
      batch(() => {
        unavailable("disabled", "", closing);
        // That reset the session, so keep the display answer from this reply here.
        if (request.op === "describe") recordDisplay(reply);
      });
    } else if ((reply.kind === "blocked" || reply.kind === "rejected") &&
        (reply.code === "mirrored_display" || reply.code === "tv_only_screen" || reply.code === "playback_active" || (reply.code === "denied" && !superseded))) {
      revokePrivacy(reply.code, reply.message, closing);
    }
    return { reply, lost: false };
  }
  const step = (request: ReviewRequest): Promise<ReviewReply> => stepDetailed(request).then(r => r.reply);
  function checkAvailability() {
    if (availabilityTask) return availabilityTask;
    const task = describe().finally(() => {
      if (availabilityTask === task) availabilityTask = undefined;
    });
    availabilityTask = task;
    return task;
  }
  function recordDisplay(reply: ReviewReply) {
    setDisplayPrivate(confirmsPrivateDisplay(reply));
    setProblem(reply.kind === "disabled" ? libraryProblem(reply.reason) : undefined);
  }
  async function describe() {
    const epoch = session;
    const reply = await step({ op: "describe" });
    if (epoch !== session) return false;
    if (closedOnTv(reply)) return false; // `step` has recorded it.
    // Busy is neither a new admission nor a loss of existing display evidence.
    if (reply.kind === "rejected" && reply.code === "busy") return false;
    if (reply.kind === "ready") onlyTv = reply.only_tv;
    if (galleryOpen && openedOnTv && !onlyTv) {
      unavailable("blocked", "Another screen was connected.");
      return false;
    }
    batch(() => {
      if (reply.kind !== "ready" || !reply.library_ready) {
        unavailable(reply.kind === "ready" ? "initializing" : "disabled");
        recordDisplay(reply);
        return;
      }
      recordDisplay(reply);
      setTvClosed(false);
      setMinTrimMs(reply.min_trim_ms);
      setSavedCount(reply.saved_count);
      setBlockMessage("");
      setAvailability("ready");
    });
    return reply.kind === "ready" && reply.library_ready;
  }
  async function releaseReview(closing: boolean) {
    await Promise.all([cancelling, closing ? undefined : closeMedia()]);
  }
  async function close() {
    clear("unknown");
    await releaseReview(false);
  }
  function clearSelection() {
    if (!selectedId() || navigationDisabled() || hasUnsavedTrim()) return;
    openSeq++;
    batch(() => { select(); setLoading(false); });
    return closeMedia();
  }
  async function selectTake(takeId: Hex) {
    const take = takes().find(t => t.take_id === takeId);
    if (!take || availability() !== "ready" || navigationDisabled()) return;
    const id = ++openSeq;
    batch(() => { select(take); setLoading(true); });
    await queueMedia(async () => {
      if (id !== openSeq) return;
      const reply = await step({ op: "open_media", take_id: takeId });
      if (id !== openSeq) return;
      setLoading(false);
      if (reply.kind !== "media_grant" || reply.take_id !== takeId || reply.duration_ms !== take.duration_ms || reply.bytes !== take.bytes) {
        setError(reply.kind === "rejected" ? reply.message : "Could not open this clip.");
        if (reply.kind === "media_grant") void closeMedia();
        return;
      }
      setMediaGrant(reply);
    });
  }
  async function list(preferred?: Hex) {
    if (availability() !== "ready" || savingTrim()) return;
    if (!galleryOpen) openedOnTv = onlyTv;
    galleryOpen = true;
    const id = ++openSeq;
    batch(() => { select(); setTakes([]); setBrokenTakes([]); setLoading(true); });
    const reply = await step({ op: "list" });
    if (id !== openSeq) return;
    setLoading(false);
    if (reply.kind !== "takes") {
      setError(reply.kind === "rejected" ? reply.message : "Could not load saved clips.");
      return;
    }
    const clips = updateTakes(reply.takes, reply.broken ?? []);
    const first = preferred ? clips.find(t => t.take_id === preferred) : clips[0];
    if (first) await selectTake(first.take_id);
    else if (preferred) {
      setError("This clip is no longer available. Your changes were not saved.");
      void closeMedia();
    }
  }
  /** Show a clip that was saved while the list is open, without touching the clip that is playing. */
  async function refresh() {
    const epoch = session;
    if (availability() !== "ready") return;
    const reply = await step({ op: "list" });
    if (epoch === session && reply.kind === "takes" && !savingTrim()) updateTakes(reply.takes, reply.broken ?? []);
  }
  const hasNext = () => selectedIndex() >= 0 && selectedIndex() + 1 < takes().length;
  const hasPrev = () => selectedIndex() > 0;
  const nextTake = () => hasNext() && selectTake(takes()[selectedIndex() + 1].take_id);
  const prevTake = () => hasPrev() && selectTake(takes()[selectedIndex() - 1].take_id);
  function playbackEnded(editorOpen = false, advance = nextTake) {
    setPlaying(false);
    if (autoAdvance() && !editorOpen && !trimOpen() && !preparingExport() && !preparedExport()) return advance();
  }

  function updateTakes(items: ReviewTakeDto[], broken: BrokenTakeDto[] = []) {
    const clips = [...items].sort((a, b) => Date.parse(b.created_at_utc) - Date.parse(a.created_at_utc));
    const unavailable = [...broken].sort((a, b) => {
      const ta = a.created_at_utc ? Date.parse(a.created_at_utc) : 0;
      const tb = b.created_at_utc ? Date.parse(b.created_at_utc) : 0;
      return tb - ta || b.take_id.localeCompare(a.take_id);
    });
    setTakes(clips);
    setBrokenTakes(unavailable);
    setSavedCount(clips.length + unavailable.length);
    return clips;
  }
  function clearConfirmation() {
    setPreparedExport(undefined);
    setConsentChecked(false);
    setPreparingExport(false);
    setExporting(false);
  }
  const cancelExport = () => invalidateExport();
  function invalidateExport(unverifiedToken = false) {
    const pending = pendingPrepare;
    const revoke = pending || preparedExport() || unverifiedToken;
    pendingPrepare = undefined;
    const id = ++exportSeq;
    batch(() => {
      clearConfirmation();
      setExportReceipt(undefined);
      setExportError("");
      setOpeningExportFolder(false);
      setOpenFolderError("");
    });
    if (revoke) {
      // Native admission can reverse IPC order. Cancel now, then fence any token
      // that arrives late. Neither untargeted cancel may overtake the next prepare.
      const cancel = async () => {
        const immediate = step({ op: "cancel_export" });
        const late = await pending;
        // A lost or malformed reply maps to storage_error, not proof that
        // preparation failed before minting a native token.
        const mayHaveToken = late && (late.kind !== "rejected" || late.code === "storage_error");
        const followup = mayHaveToken ? step({ op: "cancel_export" }) : undefined;
        const [first, last] = await Promise.all([immediate, followup]);
        const reply = last ?? first;
        if (id === exportSeq && galleryOpen && !exportError() && reply.kind !== "export_cancelled" &&
            !(reply.kind === "rejected" && reply.code === "stale_release")) {
          setExportError("Could not confirm cancellation. Check the exports folder before exporting again.");
        }
      };
      const task = cancel();
      cancelling = task;
      void task.then(() => { if (cancelling === task) cancelling = undefined; });
    }
    return cancelling;
  }
  async function exportFailed(reply: ReviewReply, take: ReviewTakeDto) {
    // A busy or interrupted confirm may not have consumed the native token.
    void cancelExport();
    const id = exportSeq;
    if (reply.kind === "rejected" && reply.code === "stale_revision") {
      // Refresh metadata, not the player: the original grant is still valid.
      setExportError("This clip changed. Check the latest trim before exporting again.");
      const refreshed = await step({ op: "list" });
      if (id !== exportSeq) return;
      if (refreshed.kind !== "takes") {
        setExportError("Could not refresh the trim. Reopen private review before exporting.");
        return;
      }
      const latest = refreshed.takes.find(t => t.take_id === take.take_id);
      batch(() => {
        updateTakes(refreshed.takes, refreshed.broken ?? []);
        if (!latest || latest.bytes !== take.bytes || latest.duration_ms !== take.duration_ms) {
          select();
          void closeMedia();
          setExportError("This clip is no longer available for export.");
        } else resetDraft(latest);
      });
    } else if (reply.kind === "rejected" && reply.code === "stale_release") {
      setExportError("This confirmation expired. Choose Export to review a new copy.");
    } else {
      setExportError(reply.kind === "rejected" && reply.message ? reply.message :
        "Could not confirm the export. Check the destination before trying again.");
    }
  }
  async function prepareExport() {
    const take = selectedTake();
    if (!take || !mediaGrant() || availability() !== "ready" || savingTrim() || preparingExport() || exporting()) return;
    const wait = cancelExport();
    if (hasUnsavedTrim()) {
      setExportError("Save or discard your trim changes before exporting.");
      return;
    }
    const id = exportSeq;
    setTrimOpen(false);
    setPreparingExport(true);
    if (wait) await wait;
    if (id !== exportSeq) return;
    pendingPrepare = step({ op: "prepare_export", take_id: take.take_id, expected_revision: take.trim_revision });
    const reply = await pendingPrepare;
    if (id !== exportSeq) return;
    if (reply.kind !== "export_prepared") {
      if (reply.kind === "rejected" && reply.code !== "storage_error") pendingPrepare = undefined;
      return exportFailed(reply, take);
    }
    pendingPrepare = undefined;
    if (reply.take_id !== take.take_id || reply.trim_revision !== take.trim_revision || reply.original_duration_ms !== take.duration_ms ||
        reply.trim_start_ms !== take.trim_start_ms || reply.trim_end_ms !== take.trim_end_ms || reply.audio_origin !== take.audio_origin ||
        reply.trimmed !== take.trimmed || !reply.suggested_filename.trim() || !reply.export_location.trim()) {
      const cancelled = invalidateExport(true);
      setExportError("Could not verify this copy. Reopen the clip before exporting.");
      return cancelled;
    }
    batch(() => {
      setPreparingExport(false);
      setConsentChecked(false);
      setPreparedExport(reply);
    });
  }
  // A late receipt or list may predate a newer trim or release. Merge only
  // advancing release history, never the selection, draft or playback grant.
  function reconcileReleases(epoch: number, updates: ReviewTakeDto[]) {
    if (epoch !== session || !galleryOpen) return;
    const history = new Map(updates.map(t => [t.take_id, t]));
    setTakes(items => items.map(t => {
      const update = history.get(t.take_id);
      return update && update.release_count > t.release_count
        ? { ...t, release_count: update.release_count, release_authorized: update.release_authorized }
        : t;
    }));
  }
  async function confirmExport() {
    const prepared = preparedExport(), take = selectedTake();
    if (!prepared || !take || consentChecked() !== true || exporting() || savingTrim() || hasUnsavedTrim() ||
        availability() !== "ready" || take.take_id !== prepared.take_id || take.trim_revision !== prepared.trim_revision) return;
    const id = exportSeq, epoch = session;
    setExporting(true);
    const { reply, lost } = await stepDetailed({ op: "confirm_export", release_token: prepared.release_token, take_id: prepared.take_id,
      expected_revision: prepared.trim_revision, consent_confirmed: true });
    if (epoch !== session || !galleryOpen) return;
    if (reply.kind === "rejected" && reply.code === "disk_full") {
      if (id === exportSeq) {
        void cancelExport();
        setExportError("Export did not finish because the drive is full. Free up space and try again.");
      }
      return;
    }
    // Only a lost answer or a failure after publication can leave a copy in the exports folder.
    if (lost || (reply.kind === "rejected" && reply.code === "export_uncertain")) {
      if (id === exportSeq) {
        void cancelExport();
        setExportError("A copy may already exist in the exports folder. Check there before exporting again.");
      }
      const refreshed = await step({ op: "list" });
      if (refreshed.kind === "takes") reconcileReleases(epoch, refreshed.takes);
      return;
    }
    if (reply.kind === "rejected" && (reply.code === "storage_error" || reply.code === "export_unavailable")) {
      if (id === exportSeq) {
        void cancelExport();
        const detail = reply.message?.trim();
        setExportError(detail ? `No copy was made. ${detail}` : "Export did not finish, and no copy was made.");
      }
      return;
    }
    if (reply.kind !== "exported" || reply.take.take_id !== take.take_id || reply.take.trim_revision !== take.trim_revision ||
        reply.take.release_count <= take.release_count || reply.trim_start_ms !== prepared.trim_start_ms || reply.trim_end_ms !== prepared.trim_end_ms) {
      if (id === exportSeq) await exportFailed(reply, take);
      return;
    }
    batch(() => {
      reconcileReleases(epoch, [reply.take]);
      if (id !== exportSeq) return;
      clearConfirmation();
      setOpeningExportFolder(false);
      setOpenFolderError("");
      setExportReceipt({ filename: reply.filename, exportedDurationMs: reply.exported_duration_ms,
        trimmed: prepared.trimmed, exportLocation: prepared.export_location });
    });
  }

  async function openExportFolder() {
    if (!exportReceipt() || availability() !== "ready" || openingExportFolder()) return;
    const id = exportSeq, epoch = session;
    setOpeningExportFolder(true);
    setOpenFolderError("");
    const reply = await step({ op: "open_export_folder" });
    if (epoch !== session || !galleryOpen || id !== exportSeq) return;
    setOpeningExportFolder(false);
    if (reply.kind !== "export_folder_opened") {
      setOpenFolderError(reply.kind === "rejected" && reply.message
        ? reply.message
        : "Could not open the export folder on this computer.");
    }
  }

  function toggleTrim() {
    if (!selectedTake() || savingTrim() || exporting()) return;
    void cancelExport();
    resetDraft(selectedTake());
    setTrimNotice("");
    setTrimError("");
    setError("");
    setTrimOpen(!trimOpen());
  }
  /** Close the trim without saving. A save that never answered is given up, and its late answer is ignored. */
  function discardTrim() {
    if (savingTrim()) openSeq++;
    batch(() => {
      setSavingTrim(false);
      resetDraft(selectedTake());
      setTrimNotice("");
      setTrimError("");
      setError("");
      setTrimOpen(false);
    });
  }
  function showDraft(next: Span) {
    batch(() => { setStart(next.start_ms); setEnd(next.end_ms); });
  }
  const savedSpan = (): Span => ({ start_ms: selectedTake()?.trim_start_ms ?? 0, end_ms: selectedTake()?.trim_end_ms ?? 0 });
  /** A trim that keeps the same pictures as the saved one is the saved one. An old one can end a little earlier,
   * without the sound after the last picture, and nobody asked to change that. */
  function orSaved(limits: TrimLimits, next: Span): Span {
    const now = savedTrim(limits, savedSpan());
    return now.start_ms === next.start_ms && now.end_ms === next.end_ms ? savedSpan() : next;
  }
  /** A trim from before the possible places were known moves to them, and stays a change. */
  function fitDraft() {
    const limits = trimLimits(), wanted = draft();
    if (!limits || !hasUnsavedTrim() || savingTrim()) return;
    const saved = savedSpan();
    let next = saved;
    if (wanted.start_ms !== saved.start_ms) next = keepStep(limits, next, "start", wanted.start_ms);
    if (wanted.end_ms !== saved.end_ms) next = keepStep(limits, next, "end", wanted.end_ms);
    showDraft(orSaved(limits, next));
  }
  function setCuts(takeId: Hex, next: Cuts) {
    if (cuts()?.take_id === takeId && cuts()?.cuts === next) return;
    setKnownCuts({ take_id: takeId, cuts: next });
    fitDraft();
  }
  /** Where this edge may go. While the possible places are unknown, only the length of the clip limits it. */
  function anywhere(edge: TrimEdge, value: number): Span {
    const now = draft(), at = Math.round(value);
    return edge === "start" ? { ...now, start_ms: Math.max(0, Math.min(at, now.end_ms - minTrimMs())) }
      : { ...now, end_ms: Math.min(selectedTake()!.duration_ms, Math.max(at, now.start_ms + minTrimMs())) };
  }
  /** `value` is a place or a distance. Without a usable number nothing changes. */
  function editTrim(value: number, next: () => Span) {
    if (!selectedTake() || savingTrim() || exporting() || !Number.isFinite(value)) return;
    void cancelExport();
    showDraft(next());
    setTrimNotice("");
    setTrimError("");
  }
  function moveTrim(edge: TrimEdge, value: number, move: typeof dragTrim) {
    const limits = trimLimits();
    editTrim(value, () => limits ? orSaved(limits, move(limits, draft(), edge, value)) : anywhere(edge, value));
  }
  const setDraftStartMs = (value: number) => moveTrim("start", value, dragTrim);
  const setDraftEndMs = (value: number) => moveTrim("end", value, dragTrim);
  function nudged(edge: TrimEdge, delta: number) {
    const limits = trimLimits(), now = draft();
    if (!selectedTake()) return now;
    return limits ? orSaved(limits, nudgeTrim(limits, now, edge, delta)) : anywhere(edge, (edge === "start" ? now.start_ms : now.end_ms) + delta);
  }
  const nudge = (edge: TrimEdge, delta: number) => editTrim(delta, () => nudged(edge, delta));
  /** How far one press would really move this edge. 0 when it cannot go further. */
  function nudgeStep(edge: TrimEdge, delta: number) {
    const now = draft(), next = nudged(edge, delta);
    return Math.abs(edge === "start" ? next.start_ms - now.start_ms : next.end_ms - now.end_ms);
  }
  /** True only after the library confirmed the trim. */
  async function persistTrim(reset: boolean): Promise<boolean> {
    const take = selectedTake();
    if (!take || savingTrim() || exporting() || !mediaGrant() || availability() !== "ready") return false;
    void cancelExport();
    if (!reset && draftEndMs() - draftStartMs() < minTrimMs()) return false;
    // Only a reset keeps the sound after the last picture, so the whole clip is never saved as a trim.
    reset ||= draftStartMs() === 0 && draftEndMs() === take.duration_ms;
    const id = openSeq;
    setSavingTrim(true);
    setError("");
    setTrimError("");
    setTrimNotice("");
    const key = { take_id: take.take_id, expected_revision: take.trim_revision };
    const reply = await step(reset ? { op: "reset_trim", ...key } :
      { op: "set_trim", ...key, trim_start_ms: draftStartMs(), trim_end_ms: draftEndMs() });
    if (id !== openSeq) return false;
    if (reply.kind === "rejected" && reply.code === "stale_revision") {
      // Opening the clip again would drop typed details, so refresh only the trim if the clip is the same.
      const refreshed = await step({ op: "list" });
      if (id !== openSeq) return false;
      setSavingTrim(false);
      const latest = refreshed.kind === "takes" ? refreshed.takes.find(t => t.take_id === take.take_id) : undefined;
      if (refreshed.kind === "takes" && latest?.bytes === take.bytes && latest.duration_ms === take.duration_ms) {
        batch(() => {
          updateTakes(refreshed.takes, refreshed.broken ?? []);
          resetDraft(latest);
          setTrimOpen(false);
        });
      } else await list(take.take_id);
      if (availability() === "ready" && selectedId() === take.take_id && !error()) {
        setTrimNotice("This clip changed. The latest trim is loaded. Your changes were not saved.");
      }
      return false;
    }
    setSavingTrim(false);
    if (reply.kind !== "trimmed" || reply.take.take_id !== take.take_id || reply.take.duration_ms !== take.duration_ms ||
        (reset && (reply.take.trim_start_ms !== 0 || reply.take.trim_end_ms !== take.duration_ms))) {
      const message = reply.kind === "rejected" && reply.code === "disk_full"
        ? "Trim was not saved because the drive is full. Free up space and try again."
        : reply.kind === "rejected"
          ? reply.message
          : "Could not update the trim.";
      setTrimError(message);
      setError(message);
      return false;
    }
    // Use backend-confirmed bounds, not the requested slider positions.
    batch(() => {
      setTakes(items => items.map(t => t.take_id === take.take_id ? reply.take : t));
      resetDraft(reply.take);
      setTrimOpen(false);
      setTrimNotice(reset ? "Original clip restored." : "Trim saved.");
    });
    return true;
  }

  return {
    availability, displayPrivate, closedOnTv: tvClosed, libraryProblem: problem, savedCount, minTrimMs, blockMessage, checkAvailability, revokePrivacy, list, refresh, close,
    takes, brokenTakes, selectedId, selectedTake, selectTake, clearSelection, mediaGrant, mediaUrl, loading, error,
    hasNext, hasPrev, navigationDisabled, nextTake, prevTake, playbackEnded, autoAdvance, setAutoAdvance, speed, setSpeed,
    playing, setPlaying, currentTimeMs, setCurrentTimeMs, activeStartMs, activeEndMs,
    trimOpen, toggleTrim, discardTrim, savingTrim, trimNotice, trimError, draftStartMs, draftEndMs, setDraftStartMs, setDraftEndMs,
    /** The places where a clip can be cut are known, so the trim on screen is the trim that saving gives. */
    setCuts, trimIsExact: () => !!trimLimits(), nudgeStep,
    nudgeStart: (delta: number) => nudge("start", delta),
    nudgeEnd: (delta: number) => nudge("end", delta),
    setInAtCurrent: (video?: Pick<HTMLVideoElement, "currentTime">) => moveTrim("start", video ? Math.round(video.currentTime * 1000) : currentTimeMs(), trimAt),
    setOutAtCurrent: (video?: Pick<HTMLVideoElement, "currentTime">) => moveTrim("end", video ? Math.round(video.currentTime * 1000) : currentTimeMs(), trimAt),
    saveTrim: () => persistTrim(false), resetTrim: () => persistTrim(true), hasUnsavedTrim,
    detailsDraft, setDetailsDraft, setNoteDraft, keptWork, forgetKeptWork: () => setKeptWork(undefined), resumeWork,
    preparedExport, consentChecked, setConsentChecked, preparingExport, exporting, exportReceipt, exportError,
    prepareExport, confirmExport, cancelExport, openingExportFolder, openFolderError, openExportFolder,
  };
}
export type PrivateReviewController = ReturnType<typeof createPrivateReview>;
