import { batch, createEffect, createSignal, onCleanup, onMount, Show } from "solid-js";
import type { DelayPort } from "../../ipc/delayLoop";
import {
  chosenSaveRange,
  createSaveClient,
  observeSaveSource,
  keepAskingFrozenIntent,
  saveFrozenIntent,
  saveRange,
  saveText, saveFault,
  type SaveBasis,
  type SaveEvidence,
  type SaveSource,
  type SaveState,
  type SaveStep,
  type TrackedSaveRange,
} from "../../lib/delaySave";
import { createFilmPictures } from "../../lib/filmPictures";
import { saveOffLabel } from "../../lib/clipLibrary";
import { createHints } from "../../lib/hint";
import { createPressGuard } from "../../lib/onePress";
import type { PublicPlayback } from "../../lib/publicPlayback";
import { seconds, type Span } from "../../lib/saveSpan";
import type { RemoteSaveAction, RemoteSaveStatus } from "../../types/remote";

export const saveStepLive: SaveStep = async request => {
  const { invoke } = await import("../../logger");
  return invoke("save_step", { request });
};

// The intent belongs to the room, not to a decoder or a transient playback overlay.
export function createRoomSave(port: DelayPort, playing: () => boolean, step: SaveStep = saveStepLive,
  /** Live Delay has ended, so a clip that is not on the disk yet can never be made. */
  over = () => false,
  /** The TV shows the saved clips. A Save from a phone does not wait until they are closed. */
  aside = () => false, hints = createHints()) {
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
  let asides = 0;
  createEffect(() => { if (aside()) asides++; });
  const phoneSession = () => over() || aside() ? undefined : stops + asides;
  onMount(() => void saver.describe());
  onCleanup(saver.close);
  function miss(text: { message: string; hint: string }) {
    saveFault(text.message);
    clearTimeout(forget); setMissed(text);
    // The message has told about a clip that was saved as well.
    forget = setTimeout(() => { setMissed(undefined); if (state().kind === "saved") saver.dismiss(); }, 10_000);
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
        if (session() !== after.began) miss(ended === "unsure" ? saveText.unsureStopped : saveText.stopped);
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
      : keepAskingFrozenIntent(step, intent, currentBasis, { stopped: () => gone, session: phoneSession }))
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
    evidence: playbackPort.evidence,
    boundsOf: playbackPort.boundsOf,
    film: createFilmPictures(),
    /** The controls come up by themselves once, the first time Live Delay is steady. */
    intro: { done: false },
    hints,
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
    async press(player: Pick<PublicPlayback, "shield" | "mode" | "cursor">, shown?: Shown): Promise<boolean> {
      // After a refusal the next press always tries again.
      if (missed() || state().kind === "failed") guard.clear();
      if (guard.press()) return true;
      clearTimeout(forget); setMissed(undefined);
      if (state().kind === "failed") client.dismiss();
      const began = session();
      // After Live Delay has stopped, the press must not move on to what plays next.
      const wanted = () => !gone && began !== undefined && session() === began;
      if (wanted() && await triggerRoomSave(this, player, wanted, shown)) return true;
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

/** What stays on the screen while the next picture loads. By then the playback itself is already somewhere else. */
type Shown = { range?: TrackedSaveRange; evidence?: SaveEvidence };

/** A press of Save. It belongs to the picture and the part that are on the screen now. If the borders of the buffer
 * are not known yet, the clip waits for them, also when the person moves on meanwhile. False means nothing was saved. */
export function triggerRoomSave(
  room: Pick<RoomSave, "state" | "source" | "client" | "evidence" | "boundsOf"> & ChosenRange,
  player: Pick<PublicPlayback, "shield" | "mode" | "cursor">, wanted = () => true, shown?: Shown,
): boolean | Promise<boolean> {
  const mode = player.mode(), cursor = player.cursor(), part = room.chosen?.();
  if (room.state().kind === "hidden" || mode === "returning" || (mode === "live" && player.shield() && !part)) return false;
  const cached = shown?.range ?? currentSaveRange(room, player);
  if (cached) {
    void room.client.save(cached);
    return true;
  }
  const seen = shown?.evidence ?? room.evidence(), kind = part || mode !== "live" ? "look_back" as const : "live_delay" as const;
  if (!seen || (kind === "live_delay" && seen.mode !== kind)) return false;
  return room.boundsOf(seen.plan.range.axis, wanted).then(bounds => {
    if (!bounds || room.state().kind === "hidden") return false;
    const source = { ...seen, mode: kind, bounds };
    const range = part ? chosenSaveRange(source, part) : saveRange(source, cursor);
    if (range) void room.client.save(range);
    return !!range;
  });
}

/** Save in the plain bar. `span` is what it keeps: whole keyframe groups, so in Look-Back it can be a second more. */
export function SaveControl(props: { room: RoomSave; span?: Span; ready: boolean; press: () => void; remoteSave?: boolean }) {
  const { room } = props;
  const saving = () => room.state().kind === "saving" || room.state().kind === "retry";
  const problem = () => {
    const state = room.state();
    return state.kind === "hidden" ? state.problem : undefined;
  };
  return <Show when={room.state().kind !== "hidden"} fallback={
    <Show when={problem()}>{reason => <p class="lb-save-off" data-rf-save-off={reason()}>{saveOffLabel[reason()]}</p>}</Show>
  }>
    <div class="lb-save-slot" data-fr="lb-save">
      <button class="lb-save rf-num" data-range-save={props.remoteSave ? "" : undefined} aria-disabled={saving() || !props.ready} onClick={() => props.press()}>
        {saving() ? "Saving..." : props.span ? saveLabel(props.span) : "Save"}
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
  if (missed) {
    // "Nothing was saved" is only about that press.
    const [, why] = missed.message.match(/^Nothing was saved\. (.+)$/) ?? [];
    const other = state.kind === "saved" ? "One clip is saved, but the other one was not."
      : state.kind === "saving" || state.kind === "retry" ? "One press was not saved. Another clip is still being saved." : undefined;
    const text = why && other ? state.kind === "saved" ? `${other} ${why}` : other : missed.message;
    return { kind: "failed" as const, text, hint: text === missed.message ? missed.hint : text };
  }
  const text = receiptMessage(state, room.continuity());
  if (!text || !("source_id" in state)) return;
  const { kind } = state;
  if (kind === "saving" || kind === "retry") {
    return { kind, text: before ? `${endedText[before]}. The next ${before === "refused" ? "clip" : "one"} is still being saved.`
      : room.waiting() && kind === "saving" ? "Saving 2 clips..." : text };
  }
  if (kind === "failed") {
    return { kind, text: before === "saved" && state.message !== saveText.unconfirmed.message ? "One clip is saved, but the other one was not." : text };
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
