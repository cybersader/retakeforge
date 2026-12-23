import {
  createContext,
  createSignal,
  onCleanup,
  onMount,
  useContext,
  type ParentProps,
} from "solid-js";
import {
  obsAutomationIpc,
  unavailableMonitorFollowSnapshot,
  type MonitorFollowBlockReason,
  type MonitorFollowSnapshot,
  type ObsAutomationClient,
} from "../ipc/obsAutomation";

export type MonitorFollowTone = "ok" | "warn" | "bad" | "idle";

export interface MonitorFollowView {
  headline: string;
  detail: string;
  tone: MonitorFollowTone;
}

const PHASE_LABEL: Record<MonitorFollowSnapshot["phase"], string> = {
  off: "Off",
  arming: "Arming",
  "following-stable": "Following",
  candidate: "Checking monitor",
  "switch-pending": "Switching scene",
  "manual-hold": "Manual hold",
  "health-hold": "Health hold",
  "safety-hold": "Safety hold",
  "fault-latched": "Fault latched",
};

const BLOCK_DETAIL: Record<MonitorFollowBlockReason, string> = {
  "permit-off": "Monitor switching is off for this session.",
  "no-sensor-session": "No qualified platform sensor session is running.",
  "sensor-held": "The platform sensor is holding automatic scene changes.",
  "sensor-unavailable": "The platform sensor is unavailable.",
  "lease-expired": "The platform sensor stopped reporting in time.",
  "sensor-stale": "The latest platform observation is stale.",
  "invalid-generation": "The observation belongs to an old runtime generation.",
  "topology-unknown": "This display topology has not been verified.",
  "topology-mismatch": "The display topology changed. Re-verification is required.",
  "monitor-unmapped": "The current monitor has no verified OBS scene binding.",
  "obs-disconnected": "OBS WebSocket is not connected.",
  "obs-reconciling": "RetakeForge is reconciling the current OBS state.",
  "assignment-active": "RetakeForge capture is active, so automatic scene changes are held.",
  "obs-file-recording": "OBS file recording is active, so automatic scene changes are held.",
  "stream-external": "OBS is streaming somewhere other than this RetakeForge ingest endpoint.",
  "stream-unknown": "The active OBS stream destination could not be verified.",
  "manual-override": "A manual or external OBS scene change is in control.",
  "actuation-indeterminate": "RetakeForge could not verify the last scene request.",
  "target-unavailable": "The verified target scene is no longer available in OBS.",
  "pointer-boundary": "The pointer is too close to a display boundary.",
  "pointer-gap": "The pointer is outside every verified display interior.",
  "scene-binding-invalidated": "A verified OBS scene was renamed or removed. Re-verification is required.",
  "scene-collection-changed": "The active OBS scene collection changed. Re-verification is required.",
};

export function monitorFollowView(snapshot: MonitorFollowSnapshot): MonitorFollowView {
  if (!snapshot.desktopAvailable) {
    return {
      headline: "Unavailable",
      detail: "Monitor switching needs the RetakeForge desktop app.",
      tone: "idle",
    };
  }
  if (!snapshot.permitAllowed) {
    // Keep the headline alone without a redundant how-to sentence beside the toggle.
    return { headline: "Off for this session", detail: "", tone: "idle" };
  }
  if (!snapshot.platformSensorAvailable) {
    return {
      headline: "Held · No sensor adapter",
      detail: "No platform sensor adapter is installed yet. Automatic scene changes remain held.",
      tone: "warn",
    };
  }

  const detail = snapshot.blockReason
    ? BLOCK_DETAIL[snapshot.blockReason]
    : snapshot.obsDetail ?? "The monitor-follow controller is ready.";
  const tone: MonitorFollowTone =
    snapshot.phase === "following-stable"
      ? "ok"
      : snapshot.phase === "fault-latched"
        ? "bad"
        : snapshot.phase === "candidate" || snapshot.phase === "switch-pending"
          ? "ok"
          : "warn";
  return { headline: PHASE_LABEL[snapshot.phase], detail, tone };
}

interface MonitorFollowContextValue {
  snapshot: () => MonitorFollowSnapshot;
  /** Opaque output key → friendly display label (from the KWin sensor status). Falls back
      to the key itself when the sensor has no session — that key is a hash, so callers
      should treat the fallback as diagnostic text, not user-facing naming. */
  outputLabel: (key: string | null) => string;
  busy: () => "permit" | "resume" | null;
  actionError: () => string | null;
  setAllowed: (allowed: boolean) => Promise<void>;
  toggleAllowed: () => Promise<void>;
  resume: () => Promise<void>;
}

const MonitorFollowContext = createContext<MonitorFollowContextValue>();

export function MonitorFollowProvider(props: ParentProps<{ client?: ObsAutomationClient }>) {
  const client = () => props.client ?? obsAutomationIpc;
  const [snapshot, setSnapshot] = createSignal(unavailableMonitorFollowSnapshot());
  const [busy, setBusy] = createSignal<"permit" | "resume" | null>(null);
  const [actionError, setActionError] = createSignal<string | null>(null);
  // Output key → friendly label, refreshed with the sensor status. The snapshot carries only
  // opaque keys ("rf-output-<hash>"); the labels live on the KWin sensor status. Best effort:
  // a failure leaves the map empty and callers fall back to the raw key.
  const [outputLabels, setOutputLabels] = createSignal<Record<string, string>>({});
  onMount(() => {
    void client()
      .kwinSensorStatus()
      .then((status) => {
        const map: Record<string, string> = {};
        for (const output of status.outputs) map[output.key] = output.label;
        setOutputLabels(map);
      })
      .catch(() => undefined);
  });
  const outputLabel = (key: string | null) =>
    key ? outputLabels()[key] ?? key : "";

  onMount(() => {
    let disposed = false;
    let eventSeen = false;
    let unlisten: (() => void) | undefined;

    void (async () => {
      unlisten = await client().onMonitorFollowState((next) => {
        eventSeen = true;
        if (!disposed) setSnapshot(next);
      });
      const initial = await client().monitorFollowState();
      if (!disposed && !eventSeen) setSnapshot(initial);
    })();

    onCleanup(() => {
      disposed = true;
      unlisten?.();
    });
  });

  const setAllowed = async (allowed: boolean) => {
    if (busy()) return;
    setBusy("permit");
    setActionError(null);
    try {
      setSnapshot(await client().setMonitorSwitchingAllowed(allowed));
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(null);
    }
  };

  const resume = async () => {
    if (busy() || !snapshot().resumeRequired) return;
    setBusy("resume");
    setActionError(null);
    try {
      setSnapshot(await client().resumeMonitorFollow());
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(null);
    }
  };

  const value: MonitorFollowContextValue = {
    snapshot,
    outputLabel,
    busy,
    actionError,
    setAllowed,
    toggleAllowed: () => setAllowed(!snapshot().permitAllowed),
    resume,
  };

  return (
    <MonitorFollowContext.Provider value={value}>
      {props.children}
    </MonitorFollowContext.Provider>
  );
}

export function useMonitorFollow(): MonitorFollowContextValue {
  const context = useContext(MonitorFollowContext);
  if (!context) throw new Error("useMonitorFollow must be used within MonitorFollowProvider");
  return context;
}
