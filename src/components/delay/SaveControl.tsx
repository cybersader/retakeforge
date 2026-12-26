import { batch, createEffect, createSignal, onCleanup, onMount, Show } from "solid-js";
import type { DelayPort } from "../../ipc/delayLoop";
import {
  chosenSaveRange,
  createSaveClient,
  observeSaveSource,
  keepAskingFrozenIntent,
  saveFrozenIntent,
  saveRange,
  saveText,
  type SaveBasis,
  type SaveSource,
  type SaveState,
  type SaveStep,
  type TrackedSaveRange,
} from "../../lib/delaySave";
import { createFilmPictures } from "../../lib/filmPictures";
import { saveOffLabel } from "../../lib/clipLibrary";
import { createPressGuard } from "../../lib/onePress";
import type { PublicPlayback } from "../../lib/publicPlayback";
import { keptSpan, seconds, type Span } from "../../lib/saveSpan";
import type { RemoteSaveAction, RemoteSaveStatus } from "../../types/remote";

export const saveStepLive: SaveStep = async request => {
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke("save_step", { request });
};

// The intent belongs to the room, not to a decoder or a transient playback overlay.
export function createRoomSave(port: DelayPort, playing: () => boolean, step: SaveStep = saveStepLive,
  /** Live Delay has ended, so a clip that is not on the disk yet can never be made. */
  over = () => false) {
  const [state, setState] = createSignal<SaveState>({ kind: "hidden" });
  const [source, setSource] = createSignal<SaveSource>();
  const [continuity, setContinuity] = createSignal<string>();
  const [visible, setVisible] = createSignal(false);
  const [chosen, setChosen] = createSignal<Span>();
  const [remoteWatching, setRemoteWatching] = createSignal(false);
  const watching = () => visible() || remoteWatching();
  const guard = createPressGuard();
  let gone = false;
  const [missed, setMissed] = createSignal<{ message: string; hint: string }>();
  let forget: ReturnType<typeof setTimeout> | undefined;
  onCleanup(() => clearTimeout(forget));
  let active: SaveBasis | undefined;
  const currentBasis = () => (playing() ? active : undefined);
  let stops = 0;
  const session = () => over() ? undefined : stops;
  const saver = createSaveClient(step, setState, currentBasis, undefined, undefined, undefined, { session });
  // Whatever is still open then belongs to a session that is over, also if the next one starts at once.
  createEffect(() => { if (over()) { stops++; saver.retry(); } });
  onMount(() => void saver.describe());
  onCleanup(saver.close);
  function miss(text: { message: string; hint: string }) {
    clearTimeout(forget); setMissed(text);
    forget = setTimeout(() => setMissed(undefined), 10_000);
  }
  // One clip is written at a time. One Save of another moment may wait for it, with the part as it was when pressed.
  let running: TrackedSaveRange | undefined, refused = false;
  const [waiting, setWaiting] = createSignal<{ range: TrackedSaveRange; began: number | undefined }>();
  /** The worst that happened since Replay last had nothing to save, not counting what `state` says now. */
  const [before, setBefore] = createSignal<Ended>();
  const same = (a: TrackedSaveRange | undefined, b: TrackedSaveRange) => a?.start_ms === b.start_ms && a.end_ms === b.end_ms && a.source_id === b.source_id;
  async function save(range: TrackedSaveRange): Promise<void> {
    if (running) {
      if (same(running, range) || same(waiting()?.range, range)) return;
      if (waiting()) { refused = true; miss(saveText.waiting); } else setWaiting({ range, began: session() });
      return;
    }
    setBefore(undefined);
    for (let next: TrackedSaveRange | undefined = range; next;) {
      running = next;
      await saver.save(running);
      running = next = undefined;
      if (gone) return;
      const now = state(), after = waiting();
      const ended: Ended = now.kind === "saved" ? "saved" : now.kind === "failed" && now.message === saveText.unconfirmed.message ? "unsure" : "failed";
      batch(() => {
        // From here on another press can wait, so "two clips are still being saved" is no longer true.
        if (missed() === saveText.waiting) setMissed(undefined);
        const news = [before(), refused && "refused", after && ended].filter(e => !!e);
        setBefore(endings.find(e => news.includes(e)));
        refused = false;
        setWaiting(undefined);
        if (!after) return;
        if (session() !== after.began) miss(ended === "saved" ? saveText.nextStopped : ended === "unsure" ? saveText.unsureStopped : saveText.stopped);
        else if (now.kind === "hidden") miss(saveText.off);
        else next = after.range;
      });
    }
  }
  const client = { ...saver, save };
  // Here and not in the receipt, which is gone while the saved clips are open and would show old news after that.
  createEffect(() => {
    if (state().kind !== "saved" || missed()) return;
    // Bad news about the clip before it needs longer.
    const timeout = setTimeout(client.dismiss, (before() ?? "saved") === "saved" ? 3000 : 10_000);
    onCleanup(() => clearTimeout(timeout));
  });
  const playbackPort = observeSaveSource(port, watching, setSource, next => {
    if (next?.continuity !== active?.continuity || next?.session_id !== active?.session_id || next?.source_id !== active?.source_id) {
      setSource(undefined);
    }
    active = next;
    if (next) setContinuity(next.continuity ?? `${next.station_id}:${next.session_id}:${next.source_id}`);
  });
  onCleanup(() => { gone = true; });
  // A phone may send the same Save again. It joins the one that is still running, or gets its final answer.
  const asked = new Map<string, Promise<RemoteSaveStatus> | RemoteSaveStatus>();
  function runFrozenIntent(intent: RemoteSaveAction): Promise<RemoteSaveStatus> {
    const id = intent.operation_id;
    const known = asked.get(id);
    if (known && (known instanceof Promise || known.kind !== "unconfirmed")) return Promise.resolve(known);
    // After a run without a clear answer, only look for the clip. By now its times could mean other footage.
    const run = (known ? saveFrozenIntent(step, intent, () => undefined).then(now => now.kind === "saved" ? now : known)
      : keepAskingFrozenIntent(step, intent, currentBasis, { stopped: () => gone, session }))
      .then(status => { asked.set(id, status); return status; });
    asked.set(id, run);
    // As many as the station itself remembers. A phone stops asking long before that.
    if (asked.size > 64) asked.delete(asked.keys().next().value!);
    return run;
  }
  return {
    client,
    state,
    source,
    continuity,
    playbackPort,
    peekSource: playbackPort.peek,
    film: createFilmPictures(),
    /** The controls come up by themselves once, the first time Live Delay is steady. */
    intro: { done: false },
    /** Why the last press of Save saved nothing, if it never became a Save. It belongs to the room, because the panel can be rebuilt meanwhile. */
    missed,
    before,
    waiting,
    /** Any other button, key or click. The next press of Save then always counts. */
    otherInput: guard.clear,
    /** Call for a press that comes right after Save. True when it still belongs to that Save. */
    againSave: guard.press,
    /** The part that is being written right now. */
    writing: () => running,
    /** Every press ends with a message: from the Save it became, or from here. True when it became a Save. */
    async press(player: Pick<PublicPlayback, "shield" | "mode" | "cursor">): Promise<boolean> {
      // After a refusal the next press always tries again.
      if (missed() || state().kind === "failed") guard.clear();
      if (guard.press()) return true;
      clearTimeout(forget); setMissed(undefined); client.dismiss();
      const began = session();
      // After Live Delay has stopped, the press must not move on to what plays next.
      const asked = { shield: player.shield, cursor: player.cursor,
        mode: () => !gone && began !== undefined && session() === began ? player.mode() : "returning" as const };
      if (await pressSave(this, asked)) return true;
      if (gone) return false;
      const now = state(), off = now.kind === "hidden";
      miss(session() !== began ? saveText.stopped : off
        ? { message: now.problem ? saveOffLabel[now.problem] : saveText.off.message, hint: saveText.off.hint } : saveText.refused);
      return false;
    },
    chosen,
    choose: (span?: Span) => { setChosen(span); },
    saveFrozenIntent: runFrozenIntent,
    watch(value: boolean) {
      const appeared = value && !visible();
      setVisible(value);
      // The controls have just come up. Ask once now, so the first press does not wait for the next poll.
      if (appeared) void playbackPort.peek().then(now => { if (now && visible() && !source()) setSource(now); }, () => {});
      if (!value && !remoteWatching()) setSource(undefined);
    },
    watchRemote(value: boolean) {
      setRemoteWatching(value);
      if (!value && !visible()) setSource(undefined);
    },
  };
}
export type RoomSave = ReturnType<typeof createRoomSave>;

/** How a Save ended, from bad to good. `refused` is a press that found no free place. */
const endings = ["failed", "unsure", "refused", "saved"] as const;
type Ended = typeof endings[number];
const endedText: Record<Ended, string> = {
  saved: "One clip is saved", refused: "One press was not saved", unsure: "One clip could not be confirmed", failed: "One clip was not saved",
};

export function saveLabel(span: { start_ms: number; end_ms: number }) {
  const ms = span.end_ms - span.start_ms;
  return `Save ${Math.round(ms / 100) / 10}s`;
}

export function shouldWatchSave(hidden: boolean, player: Pick<PublicPlayback, "shield">, state: SaveState): boolean {
  return !hidden && !player.shield() && state.kind !== "hidden";
}

function saveRangeFromSource(
  source: SaveSource | undefined,
  player: Pick<PublicPlayback, "shield" | "mode" | "cursor">,
) {
  if (!source || player.shield() || player.mode() !== (source.mode === "live_delay" ? "live" : "replay")) return;
  return saveRange(source, player.cursor());
}

type ChosenRange = Partial<Pick<RoomSave, "chosen">>;

function rangeFor(source: SaveSource | undefined, room: ChosenRange, player: Pick<PublicPlayback, "shield" | "mode" | "cursor">) {
  const chosen = room.chosen?.();
  // A chosen range does not depend on the frame on screen, so a repeat or a seek cannot change it.
  if (chosen) return source && player.mode() === "replay" ? chosenSaveRange(source, chosen) : undefined;
  return saveRangeFromSource(source, player);
}

/** What Save sends if pressed now: the chosen range, or else the last 6 seconds. */
export function currentSaveRange(
  room: Pick<RoomSave, "source"> & ChosenRange,
  player: Pick<PublicPlayback, "shield" | "mode" | "cursor">,
) {
  return rangeFor(room.source(), room, player);
}

const blindSavePending = new WeakSet<object>();

export function triggerRoomSave(
  room: Pick<RoomSave, "state" | "source" | "client" | "peekSource"> & ChosenRange,
  player: Pick<PublicPlayback, "shield" | "mode" | "cursor">,
): boolean | Promise<boolean> {
  const kind = room.state().kind;
  if (kind === "hidden") return false;
  if (player.shield() && !room.chosen?.()) return false;
  const mode = player.mode();
  if (mode !== "live" && mode !== "replay") return false;
  const cached = currentSaveRange(room, player);
  if (cached) {
    void room.client.save(cached);
    return true;
  }
  if (blindSavePending.has(room)) return false;
  blindSavePending.add(room);
  return room.peekSource().then(peeked => {
    if (room.state().kind === "hidden") return false;
    const span = rangeFor(peeked, room, player);
    if (!span) return false;
    void room.client.save(span);
    return true;
  }).catch(() => false).finally(() => {
    blindSavePending.delete(room);
  });
}

const EARLY_STEP_MS = 50, EARLY_STEPS = 30;

/** A press of the Save button. The button can be on screen a moment before Replay knows the range, for
 * example while Look-Back is still opening. Keep the press until the range is known instead of losing it.
 * It never moves on to another picture than the one the person was looking at. False means nothing was saved. */
export async function pressSave(room: Parameters<typeof triggerRoomSave>[0], player: Pick<PublicPlayback, "shield" | "mode" | "cursor">,
  wait = (ms: number) => new Promise<void>(resolve => setTimeout(resolve, ms))): Promise<boolean> {
  const picture = () => { const mode = player.mode(); return mode === "entering" ? "replay" : mode; };
  const meant = picture();
  for (let step = 0; step < EARLY_STEPS && picture() === meant && meant !== "returning"; step++) {
    if (await triggerRoomSave(room, player)) return true;
    if (room.state().kind === "hidden") return false;
    await wait(EARLY_STEP_MS);
  }
  return false;
}

export function SaveControl(props: { room: RoomSave; player: PublicPlayback }) {
  const { room, player } = props;
  const range = () => currentSaveRange(room, player);
  // Whole keyframe groups are kept, so in Look-Back this can be a second more than was asked for.
  const kept = (span: Span) => {
    const bounds = room.source()?.bounds;
    return (bounds && keptSpan(bounds, span)) ?? span;
  };
  const saving = () => room.state().kind === "saving" || room.state().kind === "retry";
  const problem = () => {
    const state = room.state();
    return state.kind === "hidden" ? state.problem : undefined;
  };
  return <Show when={room.state().kind !== "hidden"} fallback={
    <Show when={problem()}>{reason => <p class="lb-save-off" data-rf-save-off={reason()}>{saveOffLabel[reason()]}</p>}</Show>
  }>
    <div class="lb-save-slot" data-fr="lb-save">
      <button class="lb-save rf-num" aria-disabled={saving() || !range()} onClick={() => void room.press(player)}>
        {saving() ? "Saving..." : range() ? saveLabel(kept(range()!)) : "Save"}
      </button>
    </div>
  </Show>;
}

export function receiptMessage(state: SaveState, activeKey?: string) {
  if (!("source_id" in state)) return;
  const previous = activeKey !== undefined && activeKey !== state.continuity && activeKey !== state.source_id;
  if (state.kind === "saving") return previous ? "Saving previous clip..." : "Saving clip...";
  if (state.kind === "saved") return previous ? "Saved previous clip" : `Saved clip, ${seconds(state.duration_ms)}s`;
  if (state.kind === "retry") return previous ? "Still checking the previous clip" : state.message;
  if (state.kind === "failed") return previous && state.message !== saveText.unconfirmed.message ? "Previous clip not saved" : state.message;
}

/** What the corner says about everything that was pressed lately. */
export function saveNews(room: Pick<RoomSave, "state" | "missed" | "before" | "waiting" | "continuity">) {
  const missed = room.missed(), state = room.state(), before = room.before();
  if (missed) return { kind: "failed" as const, text: missed.message };
  const text = receiptMessage(state, room.continuity());
  if (!text || !("source_id" in state)) return;
  const { kind } = state;
  if (kind === "saving" || kind === "retry") {
    return { kind, text: before ? `${endedText[before]}. The next ${before === "refused" ? "clip" : "one"} is still being saved.`
      : room.waiting() && kind === "saving" ? "Saving 2 clips..." : text };
  }
  if (kind === "failed") {
    return { kind, text: before === "saved" && state.message !== saveText.unconfirmed.message ? "One clip is saved, but the next one was not saved." : text };
  }
  return { kind, text: before && before !== "saved" ? `${text}. ${endedText[before]}.` : text };
}

// Keep receipts visible even after the playback dock tucks away.
export function SaveReceipt(props: { room: RoomSave }) {
  const { room } = props;
  createEffect(() => {
    if (room.state().kind !== "failed") return;
    // Bad news stays long enough to be read from across a room, and waits for someone to be there. Save works meanwhile.
    const timeout = setTimeout(room.client.dismiss, 10_000);
    onCleanup(() => clearTimeout(timeout));
  });
  const news = () => saveNews(room), kind = () => news()?.kind;
  return <Show when={news()}>
    <div class="rf-save-receipt rf-num" data-fr="rf-save-receipt">
      <Show when={kind() === "saving" || kind() === "retry"}>
        <svg class="rf-save-receipt-spin" viewBox="0 0 20 20" aria-hidden="true">
          <circle cx="10" cy="10" r="7" fill="none" stroke="var(--token-media-ring-track)" stroke-width="2.2" />
          <circle cx="10" cy="10" r="7" fill="none" stroke="var(--token-media-ring-fill)" stroke-width="2.2"
            stroke-linecap="round" stroke-dasharray="14 44" />
        </svg>
      </Show>
      <Show when={kind() === "saved"}>
        <svg width="14" height="14" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="2.4"
          stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
          <path d="M4.5 10.5l3.5 3.5 7.5-8" />
        </svg>
      </Show>
      <Show when={kind() === "failed"}>
        <span class="rf-save-receipt-dot rf-save-receipt-dot--failed" aria-hidden="true" />
      </Show>
      <span role="status">{news()?.text}</span>
    </div>
  </Show>;
}
