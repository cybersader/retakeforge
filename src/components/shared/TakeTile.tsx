import { Show } from "solid-js";
import type { TakeState } from "../../types/primitives";
import { TAKE_STATE } from "./takeState";
import { stateLabel } from "../../lib/takeStates";
import { StateMark } from "./StateMark";
import { Icon } from "./Icon";

/**
 * TakeTile — a single take as a thumbnail tile (number + state badge + duration,
 * status dot + markers below). Shared across Review (takes sidebar) and Cull
 * (take grid). Scaffold data shape; swap for the real Take type when wired.
 */
export interface TakeTileData {
  n: number;
  state: TakeState;
  dur: string;
  durMs?: number; // raw duration → relative duration-bar widths (Capture-Edit take rows)
  markers?: string;
  current?: boolean; // currently viewing (the now-playing / default-preview take)
  recording?: boolean; // THIS take is the one growing right now (id === project.recordingTakeId).
                       // Transient — separate from keep-status. Surfaced as a ● REC indicator.
  lastViewed?: boolean; // the '\' A/B swap target
  // stable entity ids so action handlers can target this take
  segmentId?: number;
  takeId?: number;
  /** The same Take for as long as it exists. Its number can be another one after Undo. */
  key?: string;
  // GOP seq range of this take (buffer_range) — for the filmstrip's keyframe thumbnails.
  firstSeq?: number;
  lastSeq?: number;
}

export function TakeTile(props: {
  take: TakeTileData;
  onClick?: (e: MouseEvent) => void;
  focused?: boolean;
  selected?: boolean;
}) {
  const st = () => TAKE_STATE[props.take.state];
  return (
    <div
      class={
        "relative shrink-0 cursor-pointer rounded-md border bg-surface-inset p-1.5 " +
        // selection = blue ring (UI), focus = subtle neutral ring (keyboard cursor),
        // active = orange border (data state) — three visually distinct signals.
        (props.selected ? "ring-2 ring-selection " : props.focused ? "ring-1 ring-text-secondary " : "") +
        (props.take.current
          ? "border-accent"
          : props.take.lastViewed
            ? "border-text-secondary/40"
            : "border-border hover:border-accent-border")
      }
      title={`${stateLabel(props.take.state)} · ${props.take.dur}`}
      onClick={(e) => props.onClick?.(e)}
    >
      <Show when={props.selected}>
        <span class="absolute -right-1.5 -top-1.5 z-10 flex h-4 w-4 items-center justify-center rounded-full bg-selection text-white">
          <Icon name="check" size={10} strokeWidth={3} />
        </span>
      </Show>
      <div class="relative flex aspect-video items-center justify-center rounded bg-black text-sm text-text-secondary">
        <Show when={props.take.current}><Icon name="play" size={18} /></Show>
        {/* Omit take numbers here; state and duration identify each tile. */}
        <span class={`absolute right-1 top-1 rounded px-1 text-[8px] font-bold ${st().badge}`}>
          {st().label}
        </span>
        <span class="absolute bottom-1 right-1 rounded bg-black/60 px-1 font-mono text-[9px] text-white">
          {props.take.dur}
        </span>
      </div>
      <div class="mt-1 flex items-center gap-1.5 px-0.5">
        <StateMark state={props.take.state} />
        <span class={"inline-flex items-center gap-1 text-[10px] " + (props.take.current ? "font-medium text-accent" : "text-text-secondary")}>
          <Show when={props.take.current} fallback={props.take.lastViewed ? "last \\" : ""}>
            <Icon name="play" size={9} /> viewing
          </Show>
        </span>
        <Show when={props.take.markers}>
          <span class="ml-auto text-[10px] text-text-secondary">{props.take.markers}</span>
        </Show>
      </div>
    </div>
  );
}
