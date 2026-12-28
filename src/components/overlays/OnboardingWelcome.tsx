/**
 * OnboardingWelcome: first-run welcome overlay.
 *
 * Shows OBS connection target and key shortcuts, dismissed via "Get Started".
 */

import { Show, type JSX } from "solid-js";
import { useAppState } from "../../context/AppStateProvider";
import { obsServer, obsWaiting } from "../../lib/obsAddress";

interface Props {
  onDismiss: () => void;
}

export function OnboardingWelcome(props: Props): JSX.Element {
  const app = useAppState();
  const server = () => obsServer(app.stats());
  function handleBackdropClick(e: MouseEvent) {
    if (e.target === e.currentTarget) {
      props.onDismiss();
    }
  }

  function copyRtmpUrl() {
    navigator.clipboard.writeText(server() ?? "").catch(() => {});
  }

  return (
    <div
      class="fixed inset-0 z-50 bg-black/60 flex items-center justify-center"
      onClick={handleBackdropClick}
    >
      <div class="bg-surface-raised border border-border rounded-xl shadow-2xl max-w-sm w-full mx-4 p-5 text-center">
        <h1 class="text-base font-semibold text-text-primary mb-1">
          Welcome to RetakeForge
        </h1>
        <p class="text-xs text-text-secondary mb-3">
          When you make a mistake, you can go back and record that part again while OBS keeps running.
        </p>

        {/* OBS connection info */}
        <div class="bg-surface-inset rounded-lg p-3 mb-3">
          <div class="text-[10px] text-text-secondary mb-1">Point OBS to:</div>
          <Show when={server()} fallback={<p class="text-xs text-text-primary">{obsWaiting(app.stats())}</p>}>
          <div class="flex items-center justify-center gap-2">
            <code class="text-sm font-mono text-accent">
              {server()}
            </code>
            <button
              class="px-1.5 py-0.5 text-[10px] rounded border border-border text-text-secondary hover:text-text-primary hover:bg-surface-raised transition-colors"
              onClick={copyRtmpUrl}
              title="Copy to clipboard"
            >
              Copy
            </button>
          </div>
          </Show>
        </div>

        {/* Shortcuts */}
        <div class="bg-surface-inset rounded-lg p-3 mb-3 text-left">
          <div class="text-[10px] text-text-secondary mb-1.5 text-center">Quick shortcuts:</div>
          <div class="space-y-1.5">
            <div class="flex items-center justify-between text-xs">
              <kbd class="px-2 py-0.5 bg-surface rounded border border-border text-text-primary font-mono text-[11px]">
                Ctrl+Shift+R
              </kbd>
              <span class="text-text-secondary">Rewind</span>
            </div>
            <div class="flex items-center justify-between text-xs">
              <kbd class="px-2 py-0.5 bg-surface rounded border border-border text-text-primary font-mono text-[11px]">
                Ctrl+Shift+M
              </kbd>
              <span class="text-text-secondary">Add Marker</span>
            </div>
          </div>
        </div>

        {/* Get Started button */}
        <button
          class="px-6 py-2 text-sm font-medium rounded-lg bg-accent text-accent-contrast hover:bg-accent-hover transition-colors"
          onClick={() => props.onDismiss()}
        >
          Get Started
        </button>
      </div>
    </div>
  );
}
