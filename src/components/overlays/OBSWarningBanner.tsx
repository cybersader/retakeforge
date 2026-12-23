/**
 * OBSWarningBanner: dismissible warning banner for suboptimal OBS encoder settings.
 *
 * Shows below the chrome bar when OBS settings may cause issues, toggled via
 * showOBSWarning in AppStateProvider.
 */

import { createSignal, Show } from "solid-js";
import type { JSX } from "solid-js";
import { useAppState } from "../../context/AppStateProvider";
import { keyframeIntervalAdvice } from "../../lib/keyframeAdvice";

export function OBSWarningBanner(): JSX.Element {
  const app = useAppState();
  const [dismissed, setDismissed] = createSignal(false);
  const [showGuide, setShowGuide] = createSignal(false);

  // Only show when we can actually detect bad settings. This was hard-coded off because there was
  // no detection and a false positive is worse than no warning. There is detection now: the
  // capture pipeline MEASURES the last completed GOP, so a long keyframe interval is observed
  // rather than guessed. An absent measurement stays unknown and shows nothing.
  const visible = () => !!keyframeIntervalAdvice(app.stats()) && !dismissed();

  return (
    <Show when={visible()}>
      <div class="border-b border-amber-500/30 text-xs shrink-0">
        <div class="flex items-center gap-2 px-3 py-1.5 bg-amber-500/15">
          <span class="text-amber-500 shrink-0">⚠</span>
          <span class="text-text-primary flex-1">
            OBS encoder settings may need adjustment
          </span>
          <button
            class="px-2 py-0.5 text-[10px] font-medium rounded bg-amber-500/20 text-amber-600 hover:bg-amber-500/30 transition-colors shrink-0"
            onClick={() => setShowGuide(!showGuide())}
          >
            {showGuide() ? "Hide Guide" : "How to Fix"}
          </button>
          <button
            class="px-1.5 py-0.5 text-[10px] font-medium rounded text-text-secondary hover:text-text-primary hover:bg-surface-inset transition-colors shrink-0"
            onClick={() => setDismissed(true)}
          >
            Dismiss
          </button>
        </div>
        <Show when={showGuide()}>
          <div class="px-3 py-2 bg-amber-500/5 text-[11px] text-text-secondary space-y-1">
            <p class="font-medium text-text-primary">In OBS: Settings → Output → Advanced</p>
            <p>1. Set <strong>Keyframe Interval</strong> to <code class="px-1 bg-surface rounded">1</code> second</p>
            <p>2. Set <strong>B-frames</strong> to <code class="px-1 bg-surface rounded">0</code></p>
            <p class="text-[10px] text-text-secondary mt-1">Without these, pause may lose extra footage and exports may have glitches at edit points.</p>
          </div>
        </Show>
      </div>
    </Show>
  );
}
