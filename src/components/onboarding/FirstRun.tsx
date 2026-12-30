import { createSignal, For, onMount, Show, type JSX } from "solid-js";
import { obsServer, obsWaiting } from "../../lib/obsAddress";
import { useStreamStats } from "../../lib/useStreamStats";
import { Icon } from "../shared/Icon";
import { BrandMark } from "../shared/BrandMark";

/**
 * FirstRun: first-launch welcome overlay, distinct from WorkspacePicker.
 * Three steps: pick appearance (QuickAppearance passed in so this component owns no
 * appearance logic), point OBS at RetakeForge (every copyable value has an inline copy
 * button), and start the first project. Dismissing sets a localStorage latch so it does
 * not auto-show again, while remaining accessible from the picker's "Setup guide" button.
 */

const DONE_KEY = "rf-first-run-done";
export const firstRunPending = () => {
  try { return localStorage.getItem(DONE_KEY) == null; } catch { return false; }
};
export const markFirstRunDone = () => {
  try { localStorage.setItem(DONE_KEY, "1"); } catch { /* private mode */ }
};

/** A monospace value with its copy button immediately adjacent (inline, per the DD). */
function CopyValue(props: { value: string }) {
  const [copied, setCopied] = createSignal(false);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(props.value);
      setCopied(true);
      setTimeout(() => setCopied(false), 1200);
    } catch { /* clipboard unavailable */ }
  };
  return (
    <span class="inline-flex items-center gap-1 rounded border border-border bg-surface-inset px-1.5 py-0.5 align-middle">
      <code class="font-mono text-[11px] text-text-primary">{props.value}</code>
      <button
        onClick={() => void copy()}
        title={copied() ? "Copied" : "Copy"}
        aria-label={"Copy " + props.value}
        class={"shrink-0 rounded p-0.5 " + (copied() ? "text-success" : "text-text-secondary hover:text-accent")}
      >
        <Icon name={copied() ? "check" : "copy"} size={11} />
      </button>
    </span>
  );
}

function Step(props: { n: number; title: string; children: JSX.Element }) {
  return (
    <section class="flex gap-3">
      <span class="grid h-6 w-6 shrink-0 place-items-center rounded-full bg-accent-soft text-xs font-semibold text-accent">
        {props.n}
      </span>
      <div class="min-w-0 flex-1">
        <h3 class="text-sm font-semibold text-text-primary">{props.title}</h3>
        <div class="mt-1 text-xs leading-relaxed text-text-secondary">{props.children}</div>
      </div>
    </section>
  );
}

export function FirstRun(props: {
  /** The picker's QuickAppearance, injected so the same seam serves both surfaces. */
  appearance: JSX.Element;
  onCreateProject: () => void;
  onDismiss: () => void;
}) {
  let createButton!: HTMLButtonElement;
  onMount(() => createButton.focus({ preventScroll: true }));
  // The port can change while this window is open.
  const stats = useStreamStats(1500);
  const finish = (andCreate: boolean) => {
    markFirstRunDone();
    if (andCreate) props.onCreateProject();
    else props.onDismiss();
  };
  const ENCODER: Array<{ label: string; value: string }> = [
    { label: "Keyframe interval", value: "1" },
    { label: "B-frames", value: "0" },
  ];
  return (
    <div class="fixed inset-0 z-50 grid place-items-center bg-black/60 p-4" data-rf-name="First-run welcome">
      <div class="flex max-h-full w-full max-w-xl flex-col overflow-y-auto rounded-xl border border-border bg-surface-raised p-5 shadow-xl">
        <div class="mb-1 flex items-center gap-2">
          <BrandMark size={22} class="text-accent" />
          <h2 class="text-base font-semibold text-text-primary">Welcome to RetakeForge</h2>
          <div class="flex-1" />
          <button onClick={() => finish(false)} title="Close" aria-label="Close" class="grid h-8 w-8 place-items-center rounded text-text-secondary hover:bg-surface-inset hover:text-text-primary">
            <Icon name="x" size={14} />
          </button>
        </div>
        <p class="mb-4 text-xs text-text-secondary">
          Edit while you record · keep the good takes, retry the bad ones, export one clean file.
        </p>

        <div class="flex flex-col gap-4">
          <Step n={1} title="Pick how it looks">
            <div class="mt-1.5">{props.appearance}</div>
          </Step>

          <Step n={2} title="Point OBS at RetakeForge">
            <p>
              In OBS · Settings · Stream: Service <b class="text-text-primary">Custom</b>, then
            </p>
            <div class="mt-1.5 flex flex-col gap-1">
              <div class="flex items-center gap-2">
                <span class="w-20 shrink-0">Server</span>
                <Show when={obsServer(stats())} fallback={<span role="status" class="text-text-primary">{obsWaiting(stats())}</span>}>
                  {(server) => <CopyValue value={server()} />}
                </Show>
              </div>
              <div class="flex items-center gap-2">
                <span class="w-20 shrink-0">Stream key</span> <CopyValue value="retake" />
              </div>
            </div>
          </Step>

          <Step n={3} title="Set the encoder for clean cuts">
            <p>
              In OBS · Settings · Output (Advanced mode). These control how precisely RetakeForge
              can cut between takes:
            </p>
            <div class="mt-1.5 flex flex-col gap-1">
              <For each={ENCODER}>
                {(e) => (
                  <div class="flex items-center gap-2">
                    <span class="w-32 shrink-0">{e.label}</span> <CopyValue value={e.value} />
                  </div>
                )}
              </For>
              <p class="mt-0.5 opacity-70">
                x264 users: add <CopyValue value="bframes=0" /> to the x264 options field.
              </p>
            </div>
          </Step>

          <Step n={4} title="Create a project and hit Start Streaming in OBS">
            <p>
              A project holds your segments and takes. Once OBS streams, press
              <b class="text-text-primary"> Start Recording</b> in RetakeForge and capture begins.
            </p>
          </Step>
        </div>

        <div class="mt-5 flex items-center justify-between gap-2 border-t border-border pt-3">
          <button onClick={() => finish(false)} class="rounded px-2 py-1 text-xs text-text-secondary hover:text-text-primary">
            Skip for now
          </button>
          <button
            ref={createButton}
            onClick={() => finish(true)}
            class="rounded bg-accent px-3 py-1.5 text-xs font-medium text-accent-contrast hover:bg-accent/90"
          >
            Create my first project
          </button>
        </div>
      </div>
    </div>
  );
}
