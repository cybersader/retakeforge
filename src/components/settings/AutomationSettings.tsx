import { For, Show, createSignal, onMount, type Accessor, type JSX } from "solid-js";
import { countLabel } from "../../lib/countLabel";
import {
  obsAutomationIpc,
  type AutomationOutcome,
  type MonitorFollowBindingInput,
  type MonitorFollowSetupState,
  type MonitorSceneCreationPreview,
  type MonitorSceneCreationRequest,
  type MonitorSceneCreationResult,
  type ObsAutomationAction,
  type ObsAutomationClient,
  type ObsAutomationProbe,
} from "../../ipc/obsAutomation";
import { monitorFollowView, useMonitorFollow } from "../../context/MonitorFollowProvider";
import { useObsControl } from "../../context/ObsControlProvider";
import {
  assignSceneSlot,
  resolveSceneSlot,
  sceneSlotConfig,
  setSceneSlotMode,
  SCENE_SLOT_COUNT,
} from "../../lib/sceneSlots";
import { effectiveKeys } from "../../lib/keymap";
import { globalComboFor } from "../../lib/globalKeymap";
import { fmtKeys } from "../../lib/commands";
import { ObsIntegrationReport } from "./ObsIntegrationReport";
import type { ObsIntegrationClient } from "../../ipc/obsIntegration";

/**
 * AutomationSettings renders Settings > Automation.
 *
 * Covers read-only OBS diagnostics, explicit Advanced Scene Switcher test actions,
 * and runtime monitor-follow settings.
 *
 * Plugin presence detection: the backend sends an intentionally invalid vendor request
 * and checks the rejection comment. "No vendor was found" means the plugin is absent;
 * "No request was found" means obs-websocket recognizes the vendor. No macro runs either
 * way, and unrecognized responses classify as `unknown`.
 *
 * Honesty rules inherited from the backend:
 *   - `installed` means obs-websocket recognizes the vendor, not that a particular macro exists.
 *   - An accepted action is not a completed action: the vendor API answers success even for a
 *     missing macro, so accepted outcomes state that directly.
 *   - Nothing OBS did not report is displayed; an unreachable probe shows the failure without
 *     placeholder version numbers.
 *   - `not-installed` is drawn neutrally rather than as an error.
 *
 * Visual contract: every section uses the same uppercase rule-underlined heading and single
 * card shape so reachable and unreachable states read consistently as status panels. Status
 * tone lives only in the small indicator light, not red card borders or backgrounds.
 *   - `bg-surface-inset` is a card holding a section of reported state.
 *   - `bg-surface` is an inner slot for a single readout or control.
 * Lists use hairline rows rather than stacked boxes, and the check timestamp sits once beside
 * Refresh for the whole page.
 *
 * Persistence: `ForgeSettings` owns the shared `AppSettings` snapshot, so this page receives
 * `appSettings` as a prop rather than calling `get_settings` itself. Monitor mapping
 * verification persists atomically in the backend.
 */

/** Card shell shared by all sections, so every state occupies the same frame. */
const CARD = "rounded border border-border bg-surface-inset px-3 py-2.5";
/** Divider between a card's headline row and its explanatory body. */
const CARD_BODY = "mt-2 border-t border-border pt-2 text-xs leading-relaxed text-text-secondary";
/**
 * A slot inside a card: something read out of, or acted through. Distinct material from the
 * card so a value or a control never reads as another section of reported state.
 */
const SLOT = "rounded bg-surface px-2.5 py-2";
/** Micro-label above a slot's contents. Same size and weight as a section head, one tier in. */
const SLOT_LABEL = "text-[10px] uppercase tracking-wide text-text-secondary";
/** Text input used by the test actions. */
const FIELD =
  "min-w-0 flex-1 rounded border border-border bg-surface-inset px-2 py-1 font-mono text-xs text-text-primary " +
  "placeholder:font-sans placeholder:text-text-secondary/60 focus:border-accent-border focus:outline-none";
/** Fixed-width so a label swap during a call does not resize the button mid-flight. */
const ACTION_BTN =
  "w-16 shrink-0 rounded border border-border px-2 py-1 text-center text-xs text-text-secondary " +
  "hover:border-accent-border hover:text-text-primary disabled:cursor-not-allowed disabled:opacity-50";

/** Tone of a status light. `bad` is reserved for a connection that actually broke. */
type Tone = "ok" | "warn" | "bad" | "idle";

/**
 * Clock label for the last completed check. Local hours and minutes, no seconds.
 *
 * `hour: "numeric"` rather than `"2-digit"`: in a 12-hour locale the padded form renders
 * `05:19 PM`, which nothing outside a digital watch face writes. `"numeric"` gives `5:19 PM`
 * there and still gives `17:19` in a 24-hour locale.
 */
function hhmm(d: Date): string {
  return d.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
}

/**
 * The two monitor-follow commands, shown with editable key pills inside the Monitor follow
 * card (ids + titles mirror the command-spine registrations in AppFrame).
 */
const FOLLOW_COMMANDS = [
  { id: "automation.monitor-follow.toggle", title: "Toggle monitor following" },
  { id: "automation.monitor-follow.resume", title: "Resume following after manual switch" },
] as const;

/**
 * Section heading. One helper rather than three copies keeps the vertical rhythm exact,
 * and gives each section a right-hand meta slot (check time, scene count) so those facts
 * sit in the chrome instead of competing with the status line inside the card.
 */
function SectionHead(props: { title: string; meta?: JSX.Element; first?: boolean }) {
  return (
    <div
      class={
        "flex items-baseline justify-between gap-3 border-b border-border pb-1 " +
        (props.first ? "mb-2" : "mb-2 mt-6")
      }
    >
      <h4 class="shrink-0 text-[10px] font-semibold uppercase tracking-wide text-text-secondary">
        {props.title}
      </h4>
      {/* `meta` is an ELEMENT, and a `<Show>` element is always truthy, so gating on the value
          itself would never gate anything: the wrapper would render empty for a section that
          passed no meta at all. Gate on whether the prop was passed. */}
      <Show when={props.meta !== undefined}>
        <span class="min-w-0 truncate text-[10px] text-text-secondary">{props.meta}</span>
      </Show>
    </div>
  );
}

function MonitorStateSlot(props: { label: string; value: string }) {
  const value = () => props.value.replace(/-/g, " ");
  return (
    <div class={SLOT}>
      <div class={SLOT_LABEL}>{props.label}</div>
      <div class="mt-0.5 truncate text-xs capitalize text-text-primary">{value()}</div>
    </div>
  );
}

function sceneRequestMatchesPreview(
  request: MonitorSceneCreationRequest | undefined,
  preview: MonitorSceneCreationPreview | null | undefined,
): boolean {
  return Boolean(
    request &&
      preview &&
      request.topologyFingerprint === preview.topologyFingerprint &&
      request.topologyRevision === preview.topologyRevision &&
      request.sceneCollectionIdentity === preview.sceneCollectionIdentity &&
      request.sceneNames.length === preview.proposals.length &&
      request.sceneNames.every((name, index) => name === preview.proposals[index]?.exactName),
  );
}

function sceneCreationStatusLabel(status: MonitorSceneCreationResult["items"][number]["status"]): string {
  switch (status) {
    case "created":
      return "Created";
    case "collision":
      return "Name collision";
    case "failed":
      return "Failed";
    case "indeterminate":
      return "Unknown";
    case "not-attempted":
      return "Not attempted";
  }
}

export function AutomationSettings(props: {
  appSettings: Record<string, unknown> | undefined;
  client?: ObsAutomationClient;
  integrationClient?: ObsIntegrationClient;
  /** Shared in-app key capture (owned by ForgeSettings — one capture at a app-wide time). */
  capturingId?: () => string | null;
  beginCapture?: (id: string | null) => void;
  /** Shared OS-global key capture. */
  capturingGlobalId?: () => string | null;
  beginGlobalCapture?: (id: string | null) => void;
  /** Jump the settings modal to another tab (the Hotkeys page). */
  onJump?: (tab: string) => void;
}) {
  const client = () => props.client ?? obsAutomationIpc;
  const monitorFollow = useMonitorFollow();
  const followState = () => monitorFollow.snapshot();
  const followView = () => monitorFollowView(followState());
  // Live OBS scene list (poll-piggybacked), for scene-slot assignment and preview.
  // The probe list above is check-time data; slots need the same list OBS serves the
  // hotkey commands from, so they share one source (useObsControl).
  const obs = useObsControl();
  const [probe, setProbe] = createSignal<ObsAutomationProbe | undefined>();
  const [probing, setProbing] = createSignal(false);
  const [checkedAt, setCheckedAt] = createSignal<Date | undefined>();
  /**
   * Which test action is in flight, if any. Declared up here rather than with the rest of the
   * Try it state because `run()` reads it: the probe and the test actions are one interlock,
   * not two. The backend connects per call, so overlapping calls would just race for a socket.
   */
  const [busy, setBusy] = createSignal<"" | "macro" | "message">("");
  const [setupState, setSetupState] = createSignal<MonitorFollowSetupState | undefined>();
  const [bindings, setBindings] = createSignal<Record<string, string>>({});
  const [setupBusy, setSetupBusy] = createSignal<
    "" | "refresh" | "setup" | "disable" | "remove" | "verify" | "create"
  >("");
  const [setupError, setSetupError] = createSignal("");
  const [setupNotice, setSetupNotice] = createSignal("");
  const [confirmRemove, setConfirmRemove] = createSignal(false);
  const [sceneWizardStage, setSceneWizardStage] = createSignal<
    "closed" | "preview" | "creating" | "result"
  >("closed");
  const [sceneWizardPreview, setSceneWizardPreview] =
    createSignal<MonitorSceneCreationPreview>();
  const [sceneCreationRequest, setSceneCreationRequest] =
    createSignal<MonitorSceneCreationRequest>();
  const [sceneCreationResult, setSceneCreationResult] =
    createSignal<MonitorSceneCreationResult>();
  const [sceneCreationError, setSceneCreationError] = createSignal("");

  const loadSetupState = async (preserveEdits = true) => {
    const next = await client().monitorFollowSetupState();
    const current = preserveEdits ? bindings() : {};
    const saved = new Map(next.savedBindings.map((binding) => [binding.outputKey, binding.sceneName]));
    const nextBindings: Record<string, string> = {};
    for (const output of next.sensor.outputs) {
      nextBindings[output.key] = current[output.key] ?? saved.get(output.key) ?? "";
    }
    setBindings(nextBindings);
    setSetupState(next);
    return next;
  };

  const openSceneWizard = () => {
    const preview = setupState()?.sceneCreationPreview;
    if (!preview || setupBusy()) return;
    setSceneWizardPreview(preview);
    setSceneCreationRequest({
      topologyFingerprint: preview.topologyFingerprint,
      topologyRevision: preview.topologyRevision,
      sceneCollectionIdentity: preview.sceneCollectionIdentity,
      sceneNames: preview.proposals.map((proposal) => proposal.exactName),
    });
    setSceneCreationResult(undefined);
    setSceneCreationError("");
    setSceneWizardStage("preview");
  };

  const closeSceneWizard = () => {
    if (sceneWizardStage() === "creating") return;
    setSceneWizardStage("closed");
    setSceneWizardPreview(undefined);
    setSceneCreationRequest(undefined);
    setSceneCreationResult(undefined);
    setSceneCreationError("");
  };

  const sceneCreationBlockReason = (): string | null => {
    if (sceneWizardStage() === "creating") return "OBS is processing the confirmed scene batch.";
    if (setupBusy()) return "Wait for the current setup operation to finish.";
    if (followState().permitAllowed) {
      return "Turn off Allow monitor switching before creating scenes.";
    }
    if (followState().assignmentActive) {
      return "Stop RetakeForge capture before creating scenes.";
    }
    if (followState().obsFileRecording) {
      return "Stop OBS file recording before creating scenes.";
    }
    if (!followState().obsConnected) {
      return "OBS evidence is not current. Check the connection, then press Refresh.";
    }
    if (setupState()?.sensor.handshake !== "connected") {
      return "The KWin sensor does not have a current handshake. Press Refresh.";
    }
    if (!setupState()?.obs) {
      return "OBS scene evidence is not current. Press Refresh before creating scenes.";
    }
    if (!sceneRequestMatchesPreview(sceneCreationRequest(), setupState()?.sceneCreationPreview)) {
      return "The preview is stale. Close it, press Refresh, and review the new proposal.";
    }
    return null;
  };

  const createMonitorScenes = async () => {
    const request = sceneCreationRequest();
    if (!request || sceneCreationBlockReason()) return;
    setSceneWizardStage("creating");
    setSetupBusy("create");
    setSceneCreationResult(undefined);
    setSceneCreationError("");
    try {
      setSceneCreationResult(await client().createMonitorScenes(request));
    } catch (e) {
      setSceneCreationError(e instanceof Error ? e.message : String(e));
    }
    try {
      await loadSetupState(true);
    } catch (e) {
      setSceneCreationError((current) => {
        const refreshError = e instanceof Error ? e.message : String(e);
        return current
          ? `${current} Refresh also failed: ${refreshError}`
          : `Scene creation returned, but Refresh failed: ${refreshError}`;
      });
    } finally {
      setSetupBusy("");
      setSceneWizardStage("result");
    }
  };

  const runSensorAction = async (action: "setup" | "disable" | "remove") => {
    if (setupBusy() || probing() || busy()) return;
    setSetupBusy(action);
    setSetupError("");
    setSetupNotice("");
    try {
      if (action === "setup") await client().setupKwinSensor();
      if (action === "disable") await client().disableKwinSensor();
      if (action === "remove") await client().removeKwinSensor();
      await loadSetupState(false);
      setSetupNotice(
        action === "setup"
          ? "KWin sensor setup finished. Waiting for its current handshake if needed."
          : action === "disable"
            ? "KWin sensor disabled. Automatic monitor switching is held."
            : "KWin sensor package removed. Automatic monitor switching is held.",
      );
      setConfirmRemove(false);
    } catch (e) {
      setSetupError(e instanceof Error ? e.message : String(e));
    } finally {
      setSetupBusy("");
    }
  };

  const changeBinding = (outputKey: string, sceneName: string) => {
    setBindings((current) => ({ ...current, [outputKey]: sceneName }));
    setSetupNotice("");
    if (setupState()?.topologyVerified) {
      setSetupState((current) => (current ? { ...current, topologyVerified: false } : current));
      void client().invalidateMonitorFollowBindings().catch((e) => {
        setSetupError(e instanceof Error ? e.message : String(e));
      });
    }
  };

  const verifyBindings = async () => {
    const state = setupState();
    const fingerprint = state?.sensor.topologyFingerprint;
    const revision = state?.sensor.topologyRevision;
    if (!state || !fingerprint || revision == null || setupBusy()) return;
    const requested: MonitorFollowBindingInput[] = state.sensor.outputs.map((output) => ({
      outputKey: output.key,
      sceneName: bindings()[output.key] ?? "",
    }));
    setSetupBusy("verify");
    setSetupError("");
    setSetupNotice("");
    try {
      await client().verifyMonitorFollowBindings(fingerprint, revision, requested);
      await loadSetupState(true);
      setSetupNotice("Mappings verified against the current displays and OBS scene collection.");
    } catch (e) {
      setSetupError(e instanceof Error ? e.message : String(e));
      await loadSetupState(true).catch(() => undefined);
    } finally {
      setSetupBusy("");
    }
  };

  const run = async () => {
    // Also blocked while a test action is in flight (see `busy`), so Refresh cannot open a
    // second OBS connection alongside one the user deliberately started.
    if (probing() || busy() || setupBusy()) return;
    setProbing(true);
    setSetupBusy("refresh");
    setSetupError("");
    const p = await client().probe();
    setProbe(p);
    // Only a check that actually happened gets a time stamped on it. In the browser build
    // there is no bridge to OBS, so nothing was looked at and there is nothing to time.
    setCheckedAt(p.looked ? new Date() : undefined);
    try {
      await loadSetupState(true);
    } catch (e) {
      setSetupError(e instanceof Error ? e.message : String(e));
    }
    setSetupBusy("");
    setProbing(false);
  };
  onMount(() => void run());

  // Tone drives ONLY the status light. "reachable with an error" is its own case: the
  // handshake worked but a step after it did not, which is not the same failure.
  // `looked: false` is its own case too: the browser build never looked, so it gets the
  // neutral light rather than the danger one that would assert a failed connection.
  const tone = (): Tone => {
    const p = probe();
    if (!p || !p.looked) return "idle";
    if (!p.reachable) return "bad";
    return p.error ? "warn" : "ok";
  };
  const statusLabel = () => {
    if (probing() && !probe()) return "Checking OBS…";
    const p = probe();
    if (!p) return "Not checked yet";
    // The reason lives in the detail line below; repeating it here made the headline wrap.
    if (!p.looked) return "Not checked";
    if (!p.reachable) return "Not reachable";
    return p.error ? "Reachable, with a problem" : "Reachable";
  };

  const detail = () => {
    const p = probe();
    if (!p) return [];
    return [
      { label: "OBS Studio", value: p.obsVersion },
      { label: "WebSocket plugin", value: p.websocketVersion },
      { label: "Protocol", value: p.rpcVersion == null ? null : String(p.rpcVersion) },
      { label: "Platform", value: p.platform },
    ];
  };

  const sceneCount = () => probe()?.sceneNames.length ?? 0;

  /**
   * Did the probe confirm obs-websocket knows the vendor? `verified` is STRICTLY stronger
   * evidence than `installed` (the nonce-echo macro answered, so the plugin is not only
   * registered but running our diagnostic), so it must never gate less. Written as one accessor
   * because there are two gates, and the failure mode of hardcoding `=== "installed"` twice is
   * that the stronger state silently hides the controls the weaker one offers. No backend path
   * produces `verified` today, which is exactly why the bug would ship unnoticed.
   */
  const assConfirmed = () => {
    const s = probe()?.assStatus;
    return s === "installed" || s === "verified";
  };

  /**
   * The Advanced Scene Switcher card, resolved from the probe.
   *
   * `body` prefers the backend's own sentence: it is the one that knows WHY the status is what
   * it is (which rejection came back, whether the check even ran), and it is already sanitized.
   * The local strings are fallbacks for a probe that carried no detail, never a rewrite of one.
   */
  const assView = (): { tone: Tone; headline: string; body: string; hint?: string } => {
    const p = probe();
    if (!p || !p.looked) {
      return {
        tone: "idle",
        headline: "Not checked",
        body: "The plugin check runs with the OBS check above.",
      };
    }
    switch (p.assStatus) {
      case "installed":
        return {
          tone: "ok",
          headline: "Installed",
          // No hint: the backend sentence already draws the "plugin present, macros unknown"
          // line, and saying it twice in two wordings reads as two different claims.
          body: p.assStatusDetail ?? "Advanced Scene Switcher answered.",
        };
      case "verified":
        // No backend path produces this yet. The branch exists so the union stays total and
        // the nonce-echo diagnostic has somewhere to land when it is built.
        return {
          tone: "ok",
          headline: "Verified",
          body: p.assStatusDetail ?? "A RetakeForge diagnostic macro answered.",
        };
      case "not-installed":
        return {
          // Neutral, not danger: running OBS without this plugin is a normal setup, and the
          // page has no business calling it a fault.
          tone: "idle",
          headline: "Not installed",
          body:
            p.assStatusDetail ??
            "OBS WebSocket does not know the Advanced Scene Switcher plugin.",
          // Named by menu path rather than a URL, so this line cannot rot when a download
          // page moves. If the plugin is installed, OBS lists it in the Tools menu.
          hint: "To confirm inside OBS, open the Tools menu and look for Advanced Scene Switcher. If it is not there, install the plugin and restart OBS.",
        };
      default:
        return {
          tone: "idle",
          headline: "Unknown",
          body:
            p.assStatusDetail ??
            "RetakeForge got no usable answer about the plugin, so its state is unknown.",
        };
    }
  };

  // --- Test actions -------------------------------------------------------------------
  // These are the only controls on this page that reach OBS, and they only ever fire from a
  // press. One `busy` signal (declared above) covers both rows and Refresh: the backend opens
  // its own connection per call, so overlapping calls would be connections racing for no benefit.
  const [macroName, setMacroName] = createSignal("");
  const [messageText, setMessageText] = createSignal("");
  const [macroOutcome, setMacroOutcome] = createSignal<AutomationOutcome | undefined>();
  const [messageOutcome, setMessageOutcome] = createSignal<AutomationOutcome | undefined>();

  const send = async (
    slot: "macro" | "message",
    action: ObsAutomationAction,
    setOutcome: (o: AutomationOutcome | undefined) => void,
  ) => {
    if (busy() || probing()) return;
    setBusy(slot);
    // Clear the previous result first: leaving it up while a new call runs would let a stale
    // sentence sit under a spinning button and read as this call's answer.
    setOutcome(undefined);
    setOutcome(await client().execute(action));
    setBusy("");
  };

  const runMacro = () => {
    const name = macroName().trim();
    if (!name) return;
    return send("macro", { kind: "run-macro", name }, setMacroOutcome);
  };
  const sendMessage = () => {
    const message = messageText().trim();
    if (!message) return;
    return send("message", { kind: "send-message", message }, setMessageOutcome);
  };

  const sensor = () => setupState()?.sensor;
  const sensorTone = (): Tone => {
    const status = sensor();
    if (!status?.supportedSession) return "idle";
    if (status.error) return "warn";
    return status.handshake === "connected" ? "ok" : "idle";
  };
  const sensorHeadline = () => {
    const status = sensor();
    if (!status) return "Checking KWin sensor";
    if (!status.supportedSession) return "Not available in this session";
    if (!status.packageInstalled) return "Not set up";
    if (!status.packageEnabled) return "Installed, disabled";
    if (!status.packageLoaded) return "Enabled, not loaded";
    if (status.handshake !== "connected") return "Loaded, waiting for handshake";
    return "Connected";
  };
  const topologyChangedSinceSave = () => {
    const state = setupState();
    return Boolean(
      state?.savedTopologyFingerprint &&
        state.sensor.topologyFingerprint &&
        state.savedTopologyFingerprint !== state.sensor.topologyFingerprint,
    );
  };
  const missingMappedScene = () => {
    const state = setupState();
    if (!state?.obs) return false;
    const available = new Set(state.obs.sceneNames);
    return state.sensor.outputs.some((output) => {
      const sceneName = (bindings()[output.key] ?? "").trim();
      return sceneName !== "" && !available.has(sceneName);
    });
  };
  const allMapped = () => {
    const state = setupState();
    if (!state?.obs || !state.sensor.outputs.length) return false;
    const available = new Set(state.obs.sceneNames);
    return state.sensor.outputs.every((output) => {
      const sceneName = (bindings()[output.key] ?? "").trim();
      return sceneName !== "" && available.has(sceneName);
    });
  };
  const hasSharedSceneMapping = () => {
    const selected = (setupState()?.sensor.outputs ?? [])
      .map((output) => (bindings()[output.key] ?? "").trim())
      .filter(Boolean);
    return new Set(selected).size < selected.length;
  };
  const canVerify = () => {
    const state = setupState();
    return Boolean(
      state?.sensor.handshake === "connected" &&
        state.sensor.topologyFingerprint &&
        state.sensor.topologyRevision != null &&
        state.obs &&
        allMapped() &&
        !setupBusy(),
    );
  };

  return (
    <>
      <div class="mb-1 flex items-center justify-between gap-3">
        <h3 class="shrink-0 text-sm font-semibold text-text-primary">Automation</h3>
        {/* One probe fills every section on this page, so the time it ran belongs to the page,
            next to the control that re-runs it. Repeating it in each section head said the same
            instant twice and read as two independent checks. */}
        <span class="ml-auto min-w-0 truncate text-[10px] text-text-secondary">
          <Show when={checkedAt()}>{(t) => <>Checked at {hhmm(t())}</>}</Show>
        </span>
        <button
          onClick={() => void run()}
          disabled={probing() || busy() !== "" || setupBusy() !== ""}
          title={
            busy() !== ""
              ? "Waiting for the test request to finish."
              : "Run the read-only check again. It does not change anything in OBS."
          }
          // Fixed width so the label swap does not resize the button mid-check.
          class="w-20 shrink-0 rounded border border-border px-2 py-0.5 text-center text-xs text-text-secondary hover:border-accent-border hover:text-text-primary disabled:opacity-50"
        >
          {probing() ? "Checking…" : "Refresh"}
        </button>
      </div>
      <p class="mb-5 text-xs leading-relaxed text-text-secondary">
        Monitor follow is controlled by a session-only permit and remains fail-closed whenever its
        sensor, topology, OBS, or capture safety cannot be verified. The OBS check below is read-only:
        it changes no scene and runs no macro.{" "}
        {/* Only promised when the section it points at is actually on screen. Try it appears
            only for a confirmed plugin, so naming it otherwise sends the reader hunting. */}
        <Show when={assConfirmed()}>
          The only Advanced Scene Switcher controls that reach OBS are under Try it, and they act
          only when you press them.
        </Show>
      </p>

      {/* Monitor follow is authoritative runtime state, separate from the read-only probe below. */}
      <SectionHead first title="Monitor follow" />
      <div class={CARD}>
        <div class="flex items-start gap-2.5" role="status" aria-live="polite">
          <StatusLight tone={followView().tone} busy={monitorFollow.busy() !== null} />
          <div class="min-w-0 flex-1">
            <div class="text-sm font-medium text-text-primary">{followView().headline}</div>
            <p class="mt-1 text-xs leading-relaxed text-text-secondary">{followView().detail}</p>
          </div>
          <button
            type="button"
            role="switch"
            aria-checked={followState().permitAllowed}
            disabled={!followState().desktopAvailable || monitorFollow.busy() !== null}
            onClick={() => void monitorFollow.toggleAllowed()}
            title="This permit lasts only until RetakeForge closes."
            class={
              "shrink-0 rounded border px-2.5 py-1 text-xs font-medium disabled:cursor-not-allowed disabled:opacity-50 " +
              (followState().permitAllowed
                ? "border-accent-border bg-accent/15 text-accent"
                : "border-border bg-surface text-text-secondary hover:border-accent-border hover:text-text-primary")
            }
          >
            {monitorFollow.busy() === "permit"
              ? "Updating…"
              : followState().permitAllowed
                ? "Allowed this session"
                : "Allow this session"}
          </button>
        </div>

        <div class="mt-2.5 grid grid-cols-2 gap-1.5 border-t border-border pt-2.5 standard:grid-cols-3">
          <MonitorStateSlot label="Phase" value={followState().phase} />
          <MonitorStateSlot
            label="Sensor"
            value={
              !followState().platformSensorAvailable
                ? "No adapter installed"
                : followState().sensorCapability ?? "No session"
            }
          />
          <MonitorStateSlot
            label="Topology"
            value={
              followState().topologyRevision == null
                ? "Not verified"
                : `Revision ${followState().topologyRevision}`
            }
          />
          <MonitorStateSlot
            label="OBS"
            value={followState().obsConnected ? "Connected" : "Disconnected"}
          />
          <MonitorStateSlot
            label="Capture safety"
            value={
              followState().assignmentActive
                ? "RetakeForge active"
                : followState().obsFileRecording
                  ? "OBS recording"
                  : "Clear"
            }
          />
          <MonitorStateSlot label="Stream safety" value={followState().streamSafety} />
        </div>

        <Show when={monitorFollow.actionError()}>
          {(error) => <p class="mt-2 text-xs leading-relaxed text-warn">{error()}</p>}
        </Show>
        <Show when={followState().resumeRequired}>
          <div class="mt-2.5 flex items-center justify-between gap-3 border-t border-border pt-2.5">
            <p class="text-xs leading-relaxed text-text-secondary">
              The controller requires an explicit Resume before it can follow again.
            </p>
            <button
              onClick={() => void monitorFollow.resume()}
              disabled={monitorFollow.busy() !== null}
              class="shrink-0 rounded border border-border px-2.5 py-1 text-xs text-text-secondary hover:border-accent-border hover:text-text-primary disabled:opacity-50"
            >
              {monitorFollow.busy() === "resume" ? "Resuming…" : "Resume"}
            </button>
          </div>
        </Show>
        <p class="mt-2.5 border-t border-border pt-2 text-[10px] leading-relaxed text-text-secondary">
          The permit, sensor lease, and controller holds are runtime-only. They reset when the app closes.
        </p>

        {/* Inline shortcut editors for the two follow commands, sharing key-capture
            state with ForgeSettings so only one capture runs at a time. */}
        <div class="mt-2 flex flex-col gap-1 border-t border-border pt-2">
          <For each={FOLLOW_COMMANDS}>
            {(cmd) => {
              const keys = () => effectiveKeys(cmd.id, []);
              const globalCombo = () => globalComboFor(cmd.id);
              const capturingLocal = () => props.capturingId?.() === cmd.id;
              const capturingGlobal = () => props.capturingGlobalId?.() === cmd.id;
              return (
                <div class="flex items-center gap-2.5 py-0.5">
                  <span class="min-w-0 flex-1 truncate text-xs text-text-primary">{cmd.title}</span>
                  <span class="flex w-40 shrink-0 items-center justify-end gap-1">
                    <button
                      type="button"
                      onClick={() => props.beginCapture?.(capturingLocal() ? null : cmd.id)}
                      title={capturingLocal() ? "Press the new key, or click again / Esc to cancel" : "In-app binding (fires while RetakeForge is focused). Click then press a key to rebind."}
                      class={
                        "rounded border px-1.5 py-0.5 font-mono text-[10px] " +
                        (capturingLocal()
                          ? "animate-pulse border-accent bg-accent-soft text-accent"
                          : keys().length
                            ? "border-border bg-surface-inset text-text-secondary hover:border-accent-border hover:text-text-primary"
                            : "border-dashed border-border bg-surface text-text-secondary/70 hover:border-accent-border hover:text-accent")
                      }
                    >
                      {capturingLocal() ? "press a key" : keys().length ? fmtKeys(keys()[0]) : "+ key"}
                    </button>
                    <Show
                      when={globalCombo()}
                      fallback={
                        <button
                          type="button"
                          onClick={() => props.beginGlobalCapture?.(capturingGlobal() ? null : cmd.id)}
                          title="Make this a GLOBAL hotkey · fires even while another app (OBS) is focused"
                          class={
                            "rounded border border-dashed px-1.5 py-0.5 text-[10px] " +
                            (capturingGlobal()
                              ? "animate-pulse border-accent bg-accent-soft text-accent"
                              : "border-border text-text-secondary hover:border-accent-border hover:text-accent")
                          }
                        >
                          {capturingGlobal() ? "press a key" : "+ global"}
                        </button>
                      }
                    >
                      <button
                        type="button"
                        onClick={() => props.beginGlobalCapture?.(capturingGlobal() ? null : cmd.id)}
                        title={capturingGlobal() ? "Press the new key, or click again / Esc to cancel" : "Registered OS-global · click then press a key to change it"}
                        class={
                          "rounded border px-1.5 py-0.5 font-mono text-[10px] " +
                          (capturingGlobal()
                            ? "animate-pulse border-accent bg-accent-soft text-accent"
                            : "border-accent-border bg-accent/10 text-accent hover:border-accent")
                        }
                      >
                        {capturingGlobal() ? "press a key" : fmtKeys(globalCombo() ?? "") + " ·G"}
                      </button>
                    </Show>
                  </span>
                </div>
              );
            }}
          </For>
        </div>
      </div>

      {/* ── KWin sensor ───────────────────────────────────────────────────── */}
      <SectionHead
        title="KWin sensor"
        meta={<Show when={sensor()?.supportedSession}>KDE Plasma 6 · Wayland</Show>}
      />
      <div class={CARD}>
        <div class="flex items-start gap-2.5" role="status" aria-live="polite">
          <StatusLight tone={sensorTone()} busy={setupBusy() !== ""} />
          <div class="min-w-0 flex-1">
            <div class="text-sm font-medium text-text-primary">{sensorHeadline()}</div>
            <p class="mt-1 text-xs leading-relaxed text-text-secondary">
              {sensor()?.sessionDetail ?? "Reading the current desktop session."}
            </p>
          </div>
        </div>

        <Show when={sensor()?.supportedSession}>
          <div class="mt-2.5 grid grid-cols-2 gap-1.5 border-t border-border pt-2.5 standard:grid-cols-4">
            <MonitorStateSlot
              label="Package"
              value={sensor()?.packageInstalled ? "Installed" : "Absent"}
            />
            <MonitorStateSlot
              label="Enabled"
              value={sensor()?.packageEnabled ? "Enabled" : "Disabled"}
            />
            <MonitorStateSlot
              label="Loaded"
              value={sensor()?.packageLoaded ? "Loaded" : "Not loaded"}
            />
            <MonitorStateSlot label="Handshake" value={sensor()?.handshake ?? "Disconnected"} />
          </div>
          <Show when={sensor()?.error}>
            {(error) => <p class="mt-2 text-xs leading-relaxed text-warn">{error()}</p>}
          </Show>
          <Show when={sensor() && !sensor()!.requiredToolsAvailable}>
            <p class="mt-2 text-xs leading-relaxed text-warn">
              Required KDE package tools are missing. RetakeForge will not install supporting
              software automatically.
            </p>
          </Show>
          <div class="mt-2.5 flex flex-wrap items-center gap-2 border-t border-border pt-2.5">
            <button
              type="button"
              disabled={setupBusy() !== "" || !sensor()?.requiredToolsAvailable}
              onClick={() => void runSensorAction("setup")}
              class="rounded border border-border px-2.5 py-1 text-xs text-text-secondary hover:border-accent-border hover:text-text-primary disabled:cursor-not-allowed disabled:opacity-50"
            >
              {setupBusy() === "setup"
                ? "Setting up…"
                : sensor()?.packageInstalled
                  ? "Update KWin sensor"
                  : "Set up KWin sensor"}
            </button>
            <Show when={sensor()?.packageInstalled && (sensor()?.packageEnabled || sensor()?.packageLoaded)}>
              <button
                type="button"
                disabled={setupBusy() !== ""}
                onClick={() => void runSensorAction("disable")}
                class="rounded border border-border px-2.5 py-1 text-xs text-text-secondary hover:border-accent-border hover:text-text-primary disabled:cursor-not-allowed disabled:opacity-50"
              >
                {setupBusy() === "disable" ? "Disabling…" : "Disable"}
              </button>
            </Show>
            <Show when={sensor()?.packageInstalled}>
              <Show
                when={confirmRemove()}
                fallback={
                  <button
                    type="button"
                    disabled={setupBusy() !== ""}
                    onClick={() => setConfirmRemove(true)}
                    class="rounded border border-border px-2.5 py-1 text-xs text-text-secondary hover:border-danger/60 hover:text-danger disabled:cursor-not-allowed disabled:opacity-50"
                  >
                    Remove
                  </button>
                }
              >
                <button
                  type="button"
                  disabled={setupBusy() !== ""}
                  onClick={() => void runSensorAction("remove")}
                  class="rounded border border-danger/50 px-2.5 py-1 text-xs text-danger hover:border-danger disabled:cursor-not-allowed disabled:opacity-50"
                >
                  {setupBusy() === "remove" ? "Removing…" : "Confirm remove"}
                </button>
              </Show>
            </Show>
          </div>
        </Show>
        <Show when={setupError()}>
          <p class="mt-2 text-xs leading-relaxed text-warn">{setupError()}</p>
        </Show>
        <Show when={setupNotice()}>
          <p class="mt-2 text-xs leading-relaxed text-text-secondary">{setupNotice()}</p>
        </Show>
        <p class="mt-2.5 border-t border-border pt-2 text-[10px] leading-relaxed text-text-secondary">
          Setup changes only the bundled RetakeForge KWin sensor package. The script reports local
          cursor and display facts. It receives no OBS credentials, scene names, or switching authority.
        </p>
      </div>

      {/* ── Monitor mappings ──────────────────────────────────────────────── */}
      <SectionHead
        title="Monitor mappings"
        meta={
          <Show when={setupState()?.topologyVerified} fallback={<span>Not verified</span>}>
            <span class="text-success">Verified</span>
          </Show>
        }
      />
      <div class={CARD}>
        <Show
          when={sensor()?.handshake === "connected" && sensor()!.outputs.length > 0}
          fallback={
            <p class="text-xs leading-relaxed text-text-secondary">
              Output mappings appear after the KWin sensor has a current handshake.
            </p>
          }
        >
          <Show when={setupState()?.obs}>
            {(obs) => (
              <p class="mb-2.5 text-[10px] leading-relaxed text-text-secondary">
                Choose scenes from OBS collection <span class="text-text-primary">{obs().sceneCollectionIdentity}</span>
                . RetakeForge never creates or retargets sources, inputs, or scene items here.
              </p>
            )}
          </Show>
          <Show
            when={sceneWizardStage() === "closed" ? setupState()?.sceneCreationPreview : null}
          >
            {(preview) => (
              <div
                data-rf-name="monitor-scene-wizard-offer"
                class="mb-2.5 rounded border border-border bg-surface px-2.5 py-2"
              >
                <div class="flex flex-col gap-2 standard:flex-row standard:items-center standard:justify-between">
                  <div class="min-w-0">
                    <div class="text-xs font-medium text-text-primary">
                      Fewer dedicated scenes than displays
                    </div>
                    <p class="mt-1 text-[10px] leading-relaxed text-text-secondary">
                      This collection has {countLabel(setupState()?.obs?.sceneNames.length ?? 0, "scene")} for{" "}
                      {countLabel(sensor()?.outputs.length ?? 0, "display")}. Sharing one scene across multiple
                      displays is valid. Creating dedicated empty scenes is optional.
                    </p>
                  </div>
                  <button
                    type="button"
                    data-rf-name="open-monitor-scene-wizard"
                    disabled={setupBusy() !== ""}
                    onClick={openSceneWizard}
                    class="shrink-0 rounded border border-border px-2.5 py-1 text-xs text-text-secondary hover:border-accent-border hover:text-text-primary disabled:cursor-not-allowed disabled:opacity-50"
                  >
                    Create monitor scenes
                  </button>
                </div>
                <p class="mt-1.5 text-[10px] leading-relaxed text-text-secondary opacity-80">
                  The proposal creates {countLabel(preview().creationCount, "scene")}, one named scene for each
                  current display. You review every exact name before OBS changes.
                </p>
              </div>
            )}
          </Show>
          <Show when={sceneWizardStage() !== "closed"}>
            <section
              data-rf-name="monitor-scene-wizard"
              aria-busy={sceneWizardStage() === "creating"}
              class="mb-2.5 rounded border border-accent-border/50 bg-surface px-2.5 py-2.5"
            >
              <div class="flex items-start justify-between gap-3">
                <div class="min-w-0">
                  <div class="text-xs font-semibold text-text-primary">Create monitor scenes</div>
                  <p class="mt-1 text-[10px] leading-relaxed text-text-secondary">
                    OBS collection <span class="text-text-primary">{sceneWizardPreview()?.sceneCollectionIdentity}</span>
                    {" · "}{sceneWizardPreview()?.creationCount ?? 0} empty scenes
                  </p>
                </div>
                <Show when={sceneWizardStage() !== "creating"}>
                  <button
                    type="button"
                    data-rf-name="close-monitor-scene-wizard"
                    onClick={closeSceneWizard}
                    class="shrink-0 text-xs text-text-secondary hover:text-text-primary"
                    aria-label="Close create monitor scenes"
                  >
                    Close
                  </button>
                </Show>
              </div>

              <Show when={sceneWizardStage() === "preview" || sceneWizardStage() === "creating"}>
                <div
                  data-rf-name="monitor-scene-wizard-preview"
                  class="mt-2.5 rounded border border-border bg-surface-inset px-2.5"
                >
                  <For each={sceneWizardPreview()?.proposals ?? []}>
                    {(proposal) => (
                      <div class="flex flex-col gap-1 border-b border-border/40 py-2 last:border-b-0 standard:flex-row standard:items-start standard:justify-between standard:gap-3">
                        <span class="min-w-0 text-[10px] text-text-secondary">
                          <span class="block truncate text-xs font-medium text-text-primary">
                            {proposal.outputLabel}
                          </span>
                          {proposal.collisionAdjusted
                            ? `Adjusted from ${proposal.baseName} because that exact name is occupied.`
                            : "Canonical name"}
                        </span>
                        <code class="min-w-0 break-all text-xs text-text-primary">
                          {proposal.exactName}
                        </code>
                      </div>
                    )}
                  </For>
                </div>
                <div class="mt-2.5 space-y-1 text-[10px] leading-relaxed text-text-secondary">
                  <p>
                    These scenes are empty. RetakeForge will not create or retarget inputs, sources,
                    or scene items. It will not select a new program scene.
                  </p>
                  <p>
                    After creation, add the content yourself: in OBS, add a <b class="text-text-primary">Display
                    Capture</b> source to each scene and select the monitor it is named for. An empty
                    scene shows black when monitor following switches to it.
                  </p>
                  <p>
                    Mappings remain unchanged and unverified. After creation, review every dropdown
                    and press Verify mappings yourself.
                  </p>
                </div>
                <Show when={sceneCreationBlockReason()}>
                  {(reason) => (
                    <p
                      data-rf-name="monitor-scene-wizard-blocker"
                      class="mt-2 rounded bg-warn/10 px-2 py-1.5 text-[10px] leading-relaxed text-warn"
                    >
                      {reason()}
                    </p>
                  )}
                </Show>
                <div class="mt-2.5 flex justify-end gap-2 border-t border-border pt-2.5">
                  <button
                    type="button"
                    data-rf-name="cancel-monitor-scene-wizard"
                    disabled={sceneWizardStage() === "creating"}
                    onClick={closeSceneWizard}
                    class="rounded border border-border px-2.5 py-1 text-xs text-text-secondary hover:border-accent-border hover:text-text-primary disabled:cursor-not-allowed disabled:opacity-50"
                  >
                    Cancel
                  </button>
                  <button
                    type="button"
                    data-rf-name="confirm-monitor-scene-wizard"
                    disabled={sceneWizardStage() === "creating" || Boolean(sceneCreationBlockReason())}
                    title={sceneCreationBlockReason() ?? "Create exactly the reviewed empty scenes in OBS."}
                    onClick={() => void createMonitorScenes()}
                    class="rounded border border-accent-border bg-accent/10 px-2.5 py-1 text-xs font-medium text-accent hover:bg-accent/15 disabled:cursor-not-allowed disabled:opacity-50"
                  >
                    {sceneWizardStage() === "creating" ? "Creating scenes…" : "Create scenes"}
                  </button>
                </div>
                <Show when={sceneWizardStage() === "creating"}>
                  <p class="mt-2 text-[10px] leading-relaxed text-text-secondary">
                    OBS is processing the confirmed batch. RetakeForge will not retry an uncertain
                    request or delete a scene that was already created.
                  </p>
                </Show>
              </Show>

              <Show when={sceneWizardStage() === "result"}>
                <div data-rf-name="monitor-scene-wizard-result" class="mt-2.5">
                  <Show when={sceneCreationResult()}>
                    {(result) => (
                      <>
                        <div class="rounded border border-border bg-surface-inset px-2.5">
                          <For each={result().items}>
                            {(item) => (
                              <div class="flex flex-col gap-1 border-b border-border/40 py-2 last:border-b-0 standard:flex-row standard:items-start standard:justify-between standard:gap-3">
                                <span class="min-w-0 break-all text-xs text-text-primary">
                                  {item.sceneName}
                                </span>
                                <span class="shrink-0 text-[10px] font-medium text-text-secondary">
                                  {sceneCreationStatusLabel(item.status)}
                                </span>
                                <Show when={item.detail}>
                                  {(detail) => (
                                    <span class="basis-full text-[10px] leading-relaxed text-text-secondary standard:text-right">
                                      {detail()}
                                    </span>
                                  )}
                                </Show>
                              </div>
                            )}
                          </For>
                        </div>
                        <p class="mt-2 text-[10px] leading-relaxed text-text-secondary">
                          {result().programScenePreservation === "preserved"
                            ? "The OBS program scene was preserved."
                            : result().programScenePreservation === "changed-externally"
                              ? "The OBS program scene changed externally during creation. RetakeForge did not restore or select a scene."
                              : "RetakeForge could not verify whether the OBS program scene stayed the same."}
                        </p>
                        <Show when={result().detail}>
                          {(detail) => (
                            <p class="mt-1 text-[10px] leading-relaxed text-text-secondary">
                              {detail()}
                            </p>
                          )}
                        </Show>
                        <p class="mt-1 text-[10px] leading-relaxed text-text-secondary">
                          Mapping choices were preserved. Review them and press Verify mappings when
                          every display points to the intended scene.
                        </p>
                      </>
                    )}
                  </Show>
                  <Show when={sceneCreationError()}>
                    {(error) => (
                      <p class="rounded bg-warn/10 px-2 py-1.5 text-[10px] leading-relaxed text-warn">
                        {error()}
                      </p>
                    )}
                  </Show>
                </div>
              </Show>
            </section>
          </Show>
          <div
            data-rf-name="monitor-scene-wizard-live-status"
            role="status"
            aria-live="polite"
            aria-atomic="true"
            class="sr-only"
          >
            {sceneWizardStage() === "preview"
              ? "Scene creation preview ready."
              : sceneWizardStage() === "creating"
                ? "Creating the confirmed OBS scenes."
                : sceneWizardStage() === "result"
                  ? sceneCreationError()
                    ? "Scene creation returned with a problem. Review the result before trying again."
                    : "Scene creation finished. Review each result and verify mappings manually."
                  : ""}
          </div>
          <div class="rounded border border-border bg-surface px-2.5">
            <For each={sensor()!.outputs}>
              {(output) => (
                <label class="flex flex-col gap-1.5 border-b border-border/40 py-2 last:border-b-0 standard:flex-row standard:items-center">
                  <span class="min-w-0 flex-1">
                    <span class="block truncate text-xs font-medium text-text-primary">{output.label}</span>
                    <span class="block text-[10px] text-text-secondary">
                      Display scale {output.devicePixelRatio.toFixed(2)}
                    </span>
                  </span>
                  <select
                    aria-label={`OBS scene for ${output.label}`}
                    class="min-w-0 rounded border border-border bg-surface-inset px-2 py-1 text-xs text-text-primary focus:border-accent-border focus:outline-none standard:w-56"
                    value={bindings()[output.key] ?? ""}
                    disabled={!setupState()?.obs || setupBusy() !== ""}
                    onChange={(event) => changeBinding(output.key, event.currentTarget.value)}
                  >
                    <option value="">Choose an existing scene</option>
                    <For each={setupState()?.obs?.sceneNames ?? []}>
                      {(sceneName) => <option value={sceneName}>{sceneName}</option>}
                    </For>
                  </select>
                </label>
              )}
            </For>
          </div>
          <Show when={!setupState()?.obs}>
            <p class="mt-2 text-xs leading-relaxed text-warn">
              OBS scene evidence is not current. Check the OBS connection, then press Refresh.
            </p>
          </Show>
          <Show when={missingMappedScene()}>
            <p class="mt-2 text-xs leading-relaxed text-warn">
              A saved scene is not in the current OBS collection. Choose another existing scene.
            </p>
          </Show>
          <Show when={hasSharedSceneMapping()}>
            <p
              data-rf-name="shared-monitor-scene-note"
              class="mt-2 text-xs leading-relaxed text-text-secondary"
            >
              Multiple displays may intentionally share one OBS scene. This is valid and does not
              block Verify mappings.
            </p>
          </Show>
          <Show when={topologyChangedSinceSave()}>
            <p class="mt-2 text-xs leading-relaxed text-warn">
              The display topology changed since these preferences were saved. Review every mapping
              and verify again.
            </p>
          </Show>
          <div class="mt-2.5 flex items-center justify-between gap-3 border-t border-border pt-2.5">
            <p class="text-[10px] leading-relaxed text-text-secondary">
              Saved preferences only prefill this form. They never authorize switching after an app restart.
            </p>
            <button
              type="button"
              disabled={!canVerify()}
              title={
                !setupState()?.obs
                  ? "OBS scene evidence is not current."
                  : !allMapped()
                    ? "Choose one existing scene for every output."
                    : "Verify these mappings against the current topology and OBS collection."
              }
              onClick={() => void verifyBindings()}
              class="shrink-0 rounded border border-border px-2.5 py-1 text-xs text-text-secondary hover:border-accent-border hover:text-text-primary disabled:cursor-not-allowed disabled:opacity-50"
            >
              {setupBusy() === "verify" ? "Verifying…" : "Verify mappings"}
            </button>
          </div>
        </Show>
      </div>

      {/* ── OBS connection ────────────────────────────────────────────────── */}
      <SectionHead title="OBS connection" />
      <div class={CARD}>
        <div class="flex items-center gap-2.5" role="status" aria-live="polite">
          <StatusLight tone={tone()} busy={probing()} />
          <span class="min-w-0 flex-1 text-sm font-medium text-text-primary">{statusLabel()}</span>
        </div>
        <Show when={probe()?.error}>{(msg) => <p class={CARD_BODY}>{msg()}</p>}</Show>
        <Show when={probe()?.reachable}>
          {/* Stacked label-over-value cells. Label-left / value-right stretched across a wide
              panel and, in two columns, ran the value into the next column's label. */}
          <div class="mt-2.5 grid grid-cols-2 gap-1.5 border-t border-border pt-2.5 standard:grid-cols-4">
            <For each={detail()}>
              {(d) => (
                <div class={"min-w-0 " + SLOT}>
                  <div class={"truncate " + SLOT_LABEL}>{d.label}</div>
                  <Show
                    when={d.value}
                    fallback={<div class="truncate text-xs text-text-secondary opacity-60">Not reported</div>}
                  >
                    <div class="truncate font-mono text-xs text-text-primary">{d.value}</div>
                  </Show>
                </div>
              )}
            </For>
          </div>
          <p class="mt-2 text-[10px] leading-relaxed text-text-secondary">
            Platform is the label OBS reports for itself. It is not how RetakeForge decides
            what your system can do.
          </p>
        </Show>
      </div>

      {/* ── Scenes ────────────────────────────────────────────────────────── */}
      {/* No claim about matching the OBS scene panel: obs-websocket does not promise its
          response order matches what OBS draws. This is the order it sent, nothing more. */}
      <SectionHead
        title="Scenes"
        meta={
          <Show when={probe()?.reachable && sceneCount()}>
            {sceneCount() === 1 ? "1 scene, as OBS reported it" : `${sceneCount()} scenes, as OBS reported them`}
          </Show>
        }
      />
      <Show
        when={probe()?.reachable}
        fallback={
          // Same card shell as a populated list, so an unknown scene list reads as a state
          // of the panel rather than as a hole in it.
          <p class={CARD + " text-xs leading-relaxed text-text-secondary"}>
            Scenes are listed once OBS answers. Nothing is known about them right now.
          </p>
        }
      >
        <Show
          when={probe()!.sceneNames.length}
          fallback={
            // A reachable probe can carry an error from a step BEFORE the scene list was
            // asked for (a version obws refuses, for one), so "OBS listed no scenes" would
            // be a claim about a question we never got to ask.
            <p class={CARD + " text-xs leading-relaxed text-text-secondary"}>
              <Show
                when={probe()!.error}
                fallback={
                  <>
                    OBS answered without listing any scenes. That is what it reported, not
                    proof that your scene collection is empty.
                  </>
                }
              >
                Scenes were not listed. The check stopped before it could ask for them.
              </Show>
            </p>
          }
        >
          {/* One card holding hairline rows, not a stack of bordered boxes. A scene list is the
              least load-bearing thing on the page, and four boxes of the same weight as the two
              status cards made the reference data shout louder than the state. The live scene is
              marked the way the neighbouring Hotkeys page marks anything: by color, not by a
              frame. */}
          {/* Own padding rather than CARD's: the rows carry their own vertical rhythm, so the
              card only needs to keep the first and last hairline off its edge. */}
          <div class="rounded border border-border bg-surface-inset px-3 py-1">
            <For each={probe()!.sceneNames}>
              {(name) => {
                const current = () => name === probe()?.currentScene;
                return (
                  <div class="flex items-center gap-2.5 border-b border-border/40 py-1.5 last:border-b-0">
                    {/* Same 4x4 box as <StatusLight>, so scene names line up with the status
                        text in the cards above and below instead of sitting 10px to its left. */}
                    <span class="grid h-4 w-4 shrink-0 place-items-center">
                      <span
                        class={
                          "h-1.5 w-1.5 rounded-full " +
                          (current() ? "bg-accent" : "bg-text-secondary opacity-40")
                        }
                      />
                    </span>
                    {/* Not flex-1: the chip reads as a label ON the scene, so it hugs the
                        name instead of floating at the far edge of a wide panel. */}
                    <span class={"min-w-0 truncate text-sm " + (current() ? "text-accent" : "text-text-primary")}>
                      {name}
                    </span>
                    <Show when={current()}>
                      <span class="shrink-0 rounded-full border border-accent-border px-2 py-0.5 text-[10px] text-accent">
                        current
                      </span>
                    </Show>
                  </div>
                );
              }}
            </For>
          </div>
          {/* Covers both "OBS named no scene" and "OBS named one that is not in this list",
              which otherwise leaves the highlight promise above unmet with no explanation. */}
          <Show when={!probe()!.sceneNames.includes(probe()!.currentScene ?? "")}>
            <p class="mt-2 text-[10px] leading-relaxed text-text-secondary">
              OBS did not name a scene from this list as live, so none is highlighted.
            </p>
          </Show>
        </Show>
      </Show>

      {/* ── Scene hotkey slots ────────────────────────────────────────────── */}
      {/* Scene hotkey slots: switch commands are also listed in Settings > Hotkeys (OBS
          group, global-assignable). This card configures slot resolution and edits keys inline
          using the capture state shared with ForgeSettings. Modes: name (default, pinned to a
          remembered scene name across OBS reorders) or position (follows OBS scene list order). */}
      <SectionHead title="Scene hotkey slots" />
      <div class={CARD}>
        <div class="flex flex-wrap items-center gap-2">
          <span class={SLOT_LABEL}>Slot targets</span>
          <div class="flex gap-1">
            <button
              type="button"
              onClick={() => setSceneSlotMode("name")}
              aria-pressed={sceneSlotConfig().mode === "name"}
              class={
                "rounded border px-2 py-0.5 text-xs " +
                (sceneSlotConfig().mode === "name"
                  ? "border-accent-border bg-accent/15 text-accent"
                  : "border-border text-text-secondary hover:text-text-primary")
              }
            >
              By name
            </button>
            <button
              type="button"
              onClick={() => setSceneSlotMode("position")}
              aria-pressed={sceneSlotConfig().mode === "position"}
              class={
                "rounded border px-2 py-0.5 text-xs " +
                (sceneSlotConfig().mode === "position"
                  ? "border-accent-border bg-accent/15 text-accent"
                  : "border-border text-text-secondary hover:text-text-primary")
              }
            >
              By position
            </button>
          </div>
          <Show when={props.onJump}>
            <button
              type="button"
              onClick={() => props.onJump?.("hotkeys")}
              title="Open the Hotkeys page, filtered to the OBS scene slots"
              class="ml-auto rounded border border-border px-2 py-0.5 text-[10px] text-text-secondary hover:border-accent hover:text-accent"
            >
              All hotkeys →
            </button>
          </Show>
        </div>
        <Show
          when={sceneSlotConfig().mode === "name"}
          fallback={
            <p class="mt-2 text-xs leading-relaxed text-text-secondary">
              Slot N switches to whichever scene sits at position N in OBS's scene list. If
              you reorder or rename scenes in OBS, the slots follow. To pin a slot to a
              specific scene instead, switch to By name.
            </p>
          }
        >
          <p class="mt-2 text-xs leading-relaxed text-text-secondary">
            Slot N switches to the scene you assign to it below. Renaming or reordering
            scenes in OBS does not change a slot; deleting an assigned scene leaves the
            slot disabled until you pick another.
          </p>
        </Show>

        {/* Slot rows: in name mode each row renders a select over live OBS scenes; in position
            mode rows preview the current target. Keys sit in a fixed-width right column so long
            global key labels never squeeze the select dropdowns. */}
        <div class="mt-2.5 flex flex-col gap-1 border-t border-border pt-2.5">
          <For each={Array.from({ length: SCENE_SLOT_COUNT }, (_, i) => i + 1)}>
            {(slot) => {
              const cmdId = `obs.scene.slot.${slot}`;
              const resolved = () => resolveSceneSlot(sceneSlotConfig(), slot, obs.scenes());
              const remembered = () => sceneSlotConfig().names[slot - 1];
              const keys = () => effectiveKeys(cmdId, []);
              const globalCombo = () => globalComboFor(cmdId);
              const capturingLocal = () => props.capturingId?.() === cmdId;
              const capturingGlobal = () => props.capturingGlobalId?.() === cmdId;
              return (
                <div class="flex items-center gap-2.5 py-0.5">
                  <span class="w-14 shrink-0 font-mono text-[10px] text-text-secondary">
                    slot {slot}
                  </span>
                  <Show
                    when={sceneSlotConfig().mode === "name"}
                    fallback={
                      // One call per render via an IIFE: two separate `resolved()` reads do not
                      // narrow each other, and Solid's <Show> cannot see through a fresh accessor.
                      (() => {
                        const r = resolved();
                        return (
                          <span
                            class={
                              "min-w-0 flex-1 truncate text-xs " +
                              (r.ok ? "text-text-primary" : "text-text-secondary opacity-60")
                            }
                          >
                            {r.ok ? r.scene : r.error}
                          </span>
                        );
                      })()
                    }
                  >
                    <select
                      value={remembered() ?? ""}
                      onChange={(e) => {
                        const value = e.currentTarget.value;
                        void assignSceneSlot(slot, value === "" ? null : value);
                      }}
                      class={
                        "min-w-0 flex-1 rounded border bg-surface-inset px-1.5 py-0.5 text-xs " +
                        (remembered() && !("scene" in resolved())
                          ? "border-warn/50 text-warn"
                          : "border-border text-text-primary")
                      }
                    >
                      <option value="">Not assigned</option>
                      <For each={obs.scenes()}>
                        {(name) => <option value={name}>{name}</option>}
                      </For>
                    </select>
                  </Show>
                  <Show when={sceneSlotConfig().mode === "name" && remembered() && !resolved().ok}>
                    <span class="shrink-0 rounded border border-warn/50 px-1.5 py-0.5 text-[9px] text-warn">
                      not in OBS
                    </span>
                  </Show>
                  {/* Fixed-width keys column: in-app bind pill (capture inline) + global pill
                      (capture inline, or desktop-owned on the portal backend). Width is stable
                      whether slots are bound or not, so the select keeps its size. */}
                  <span class="flex w-40 shrink-0 items-center justify-end gap-1">
                    <button
                      type="button"
                      onClick={() => props.beginCapture?.(capturingLocal() ? null : cmdId)}
                      title={capturingLocal() ? "Press the new key, or click again / Esc to cancel" : "In-app binding (fires while RetakeForge is focused). Click then press a key to rebind."}
                      class={
                        "rounded border px-1.5 py-0.5 font-mono text-[10px] " +
                        (capturingLocal()
                          ? "animate-pulse border-accent bg-accent-soft text-accent"
                          : keys().length
                            ? "border-border bg-surface-inset text-text-secondary hover:border-accent-border hover:text-text-primary"
                            : "border-dashed border-border bg-surface text-text-secondary/70 hover:border-accent-border hover:text-accent")
                      }
                    >
                      {capturingLocal() ? "press a key" : keys().length ? fmtKeys(keys()[0]) : "+ key"}
                    </button>
                    <Show
                      when={globalCombo()}
                      fallback={
                        <button
                          type="button"
                          onClick={() => props.beginGlobalCapture?.(capturingGlobal() ? null : cmdId)}
                          title="Make this a GLOBAL hotkey · fires even while another app (OBS) is focused"
                          class={
                            "rounded border border-dashed px-1.5 py-0.5 text-[10px] " +
                            (capturingGlobal()
                              ? "animate-pulse border-accent bg-accent-soft text-accent"
                              : "border-border text-text-secondary hover:border-accent-border hover:text-accent")
                          }
                        >
                          {capturingGlobal() ? "press a key" : "+ global"}
                        </button>
                      }
                    >
                      <button
                        type="button"
                        onClick={() => props.beginGlobalCapture?.(capturingGlobal() ? null : cmdId)}
                        title={capturingGlobal() ? "Press the new key, or click again / Esc to cancel" : "Registered OS-global · click then press a key to change it"}
                        class={
                          "rounded border px-1.5 py-0.5 font-mono text-[10px] " +
                          (capturingGlobal()
                            ? "animate-pulse border-accent bg-accent-soft text-accent"
                            : "border-accent-border bg-accent/10 text-accent hover:border-accent")
                        }
                      >
                        {capturingGlobal() ? "press a key" : fmtKeys(globalCombo() ?? "") + " ·G"}
                      </button>
                    </Show>
                  </span>
                </div>
              );
            }}
          </For>
        </div>
        <p class="mt-2 text-[10px] leading-relaxed text-text-secondary">
          Global binds (·G) fire even while OBS is focused. All hotkeys, including these,
          also live on the Hotkeys page.
        </p>
      </div>

      {/* ── Advanced Scene Switcher ───────────────────────────────────────── */}
      {/* Presence comes from a deliberately invalid vendor request: obs-websocket answers
          "no vendor" or "no request", which tells us the plugin is absent or present without
          running anything inside it. Any other answer stays `unknown` rather than a guess. */}
      <SectionHead title="Advanced Scene Switcher" />
      <div class={CARD}>
        <div class="flex items-center gap-2.5" role="status" aria-live="polite">
          <StatusLight tone={assView().tone} busy={probing()} />
          <span class="min-w-0 flex-1 text-sm font-medium text-text-primary">
            {assView().headline}
          </span>
        </div>
        <p class={CARD_BODY}>{assView().body}</p>
        {/* The hint is the do-this-next, which the automation verdicts require wherever the page
            reports something the user cannot act on. It gets the slot material so it reads as a
            thing to do rather than as a third gray paragraph of explanation. */}
        <Show when={assView().hint}>
          {(h) => (
            <div class={"mt-2.5 " + SLOT}>
              <div class={SLOT_LABEL}>Next step</div>
              <p class="mt-1 text-[11px] leading-relaxed text-text-secondary">{h()}</p>
            </div>
          )}
        </Show>
      </div>

      {/* ── Try it ────────────────────────────────────────────────────────── */}
      {/* Shown only when obs-websocket confirmed the vendor. Offering these against a plugin
          we know is absent would be a row of buttons whose only possible result is a failure
          message the page could already have written itself. */}
      <Show when={assConfirmed()}>
        {/* Neutral, and deliberately NOT the warn-tinted `exp` badge the mode switcher uses
            (AppFrame.tsx: `bg-warn/15 text-warn`). On this page warn already carries one
            specific meaning, "the request did not land", and it is used a few lines below for
            exactly that. A standing amber label on the section head would make the same color
            mean two different things inside one card. Consistency of MEANING wins over
            consistency of swatch when they disagree. */}
        <SectionHead
          title="Try it"
          meta={
            // Same chip the settings search results use for their tab tags, so a reader who has
            // seen one on another page has already learned to read this one.
            <span class="rounded bg-surface-overlay px-1.5 py-0.5 text-[10px] font-medium text-text-secondary">
              experimental
            </span>
          }
        />
        <div class={CARD}>
          <p class="text-xs leading-relaxed text-text-secondary">
            These send one real request to the plugin. OBS confirms that it received the
            request, not that a macro ran, so watch OBS for the effect. Test actions are
            refused while RetakeForge is recording.
          </p>

          {/* Two slots on a bench, not two more sections. Full-width rules between them read as
              section breaks, which is exactly the wrong signal: these are sibling instruments
              inside one card, and the slot material is the same one the version readouts use. */}
          <div class="mt-2.5 flex flex-col gap-2">
            <ActionRow
              label="Run macro"
              help="Type the macro name exactly as it appears in Advanced Scene Switcher."
              placeholder="Macro name"
              emptyHint="Enter a macro name to enable Run."
              runTitle="Ask Advanced Scene Switcher to run this macro. It can change what OBS is doing."
              buttonLabel="Run"
              value={macroName}
              onInput={setMacroName}
              onRun={() => void runMacro()}
              running={() => busy() === "macro"}
              blocked={() => probing() || (busy() !== "" && busy() !== "macro")}
              outcome={macroOutcome}
              clearOutcome={() => setMacroOutcome(undefined)}
            />
            <ActionRow
              label="Send message"
              help="Macros with a WebSocket condition react to messages."
              placeholder="Message text"
              emptyHint="Enter a message to enable Send."
              runTitle="Send this message to Advanced Scene Switcher. A macro listening for it can change what OBS is doing."
              buttonLabel="Send"
              value={messageText}
              onInput={setMessageText}
              onRun={() => void sendMessage()}
              running={() => busy() === "message"}
              blocked={() => probing() || (busy() !== "" && busy() !== "message")}
              outcome={messageOutcome}
              clearOutcome={() => setMessageOutcome(undefined)}
            />
          </div>
        </div>
      </Show>

      <ObsIntegrationReport client={props.integrationClient} />

      {/* Show persistence note only when the shared AppSettings channel is present. */}
      <Show when={props.appSettings}>
        <p class="mt-6 border-t border-border pt-3 text-[10px] leading-relaxed text-text-secondary">
          Automation preferences will be saved on this computer with your other RetakeForge
          settings. They never include your OBS password.
        </p>
      </Show>
    </>
  );
}

/**
 * One test action: a label, a text field, a button, and the slot where the result lands.
 *
 * Three rules it exists to enforce in one place:
 *   - Any inert control must explain why it cannot be pressed. The button
 *     carries a different `title` for each reason it is inert (empty field, another call in
 *     flight, this call in flight), and an empty field also gets a VISIBLE hint, because a
 *     tooltip on a disabled button is not a reliable way to be told something.
 *   - The result is never summarized. `outcome.detail` is the backend sentence that draws the
 *     line between "OBS accepted this" and "the macro ran", and shortening it would erase
 *     exactly the part that keeps the page honest.
 *   - The result belongs to the target that was SENT. Editing the field clears it, because a
 *     sentence about a request is only true of the macro name that request carried. Leaving
 *     "OBS accepted the request." sitting under a name that was never sent is the same class
 *     of false claim the rest of this page is built to avoid, just aimed at the target instead
 *     of at the outcome.
 */
function ActionRow(props: {
  label: string;
  help: string;
  placeholder: string;
  emptyHint: string;
  runTitle: string;
  buttonLabel: string;
  value: Accessor<string>;
  onInput: (v: string) => void;
  onRun: () => void;
  /** This row's own call is in flight. */
  running: Accessor<boolean>;
  /** Another OBS call (the other row, or the page check) is in flight, so this one waits. */
  blocked: Accessor<boolean>;
  outcome: Accessor<AutomationOutcome | undefined>;
  /** Drop the displayed result. Called on every edit; see the third rule above. */
  clearOutcome: () => void;
}) {
  const empty = () => !props.value().trim();
  const disabled = () => empty() || props.running() || props.blocked();
  const reason = () => {
    if (props.running()) return "Waiting for OBS to answer.";
    if (props.blocked()) return "Waiting for the current OBS request to finish.";
    if (empty()) return props.emptyHint;
    return props.runTitle;
  };
  return (
    <div class={SLOT}>
      <div class={"mb-1.5 " + SLOT_LABEL}>{props.label}</div>
      <div class="flex items-center gap-2">
        <input
          type="text"
          class={FIELD}
          placeholder={props.placeholder}
          value={props.value()}
          onInput={(e) => {
            props.onInput(e.currentTarget.value);
            // The previous result described the previous target. Setting the signal to
            // `undefined` when it already is one is a no-op in Solid, so this is free on
            // keystrokes in an untouched row.
            props.clearOutcome();
          }}
          // Enter is the expected way out of a single-field row. Guarded by the same
          // conditions as the button so it cannot bypass them.
          onKeyDown={(e) => {
            if (e.key === "Enter" && !disabled()) props.onRun();
          }}
          aria-label={props.label}
        />
        <button
          onClick={() => props.onRun()}
          disabled={disabled()}
          title={reason()}
          class={ACTION_BTN}
        >
          {props.running() ? "…" : props.buttonLabel}
        </button>
      </div>
      <p class="mt-1.5 text-[10px] leading-relaxed text-text-secondary">{props.help}</p>
      {/* One slot, so a hint and a result never stack and shift the row below.

          `role="status" aria-live="polite"` sits on the ALWAYS-PRESENT wrapper, not on the
          result paragraph. A live region that is created together with its content is generally
          not announced: assistive tech watches an existing region for changes, so a region born
          populated has nothing to report. */}
      <div role="status" aria-live="polite">
        <Show
          when={props.outcome()}
          fallback={
            <Show when={empty()}>
              <p class="mt-1.5 text-[10px] leading-relaxed text-text-secondary opacity-70">
                {props.emptyHint}
              </p>
            </Show>
          }
        >
          {(o) => (
            // Recessed readout. Pressing a button and getting back gray body text the same
            // weight as the standing help line made the answer the hardest thing in the row to
            // find. A frame says "the machine replied" without saying "this went well": the
            // color stays neutral because an accepted request is not a macro that ran.
            <p
              class={
                "mt-2 flex items-start gap-2 rounded border border-border bg-surface-inset " +
                "px-2 py-1.5 text-[11px] leading-relaxed " +
                (o().accepted ? "text-text-secondary" : "text-warn")
              }
            >
              <span
                class={
                  "mt-1 h-1.5 w-1.5 shrink-0 rounded-full " +
                  (o().accepted ? "bg-text-secondary" : "bg-warn")
                }
              />
              <span class="min-w-0">{o().detail}</span>
            </p>
          )}
        </Show>
      </div>
    </div>
  );
}

/**
 * Status light: a small dot inside a soft halo of the same hue. The halo is what keeps an
 * unreachable OBS from reading as an alarm — the mark is legible at a glance without a
 * saturated blob, and the card around it never changes color. `busy` pulses it so a
 * re-check is visible without the layout moving.
 */
function StatusLight(props: { tone: Tone; busy?: boolean }) {
  const HALO = {
    ok: "bg-success/15",
    warn: "bg-warn/15",
    bad: "bg-danger/15",
    idle: "bg-text-secondary/15",
  } as const;
  const DOT = {
    ok: "bg-success",
    warn: "bg-warn",
    bad: "bg-danger",
    idle: "bg-text-secondary",
  } as const;
  return (
    <span
      class={
        "grid h-4 w-4 shrink-0 place-items-center rounded-full " +
        HALO[props.tone] +
        (props.busy ? " animate-pulse" : "")
      }
    >
      <span class={"h-2 w-2 rounded-full " + DOT[props.tone]} />
    </span>
  );
}
