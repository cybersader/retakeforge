import { createSignal, For, Show } from "solid-js";
import type { TvClipsPort, TvClipsReply } from "../../ipc/tvClips";

export const tvClipsLabel = "Show saved clips when a TV is the only screen";
export const tvClipsClosed = "Saved clips are closed because a TV is the only screen, and everyone in the room can see it.";
const choices = [[false, "Off, the clips stay closed"], [true, "On, the whole room can see them"]] as const;

export function createTvClips(port: TvClipsPort | undefined, changed: () => void) {
  const [reply, setReply] = createSignal<TvClipsReply>();
  const [failed, setFailed] = createSignal(false);
  /** Names the newest question. An answer to an older one is ignored. */
  let asked = 0;
  async function ask(question: (port: TvClipsPort) => Promise<TvClipsReply>, change: boolean) {
    if (!port) return;
    const id = ++asked;
    const answer = await question(port).catch(() => undefined);
    if (id !== asked) return;
    if (answer) setReply(answer);
    if (change) {
      setFailed(!answer?.saved);
      changed();
    }
  }
  return {
    available: () => !!port,
    allowed: () => reply()?.allowed ?? false,
    onlyTv: () => reply()?.only_tv ?? false,
    failed,
    read: () => ask(p => p.read(), false),
    set: (allowed: boolean) => ask(p => p.set(allowed), true),
  };
}

export function TvClipsRows(props: { setting: ReturnType<typeof createTvClips> }) {
  return <section role="group" aria-label={tvClipsLabel} data-rf-tv-clips="true">
    <h3>{tvClipsLabel}</h3>
    <For each={choices}>{([value, label]) =>
      <button type="button" aria-pressed={props.setting.allowed() === value} data-rf-tv-clips-choice={value ? "on" : "off"}
        onClick={() => void props.setting.set(value)}>
        {label}<span aria-hidden="true">{props.setting.allowed() === value ? "✓" : ""}</span>
      </button>}
    </For>
    <Show when={props.setting.failed()}>
      <p role="alert" ref={el => queueMicrotask(() => el.scrollIntoView?.({ block: "nearest" }))} class="text-sm text-media-text-secondary">This choice could not be saved on this computer. Please try again.</p>
    </Show>
  </section>;
}

/** Stands where "Review saved clips" would be. It names no clip and no number of clips. */
export function TvClipsNote(props: { open: () => void }) {
  return <div class="grid justify-items-center gap-3" data-rf-tv-clips-note="true">
    <p class="max-w-prose text-base text-media-text-secondary">{tvClipsClosed} You can allow them in the settings.</p>
    <button type="button" class="rf-cap-btn rf-cap-btn--quiet" data-rf-tv-clips-open="true" onClick={() => props.open()}>
      Open this setting
    </button>
  </div>;
}
