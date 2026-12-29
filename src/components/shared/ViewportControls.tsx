import { createSignal, createEffect, onCleanup, For, Show, type JSX } from "solid-js";
import { Icon } from "./Icon";

/**
 * ViewportControls renders the shared viewport options popover across modes that display
 * a viewport (Capture-Edit, Review, Compare, Export-Prep).
 *
 * A single trigger at the viewport's top-right opens controls for Size, Force-aspect,
 * Stats, Manual-resize, Force-2-col, and Fullscreen. The popover drops below the viewport
 * rather than over it so changes remain visible live.
 *
 * Controlled component: owns only open/close state and emits `onChange` to the host.
 * `show` lets each mode hide rows that do not apply (for example, Review hides layout rows).
 */

export interface ViewportControlsValue {
  size: "s" | "m" | "l";
  forceAspect: "auto" | "16-9" | "9-16" | "1-1";
  statsOverlay: boolean;
  force2Col: boolean;
}

export interface ViewportControlsShow {
  size?: boolean;
  aspect?: boolean;
  stats?: boolean;
  manualResize?: boolean;
  force2Col?: boolean;
  fullscreen?: boolean;
}

export interface ViewportControlsProps {
  value: ViewportControlsValue;
  onChange: <K extends keyof ViewportControlsValue>(
    key: K,
    val: ViewportControlsValue[K],
  ) => void;
  /** Ephemeral: enter manual column-resize mode (host shows the drag divider). */
  onManualResize?: () => void;
  /** Action: toggle viewport fullscreen. */
  onFullscreen?: () => void;
  /** Which scope the force-2-col write lands in (shown as a hint). */
  force2ColScope?: "global" | "workspace" | "project";
  /** Per-mode row visibility. Omitted rows default to shown. */
  show?: ViewportControlsShow;
  /** Uncontrolled initial open state (defaults closed). */
  initialOpen?: boolean;
}

const SIZES = [
  { v: "s", label: "S" },
  { v: "m", label: "M" },
  { v: "l", label: "L" },
] as const;

const ASPECTS = [
  { v: "auto", label: "Auto", title: "Follow input video aspect" },
  { v: "16-9", label: "16:9", title: "Force 16:9" },
  { v: "9-16", label: "9:16", title: "Force 9:16 (portrait)" },
  { v: "1-1", label: "1:1", title: "Force square" },
] as const;

/** Segmented on/off button group. Classes are static literals (Tailwind needs that). */
function Seg<T extends string>(props: {
  options: ReadonlyArray<{ v: T; label: string; title?: string }>;
  value: T;
  onPick: (v: T) => void;
}) {
  return (
    <span class="inline-flex flex-wrap justify-end gap-px rounded bg-surface-inset p-0.5">
      <For each={props.options}>
        {(o) => (
          <button
            type="button"
            title={o.title}
            onClick={() => props.onPick(o.v)}
            class={
              "rounded-[3px] px-2 py-0.5 text-xs font-medium transition-colors " +
              (props.value === o.v
                ? "bg-accent text-accent-contrast"
                : "text-text-secondary hover:text-text-primary")
            }
          >
            {o.label}
          </button>
        )}
      </For>
    </span>
  );
}

/** Check-pill toggle: ✓ <on-label> when on, dim <off-label> when off. */
function CheckToggle(props: {
  on: boolean;
  onLabel: string;
  offLabel: string;
  onToggle: () => void;
}) {
  return (
    <span
      class={
        "inline-flex items-center gap-1.5 rounded px-2 py-0.5 text-xs " +
        (props.on ? "text-accent" : "text-text-secondary")
      }
    >
      <span class="inline-flex w-3 items-center justify-center">
        <Show when={props.on}>
          <Icon name="check" size={11} />
        </Show>
      </span>
      {props.on ? props.onLabel : props.offLabel}
    </span>
  );
}

function Row(props: {
  label: JSX.Element;
  children: JSX.Element;
  onClick?: () => void;
  title?: string;
}) {
  return (
    <div
      class={
        "flex items-center justify-between rounded px-1.5 py-1 " +
        (props.onClick ? "cursor-pointer hover:bg-surface-inset" : "")
      }
      onClick={props.onClick}
      title={props.title}
    >
      <span class="text-[10px] font-semibold uppercase tracking-wide text-text-secondary">
        {props.label}
      </span>
      {props.children}
    </div>
  );
}

export function ViewportControls(props: ViewportControlsProps) {
  const [open, setOpen] = createSignal(props.initialOpen ?? false);
  const show = () => props.show ?? {};
  const vis = (k: keyof ViewportControlsShow) => show()[k] !== false;
  let root: HTMLDivElement | undefined;

  const close = () => setOpen(false);
  const toggle = () => setOpen((o) => !o);

  const onDocClick = (e: MouseEvent) => {
    if (root && !root.contains(e.target as Node)) close();
  };
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape") close();
  };
  // Close on outside-click / Escape — listeners bound only while open.
  createEffect(() => {
    if (!open()) return;
    document.addEventListener("mousedown", onDocClick);
    document.addEventListener("keydown", onKey);
    onCleanup(() => {
      document.removeEventListener("mousedown", onDocClick);
      document.removeEventListener("keydown", onKey);
    });
  });

  // Root is a full-zone overlay (absolute inset-0) so the button + popover
  // right-align to the host's viewport container (which MUST be position:relative)
  // and the popover's max-width resolves against the zone — it can never overflow
  // off-screen at narrow widths. pointer-events-none lets clicks reach the video;
  // the button/popover re-enable pointer events on themselves.
  return (
    <div ref={root} class="pointer-events-none absolute inset-0 z-20">
      {/* Direct fullscreen trigger beside the menu button for one-click theater toggle;
          the popover also retains the entry for discoverability and the F keycap. */}
      <Show when={vis("fullscreen") && props.onFullscreen}>
        <button
          type="button"
          title="Fullscreen (F)"
          aria-label="Fullscreen"
          onClick={() => props.onFullscreen?.()}
          class="pointer-events-auto absolute right-10 top-1.5 flex h-6 w-6 items-center justify-center rounded bg-black/55 text-white backdrop-blur-sm transition-colors hover:bg-accent hover:text-accent-contrast"
        >
          <Icon name="maximize" size={13} />
        </button>
      </Show>
      <button
        type="button"
        title="Viewport options"
        aria-label="Viewport options"
        aria-haspopup="menu"
        aria-expanded={open()}
        onClick={toggle}
        class={
          "pointer-events-auto absolute right-1.5 top-1.5 flex h-6 w-6 items-center justify-center rounded text-white backdrop-blur-sm transition-colors " +
          (open() ? "bg-accent text-accent-contrast" : "bg-black/55 hover:bg-accent hover:text-accent-contrast")
        }
      >
        <Icon name="more" size={14} />
      </button>

      <Show when={open()}>
        <div
          role="menu"
          class="pointer-events-auto absolute right-1.5 top-10 w-60 max-w-[calc(100%-0.75rem)] rounded-lg border border-border bg-surface-overlay p-1.5 shadow-xl"
        >
          {/* tail pointing up at the ⋯ trigger */}
          <span class="absolute -top-1.5 right-2 h-3 w-3 rotate-45 border-l border-t border-border bg-surface-overlay" />

          <Show when={vis("size")}>
            <Row label="Size">
              <Seg
                options={SIZES}
                value={props.value.size}
                onPick={(v) => props.onChange("size", v)}
              />
            </Row>
          </Show>

          <Show when={vis("aspect")}>
            <Row label="Force aspect">
              <Seg
                options={ASPECTS}
                value={props.value.forceAspect}
                onPick={(v) => props.onChange("forceAspect", v)}
              />
            </Row>
          </Show>

          <Show when={vis("stats")}>
            <Row
              label="Stats overlay"
              onClick={() => props.onChange("statsOverlay", !props.value.statsOverlay)}
            >
              <CheckToggle
                on={props.value.statsOverlay}
                onLabel="shown"
                offLabel="off"
                onToggle={() => props.onChange("statsOverlay", !props.value.statsOverlay)}
              />
            </Row>
          </Show>

          <Show when={vis("manualResize") && props.onManualResize}>
            <Row
              label="Manual resize"
              title="Show a drag divider to fine-tune the viewport column width"
              onClick={() => {
                props.onManualResize?.();
                close();
              }}
            >
              <CheckToggle on={false} onLabel="on" offLabel="off" onToggle={() => {}} />
            </Row>
          </Show>

          <Show when={vis("force2Col")}>
            <div class="my-1 h-px bg-border" />
            <Row
              label={
                <>
                  Force 2-col
                  <br />
                  <span class="text-[8px] font-normal normal-case tracking-normal text-text-secondary">
                    {props.force2ColScope ?? "project"} scope
                  </span>
                </>
              }
              title="Keep 2-column layout even on narrow windows (overrides responsive collapse)"
              onClick={() => props.onChange("force2Col", !props.value.force2Col)}
            >
              <CheckToggle
                on={props.value.force2Col}
                onLabel="on"
                offLabel="off"
                onToggle={() => props.onChange("force2Col", !props.value.force2Col)}
              />
            </Row>
          </Show>

          <Show when={vis("fullscreen") && props.onFullscreen}>
            <div class="my-1 h-px bg-border" />
            <button
              type="button"
              title="Toggle fullscreen (F)"
              onClick={() => {
                props.onFullscreen?.();
                close();
              }}
              class="flex w-full items-center gap-2 rounded px-1.5 py-1 text-sm text-text-primary hover:bg-surface-inset"
            >
              <Icon name="maximize" size={13} /> Fullscreen
              <span class="ml-auto rounded bg-surface-inset px-1.5 text-[10px] text-text-secondary">
                F
              </span>
            </button>
          </Show>
        </div>
      </Show>
    </div>
  );
}
