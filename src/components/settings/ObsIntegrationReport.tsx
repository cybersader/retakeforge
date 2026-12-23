import { For, Show, createSignal, onCleanup } from "solid-js";
import {
  ObsIntegrationController, obsIntegrationIpc,
  type EvidenceState, type IntegrationReport, type ObsIntegrationClient,
  type ReportField,
} from "../../ipc/obsIntegration";

const card = "rounded border border-border bg-surface-inset px-3 py-2.5";
const row = "flex min-w-0 flex-wrap items-baseline justify-between gap-x-3 gap-y-1 border-b border-border/40 py-1.5 last:border-0";
const label = "min-w-0 break-words text-xs text-text-primary";
const secondary = "text-[10px] leading-relaxed text-text-secondary";

function stateText(state: EvidenceState): string {
  switch (state) {
    case "observed": return "Observed";
    case "unsupported": return "Unsupported by this OBS request";
    case "timeout": return "Read timed out";
    case "disconnected": return "Connection lost during read";
    case "request-failed": return "Read failed";
    case "unrecognized": return "Response not recognized";
    case "not-attempted": return "Not attempted";
  }
}
function Field(props: { name: string; field: ReportField<string> }) {
  return <div class={row}><span class={secondary}>{props.name}</span><span class={label}>
    {props.field.state === "observed" ? (props.field.value === "" ? "Observed empty" : props.field.value) : stateText(props.field.state)}
  </span></div>;
}
function comparisonText(value: IntegrationReport["comparison"]): string {
  switch (value) {
    case "not-compared": return "Not compared with a previous check";
    case "context-changed": return "OBS profile or collection changed; previous assumptions do not carry over";
    case "indeterminate": return "Change could not be determined from incomplete evidence";
    case "changes-detected": return "Changes detected in observed evidence";
    case "no-change-detected": return "No configuration change detected";
  }
}
function statusText(status: string): string {
  switch (status) {
    case "busy": return "Another integration check is running. Try again after it finishes.";
    case "timeout": return "The integration check timed out. No current report is available.";
    case "stale": return "OBS context changed during the check. Run a new check.";
    case "authentication-required": return "OBS WebSocket needs a password or rejected the supplied password. Check the OBS connection password.";
    default: return "The integration check is unavailable. In a browser or demo, use the desktop app; otherwise check the OBS connection.";
  }
}

/** Manual, read-only inspection. The component creates no OBS call until the button is pressed. */
export function ObsIntegrationReport(props: { client?: ObsIntegrationClient }) {
  const [screen, setScreen] = createSignal({ loading: false, result: null } as {
    loading: boolean; result: Awaited<ReturnType<ObsIntegrationClient["inspect"]>> | null;
  });
  const controller = new ObsIntegrationController(props.client ?? obsIntegrationIpc, setScreen);
  onCleanup(() => controller.dispose());
  const report = () => screen().result?.status === "report" ? screen().result?.report : null;
  const checkedTime = () => {
    const time = report()?.collectedAt;
    if (!time) return "";
    const date = new Date(time);
    return Number.isNaN(date.getTime()) ? "Time not available" : date.toLocaleString();
  };
  return <section data-rf-name="obs-integration-report" class="mt-6" aria-label="OBS integration report">
    <div class="mb-2 flex flex-wrap items-center justify-between gap-3 border-b border-border pb-1">
      <h4 class="text-[10px] font-semibold uppercase tracking-wide text-text-secondary">OBS integration</h4>
      <button type="button" disabled={screen().loading} onClick={() => controller.refresh()}
        class="rounded border border-border px-2.5 py-1 text-xs text-text-secondary hover:border-accent-border hover:text-text-primary"
        aria-label="Check OBS integration">{screen().loading ? "Checking…" : "Check integration"}</button>
    </div>
    <div class={card} aria-busy={screen().loading}>
      <p class="text-xs leading-relaxed text-text-secondary">Inspect OBS sources and outputs without changing OBS. This does not configure a Capture Profile or start recording stems.</p>
      <div role="status" aria-live="polite" class="mt-2 text-xs text-text-primary">
        {screen().loading ? "Checking OBS integration…" : report()
          ? (report()!.status === "partial" ? "Partial observation. Some evidence is missing." : "Inspection complete. This is not ready to record stems.")
          : screen().result ? statusText(screen().result!.status) : "Not checked. Press Check integration to inspect OBS."}
      </div>
      <Show when={report()}>{(observed) => <>
        <p class={"mt-1 " + secondary}>Collected {checkedTime()}. {comparisonText(observed().comparison)}. Comparison is observational, not capture authorization.</p>
        <div class="mt-3 border-t border-border pt-2">
          <h5 class="text-xs font-medium text-text-primary">OBS context</h5>
          <Field name="Profile" field={observed().profile} />
          <Field name="Collection" field={observed().collection} />
          <div class={row}><span class={secondary}>OBS / WebSocket / RPC</span><span class={label}>
            {observed().version.state === "observed" && observed().version.value
              ? `${observed().version.value!.obs} / ${observed().version.value!.websocket} / ${observed().version.value!.rpc}`
              : stateText(observed().version.state)}
          </span></div>
        </div>
        <div class="mt-3 border-t border-border pt-2">
          <h5 class="text-xs font-medium text-text-primary">Sources</h5>
          <p class={secondary}>Suggested roles are guesses from source kinds. No source is confirmed or bound.</p>
          <Show when={observed().inputs.state === "observed" && observed().inputs.value !== null}
            fallback={<p class={secondary}>{stateText(observed().inputs.state)}</p>}>
            <Show when={observed().inputs.value!.length} fallback={<p class={secondary}>Observed empty source list.</p>}>
              <div class="max-h-64 overflow-auto rounded bg-surface px-2.5">
                <For each={observed().inputs.value!.slice(0, 64)}>{(input) => <div class={row}>
                  <div class="min-w-0"><div class={label}>{input.name}</div><div class={secondary}>{input.kind}, UUID {input.uuid}</div></div>
                  <div class={secondary}>Suggested role: {input.suggestedRole ?? "Unassigned"}
                    <br />Audio tracks: {input.audioTracks.state === "observed" ? (input.audioTracks.value?.join(", ") || "Observed none") : stateText(input.audioTracks.state)}
                    <br />Filters: {input.filters.state === "observed" ? `${input.filters.value?.length ?? 0} observed` : stateText(input.filters.state)}
                    <Show when={input.filters.state === "observed" && input.filters.value?.length}>
                      <ul><For each={input.filters.value!.slice(0, 256)}>{(filter) => <li>{filter.name}, {filter.kind}, {filter.enabled ? "enabled" : "disabled"}, UUID {stateText(filter.uuidState)}</li>}</For></ul>
                    </Show>
                  </div>
                </div>}</For>
              </div>
            </Show>
          </Show>
          <Show when={observed().truncation.inputs || observed().truncation.filters}>
            <p class="mt-1 text-xs text-warn">Source or filter inventory was truncated. This is not a complete comparison.</p>
          </Show>
        </div>
        <div class="mt-3 border-t border-border pt-2">
          <h5 class="text-xs font-medium text-text-primary">Outputs</h5>
          <Show when={observed().outputs.state === "observed" && observed().outputs.value !== null}
            fallback={<p class={secondary}>{stateText(observed().outputs.state)}</p>}>
            <Show when={observed().outputs.value!.length} fallback={<p class={secondary}>Observed empty output list.</p>}>
              <div class="max-h-40 overflow-auto rounded bg-surface px-2.5"><For each={observed().outputs.value!.slice(0, 32)}>{(output) => <div class={row}>
                <span class={label}>{output.name}, {output.kind}</span>
                <span class={secondary}>{output.active ? "Active" : "Inactive"}, status {stateText(output.statusState)}, settings {stateText(output.settingsState)}</span>
              </div>}</For></div>
            </Show>
          </Show>
          <Show when={observed().truncation.outputs}><p class="mt-1 text-xs text-warn">Output inventory was truncated.</p></Show>
        </div>
        <div class="mt-3 border-t border-border pt-2">
          <h5 class="text-xs font-medium text-text-primary">Adapters and draft</h5>
          <For each={observed().adapters.slice(0, 16)}>{(adapter) => <div class={row}>
            <span class={label}>{adapter.key}</span>
            <span class={secondary}>Presence: {stateText(adapter.presenceState)}, build: {stateText(adapter.buildState)}, capability: {stateText(adapter.capabilityState)}</span>
          </div>}</For>
          <p class={"mt-2 " + secondary}>Plugin support and lifecycle operations are unknown. This check sends no vendor requests. Draft source suggestions are unconfirmed; filter, audio-track, adapter, and filename intent remain unresolved. No qualified compatibility entry, Capture Profile, or recording permission is created.</p>
        </div>
      </>}</Show>
    </div>
  </section>;
}
