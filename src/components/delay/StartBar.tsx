import { Show, type JSX } from "solid-js";
import type { Hints } from "../../lib/hint";
import { MIN_PLAY_MS, wholeSeconds } from "../../types/delayLoop";

export const seconds = (ms: number) => { const n = wholeSeconds(ms); return n === 1 ? "1 second" : `${n} seconds`; };
/** Someone who has not pressed by then hears that it starts by itself. */
const LAST_SECONDS_MS = 5000;

/** The start of Live Delay: one row at the bottom, over the picture of the camera or over nothing. */
export function StartBar(props: {
  held: boolean;
  /** One sentence for a dark screen: why there is no picture. */
  why: string;
  canStart: boolean;
  start: (event: MouseEvent) => void;
  /** How late it was last, if that is known. */
  last: number | undefined;
  same: (event: MouseEvent) => void;
  /** The time since the held moment. Undefined while there is none, because no video arrives. */
  waited: number | undefined;
  /** It starts by itself after this time. */
  latest: number;
  /** That time was chosen with "Same as before". */
  sameTime: boolean;
  waiting: string;
  /** What the button is for, as long as somebody may not know it. */
  hints: Hints;
  arriving: boolean;
  /** Play was pressed before there was enough video. */
  pressed: boolean;
  play: (event: MouseEvent) => void;
  stop: (event: MouseEvent) => void;
  camera: JSX.Element;
  notes: JSX.Element;
}) {
  const delay = () => Math.min(props.latest, Math.max(MIN_PLAY_MS, props.waited ?? 0));
  const message = () => {
    const waited = props.waited, left = props.latest - (waited ?? 0);
    if (waited === undefined) return props.waiting;
    if (props.pressed) return "Starts in a moment";
    if (props.sameTime) return `Starts by itself at ${seconds(props.latest)}`;
    return left <= LAST_SECONDS_MS ? `Starts by itself in ${seconds(Math.ceil(Math.max(left, 1) / 1000) * 1000)}` : undefined;
  };
  const play = props.hints.during(() => props.held && props.arriving && !message() ? "play" : undefined);
  const prompt = "Press when you are ready to watch";
  const note = () => message() ?? (play() ? prompt : "");
  return <div class="rf-start" data-fr="rf-capture-slate" data-rf-start={props.held ? "held" : "live"} data-rf-holding={props.held ? "true" : undefined}
    data-rf-elapsed={props.held ? Math.round(props.waited ?? 0) : undefined}>
    <Show when={props.why}><p class="rf-start-why" data-rf-why="true">{props.why}</p></Show>
    <div class="rf-start-foot">
      <div class="rf-start-notes">{props.notes}</div>
      <div class="rf-start-bar" data-rf-row="true">
        <Show when={props.held} fallback={<>
          <button type="button" class="rf-cap-btn rf-cap-btn--emphasis" data-rf-start-delay="true" data-rf-first="true"
            disabled={!props.canStart} onClick={props.start}>Start the delay</button>
          <Show when={props.last}>{last =>
            <button type="button" class="rf-cap-btn rf-start-quiet rf-num" data-rf-same="true" disabled={!props.canStart}
              onClick={props.same}>Same as before, {seconds(last())} late</button>}
          </Show>
        </>}>
          <button type="button" class="rf-cap-btn rf-cap-btn--emphasis rf-num" data-rf-play-now="true" data-rf-first="true"
            aria-disabled={props.pressed || props.waited === undefined} data-rf-no-moment={props.waited === undefined ? "true" : undefined}
            onClick={props.play}>{props.waited === undefined ? "Play from here" : `Play from here, ${seconds(delay())} late`}</button>
          <button type="button" class="rf-cap-btn rf-start-quiet" data-rf-hold-stop="true" data-rf-stop="true" onClick={props.stop}>Stop</button>
        </Show>
        <div class="rf-start-end" data-rf-start-end="true">
          <Show when={props.held} fallback={props.camera}><span class="rf-start-note rf-num" role="status" data-rf-hold-note="true" data-prompt={prompt} data-empty={note() ? undefined : "true"}>{note()}</span></Show>
        </div>
      </div>
    </div>
  </div>;
}
