import { createSignal, onCleanup, onMount, Show } from "solid-js";
import { DelayStage, type DelayHost } from "../components/delay/DelayStage";
import { DEMO_DELAY, sameButton, startSame } from "./startSame";
import { TvSatelliteView } from "../components/delay/TvSatelliteView";
import type { CaptureSurface } from "../ipc/captureSim";
import { createCaptureWorld, formatIngestClock, type SaveOutcomeMode } from "../ipc/delayStageSim";
import {
  createTvSatelliteController,
  type TvPendingSaveIntent,
  type TvSaveCommitResult,
  type TvSatelliteKeyAction,
  type TvSatelliteSnapshot,
} from "../lib/tvSatelliteModel";
import type { Target } from "../types/delayLoop";

export interface TvSatelliteFixtureHandle {
  getState(): {
    surface: CaptureSurface;
    viewMode: "split" | "tv";
    shedding: boolean;
    partitioned: boolean;
    saveMode: SaveOutcomeMode;
    deskError: string | null;
    core: ReturnType<ReturnType<typeof createCaptureWorld>["getState"]>;
    satellite: TvSatelliteSnapshot;
    committedOps: string[];
  };
  dispatchAction(action: TvSatelliteKeyAction): void;
  triggerSave(): Promise<void>;
  revokeTv(): void;
  repairTv(): boolean;
  setSurface(surface: CaptureSurface): void;
  setShedding(shedding: boolean): void;
  setPartitioned(partitioned: boolean): void;
  setAllowSave(allow: boolean): void;
  setSaveMode(mode: SaveOutcomeMode): void;
  advance(ms: number): void;
}

declare global {
  interface Window {
    __RF_TV_SATELLITE_FIXTURE__?: TvSatelliteFixtureHandle;
  }
}

export function TvSatelliteFixture(props: { params: URLSearchParams }) {
  const initialView: "split" | "tv" = props.params.get("view") === "tv" ? "tv" : "split";
  const initialSurface: CaptureSurface =
    props.params.get("surface") === "room_tv" ? "room_tv" : "desk";

  const [viewMode, setViewMode] = createSignal<"split" | "tv">(initialView);
  const [surface, setSurfaceSignal] = createSignal<CaptureSurface>(initialSurface);
  const [shedding, setSheddingSignal] = createSignal(false);
  const [partitioned, setPartitionedSignal] = createSignal(false);
  const [saveMode, setSaveModeSignal] = createSignal<SaveOutcomeMode>("ok");
  const [deskError, setDeskError] = createSignal<string | null>(null);
  const [coreClock, setCoreClock] = createSignal("00:00:00.0");
  const [coreSavedCount, setCoreSavedCount] = createSignal(0);

  const world = createCaptureWorld({
    surface: initialSurface,
    prewarmMs: 36_000,
    saveMode: "ok",
  });

  const [expectedTarget] = createSignal<Target>(world.initialTarget);
  const committedByOp = new Map<string, { durationMs: number }>();

  const initialEdge = world.getEdgePtsMs();
  const initialDelay = 12_000;
  const controller = createTvSatelliteController({
    deviceId: "tvsat-pool-01",
    deviceLabel: "Pool Deck TV",
    configuredDelayMs: initialDelay,
    initialEdgePtsMs: initialEdge,
    initialOldestMs: Math.max(0, initialEdge - world.getBufferedMs() + 1_000),
    onChange: next => setSatSnap(next),
  });
  const [satSnap, setSatSnap] = createSignal<TvSatelliteSnapshot>(controller.getState());

  const delayHost: DelayHost = {
    capture: world.capturePort,
    review: world.reviewPort,
    save: world.saveStep,
    stage: host => world.canvasStage(host),
    fullscreen: action => world.fullscreen(action),
    library: world.librarySource,
  };

  let coreWrapRef!: HTMLDivElement;

  async function commitSatelliteSave(intent: TvPendingSaveIntent): Promise<TvSaveCommitResult> {
    const existing = committedByOp.get(intent.operationId);
    if (existing) {
      return { kind: "saved", durationMs: existing.durationMs, reused: true };
    }
    if (shedding()) {
      return { kind: "busy", message: "Core overloaded (503). Retry." };
    }
    const mode = saveMode();
    if (mode === "rolled_off") {
      return { kind: "expired" };
    }
    if (mode === "unconfirmed_once") {
      setSaveModeSignal("ok");
      committedByOp.set(intent.operationId, { durationMs: intent.endMs - intent.startMs });
      setCoreSavedCount(committedByOp.size + world.getState().savedCount);
      return { kind: "unconfirmed" };
    }
    const edge = world.getEdgePtsMs();
    const buffered = world.getBufferedMs();
    const oldest = Math.max(0, edge - buffered + 1_000);
    if (intent.startMs < oldest) {
      return { kind: "expired" };
    }
    const durationMs = intent.endMs - intent.startMs;
    committedByOp.set(intent.operationId, { durationMs });
    setCoreSavedCount(committedByOp.size + world.getState().savedCount);
    return { kind: "saved", durationMs, reused: false };
  }

  let settling = false;
  async function handleTriggerSave() {
    await controller.triggerSave(commitSatelliteSave);
    if (settling) return;
    settling = true;
    try { await controller.settlePendingSave(commitSatelliteSave); } finally { settling = false; }
  }

  function revokeTv() {
    setDeskError(null);
    controller.revoke();
  }

  function repairTv(): boolean {
    if (surface() !== "desk") {
      setDeskError("Pairing blocked on mirrored Room TV. Switch to Private Desk first.");
      return false;
    }
    setDeskError(null);
    setSheddingSignal(false);
    setPartitionedSignal(false);
    controller.repair(satSnap().allowSave);
    return true;
  }

  function setSurface(next: CaptureSurface) {
    setSurfaceSignal(next);
    world.setSurface(next);
    if (next === "desk") setDeskError(null);
  }

  function setShedding(next: boolean) {
    setSheddingSignal(next);
    controller.setOverloadShedding(next);
  }

  function setPartitioned(next: boolean) {
    setPartitionedSignal(next);
    controller.setNetworkPartition(next);
  }

  function setSaveMode(next: SaveOutcomeMode) {
    setSaveModeSignal(next);
    world.setSaveMode(next);
  }

  function syncTick(dtMs: number) {
    const st = world.getState();
    const delayMs = st.configuredDelayMs || 12_000;
    const oldest = Math.max(0, st.edgePtsMs - st.bufferedMs + 1_000);
    controller.tick(dtMs, st.edgePtsMs, delayMs, oldest);
    const hdmiPts = Math.max(0, st.edgePtsMs - delayMs);
    setCoreClock(formatIngestClock(hdmiPts));
    setCoreSavedCount(committedByOp.size + st.savedCount);
  }

  onMount(() => {
    // Boot the Core Node Live Delay automatically so HDMI TV plays hands-free.
    const bootTimer = setInterval(() => {
      const startBtn = sameButton(coreWrapRef);
      if (startBtn) {
        void startSame(startBtn, world);
        clearInterval(bootTimer);
      }
    }, 80);

    let lastNow = performance.now();
    const tickTimer = setInterval(() => {
      const now = performance.now();
      const dt = Math.min(250, Math.max(16, now - lastNow));
      lastNow = now;
      syncTick(dt);
    }, 100);

    window.__RF_TV_SATELLITE_FIXTURE__ = {
      getState: () => ({
        surface: surface(),
        viewMode: viewMode(),
        shedding: shedding(),
        partitioned: partitioned(),
        saveMode: saveMode(),
        deskError: deskError(),
        core: world.getState(),
        satellite: controller.getState(),
        committedOps: [...committedByOp.keys()],
      }),
      dispatchAction: action => controller.dispatchAction(action, handleTriggerSave),
      triggerSave: async () => {
        await controller.triggerSave(commitSatelliteSave);
      },
      revokeTv,
      repairTv,
      setSurface,
      setShedding,
      setPartitioned,
      setAllowSave: allow => controller.setAllowSave(allow),
      setSaveMode,
      advance: ms => {
        world.advance(ms);
        syncTick(ms);
      },
    };

    onCleanup(() => {
      clearInterval(bootTimer);
      clearInterval(tickTimer);
      delete window.__RF_TV_SATELLITE_FIXTURE__;
    });
  });

  return (
    <div
      class="rf-tvsat-fixture"
      data-rf-tvsat-fixture="true"
      data-view={viewMode()}
      data-surface={surface()}
    >
      <header class="rf-tvsat-deskbar" data-rf-tvsat-deskbar="true">
        <div class="rf-tvsat-desk-title">
          <span class="rf-tvsat-desk-heading">Core Node Desk</span>
          <span class="rf-tvsat-desk-readout rf-num" data-rf-tvsat-clocks="true">
            Core HDMI {coreClock()}, Satellite {formatIngestClock(satSnap().cursorMs)}, Saved clips {coreSavedCount()}
          </span>
        </div>

        <div class="rf-tvsat-desk-controls">
          <Show
            when={satSnap().connection !== "revoked"}
            fallback={
              <button
                type="button"
                class="rf-tvsat-desk-btn rf-tvsat-desk-btn--primary"
                data-rf-tvsat-repair="true"
                onClick={() => repairTv()}
              >
                Re-pair TV
              </button>
            }
          >
            <button
              type="button"
              class="rf-tvsat-desk-btn rf-tvsat-desk-btn--danger"
              data-rf-tvsat-revoke="true"
              onClick={() => revokeTv()}
            >
              Revoke TV
            </button>
          </Show>

          <button
            type="button"
            class="rf-tvsat-desk-btn"
            aria-pressed={surface() === "room_tv"}
            data-rf-tvsat-surface-toggle="true"
            onClick={() => setSurface(surface() === "desk" ? "room_tv" : "desk")}
          >
            {surface() === "desk" ? "Desk Private" : "Room TV Mirrored"}
          </button>

          <button
            type="button"
            class="rf-tvsat-desk-btn"
            aria-pressed={satSnap().allowSave}
            data-rf-tvsat-allow-save="true"
            onClick={() => controller.setAllowSave(!satSnap().allowSave)}
          >
            {satSnap().allowSave ? "Save: Allowed" : "Save: Off"}
          </button>

          <button
            type="button"
            class="rf-tvsat-desk-btn"
            aria-pressed={shedding()}
            data-rf-tvsat-shed="true"
            onClick={() => setShedding(!shedding())}
          >
            Shed 503
          </button>

          <button
            type="button"
            class="rf-tvsat-desk-btn"
            aria-pressed={partitioned()}
            data-rf-tvsat-partition="true"
            onClick={() => setPartitioned(!partitioned())}
          >
            Drop LAN (2s lease)
          </button>

          <button
            type="button"
            class="rf-tvsat-desk-btn"
            aria-pressed={saveMode() === "rolled_off"}
            data-rf-tvsat-expired="true"
            onClick={() => setSaveMode(saveMode() === "rolled_off" ? "ok" : "rolled_off")}
          >
            Expire Save
          </button>

          <button
            type="button"
            class="rf-tvsat-desk-btn"
            data-rf-tvsat-view-toggle="true"
            onClick={() => setViewMode(viewMode() === "split" ? "tv" : "split")}
          >
            {viewMode() === "split" ? "Full TV" : "Split View"}
          </button>
        </div>
      </header>

      <Show when={deskError()}>
        <div class="rf-tvsat-desk-error" role="alert" data-rf-tvsat-desk-error="true">
          {deskError()}
        </div>
      </Show>

      <main class="rf-tvsat-panes">
        <div
          ref={coreWrapRef}
          class="rf-tvsat-core-pane"
          classList={{ "rf-tvsat-core-pane--hidden": viewMode() === "tv" }}
          data-rf-tvsat-core-pane="true"
          aria-hidden={viewMode() === "tv" ? "true" : undefined}
        >
          <div class="rf-tvsat-pane-label">Core Node HDMI (Wired Live Delay)</div>
          <DelayStage
            port={world.delayPort}
            expected={expectedTarget()}
            host={delayHost}
            contained={true}
            fixed={DEMO_DELAY} noUndo={true}
          />
        </div>

        <div class="rf-tvsat-sat-pane" data-rf-tvsat-sat-pane="true">
          <TvSatelliteView
            snapshot={satSnap}
            onAction={action => controller.dispatchAction(action, handleTriggerSave)}
            onTriggerSave={handleTriggerSave}
          />
        </div>
      </main>
    </div>
  );
}
