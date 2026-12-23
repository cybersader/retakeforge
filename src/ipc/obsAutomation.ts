/**
 * obsAutomation IPC — typed wrapper over the Rust `obs_automation_*` Tauri commands
 * (src-tauri/src/obs_automation/mod.rs). It covers the read-only diagnostic, explicit
 * Advanced Scene Switcher test actions, and the runtime-only monitor-follow controller.
 * Monitor-follow state comes from one initial read plus `obs-automation-state-changed` events.
 *
 * Wire format is camelCase on both sides (serde `rename_all = "camelCase"` <-> these types),
 * so there is no field mapping. Rust `Option<T>` serializes to `null`, hence `| null`.
 */
import { hasTauri } from "../lib/globalKeymap";
import { log } from "../logger";

/**
 * Advanced Scene Switcher detection. A runtime state that resets to `unknown` on every boot
 * (it is never persisted), because it is only ever a claim about the OBS we just talked to.
 *
 * The ladder the backend implements (mod.rs `classify_vendor_presence`):
 *   - `unknown`       nothing licenses a claim: the check did not run, did not finish, or OBS
 *                     answered wording this build does not recognize.
 *   - `not-installed` obs-websocket does not know the vendor name at all.
 *   - `installed`     obs-websocket knows the vendor: it rejected our deliberately bogus
 *                     request TYPE rather than the vendor name. Says NOTHING about macros.
 *   - `verified`      reserved for the unbuilt nonce-echo diagnostic macro. No backend path
 *                     produces it today, so a UI branch for it is inert on purpose.
 *
 * The backend emits `"not-installed"` via Rust `AssStatus` (`serde(rename_all = "kebab-case")`).
 */
export type AssStatus = "unknown" | "installed" | "not-installed" | "verified";

/**
 * What `obs_automation_probe` reports. Every version field is nullable because a probe
 * that never reached OBS knows none of them, and the page must not invent values.
 *
 * `reachable` means the WebSocket handshake succeeded. A probe can be `reachable: true`
 * and still carry an `error`: one of the two requests (GetVersion, GetSceneList) failed
 * after connecting, and the fields that request would have filled stay empty.
 */
export interface ObsAutomationProbe {
  reachable: boolean;
  /**
   * Did we actually look? `false` only in the browser/sim build, where there is no bridge to
   * OBS at all. Frontend-only: the backend never sends this field, so it is filled in by the
   * wrapper. `reachable: false` with `looked: false` means "not checked", NOT "not reachable",
   * and the page must not render a failure dot or a check time for it.
   */
  looked: boolean;
  obsVersion: string | null;
  websocketVersion: string | null;
  rpcVersion: number | null;
  /** The label OBS reports for itself. OBS guarantees no particular value, so never branch on it. */
  platform: string | null;
  /** Scene names in the order OBS listed them. Empty is "we were not told", not "OBS has no scenes". */
  sceneNames: string[];
  /** Current program scene, if OBS reported one. `null` is "OBS did not say". */
  currentScene: string | null;
  assStatus: AssStatus;
  /**
   * One sentence explaining WHY `assStatus` says what it says. Backend-authored and already
   * sanitized (single line, bounded length, no raw error chain, no em-dash), so it is safe to
   * render verbatim. `null` when the probe never got far enough to check at all, in which case
   * `error` already carries the reason and repeating it would just say the same thing twice.
   */
  assStatusDetail: string | null;
  /** Already normalized and user-safe by the backend. Never contains a raw error chain. */
  error: string | null;
}

/**
 * The closed set of Advanced Scene Switcher actions the backend can perform. Mirrors the Rust
 * `ObsAutomationAction` enum, which is internally tagged on `kind` with kebab-case names, so
 * these object literals go over the wire unchanged.
 *
 * Adding an action here alone does nothing: the Rust enum owns the vendor request shape.
 */
export type ObsAutomationAction =
  | { kind: "run-macro"; name: string }
  | { kind: "set-variable"; name: string; value: string }
  | { kind: "send-message"; message: string };

/**
 * What came back from one automation action.
 *
 * `accepted` means obs-websocket returned success for the request, and nothing more. The
 * Advanced Scene Switcher vendor API has no per-target feedback: running a missing macro
 * still answers success. Because `accepted: true` never proves execution, render `detail`
 * from the backend rather than inventing a "Done" status.
 *
 * `accepted: false` covers both "RetakeForge refused to try" (recording guard, blank target)
 * and "we tried and OBS did not take it", which is deliberate: the page needs exactly one shape
 * for "it did not happen".
 */
export interface AutomationOutcome {
  accepted: boolean;
  /** User-safe sentence. Never empty, so it can always be rendered on its own. */
  detail: string;
}

export type MonitorFollowPhase =
  | "off"
  | "arming"
  | "following-stable"
  | "candidate"
  | "switch-pending"
  | "manual-hold"
  | "health-hold"
  | "safety-hold"
  | "fault-latched";

export type MonitorFollowBlockReason =
  | "permit-off"
  | "no-sensor-session"
  | "sensor-held"
  | "sensor-unavailable"
  | "lease-expired"
  | "sensor-stale"
  | "invalid-generation"
  | "topology-unknown"
  | "topology-mismatch"
  | "monitor-unmapped"
  | "obs-disconnected"
  | "obs-reconciling"
  | "assignment-active"
  | "obs-file-recording"
  | "stream-external"
  | "stream-unknown"
  | "manual-override"
  | "actuation-indeterminate"
  | "target-unavailable"
  | "pointer-boundary"
  | "pointer-gap"
  | "scene-binding-invalidated"
  | "scene-collection-changed";

export type MonitorFollowSensorCapability = "qualified" | "held" | "unavailable";
export type MonitorFollowStreamSafety = "inactive" | "verified-local" | "external" | "unknown";

export interface MonitorFollowSceneIdentity {
  name: string;
  uuid: string | null;
}

/** Authoritative runtime state. Every field resets with the desktop app process. */
export interface MonitorFollowSnapshot {
  phase: MonitorFollowPhase;
  permitAllowed: boolean;
  blockReason: MonitorFollowBlockReason | null;
  stableOutputId: string | null;
  candidateOutputId: string | null;
  desiredSceneName: string | null;
  observedScene: MonitorFollowSceneIdentity | null;
  sensorCapability: MonitorFollowSensorCapability | null;
  topologyRevision: number | null;
  topologyAuthorized: boolean;
  connectionGeneration: number | null;
  pendingActuationSequence: number | null;
  resumeRequired: boolean;
  obsConnected: boolean;
  obsDetail: string | null;
  assignmentActive: boolean;
  obsFileRecording: boolean;
  streamSafety: MonitorFollowStreamSafety;
  platformSensorAvailable: boolean;
  /** Frontend-only. False in the plain browser and demo harness. */
  desktopAvailable: boolean;
}

type BackendMonitorFollowSnapshot = Omit<MonitorFollowSnapshot, "desktopAvailable">;

export type KwinHandshakeState = "disconnected" | "connected" | "stale" | "incompatible";

export interface LogicalRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface KwinOutputStatus {
  key: string;
  label: string;
  logicalBounds: LogicalRect;
  devicePixelRatio: number;
}

export interface KwinSensorStatus {
  supportedSession: boolean;
  sessionDetail: string;
  requiredToolsAvailable: boolean;
  packageInstalled: boolean;
  packageEnabled: boolean;
  packageLoaded: boolean;
  handshake: KwinHandshakeState;
  protocolVersion: number;
  topologyFingerprint: string | null;
  topologyRevision: number | null;
  outputs: KwinOutputStatus[];
  error: string | null;
}

export interface ObsSetupEvidence {
  sceneCollectionIdentity: string;
  sceneNames: string[];
}

export interface MonitorSceneNameProposal {
  outputKey: string;
  outputLabel: string;
  baseName: string;
  exactName: string;
  collisionAdjusted: boolean;
}

export interface MonitorSceneCreationPreview {
  topologyFingerprint: string;
  topologyRevision: number;
  sceneCollectionIdentity: string;
  creationCount: number;
  proposals: MonitorSceneNameProposal[];
}

export interface MonitorSceneCreationRequest {
  topologyFingerprint: string;
  topologyRevision: number;
  sceneCollectionIdentity: string;
  sceneNames: string[];
}

export type MonitorSceneCreationItemStatus =
  | "created"
  | "collision"
  | "failed"
  | "indeterminate"
  | "not-attempted";

export interface MonitorSceneCreationItemResult {
  sceneName: string;
  status: MonitorSceneCreationItemStatus;
  detail: string | null;
}

export type ProgramScenePreservation = "preserved" | "changed-externally" | "unknown";

export interface MonitorSceneCreationResult {
  sceneCollectionIdentity: string;
  items: MonitorSceneCreationItemResult[];
  finalEvidence: ObsSetupEvidence | null;
  programScenePreservation: ProgramScenePreservation;
  detail: string | null;
}

export interface MonitorFollowBindingPreference {
  outputKey: string;
  sceneName: string;
}

export interface MonitorFollowSetupState {
  sensor: KwinSensorStatus;
  obs: ObsSetupEvidence | null;
  sceneCreationPreview: MonitorSceneCreationPreview | null;
  savedTopologyFingerprint: string | null;
  savedBindings: MonitorFollowBindingPreference[];
  topologyVerified: boolean;
}

export interface MonitorFollowBindingInput {
  outputKey: string;
  sceneName: string;
}

export interface ObsAutomationClient {
  probe: (password?: string | null) => Promise<ObsAutomationProbe>;
  monitorFollowState: () => Promise<MonitorFollowSnapshot>;
  onMonitorFollowState: (
    handler: (snapshot: MonitorFollowSnapshot) => void,
  ) => Promise<() => void>;
  setMonitorSwitchingAllowed: (
    allowed: boolean,
    password?: string | null,
  ) => Promise<MonitorFollowSnapshot>;
  resumeMonitorFollow: () => Promise<MonitorFollowSnapshot>;
  monitorFollowSetupState: () => Promise<MonitorFollowSetupState>;
  createMonitorScenes: (
    request: MonitorSceneCreationRequest,
  ) => Promise<MonitorSceneCreationResult>;
  setupKwinSensor: () => Promise<KwinSensorStatus>;
  disableKwinSensor: () => Promise<KwinSensorStatus>;
  removeKwinSensor: () => Promise<KwinSensorStatus>;
  kwinSensorStatus: () => Promise<KwinSensorStatus>;
  verifyMonitorFollowBindings: (
    topologyFingerprint: string,
    topologyRevision: number,
    bindings: MonitorFollowBindingInput[],
  ) => Promise<MonitorFollowSnapshot>;
  invalidateMonitorFollowBindings: () => Promise<void>;
  execute: (
    action: ObsAutomationAction,
    password?: string | null,
  ) => Promise<AutomationOutcome>;
}

/**
 * Shown when there is no Tauri bridge (vite dev server, sim harness, docs screenshots).
 * The page still renders its whole shape; it just says plainly that it cannot look.
 */
export const NO_TAURI_MESSAGE = "Automation diagnostics need the desktop app.";

/** The same "there is no bridge" fact, phrased for an action rather than a diagnostic. */
export const NO_TAURI_ACTION_MESSAGE = "Automation actions need the desktop app.";

/** Shown when the backend accepted the call but nothing came back inside the deadline. */
export const PROBE_TIMEOUT_MESSAGE =
  "The check did not finish. OBS may not be responding.";

/**
 * Deliberately does NOT say the action was cancelled. The backend may still be mid-connect,
 * so the only honest statement is that we stopped waiting and do not know the result.
 */
export const ACTION_TIMEOUT_MESSAGE =
  "The request did not finish in time, so RetakeForge does not know whether OBS ran it.";

/** An invoke that failed for a reason the backend never authored (a fault on our side). */
export const ACTION_FAULT_MESSAGE =
  "The request could not run. The RetakeForge log has the detail.";

export const MONITOR_FOLLOW_TIMEOUT_MESSAGE =
  "The monitor-follow request did not finish. Automatic scene changes remain held.";

export const MONITOR_FOLLOW_FAULT_MESSAGE =
  "The monitor-follow request could not run. Automatic scene changes remain held.";

export const SCENE_CREATION_TIMEOUT_MESSAGE =
  "Scene creation did not finish in time. OBS may have created one or more scenes. Refresh before trying again.";

export const SCENE_CREATION_FAULT_MESSAGE =
  "Scene creation could not run. The RetakeForge log has the detail.";

/** How long to wait on the backend before giving the page a way out. */
const PROBE_TIMEOUT_MS = 15_000;

/**
 * Actions get the same budget as the probe. The backend already bounds its own connect (5s)
 * and request (5s), so this is a backstop against an invoke that never settles, which would
 * otherwise leave the button disabled forever.
 */
const ACTION_TIMEOUT_MS = 15_000;
const SCENE_CREATION_BASE_TIMEOUT_MS = 30_000;
const SCENE_CREATION_PER_ITEM_TIMEOUT_MS = 10_000;
const SCENE_CREATION_MAX_TIMEOUT_MS = 300_000;

function sceneCreationTimeoutMs(count: number): number {
  return Math.min(
    SCENE_CREATION_MAX_TIMEOUT_MS,
    SCENE_CREATION_BASE_TIMEOUT_MS + Math.max(1, count) * SCENE_CREATION_PER_ITEM_TIMEOUT_MS,
  );
}

/** A probe that reached nothing and therefore claims nothing. */
function unreachable(error: string, looked = true): ObsAutomationProbe {
  return {
    reachable: false,
    looked,
    obsVersion: null,
    websocketVersion: null,
    rpcVersion: null,
    platform: null,
    sceneNames: [],
    currentScene: null,
    assStatus: "unknown",
    assStatusDetail: null,
    error,
  };
}

/**
 * Race a promise against a deadline, always clearing the timer. Shared so the probe and an
 * action cannot drift into two different definitions of "we stopped waiting".
 */
function withDeadline<T>(work: Promise<T>, ms: number, onLate: () => T): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const deadline = new Promise<T>((resolve) => {
    timer = setTimeout(() => resolve(onLate()), ms);
  });
  return Promise.race([work, deadline]).finally(() => clearTimeout(timer));
}

function withRejectingDeadline<T>(work: Promise<T>, ms: number, message: string): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const deadline = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error(message)), ms);
  });
  return Promise.race([work, deadline]).finally(() => clearTimeout(timer));
}

export function unavailableMonitorFollowSnapshot(): MonitorFollowSnapshot {
  return {
    phase: "off",
    permitAllowed: false,
    blockReason: "permit-off",
    stableOutputId: null,
    candidateOutputId: null,
    desiredSceneName: null,
    observedScene: null,
    sensorCapability: "unavailable",
    topologyRevision: null,
    topologyAuthorized: false,
    connectionGeneration: null,
    pendingActuationSequence: null,
    resumeRequired: false,
    obsConnected: false,
    obsDetail: "Monitor switching needs the desktop app.",
    assignmentActive: false,
    obsFileRecording: false,
    streamSafety: "unknown",
    platformSensorAvailable: false,
    desktopAvailable: false,
  };
}

function unavailableSetupState(): MonitorFollowSetupState {
  return {
    sensor: {
      supportedSession: false,
      sessionDetail: "The KWin sensor needs the desktop app on KDE Plasma 6 Wayland.",
      requiredToolsAvailable: false,
      packageInstalled: false,
      packageEnabled: false,
      packageLoaded: false,
      handshake: "disconnected",
      protocolVersion: 1,
      topologyFingerprint: null,
      topologyRevision: null,
      outputs: [],
      error: null,
    },
    obs: null,
    sceneCreationPreview: null,
    savedTopologyFingerprint: null,
    savedBindings: [],
    topologyVerified: false,
  };
}

function stampMonitorFollow(snapshot: BackendMonitorFollowSnapshot): MonitorFollowSnapshot {
  return { ...snapshot, desktopAvailable: true };
}

/**
 * Tauri itself rejects with a `String` for failures it authors, not just for a command's own
 * `Err(String)`. Argument deserialization and an unknown command both produce raw framework
 * prose naming Rust identifiers, which has no business in a settings row.
 *
 * Matched on shape rather than on an exact message: these are Tauri's wordings, not a contract.
 * A false positive costs the user the generic fault sentence plus a log line, which is strictly
 * better than pasting `invalid args \`action\` for command \`obs_automation_execute\`` into the UI.
 */
const FRAMEWORK_REJECTION = [
  /^invalid args\b/i,
  /\bfor command\b/i,
  /^command .* not found/i,
  /^unknown command\b/i,
];

/**
 * A Tauri command declared `Result<T, String>` rejects with that exact string, so a rejection
 * is usually the backend's own user-safe refusal (the recording guard, a blank target) and must
 * be shown as written rather than replaced with a generic message.
 *
 * Two things disqualify a rejection from being rendered: anything that is not a non-empty
 * string (a fault on our side, never a sentence the backend wrote), and anything shaped like
 * Tauri's own framework prose. The genuine backend refusals are all fixed constants
 * (`RECORDING_GUARD_MESSAGE` and the three `validate_action` sentences in
 * `src-tauri/src/obs_automation/mod.rs`), so nothing user-safe matches these patterns.
 */
function backendRefusal(e: unknown): string | null {
  if (typeof e !== "string" || !e.trim()) return null;
  return FRAMEWORK_REJECTION.some((re) => re.test(e)) ? null : e;
}

function monitorFollowFailure(e: unknown): Error {
  if (e instanceof Error && e.message === MONITOR_FOLLOW_TIMEOUT_MESSAGE) return e;
  return new Error(backendRefusal(e) ?? MONITOR_FOLLOW_FAULT_MESSAGE);
}

function setupFailure(e: unknown): Error {
  if (e instanceof Error && e.message === MONITOR_FOLLOW_TIMEOUT_MESSAGE) return e;
  return new Error(
    backendRefusal(e) ?? "The KWin sensor request could not run. The RetakeForge log has the detail.",
  );
}

function sceneCreationFailure(e: unknown): Error {
  if (e instanceof Error && e.message === SCENE_CREATION_TIMEOUT_MESSAGE) return e;
  return new Error(backendRefusal(e) ?? SCENE_CREATION_FAULT_MESSAGE);
}

/**
 * Reads the persisted OBS WebSocket password (`lib/useObsControl.ts` writes this key)
 * from one place for the Automation surface.
 */
const OBS_PASSWORD_KEY = "rf-obs-password";

export function storedObsPassword(): string | null {
  try {
    if (typeof localStorage === "undefined") return null;
    return localStorage.getItem(OBS_PASSWORD_KEY) || null;
  } catch {
    return null; // storage blocked (private mode, embedded webview policy)
  }
}

export const obsAutomationIpc: ObsAutomationClient = {
  /**
   * Read-only OBS capability probe. Never changes OBS state, never runs a macro, never
   * issues a vendor request. Safe to re-run from a Refresh button.
   *
   * Always resolves, and always inside `PROBE_TIMEOUT_MS`: an unreachable OBS comes back as
   * `reachable: false` plus a normalized `error`, not as a rejection. A rejection here means
   * an internal backend fault, which this wrapper converts into the same shape so callers
   * have exactly one path to render.
   *
   * The deadline is the page's only exit from a wedged call. The backend bounds its own
   * connect and requests, so this is a backstop against the invoke itself never settling,
   * which would otherwise leave Refresh disabled reading "Checking" forever.
   *
   * @param password Overrides the stored OBS WebSocket password. Omit to use the stored one.
   */
  probe: async (password?: string | null): Promise<ObsAutomationProbe> => {
    // No bridge means we never looked. `looked: false` keeps the page from drawing a
    // failure dot or a check time over a check that did not happen.
    if (!hasTauri()) return unreachable(NO_TAURI_MESSAGE, false);
    const pw = password === undefined ? storedObsPassword() : password;
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      const probe = await withDeadline(
        invoke<ObsAutomationProbe>("obs_automation_probe", { password: pw }),
        PROBE_TIMEOUT_MS,
        () => unreachable(PROBE_TIMEOUT_MESSAGE),
      );
      // `looked` is frontend-only, so a real backend probe has to be stamped here.
      const stamped: ObsAutomationProbe = { ...probe, looked: true };
      log.info(
        "obs",
        `automation probe reachable=${stamped.reachable} scenes=${stamped.sceneNames.length} ass=${stamped.assStatus}`,
      );
      return stamped;
    } catch (e) {
      // console.warn never reaches logs/retakeforge.log — go through the logger.
      log.warn("obs", `automation probe failed: ${e}`);
      return unreachable("The diagnostic could not run. The RetakeForge log has the detail.");
    }
  },

  /** Initial authoritative monitor-follow state. Browser/demo mode returns unavailable. */
  monitorFollowState: async (): Promise<MonitorFollowSnapshot> => {
    if (!hasTauri()) return unavailableMonitorFollowSnapshot();
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      const snapshot = await withRejectingDeadline(
        invoke<BackendMonitorFollowSnapshot>("obs_automation_state"),
        ACTION_TIMEOUT_MS,
        MONITOR_FOLLOW_TIMEOUT_MESSAGE,
      );
      return stampMonitorFollow(snapshot);
    } catch (e) {
      log.warn("obs", `monitor-follow state failed: ${e}`);
      return unavailableMonitorFollowSnapshot();
    }
  },

  /** Subscribe once to authoritative state changes. Returns a no-op in browser/demo mode. */
  onMonitorFollowState: async (
    handler: (snapshot: MonitorFollowSnapshot) => void,
  ): Promise<() => void> => {
    if (!hasTauri()) return () => undefined;
    try {
      const { listen } = await import("@tauri-apps/api/event");
      return await listen<BackendMonitorFollowSnapshot>(
        "obs-automation-state-changed",
        (event) => handler(stampMonitorFollow(event.payload)),
      );
    } catch (e) {
      log.warn("obs", `monitor-follow event subscription failed: ${e}`);
      return () => undefined;
    }
  },

  /** Runtime-only permit. It always resets off when the desktop app restarts. */
  setMonitorSwitchingAllowed: async (
    allowed: boolean,
    password?: string | null,
  ): Promise<MonitorFollowSnapshot> => {
    if (!hasTauri()) return unavailableMonitorFollowSnapshot();
    const pw = password === undefined ? storedObsPassword() : password;
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      const snapshot = await withRejectingDeadline(
        invoke<BackendMonitorFollowSnapshot>(
          "obs_automation_set_monitor_switching_allowed",
          { allowed, password: pw },
        ),
        ACTION_TIMEOUT_MS,
        MONITOR_FOLLOW_TIMEOUT_MESSAGE,
      );
      log.info("obs", `monitor-follow permit allowed=${snapshot.permitAllowed}`);
      return stampMonitorFollow(snapshot);
    } catch (e) {
      log.warn("obs", `monitor-follow permit failed: ${e}`);
      throw monitorFollowFailure(e);
    }
  },

  /** Clear a controller hold only when the authoritative snapshot says Resume is required. */
  resumeMonitorFollow: async (): Promise<MonitorFollowSnapshot> => {
    if (!hasTauri()) return unavailableMonitorFollowSnapshot();
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      const snapshot = await withRejectingDeadline(
        invoke<BackendMonitorFollowSnapshot>("obs_automation_resume_follow"),
        ACTION_TIMEOUT_MS,
        MONITOR_FOLLOW_TIMEOUT_MESSAGE,
      );
      log.info("obs", "monitor-follow resume requested");
      return stampMonitorFollow(snapshot);
    } catch (e) {
      log.warn("obs", `monitor-follow resume failed: ${e}`);
      throw monitorFollowFailure(e);
    }
  },

  /** Read the current KWin package, handshake, topology, OBS inventory, and saved mappings. */
  monitorFollowSetupState: async (): Promise<MonitorFollowSetupState> => {
    if (!hasTauri()) return unavailableSetupState();
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      return await withRejectingDeadline(
        invoke<MonitorFollowSetupState>("monitor_follow_setup_state"),
        ACTION_TIMEOUT_MS,
        MONITOR_FOLLOW_TIMEOUT_MESSAGE,
      );
    } catch (e) {
      log.warn("obs", `monitor-follow setup state failed: ${e}`);
      throw setupFailure(e);
    }
  },

  /** Create only the exact empty scenes confirmed in the backend-authored preview. */
  createMonitorScenes: async (
    request: MonitorSceneCreationRequest,
  ): Promise<MonitorSceneCreationResult> => {
    if (!hasTauri()) throw new Error(NO_TAURI_ACTION_MESSAGE);
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      const result = await withRejectingDeadline(
        invoke<MonitorSceneCreationResult>("monitor_follow_create_scenes", { request }),
        sceneCreationTimeoutMs(request.sceneNames.length),
        SCENE_CREATION_TIMEOUT_MESSAGE,
      );
      const counts = result.items.reduce<Record<string, number>>((summary, item) => {
        summary[item.status] = (summary[item.status] ?? 0) + 1;
        return summary;
      }, {});
      log.info(
        "obs",
        `monitor scene creation count=${result.items.length} statuses=${JSON.stringify(counts)}`,
      );
      return result;
    } catch (e) {
      log.warn("obs", `monitor scene creation failed count=${request.sceneNames.length}: ${e}`);
      throw sceneCreationFailure(e);
    }
  },

  /** Explicitly install or re-enable the bundled emit-only KWin sensor. */
  setupKwinSensor: async (): Promise<KwinSensorStatus> => {
    if (!hasTauri()) return unavailableSetupState().sensor;
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      return await withRejectingDeadline(
        invoke<KwinSensorStatus>("kwin_sensor_setup"),
        ACTION_TIMEOUT_MS,
        MONITOR_FOLLOW_TIMEOUT_MESSAGE,
      );
    } catch (e) {
      log.warn("obs", `KWin sensor setup failed: ${e}`);
      throw setupFailure(e);
    }
  },

  /** Explicitly unload and disable the KWin sensor while leaving its package installed. */
  disableKwinSensor: async (): Promise<KwinSensorStatus> => {
    if (!hasTauri()) return unavailableSetupState().sensor;
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      return await withRejectingDeadline(
        invoke<KwinSensorStatus>("kwin_sensor_disable"),
        ACTION_TIMEOUT_MS,
        MONITOR_FOLLOW_TIMEOUT_MESSAGE,
      );
    } catch (e) {
      log.warn("obs", `KWin sensor disable failed: ${e}`);
      throw setupFailure(e);
    }
  },

  /** Explicitly disable and remove the KWin sensor package. */
  removeKwinSensor: async (): Promise<KwinSensorStatus> => {
    if (!hasTauri()) return unavailableSetupState().sensor;
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      return await withRejectingDeadline(
        invoke<KwinSensorStatus>("kwin_sensor_remove"),
        ACTION_TIMEOUT_MS,
        MONITOR_FOLLOW_TIMEOUT_MESSAGE,
      );
    } catch (e) {
      log.warn("obs", `KWin sensor remove failed: ${e}`);
      throw setupFailure(e);
    }
  },

  /** Read the current KWin sensor status (carries the output key → friendly label map). */
  kwinSensorStatus: async (): Promise<KwinSensorStatus> => {
    if (!hasTauri()) return unavailableSetupState().sensor;
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      return await withRejectingDeadline(
        invoke<KwinSensorStatus>("kwin_sensor_status"),
        ACTION_TIMEOUT_MS,
        MONITOR_FOLLOW_TIMEOUT_MESSAGE,
      );
    } catch (e) {
      log.warn("obs", `KWin sensor status failed: ${e}`);
      throw setupFailure(e);
    }
  },

  /** Verify exact output mappings against the current KWin topology and OBS collection. */
  verifyMonitorFollowBindings: async (
    topologyFingerprint: string,
    topologyRevision: number,
    bindings: MonitorFollowBindingInput[],
  ): Promise<MonitorFollowSnapshot> => {
    if (!hasTauri()) return unavailableMonitorFollowSnapshot();
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      const snapshot = await withRejectingDeadline(
        invoke<BackendMonitorFollowSnapshot>("monitor_follow_verify_bindings", {
          topologyFingerprint,
          topologyRevision,
          bindings,
        }),
        ACTION_TIMEOUT_MS,
        MONITOR_FOLLOW_TIMEOUT_MESSAGE,
      );
      return stampMonitorFollow(snapshot);
    } catch (e) {
      log.warn("obs", `monitor-follow binding verification failed: ${e}`);
      throw setupFailure(e);
    }
  },

  /** Immediately invalidate the current topology authorization. */
  invalidateMonitorFollowBindings: async (): Promise<void> => {
    if (!hasTauri()) return;
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      await withRejectingDeadline(
        invoke<void>("monitor_follow_invalidate_bindings"),
        ACTION_TIMEOUT_MS,
        MONITOR_FOLLOW_TIMEOUT_MESSAGE,
      );
    } catch (e) {
      log.warn("obs", `monitor-follow binding invalidation failed: ${e}`);
      throw setupFailure(e);
    }
  },

  /**
   * Ask Advanced Scene Switcher to perform ONE action. Like confirmed monitor-scene creation,
   * this changes OBS only from a control the user pressed. Never call it on mount, on a poll,
   * or as a side effect of rendering.
   *
   * Always resolves, and always inside `ACTION_TIMEOUT_MS`. Every "it did not happen" reason
   * arrives as `accepted: false` plus a sentence: the backend's own refusal (recording guard,
   * blank target) when it rejected, an unreachable OBS, a vendor rejection, or our deadline.
   * Callers therefore have exactly one shape to render and never need a try/catch.
   *
   * @param action   Which action to run. The `kind` tag must match the Rust enum exactly.
   * @param password Overrides the stored OBS WebSocket password. Omit to use the stored one.
   */
  execute: async (
    action: ObsAutomationAction,
    password?: string | null,
  ): Promise<AutomationOutcome> => {
    if (!hasTauri()) return { accepted: false, detail: NO_TAURI_ACTION_MESSAGE };
    const pw = password === undefined ? storedObsPassword() : password;
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      const outcome = await withDeadline(
        invoke<AutomationOutcome>("obs_automation_execute", { action, password: pw }),
        ACTION_TIMEOUT_MS,
        () => ({ accepted: false, detail: ACTION_TIMEOUT_MESSAGE }),
      );
      // Only the action KIND is logged. A macro name or message body is the user's own
      // content and has no business in a shared log file.
      log.info("obs", `automation execute kind=${action.kind} accepted=${outcome.accepted}`);
      return outcome;
    } catch (e) {
      const refusal = backendRefusal(e);
      if (refusal) {
        log.info("obs", `automation execute kind=${action.kind} refused by backend`);
        return { accepted: false, detail: refusal };
      }
      log.warn("obs", `automation execute kind=${action.kind} failed: ${e}`);
      return { accepted: false, detail: ACTION_FAULT_MESSAGE };
    }
  },
};
