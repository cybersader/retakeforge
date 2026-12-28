import { createSignal, onCleanup, onMount, Show } from "solid-js";
import { DelayStage, type DelayHost } from "../components/delay/DelayStage";
import { DEMO_DELAY, sameButton, startSame } from "./startSame";
import { RemotePhonePanel } from "../components/delay/RemotePhonePanel";
import type { CaptureSurface } from "../ipc/captureSim";
import { createCaptureWorld, type SaveOutcomeMode } from "../ipc/delayStageSim";
import { createRemoteSim } from "../ipc/remoteSim";
import { createRemoteClient, type RemoteClientSnapshot } from "../lib/remoteClient";
import type { Target } from "../types/delayLoop";

export type RemoteDemoScenario =
  | "normal"
  | "wifi_drop"
  | "revoked"
  | "expired"
  | "room_tv"
  | "library"
  | "setup";

export interface RemoteFixtureHandle {
  getState(): {
    surface: CaptureSurface;
    scenario: RemoteDemoScenario;
    demoOpen: boolean;
    world: ReturnType<ReturnType<typeof createCaptureWorld>["getState"]>;
    remoteSim: ReturnType<ReturnType<typeof createRemoteSim>["getState"]>;
    phone: RemoteClientSnapshot;
  };
  setScenario(scenario: RemoteDemoScenario): Promise<void>;
  setSurface(surface: CaptureSurface, options?: { remount?: boolean }): void;
  setNetworkDropped(dropped: boolean): void;
  setSaveMode(mode: SaveOutcomeMode): void;
  revokeAll(): void;
  /** For the real page of the phone, see scripts/lib/phone-station.mjs. */
  station: ReturnType<typeof createRemoteSim>["station"];
  world: Pick<ReturnType<typeof createCaptureWorld>, "getLog" | "resetRing" | "setSignalLost" | "setSaveDelay" | "setMediaTime" | "sleep">;
  pairPhone(): Promise<boolean>;
  openPairingSheet(): Promise<boolean>;
  advance(ms: number): void;
  reset(): Promise<void>;
  setDemoOpen(open: boolean): void;
}

declare global {
  interface Window {
    __RF_REMOTE_FIXTURE__?: RemoteFixtureHandle;
  }
}

export function RemoteFixture(props: { params: URLSearchParams }) {
  const initialSurface: CaptureSurface =
    props.params.get("surface") === "room_tv" || props.params.get("surface") === "tv" ? "room_tv" : "desk";
  const initialStateParam = props.params.get("state");
  const startInSetup = initialStateParam === "setup";
  const autoPair = props.params.get("paired") !== "0";
  const phoneOnly = props.params.get("view") === "phone";
  const chromeHidden = props.params.get("chrome") === "0";

  const [surface, setSurfaceSignal] = createSignal<CaptureSurface>(initialSurface);
  const [scenario, setScenarioSignal] = createSignal<RemoteDemoScenario>(
    initialSurface === "room_tv" ? "room_tv" : startInSetup ? "setup" : "normal",
  );
  const [demoOpen, setDemoOpen] = createSignal(false);
  const [mountVersion, setMountVersion] = createSignal(1);

  const world = createCaptureWorld({
    surface: initialSurface,
    prewarmMs: 30_000,
    saveMode: "ok",
  });

  const remoteSim = createRemoteSim({
    startEnabled: true,
    isDeskPrivate: () => surface() === "desk",
  });

  const [expectedTarget, setExpectedTarget] = createSignal<Target>(world.initialTarget);
  const [phoneSnap, setPhoneSnap] = createSignal<RemoteClientSnapshot>({
    connection: "unpaired",
    state: remoteSim.getState().publicState,
    receipt: { kind: "idle" },
    pendingSave: null,
    pairError: null,
    capabilities: [],
  });

  const phoneClient = createRemoteClient({
    transport: remoteSim.clientTransport,
    onUpdate: setPhoneSnap,
  });

  const delayHost: DelayHost = {
    capture: world.capturePort,
    review: world.reviewPort,
    save: world.saveStep,
    remote: remoteSim.hostPort,
    stage: host => world.canvasStage(host),
    fullscreen: action => world.fullscreen(action),
    library: world.librarySource,
  };

  let tvWrapRef!: HTMLDivElement;
  let demoPillRef: HTMLButtonElement | undefined;
  let runSeq = 0;

  function remountStage() {
    setExpectedTarget(world.getIdleTarget());
    setMountVersion(v => v + 1);
  }

  function waitForCondition<T>(
    check: () => T | null | undefined,
    seq: number,
    timeoutMs = 6000,
  ): Promise<T | undefined> {
    return new Promise(resolve => {
      const started = performance.now();
      const poll = () => {
        if (seq !== runSeq) {
          resolve(undefined);
          return;
        }
        const value = check();
        if (value) {
          resolve(value);
          return;
        }
        if (performance.now() - started >= timeoutMs) {
          resolve(undefined);
          return;
        }
        setTimeout(poll, 40);
      };
      poll();
    });
  }

  function findTvButton(matcher: (text: string, btn: HTMLButtonElement) => boolean): HTMLButtonElement | undefined {
    if (!tvWrapRef) return undefined;
    const buttons = Array.from(tvWrapRef.querySelectorAll("button"));
    return buttons.find(btn => !btn.disabled && matcher((btn.textContent ?? "").trim(), btn));
  }

  async function bootLiveDelay(seq: number) {
    const startBtn = await waitForCondition(
      () => sameButton(tvWrapRef),
      seq,
      5000,
    );
    if (!startBtn || seq !== runSeq) return;
    await startSame(startBtn, world, () => seq === runSeq, 50_000);
    await waitForCondition(() => tvWrapRef?.querySelector(".lb-badge"), seq, 6000);
  }

  async function pairPhone(): Promise<boolean> {
    const { qrToken } = remoteSim.getCredentials();
    return phoneClient.pairWithToken(qrToken);
  }

  async function openPairingSheet(): Promise<boolean> {
    const seq = ++runSeq;
    const trigger = await waitForCondition(
      () => tvWrapRef?.querySelector<HTMLButtonElement>('[data-rf-more-trigger="true"]'),
      seq,
      3000,
    );
    if (!trigger) return false;
    trigger.click();
    const pairItem = await waitForCondition(
      () => tvWrapRef?.querySelector<HTMLButtonElement>('[data-rf-pair-phone-trigger="true"]'),
      seq,
      2000,
    );
    if (!pairItem) return false;
    pairItem.click();
    const sheet = await waitForCondition(
      () => tvWrapRef?.querySelector('[data-rf-pairing-sheet="true"]'),
      seq,
      2000,
    );
    return Boolean(sheet);
  }

  function setSurface(next: CaptureSurface, options?: { remount?: boolean }) {
    world.setSurface(next);
    setSurfaceSignal(next);
    if (options?.remount !== false) {
      remountStage();
    } else {
      window.dispatchEvent(new Event("focus"));
    }
  }

  async function resetDemo() {
    const seq = ++runSeq;
    setScenarioSignal("normal");
    world.setSurface("desk");
    setSurfaceSignal("desk");
    world.setSaveMode("ok");
    world.setSignalLost(false);
    world.resetRing(30_000);
    remoteSim.reset();
    await remoteSim.hostPort.control({ op: "start" });
    remountStage();
    await bootLiveDelay(seq);
    if (seq !== runSeq) return;
    await pairPhone();
  }

  async function applyScenario(next: RemoteDemoScenario) {
    setScenarioSignal(next);
    if (next === "normal") {
      world.setSurface("desk");
      setSurfaceSignal("desk");
      world.setSaveMode("ok");
      remoteSim.setNetworkDropped(false);
      if (phoneSnap().connection !== "connected") {
        await remoteSim.hostPort.control({ op: "start" });
        await pairPhone();
      }
      return;
    }
    if (next === "wifi_drop") {
      remoteSim.setNetworkDropped(true);
      return;
    }
    if (next === "revoked") {
      remoteSim.setNetworkDropped(false);
      remoteSim.revokeAll();
      return;
    }
    if (next === "expired") {
      remoteSim.setNetworkDropped(false);
      world.setSaveMode("rolled_off");
      return;
    }
    if (next === "room_tv") {
      setSurface("room_tv", { remount: false });
      return;
    }
    if (next === "setup") {
      const seq = ++runSeq;
      world.setSurface("desk");
      setSurfaceSignal("desk");
      world.setSaveMode("ok");
      world.resetRing(30_000);
      remoteSim.setNetworkDropped(false);
      remountStage();
      await waitForCondition(
        () => tvWrapRef?.querySelector('[data-rf-more-trigger="true"]'),
        seq,
        4000,
      );
      return;
    }
    if (next === "library") {
      const seq = ++runSeq;
      if (surface() !== "desk") {
        world.setSurface("desk");
        setSurfaceSignal("desk");
      }
      const savedBtn = findTvButton(text => text === "Saved clips" || text.startsWith("Saved clips ("));
      if (savedBtn) {
        savedBtn.click();
        return;
      }
      remountStage();
      const reviewBtn = await waitForCondition(
        () => findTvButton(text => text.startsWith("Saved clips (")),
        seq,
        4000,
      );
      if (reviewBtn && seq === runSeq) reviewBtn.click();
    }
  }

  function closeDemoSheet(refocus = false) {
    setDemoOpen(false);
    if (refocus) queueMicrotask(() => demoPillRef?.focus());
  }

  onMount(() => {
    const seq = ++runSeq;
    void (async () => {
      if (!startInSetup) {
        await bootLiveDelay(seq);
      }
      if (seq !== runSeq) return;
      if (autoPair) {
        await pairPhone();
      }
    })();

    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape" && demoOpen()) {
        event.preventDefault();
        event.stopPropagation();
        closeDemoSheet(true);
      }
    };
    window.addEventListener("keydown", onKeyDown, { capture: true });

    window.__RF_REMOTE_FIXTURE__ = {
      getState: () => ({
        surface: surface(),
        scenario: scenario(),
        demoOpen: demoOpen(),
        world: world.getState(),
        remoteSim: remoteSim.getState(),
        phone: phoneSnap(),
      }),
      setScenario: applyScenario,
      setSurface,
      setNetworkDropped: dropped => remoteSim.setNetworkDropped(dropped),
      setSaveMode: mode => world.setSaveMode(mode),
      revokeAll: () => remoteSim.revokeAll(),
      station: remoteSim.station,
      world,
      pairPhone,
      openPairingSheet,
      advance: ms => world.advance(ms),
      reset: resetDemo,
      setDemoOpen,
    };

    onCleanup(() => {
      runSeq++;
      phoneClient.close();
      window.removeEventListener("keydown", onKeyDown, { capture: true });
      delete window.__RF_REMOTE_FIXTURE__;
    });
  });

  return (
    <div
      class="rf-remote-fixture"
      classList={{ "rf-remote-fixture--phone-only": phoneOnly }}
      data-rf-remote-fixture="true"
      data-surface={surface()}
    >
      <div
        ref={tvWrapRef}
        class="rf-remote-fixture-tv"
        classList={{ "rf-remote-fixture-tv--headless": phoneOnly }}
        data-rf-remote-tv="true"
        aria-hidden={phoneOnly ? "true" : undefined}
        inert={phoneOnly ? true : undefined}
      >
        <Show when={mountVersion()} keyed>
          {_v => (
            <DelayStage
              port={world.delayPort}
              expected={expectedTarget()}
              host={delayHost}
              contained={true}
              fixed={DEMO_DELAY} noUndo={true}
            />
          )}
        </Show>
      </div>

      <div class="rf-remote-fixture-phone" data-rf-remote-phone-wrap="true">
        <RemotePhonePanel client={phoneClient} snapshot={phoneSnap} compact={!phoneOnly} />
      </div>

      <Show when={!chromeHidden}>
        <div class="rf-remote-demo" data-rf-remote-demo="true">
          <Show
            when={demoOpen()}
            fallback={
              <button
                ref={demoPillRef}
                type="button"
                class="rf-remote-demo-pill"
                aria-label="Open demo controls"
                aria-expanded="false"
                data-rf-remote-demo-pill="true"
                onClick={() => setDemoOpen(true)}
              >
                Demo controls
              </button>
            }
          >
            <aside
              class="rf-remote-demo-sheet"
              aria-label="Remote demo scenarios"
              data-rf-remote-demo-sheet="true"
            >
              <header class="rf-remote-demo-head">
                <span>Demo controls</span>
                <button
                  type="button"
                  class="rf-remote-demo-close"
                  aria-label="Close demo controls"
                  onClick={() => closeDemoSheet(true)}
                >
                  Close
                </button>
              </header>
              <div class="rf-remote-demo-list">
                <button
                  type="button"
                  class="rf-remote-demo-item"
                  aria-pressed={scenario() === "normal"}
                  onClick={() => { setDemoOpen(false); void applyScenario("normal"); }}
                >
                  Normal LAN
                </button>
                <button
                  type="button"
                  class="rf-remote-demo-item"
                  aria-pressed={scenario() === "wifi_drop"}
                  onClick={() => { setDemoOpen(false); void applyScenario("wifi_drop"); }}
                >
                  Wi-Fi drop
                </button>
                <button
                  type="button"
                  class="rf-remote-demo-item"
                  aria-pressed={scenario() === "revoked"}
                  onClick={() => { setDemoOpen(false); void applyScenario("revoked"); }}
                >
                  Access revoked
                </button>
                <button
                  type="button"
                  class="rf-remote-demo-item"
                  aria-pressed={scenario() === "expired"}
                  onClick={() => { setDemoOpen(false); void applyScenario("expired"); }}
                >
                  Footage expired
                </button>
                <button
                  type="button"
                  class="rf-remote-demo-item"
                  aria-pressed={surface() === "room_tv"}
                  onClick={() => { setDemoOpen(false); void applyScenario("room_tv"); }}
                >
                  Room TV surface
                </button>
                <button
                  type="button"
                  class="rf-remote-demo-item"
                  onClick={() => { setDemoOpen(false); void applyScenario("library"); }}
                >
                  Open Private Library
                </button>
                <button
                  type="button"
                  class="rf-remote-demo-item"
                  onClick={() => { setDemoOpen(false); void resetDemo(); }}
                >
                  Reset demo
                </button>
              </div>
            </aside>
          </Show>
        </div>
      </Show>
    </div>
  );
}
