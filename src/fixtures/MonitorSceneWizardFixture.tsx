import { createSignal } from "solid-js";
import { AutomationSettings } from "../components/settings/AutomationSettings";
import { MonitorFollowProvider } from "../context/MonitorFollowProvider";
import { ObsControlProvider } from "../context/ObsControlProvider";
import {
  unavailableMonitorFollowSnapshot,
  type MonitorFollowSetupState,
  type MonitorFollowSnapshot,
  type MonitorSceneCreationItemResult,
  type MonitorSceneCreationPreview,
  type MonitorSceneCreationResult,
  type ObsAutomationClient,
  type ObsSetupEvidence,
} from "../ipc/obsAutomation";

type FixtureCase =
  | "success"
  | "collision"
  | "partial"
  | "indeterminate"
  | "failed"
  | "failed-readback"
  | "permit"
  | "assignment"
  | "recording"
  | "stale";

const OUTPUTS = [
  { key: "output-a", label: "Display 1", logicalBounds: { x: 0, y: 0, width: 1920, height: 1080 }, devicePixelRatio: 1 },
  { key: "output-b", label: "Display 2", logicalBounds: { x: 1920, y: 0, width: 1920, height: 1080 }, devicePixelRatio: 1 },
  { key: "output-c", label: "Display 3", logicalBounds: { x: 3840, y: 0, width: 1920, height: 1080 }, devicePixelRatio: 1 },
  { key: "output-d", label: "Display 4", logicalBounds: { x: 5760, y: 0, width: 1920, height: 1080 }, devicePixelRatio: 1 },
] as const;

const INITIAL_SCENES = ["Shared Scene", "RetakeForge Monitor 1", "RetakeForge Monitor 1 (2)"];
const PROPOSALS: MonitorSceneCreationPreview["proposals"] = [
  {
    outputKey: "output-a",
    outputLabel: "Display 1",
    baseName: "RetakeForge Monitor 1",
    exactName: "RetakeForge Monitor 1 (3)",
    collisionAdjusted: true,
  },
  {
    outputKey: "output-b",
    outputLabel: "Display 2",
    baseName: "RetakeForge Monitor 2",
    exactName: "RetakeForge Monitor 2",
    collisionAdjusted: false,
  },
  {
    outputKey: "output-c",
    outputLabel: "Display 3",
    baseName: "RetakeForge Monitor 3",
    exactName: "RetakeForge Monitor 3",
    collisionAdjusted: false,
  },
  {
    outputKey: "output-d",
    outputLabel: "Display 4",
    baseName: "RetakeForge Monitor 4",
    exactName: "RetakeForge Monitor 4",
    collisionAdjusted: false,
  },
];

const PREVIEW: MonitorSceneCreationPreview = {
  topologyFingerprint: "fixture-topology",
  topologyRevision: 7,
  sceneCollectionIdentity: "Fixture Collection",
  creationCount: PROPOSALS.length,
  proposals: PROPOSALS,
};

function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T;
}

function initialSnapshot(fixtureCase: FixtureCase): MonitorFollowSnapshot {
  return {
    ...unavailableMonitorFollowSnapshot(),
    phase: fixtureCase === "permit" ? "arming" : "off",
    permitAllowed: fixtureCase === "permit",
    blockReason: fixtureCase === "permit" ? "monitor-unmapped" : "permit-off",
    sensorCapability: "qualified",
    topologyRevision: 7,
    topologyAuthorized: true,
    connectionGeneration: 3,
    obsConnected: true,
    assignmentActive: fixtureCase === "assignment",
    obsFileRecording: fixtureCase === "recording",
    streamSafety: "inactive",
    platformSensorAvailable: true,
    desktopAvailable: true,
    obsDetail: "Fixture OBS evidence is current.",
  };
}

function initialSetupState(): MonitorFollowSetupState {
  return {
    sensor: {
      supportedSession: true,
      sessionDetail: "Fixture KDE Plasma session.",
      requiredToolsAvailable: true,
      packageInstalled: true,
      packageEnabled: true,
      packageLoaded: true,
      handshake: "connected",
      protocolVersion: 1,
      topologyFingerprint: "fixture-topology",
      topologyRevision: 7,
      outputs: OUTPUTS.map((output) => clone(output)),
      error: null,
    },
    obs: {
      sceneCollectionIdentity: "Fixture Collection",
      sceneNames: [...INITIAL_SCENES],
    },
    sceneCreationPreview: clone(PREVIEW),
    savedTopologyFingerprint: "fixture-topology",
    savedBindings: [
      { outputKey: "output-a", sceneName: "Shared Scene" },
      { outputKey: "output-b", sceneName: "Shared Scene" },
      { outputKey: "output-c", sceneName: "RetakeForge Monitor 1" },
      { outputKey: "output-d", sceneName: "" },
    ],
    topologyVerified: false,
  };
}

function notAttempted(names: string[], from: number): MonitorSceneCreationItemResult[] {
  return names.slice(from).map((sceneName) => ({
    sceneName,
    status: "not-attempted",
    detail: "The batch stopped before this request.",
  }));
}

function resultFor(
  fixtureCase: FixtureCase,
  sceneNames: string[],
  originalEvidence: ObsSetupEvidence,
): MonitorSceneCreationResult {
  const created = (sceneName: string): MonitorSceneCreationItemResult => ({
    sceneName,
    status: "created",
    detail: "OBS accepted the request and final read-back found the scene.",
  });
  const finalEvidence = (extra: string[]): ObsSetupEvidence => ({
    sceneCollectionIdentity: originalEvidence.sceneCollectionIdentity,
    sceneNames: [...originalEvidence.sceneNames, ...extra],
  });

  if (fixtureCase === "collision") {
    return {
      sceneCollectionIdentity: originalEvidence.sceneCollectionIdentity,
      items: [
        {
          sceneName: sceneNames[0],
          status: "collision",
          detail: "OBS reported that the exact name is already occupied.",
        },
        ...notAttempted(sceneNames, 1),
      ],
      finalEvidence: finalEvidence([]),
      programScenePreservation: "preserved",
      detail: "No scene was created.",
    };
  }
  if (fixtureCase === "partial") {
    return {
      sceneCollectionIdentity: originalEvidence.sceneCollectionIdentity,
      items: [
        created(sceneNames[0]),
        {
          sceneName: sceneNames[1],
          status: "collision",
          detail: "OBS reported that the exact name became occupied.",
        },
        ...notAttempted(sceneNames, 2),
      ],
      finalEvidence: finalEvidence([sceneNames[0]]),
      programScenePreservation: "preserved",
      detail: "The batch stopped after the first collision.",
    };
  }
  if (fixtureCase === "indeterminate") {
    return {
      sceneCollectionIdentity: originalEvidence.sceneCollectionIdentity,
      items: [
        {
          sceneName: sceneNames[0],
          status: "indeterminate",
          detail: "RetakeForge lost the response and did not retry this request.",
        },
        ...notAttempted(sceneNames, 1),
      ],
      finalEvidence: null,
      programScenePreservation: "unknown",
      detail: "Refresh OBS before trying again because the first outcome is unknown.",
    };
  }
  if (fixtureCase === "failed") {
    return {
      sceneCollectionIdentity: originalEvidence.sceneCollectionIdentity,
      items: [
        {
          sceneName: sceneNames[0],
          status: "failed",
          detail: "OBS rejected the request before creating the scene.",
        },
        ...notAttempted(sceneNames, 1),
      ],
      finalEvidence: finalEvidence([]),
      programScenePreservation: "preserved",
      detail: "The batch stopped after the rejection.",
    };
  }
  if (fixtureCase === "failed-readback") {
    return {
      sceneCollectionIdentity: originalEvidence.sceneCollectionIdentity,
      items: sceneNames.map(created),
      finalEvidence: null,
      programScenePreservation: "unknown",
      detail: "The scenes were accepted, but final OBS read-back failed.",
    };
  }
  return {
    sceneCollectionIdentity: originalEvidence.sceneCollectionIdentity,
    items: sceneNames.map(created),
    finalEvidence: finalEvidence(sceneNames),
    programScenePreservation: "preserved",
    detail: "All confirmed scenes were created and reconciled.",
  };
}

function makeFixtureClient(
  fixtureCase: FixtureCase,
  setCreateCount: (value: number) => void,
): ObsAutomationClient {
  let snapshot = initialSnapshot(fixtureCase);
  let setup = initialSetupState();
  let setupReads = 0;
  let createCount = 0;
  let listener: ((next: MonitorFollowSnapshot) => void) | undefined;

  const publish = () => listener?.(clone(snapshot));
  const setSnapshot = (patch: Partial<MonitorFollowSnapshot>) => {
    snapshot = { ...snapshot, ...patch };
    publish();
  };

  return {
    probe: async () => ({
      reachable: true,
      looked: true,
      obsVersion: "fixture",
      websocketVersion: "fixture",
      rpcVersion: 1,
      platform: "fixture",
      sceneNames: [...(setup.obs?.sceneNames ?? [])],
      currentScene: "Shared Scene",
      assStatus: "not-installed",
      assStatusDetail: "Fixture plugin status.",
      error: null,
    }),
    monitorFollowState: async () => clone(snapshot),
    onMonitorFollowState: async (handler) => {
      listener = handler;
      return () => {
        if (listener === handler) listener = undefined;
      };
    },
    setMonitorSwitchingAllowed: async (allowed) => {
      setSnapshot({
        permitAllowed: allowed,
        phase: allowed ? "arming" : "off",
        blockReason: allowed ? "monitor-unmapped" : "permit-off",
      });
      return clone(snapshot);
    },
    resumeMonitorFollow: async () => clone(snapshot),
    monitorFollowSetupState: async () => {
      setupReads += 1;
      if (fixtureCase === "stale" && setupReads > 1) {
        setup = { ...setup, sceneCreationPreview: null };
      }
      return clone(setup);
    },
    createMonitorScenes: async (request) => {
      createCount += 1;
      setCreateCount(createCount);
      // Only automated fixture runs hold the pending state until it has been observed.
      if (new URLSearchParams(location.search).get("holdCreation") === "1") {
        const gate = window as Window & { __rfWizardRelease?: () => void };
        await new Promise<void>((resolve) => {
          gate.__rfWizardRelease = () => {
            delete gate.__rfWizardRelease;
            resolve();
          };
        });
      } else {
        await new Promise((resolve) => setTimeout(resolve, 350));
      }
      const evidence = setup.obs ?? {
        sceneCollectionIdentity: request.sceneCollectionIdentity,
        sceneNames: [...INITIAL_SCENES],
      };
      const result = resultFor(fixtureCase, request.sceneNames, evidence);
      const uncertain = result.items.some((item) => item.status === "indeterminate");
      const accepted = result.items.some((item) => item.status === "created");
      if (accepted || uncertain) {
        setSnapshot({ topologyAuthorized: false, blockReason: "scene-binding-invalidated" });
      }
      if (result.finalEvidence) {
        setup = {
          ...setup,
          obs: clone(result.finalEvidence),
          sceneCreationPreview:
            result.finalEvidence.sceneNames.length >= setup.sensor.outputs.length
              ? null
              : setup.sceneCreationPreview,
          topologyVerified: false,
        };
      } else if (accepted || uncertain) {
        setup = { ...setup, obs: null, sceneCreationPreview: null, topologyVerified: false };
      }
      return clone(result);
    },
    setupKwinSensor: async () => clone(setup.sensor),
    disableKwinSensor: async () => clone(setup.sensor),
    removeKwinSensor: async () => clone(setup.sensor),
    kwinSensorStatus: async () => clone(setup.sensor),
    verifyMonitorFollowBindings: async () => {
      setup = { ...setup, topologyVerified: true };
      setSnapshot({ topologyAuthorized: true, blockReason: "permit-off" });
      return clone(snapshot);
    },
    invalidateMonitorFollowBindings: async () => {
      setup = { ...setup, topologyVerified: false };
      setSnapshot({ topologyAuthorized: false, blockReason: "scene-binding-invalidated" });
    },
    execute: async () => ({ accepted: false, detail: "Fixture action was not sent." }),
  };
}

export function MonitorSceneWizardFixture(props: { fixtureCase?: string }) {
  const fixtureCase = (
    [
      "success",
      "collision",
      "partial",
      "indeterminate",
      "failed",
      "failed-readback",
      "permit",
      "assignment",
      "recording",
      "stale",
    ].includes(props.fixtureCase ?? "")
      ? props.fixtureCase
      : "success"
  ) as FixtureCase;
  const [createCount, setCreateCount] = createSignal(0);
  const client = makeFixtureClient(fixtureCase, setCreateCount);

  return (
    <ObsControlProvider desktopAvailable={() => false}>
      <MonitorFollowProvider client={client}>
        <main class="min-h-screen bg-base px-4 py-6 text-text-primary">
          <div class="mx-auto max-w-3xl">
            <div class="mb-4 flex items-center justify-between gap-3 border-b border-border pb-2">
              <div>
                <h1 class="text-base font-semibold">Monitor scene wizard fixture</h1>
                <p class="mt-1 text-[10px] text-text-secondary">Case: {fixtureCase}</p>
              </div>
              <span data-rf-fixture-create-count={createCount()} class="text-[10px] text-text-secondary">
                Create calls: {createCount()}
              </span>
            </div>
            <AutomationSettings appSettings={{}} client={client} />
          </div>
        </main>
      </MonitorFollowProvider>
    </ObsControlProvider>
  );
}
