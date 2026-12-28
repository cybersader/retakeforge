import { pageEvent, watchPage } from "./logger";
import { render } from "solid-js/web";
import { delayPortLive, hasDelayHost } from "./ipc/delayLoop";
import { installNavigationGuard } from "./lib/backNav";
import { desktopDelayBoot } from "./lib/delayLoopController";
import { openStartSettings, startSettingsPortLive } from "./ipc/startSettings";
import "./styles.css";

/**
 * Entry point for the current Forge app and the retained legacy regression shell.
 *
 * Product defaults:
 *   - Tauri desktop: Forge UI with the live backend.
 *   - Plain browser: Forge UI with the in-memory demo source.
 *
 * Outside the isolated desktop pilot, URL flags override environment and persisted choices:
 *   - `?ui=legacy` / `?ui=forge`
 *   - `?data=live` / `?data=sim` / `?data=demo`
 *   - `?fixture=monitor-scene-wizard` mounts the deterministic browser fixture
 *
 * Lazy-load the selected UI. Only desktop discovery and live adapters need Tauri IPC.
 */
type UiMode = "forge" | "legacy";

const validUi = (value: string | null | undefined): value is UiMode =>
  value === "forge" || value === "legacy";

async function boot() {
  installNavigationGuard();
  const root = document.getElementById("root")!;
  // Resolve host authority before reading/writing preferences or loading any creator shell.
  if (hasDelayHost()) {
    watchPage();
    try {
      const result = await desktopDelayBoot(delayPortLive);
      if (result.kind === "shielded") throw new Error("Desktop mode unavailable");
      if (result.kind === "described") {
        document.title = "RetakeForge Replay";
        // Read while the page loads its code, so the first picture already shows what was chosen.
        const [{ DelayStage }, settings] = await Promise.all([
          import("./components/delay/DelayStage"), openStartSettings(startSettingsPortLive),
        ]);
        render(() => <DelayStage port={delayPortLive} expected={result.target} settings={settings} />, root);
        return;
      }
    } catch {
      pageEvent("display_unavailable", true);
      root.textContent = "Display unavailable. Restart the desktop app to check the connection.";
      root.className = "grid h-dvh place-items-center bg-black p-6 text-white";
      root.setAttribute("role", "alert");
      return;
    }
  }

  const params = new URLSearchParams(location.search);
  const fixture = params.get("fixture");
  const queryUi = params.get("ui");
  const envUi = import.meta.env.VITE_UI;
  const persistedUi = localStorage.getItem("rf-ui");
  if (validUi(queryUi)) localStorage.setItem("rf-ui", queryUi);
  const uiMode: UiMode = validUi(queryUi) ? queryUi : validUi(envUi) ? envUi : validUi(persistedUi) ? persistedUi : "forge";
  const { currentDataMode } = await import("./lib/dataMode");
  const dataMode = currentDataMode();
  if (fixture === "library") {
    const { LibraryFixture } = await import("./fixtures/LibraryFixture");
    render(() => <LibraryFixture params={params} />, root);
    return;
  }
  if (fixture === "capture") {
    const { CaptureFixture } = await import("./fixtures/CaptureFixture");
    render(() => <CaptureFixture params={params} />, root);
    return;
  }
  if (fixture === "remote") {
    const { RemoteFixture } = await import("./fixtures/RemoteFixture");
    render(() => <RemoteFixture params={params} />, root);
    return;
  }
  if (fixture === "tv-satellite") {
    const { TvSatelliteFixture } = await import("./fixtures/TvSatelliteFixture");
    render(() => <TvSatelliteFixture params={params} />, root);
    return;
  }
  if (fixture === "rfbug-replay") {
    const { RfbugReplayFixture } = await import("./fixtures/RfbugReplayFixture");
    render(() => <RfbugReplayFixture />, root);
    return;
  }
  if (fixture === "diving-forge") {
    const { DivingForgeFixture } = await import("./fixtures/DivingForgeFixture");
    render(() => <DivingForgeFixture params={params} />, root);
    return;
  }
  if (fixture === "monitor-scene-wizard") {
    const { MonitorSceneWizardFixture } = await import(
      "./fixtures/MonitorSceneWizardFixture"
    );
    render(
      () => <MonitorSceneWizardFixture fixtureCase={params.get("case") ?? undefined} />,
      root,
    );
    return;
  }
  if (uiMode === "forge") {
    document.title = "RetakeForge";
    const { ForgeApp } = await import("./components/ForgeApp");
    const source = dataMode === "sim"
      ? (await import("./ipc/simSource")).makeSimSource()
      : dataMode === "live"
        ? (await import("./ipc/project")).projectIpcLive
        : undefined;
    render(() => <ForgeApp source={source} />, root);
  } else {
    const { default: App } = await import("./App");
    render(() => <App />, root);
  }
}
boot();
