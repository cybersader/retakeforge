import { batch, createEffect, createSignal, on, onCleanup } from "solid-js";
import { packPortLive, type PackPort } from "../ipc/packs";
import type { PackData, PackFilter, ReviewPack } from "../packs/registry";
import type { PackAnnotationDto, PackInfoDto, PackReply, PackRequest, SummaryFormat } from "../types/packs";
import type { NoteDraft, PrivateReviewController } from "./privateReview";

/** What an open pack editor hands out, so its text can be settled from outside. */
export interface NoteEditor {
  /** True only after the library confirmed it. Otherwise the text stays and `problem` says why. */
  save(): Promise<boolean>;
  problem(): string;
  read(): Pick<NoteDraft, "data" | "base_revision">;
}

// Native cancellation is not token-scoped. A retired review can still owe a
// second cancellation for a late prepare, even after another review mounts.
let cancellationBarrier: Promise<void> = Promise.resolve();

export function createReviewPacks(review: PrivateReviewController, registry: readonly ReviewPack[], port: PackPort = packPortLive) {
  const [menuOpen, setMenuOpen] = createSignal(false);
  /** The screen around the packs can ask about an unsaved note before it closes. */
  let beforeLeavingNote = (leave: () => void) => leave();
  const [available, setAvailable] = createSignal(false);
  const [discoveryBusy, setDiscoveryBusy] = createSignal(false);
  let closed = false;
  let session = 0;
  const ready = () => !closed && review.availability() === "ready";
  const busy = () => !ready() || review.navigationDisabled() || review.preparingExport() || !!review.preparedExport();
  const locked = () => busy() || review.hasUnsavedTrim();

  // Clips can be saved on Windows and macOS, but pack files cannot yet.
  const [unsupported, setUnsupported] = createSignal(false);

  function close() {
    if (closed) return;
    closed = true;
    session++;
    batch(() => {
      setAvailable(false);
      setDiscoveryBusy(false);
      setMenuOpen(false);
      for (const slot of slots) slot.purge();
    });
  }

  // The native lock covers the entire pack directory, not one editor or one pack.
  let pending: Promise<PackReply | undefined> | undefined;
  function track(task: Promise<PackReply | undefined>) {
    pending = task;
    void task.then(() => { if (pending === task) pending = undefined; });
    return task;
  }
  function step(request: PackRequest, current = () => true) {
    const run = () => current() ? dispatch(request) : undefined;
    return track(pending ? pending.then(run) : Promise.resolve(run()));
  }
  async function dispatch(request: PackRequest): Promise<PackReply | undefined> {
    if (!ready() && request.op !== "cancel_summary_export") return;
    const epoch = session;
    let reply: PackReply;
    try { reply = await port.step(request); }
    catch { reply = { kind: "rejected", code: "storage_error", message: "" }; }
    if (closed || epoch !== session) return;
    // A refusal is authoritative even if the selected clip has since changed.
    if ((reply.kind === "blocked" || reply.kind === "rejected") &&
        (reply.code === "denied" || reply.code === "mirrored_display" || reply.code === "tv_only_screen" || reply.code === "playback_active")) {
      const { code, message } = reply;
      batch(() => { close(); review.revokePrivacy(code, message); });
      return;
    }
    if (!ready() || reply.kind === "disabled") {
      close();
      if (reply.kind === "disabled") {
        setUnsupported(reply.reason === "platform_unsupported");
        void review.checkAvailability();
      }
      return;
    }
    return reply;
  }

  function createSlot(pack: ReviewPack) {
    const pack_id = pack.id;
    const [info, setInfo] = createSignal<PackInfoDto>();
    const [annotations, setAnnotations] = createSignal(new Map<string, PackAnnotationDto>());
    const [grouped, setGrouped] = createSignal(false);
    const [filter, setFilter] = createSignal<PackFilter>();
    const [drawerOpen, setDrawerOpen] = createSignal(false);
    const [dirty, setDirty] = createSignal(false);
    const [writing, setWriting] = createSignal(false);
    const [loading, setLoading] = createSignal(false);
    const saving = () => writing() || loading();
    const [toggling, setToggling] = createSignal(false);
    const [loaded, setLoaded] = createSignal(false);
    const [error, setError] = createSignal("");
    const [outcome, setOutcome] = createSignal<"saved" | "cleared" | "stale">();
    const active = () => ready() && !!info()?.enabled && loaded();
    const annotation = (takeId: string) => annotations().get(takeId);
    let trigger: HTMLButtonElement | undefined;
    let editor: NoteEditor | undefined;
    let resumed: { note: NoteDraft; taken: () => void } | undefined;
    function bindEditor(next: NoteEditor) {
      editor = next;
      return () => { if (editor === next) editor = undefined; };
    }
    const unsavedNote = () => dirty() ? editor?.read() : undefined;
    /** Open the editor with text from before the private screen closed. `taken` runs when the editor has it. */
    function resumeNote(note: NoteDraft, taken: () => void) {
      resumed = { note, taken };
      setDrawerOpen(true);
    }
    function takeResumedNote(use: (note: NoteDraft) => void) {
      const held = resumed;
      resumed = undefined;
      if (held) batch(() => { use(held.note); held.taken(); });
    }
    let seq = 0, draft = 0;
    let scan: Promise<void> | undefined;

    const annotatedCount = () => annotations().size;
    const summary = createSummary();
    function createSummary() {
      const [prepared, setPrepared] = createSignal<Extract<PackReply, { kind: "summary_export_prepared" }>>();
      const [receipt, setReceipt] = createSignal<Extract<PackReply, { kind: "summary_exported" }>>();
      const [preparing, setPreparing] = createSignal(false);
      const [confirming, setConfirming] = createSignal(false);
      const [consent, setConsent] = createSignal(false);
      const [warning, setWarning] = createSignal("");
      let generation = 0;
      let tokenIssued = false;
      let inFlight: Promise<PackReply | undefined> | undefined;
      const open = () => preparing() || !!prepared();
      const canStart = () => !!pack.SummaryExport && active() && !locked() && !toggling() && !saving() &&
        !dirty() && !confirming() && annotatedCount() > 0;
      const canConfirm = () => canStart() && !!prepared() && consent() === true;

      function invalidate(unverified = false) {
        const late = inFlight;
        const revoke = late || tokenIssued || prepared() || unverified;
        tokenIssued = false;
        inFlight = undefined;
        const id = ++generation;
        batch(() => {
          setPreparing(false);
          setPrepared(undefined);
          setConfirming(false);
          setConsent(false);
          setReceipt(undefined);
          setWarning("");
        });
        if (!revoke) return;
        // Cancellation must reach native even after Back, without waiting for a
        // scan or prepare. Fence both untargeted cancels ahead of the next token.
        const cancel = () => dispatch({ op: "cancel_summary_export", pack_id });
        async function drain() {
          const first = cancel();
          const reply = await late;
          const follow = late && (reply?.kind !== "rejected" || reply.code === "storage_error" || reply.code === "export_unavailable")
            ? cancel() : undefined;
          const [early, last] = await Promise.all([first, follow]);
          const result = last ?? early;
          if (id === generation && active() && !warning() && result &&
              !(result.kind === "summary_export_cancelled" && result.pack_id === pack_id) &&
              !(result.kind === "rejected" && result.code === "stale_export")) {
            setWarning("Could not verify cancellation. Check the exports folder before exporting again.");
          }
        }
        cancellationBarrier = Promise.all([cancellationBarrier, drain()]).then(() => undefined);
        return track(Promise.all([pending, cancellationBarrier]).then(() => undefined));
      }
      function cancel() {
        if (!confirming() && open()) return invalidate();
      }
      function check(value: boolean) {
        if (prepared() && !confirming()) setConsent(value === true);
      }
      async function fail(reply: PackReply, confirmingCopy: boolean) {
        const code = reply.kind === "rejected" ? reply.code : undefined;
        const ambiguous = !code || code === "storage_error" || code === "export_unavailable";
        invalidate(ambiguous);
        if (code === "pack_disabled" || code === "unknown_pack") return failed(reply, "This pack is unavailable.");
        if (code === "stale_export" || code === "nothing_to_export") {
          setWarning(code === "stale_export" ? "Notes changed. Review the latest notes before exporting again." :
            "No saved notes to export.");
          return refresh();
        }
        setWarning(confirmingCopy && ambiguous ? "A copy may already exist in the exports folder. Check there before exporting again." :
          code === "consent_required" ? "Review the notes and confirm consent before exporting." : "Could not verify the notes export.");
      }
      async function notesUnchanged(id: number) {
        const displayed = annotations();
        await load();
        if (id !== generation) return false;
        if (error() || !active()) {
          invalidate();
          return false;
        }
        if (displayed.size !== annotatedCount() || [...displayed].some(([key, value]) =>
          JSON.stringify(value) !== JSON.stringify(annotation(key)))) {
          invalidate();
          setWarning("Notes updated. Review and click Export notes again.");
          return false;
        }
        return true;
      }
      async function prepare(format: SummaryFormat = "json") {
        if (!canStart() || preparing() || prepared()?.format === format) return;
        invalidate();
        const id = generation;
        setPreparing(true);
        let barrier: Promise<void>;
        do {
          barrier = cancellationBarrier;
          await barrier;
          if (id !== generation || !await notesUnchanged(id)) return;
          if (id !== generation) return;
        } while (barrier !== cancellationBarrier);
        if (!canStart()) return invalidate();
        inFlight = step({ op: "prepare_summary_export", pack_id, format }, () => id === generation);
        const reply = await inFlight;
        if (!reply || id !== generation) return;
        inFlight = undefined;
        if (reply.kind !== "summary_export_prepared" || reply.pack_id !== pack_id || reply.format !== format ||
            !reply.clip_count || !reply.suggested_filename.trim() || !reply.export_location.trim()) return fail(reply, false);
        if (reply.clip_count !== annotatedCount()) {
          invalidate(true);
          setWarning("Notes changed. Review the latest notes before exporting again.");
          return refresh();
        }
        // Bracket native preparation: even a same-count edit between the
        // preflight read and token issuance requires a fresh review.
        tokenIssued = true;
        if (!await notesUnchanged(id) || id !== generation) return;
        tokenIssued = false;
        batch(() => { setPreparing(false); setPrepared(reply); });
      }
      async function confirm() {
        const plan = prepared();
        if (!plan || !canConfirm()) return;
        const id = generation;
        setConfirming(true);
        const reply = await step({ op: "confirm_summary_export", pack_id, export_token: plan.export_token,
          consent_confirmed: true }, () => id === generation);
        if (!reply || id !== generation) return;
        if (reply.kind !== "summary_exported" || reply.pack_id !== pack_id || reply.format !== plan.format ||
            reply.clip_count !== plan.clip_count || !reply.filename.trim() || reply.exported_bytes === "0") return fail(reply, true);
        batch(() => {
          setPrepared(undefined);
          setConfirming(false);
          setConsent(false);
          setReceipt(reply);
        });
      }
      return { prepared, preparing, confirming, consent, receipt, warning, open, canStart, canConfirm, check, prepare, confirm, cancel, invalidate };
    }

    function dismiss(restoreFocus = true) {
      setDrawerOpen(false);
      setDirty(false);
      setOutcome(undefined);
      if (restoreFocus) trigger?.focus();
      trigger = undefined;
    }
    /** Close the note, but ask first if it has text that is not saved. */
    function leaveNote() {
      if (dirty()) beforeLeavingNote(() => dismiss());
      else dismiss();
    }
    function toggleDrawer(button: HTMLButtonElement) {
      if (!active() || viewLocked()) return;
      if (drawerOpen()) return leaveNote();
      trigger = button;
      setDrawerOpen(true);
    }
    function purge() {
      seq++;
      batch(() => {
        summary.invalidate();
        setGrouped(false);
        dismiss(false);
        setInfo(undefined);
        setLoaded(false);
        setFilter(undefined);
        setAnnotations(new Map());
        setError("");
        setWriting(false);
        setLoading(false);
        setToggling(false);
      });
    }
    function failed(reply: PackReply, message: string) {
      if (reply.kind === "rejected" && (reply.code === "pack_disabled" || reply.code === "unknown_pack")) {
        const previous = info();
        purge();
        if (previous) setInfo({ ...previous, enabled: false });
      }
      setError(message);
    }
    function refresh(staleDraft?: number) {
      if (scan) return scan;
      if (!ready() || !info()?.enabled || toggling()) return;
      if (summary.open()) summary.invalidate();
      const task = load(staleDraft).finally(() => { if (scan === task) scan = undefined; });
      scan = task;
      return task;
    }
    async function load(staleDraft?: number) {
      const id = seq;
      setLoading(true);
      const reply = await step({ op: "list_annotations", pack_id });
      if (!reply || id !== seq) return;
      batch(() => {
        setLoading(false);
        if (reply.kind === "rejected" && reply.code === "busy") {
          return failed(reply, "Annotations are busy. Reopen private review to retry.");
        }
        if (reply.kind !== "annotations" || reply.pack_id !== pack_id ||
            !reply.annotations.every(a => a.pack_id === pack_id && pack.validData(a.data)) ||
            new Set(reply.annotations.map(a => a.take_id)).size !== reply.annotations.length) {
          // An open text must outlive a failed look at the saved notes.
          if (dirty()) return failed(reply, "Could not check the saved notes. Your text is still here. Try again.");
          setLoaded(false);
          setAnnotations(new Map());
          setFilter(undefined);
          dismiss(false);
          return failed(reply, "Could not load annotations. Reopen private review to retry.");
        }
        setAnnotations(new Map(reply.annotations.map(a => [a.take_id, a])));
        setLoaded(true);
        setError("");
        if (staleDraft === draft) setOutcome("stale");
      });
    }
    async function setEnabled(enabled: boolean) {
      const previous = info();
      if (!previous || locked() || summaryConfirming() || toggling() || enabled === previous.enabled) return;
      // Retain the current library until native storage confirms the change.
      if (!enabled) summary.invalidate();
      setToggling(true);
      const id = seq;
      const reply = await step({ op: "set_enabled", pack_id, enabled });
      if (!reply || id !== seq) return;
      setToggling(false);
      if (reply.kind !== "pack_updated" || reply.pack.pack_id !== pack_id || reply.pack.enabled !== enabled) {
        return failed(reply, "Could not confirm this change. Reopen private review to check.");
      }
      if (!enabled) purge();
      setInfo(reply.pack);
      if (enabled) await refresh();
    }
    async function write(takeId: string, payload: PackData | null, baseRevision: string) {
      if (!active() || noteLocked() || saving() || toggling() || review.selectedId() !== takeId) return;
      if (baseRevision !== (annotation(takeId)?.revision ?? "0")) {
        setOutcome("stale");
        return;
      }
      if (payload ? !pack.validPayload(payload) : !annotation(takeId)) return;
      summary.invalidate();
      const key = { pack_id, take_id: takeId, expected_revision: baseRevision };
      const id = seq, typed = draft;
      setWriting(true);
      setError("");
      setOutcome(undefined);
      const reply = await step(payload ? { op: "set_annotation", ...key, payload } : { op: "clear_annotation", ...key });
      if (!reply || id !== seq) return;
      if (reply.kind === "rejected" && reply.code === "stale_revision") {
        setWriting(false);
        return refresh(typed);
      }
      batch(() => {
        setWriting(false);
        const next = new Map(annotations());
        if (payload && reply.kind === "annotation_saved" && reply.annotation.pack_id === pack_id &&
            reply.annotation.take_id === takeId && pack.validData(reply.annotation.data)) {
          next.set(takeId, reply.annotation);
          if (typed === draft) setOutcome("saved");
        } else if (!payload && reply.kind === "annotation_cleared" && reply.pack_id === pack_id && reply.take_id === takeId) {
          next.delete(takeId);
          if (typed === draft) setOutcome("cleared");
        } else return failed(reply, "Could not confirm this change. Check your entry and try again.");
        if (typed === draft) setDirty(false);
        setAnnotations(next);
      });
    }
    function selectionChanged() {
      draft++;
      dismiss(false);
    }
    const viewLocked = () => locked() || summary.open();
    /** An unsaved trim does not lock an open note. Both can be waiting to be saved. */
    const noteLocked = () => busy() || summary.open();
    function changeGrouping(value: boolean) {
      if (active() && !viewLocked() && pack.groupTakes) setGrouped(value);
    }
    function changeFilter(value?: PackFilter) {
      if (active() && !viewLocked()) setFilter(value);
    }
    const matches = (takeId: string) => {
      const query = filter();
      return !query || pack.matches(annotation(takeId)?.data, query);
    };
    return { pack, info, setInfo, active, setEnabled, toggling, refresh, selectionChanged, purge, locked: viewLocked, noteLocked, dirty, setDirty,
      grouped, changeGrouping, summary, annotatedCount, annotation, filter, changeFilter, matches,
      drawerOpen, toggleDrawer, dismiss, leaveNote, bindEditor, unsavedNote, resumeNote, takeResumedNote, editor: () => editor, saving, write, outcome, error };
  }

  const slots = registry.map(createSlot);
  const active = () => slots.filter(slot => slot.active());
  async function describe() {
    // A retired prepare can still own the native permit. Drain its cancels
    // first, then give other transient contention two retries, not a poll loop.
    setDiscoveryBusy(false);
    for (const delay of [0, 50, 200]) {
      if (delay) await new Promise<void>(resolve => setTimeout(resolve, delay));
      let barrier: Promise<void>;
      do {
        if (!ready()) return;
        barrier = cancellationBarrier;
        await barrier;
      } while (barrier !== cancellationBarrier);
      const reply = await step({ op: "describe" });
      if (reply?.kind !== "rejected" || reply.code !== "busy" || !ready()) return reply;
    }
    setDiscoveryBusy(true);
  }
  async function syncAvailability() {
    if (!ready()) return close();
    const reply = await describe();
    if (!ready() || reply?.kind !== "packs") return;
    if (!reply.library_ready) return close();
    for (const slot of slots) {
      const next = reply.packs.find(p => p.pack_id === slot.pack.id);
      if (slot.info()?.enabled && !next?.enabled) slot.purge();
      slot.setInfo(next);
    }
    setAvailable(slots.some(slot => !!slot.info()));
    await Promise.all(slots.map(slot => slot.refresh()));
  }
  const summaryConfirming = () => slots.some(slot => slot.summary.confirming());
  const summaryOpen = () => active().some(slot => slot.summary.open());
  const editorOpen = () => summaryOpen() || active().some(slot => slot.drawerOpen());
  const filtering = () => active().some(slot => !!slot.filter());
  const matching = () => {
    const filters = active().filter(slot => slot.filter());
    return filters.length ? review.takes().filter(t => filters.every(slot => slot.matches(t.take_id))) : review.takes();
  };
  const grouping = () => active().find(slot => slot.grouped());
  const groups = () => {
    const slot = grouping();
    return slot?.pack.groupTakes?.(matching(), id => slot.annotation(id)?.data);
  };
  const clips = () => groups()?.flatMap(group => group.takes) ?? matching();
  const projected = () => filtering() || !!grouping();
  const noMatches = () => filtering() && !locked() && review.takes().length > 0 && !clips().length;
  let emptied = false;
  function reconcile() {
    // Choosing another clip would drop what is typed about this one.
    if (review.detailsDraft() || slots.some(slot => slot.dirty())) return;
    if (locked() || summaryConfirming() || (!filtering() && !emptied) || !review.takes().length) return;
    const matches = clips();
    if (!matches.length) {
      emptied = true;
      return review.clearSelection();
    }
    emptied = false;
    if (!matches.some(t => t.take_id === review.selectedId())) return review.selectTake(matches[0].take_id);
  }
  function neighbor(offset: number) {
    const items = clips();
    const index = items.findIndex(t => t.take_id === review.selectedId());
    return index < 0 ? undefined : items[index + offset];
  }
  function move(offset: number) {
    const take = neighbor(offset);
    return !!take && player.selectTake(take.take_id);
  }
  // The same filtered and grouped sequence drives the rail, manual transport and end-of-clip advance.
  const navigationDisabled = () => summaryConfirming() || (projected() ? locked() : review.navigationDisabled());
  const player: PrivateReviewController = {
    ...review,
    hasPrev: () => projected() ? !!neighbor(-1) : review.hasPrev(),
    hasNext: () => projected() ? !!neighbor(1) : review.hasNext(),
    selectTake: async id => { if (!navigationDisabled()) await review.selectTake(id); },
    prevTake: () => !navigationDisabled() && (projected() ? move(-1) : review.prevTake()),
    nextTake: () => !navigationDisabled() && (projected() ? move(1) : review.nextTake()),
    navigationDisabled,
    playbackEnded: () => review.playbackEnded(editorOpen(), player.nextTake),
  };
  const selectionChanged = () => slots.forEach(slot => slot.selectionChanged());
  function watch() {
    createEffect(on(review.availability, () => void syncAvailability()));
    createEffect(on(review.selectedId, selectionChanged, { defer: true }));
    createEffect(reconcile);
    onCleanup(close);
  }
  return { watch, askBeforeLeavingNote: (ask: typeof beforeLeavingNote) => { beforeLeavingNote = ask; }, syncAvailability, selectionChanged, close, available, unsupported, discoveryBusy, slots, active, locked, menuOpen, setMenuOpen,
    clips, groups, summaryOpen, summaryConfirming, noMatches, reconcile, player, editorOpen,
    clearFilters: () => batch(() => slots.forEach(slot => slot.changeFilter())) };
}
export type ReviewPacks = ReturnType<typeof createReviewPacks>;
export type PackSlot = ReviewPacks["slots"][number];
