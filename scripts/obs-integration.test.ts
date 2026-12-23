import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { resolveDataMode } from "../src/lib/dataMode";
import {
  createObsIntegrationClient, integrationReportAvailable, ObsIntegrationController,
  type IntegrationReport, type IntegrationResult, type ObsIntegrationClient,
} from "../src/ipc/obsIntegration";

const src = (path: string) => readFileSync(join(import.meta.dir, "../src/", path), "utf8");
const report = (token: string | null = "next", status: "observed" | "partial" = "observed"): IntegrationResult => ({
  status: "report", report: {
    status, comparison: "not-compared", comparisonToken: token, collectedAt: "2026-09-27T00:00:00Z",
    version: { state: "observed", value: { obs: "32", websocket: "5", rpc: 1 } },
    profile: { state: "observed", value: "Studio" }, collection: { state: "observed", value: "Default" },
    inputs: { state: "observed", value: [] }, outputs: { state: "observed", value: [] },
    adapters: [{ key: "source-record", presenceState: "not-attempted", buildState: "not-attempted", capabilityState: "not-attempted" }],
    truncation: { inputs: false, outputs: false, filters: false },
    draft: { schemaVersion: 1, roles: [], filterIntent: "unresolved", trackIntent: "unresolved", adapterIntent: "unresolved", filenameIntent: "unresolved" },
  } satisfies IntegrationReport,
});
const failure = (status: IntegrationResult["status"]): IntegrationResult => ({ status, report: null });
function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}
const tick = async () => { await Promise.resolve(); await Promise.resolve(); };

describe("OBS integration IPC", () => {
  test("browser/demo never invokes or reads stored credentials", async () => {
    let called = false;
    const client = createObsIntegrationClient({ available: () => false, password: () => { called = true; return "secret"; }, invoke: async () => { called = true; return report(); } });
    expect(await client.inspect()).toEqual(failure("unavailable"));
    expect(called).toBe(false);
  });
  test("shared boot mode gates browser, desktop live, demo, sim, and legacy UI overrides", async () => {
    const index = src("index.tsx");
    const ipc = src("ipc/obsIntegration.ts");
    expect(index).toContain("const dataMode = currentDataMode();");
    expect(ipc).toContain('integrationReportAvailable(hasTauri(), currentDataMode())');
    for (const [query, env, tauri, expected] of [
      [null, undefined, false, "demo"],
      [null, undefined, true, "live"],
      ["demo", "live", true, "demo"],
      ["sim", "live", true, "sim"],
      ["live", "sim", true, "live"],
      ["invalid", "sim", true, "sim"],
    ] as const) {
      let invoked = 0;
      const client = createObsIntegrationClient({
        available: () => integrationReportAvailable(tauri, resolveDataMode(query, env, tauri)),
        password: () => null,
        invoke: async () => { invoked++; return report(); },
      });
      expect(resolveDataMode(query, env, tauri)).toBe(expected);
      expect((await client.inspect()).status).toBe(tauri && expected === "live" ? "report" : "unavailable");
      expect(invoked).toBe(tauri && expected === "live" ? 1 : 0);
    }
    // ?ui=legacy changes the shell, never the data precedence or report availability.
    expect(resolveDataMode("demo", undefined, true)).toBe("demo");
    expect(resolveDataMode("live", undefined, true)).toBe("live");
  });
  test("uses exactly the frozen wire args, stored password, and explicit override", async () => {
    const calls: unknown[] = [];
    const client = createObsIntegrationClient({ available: () => true, password: () => "stored-secret", invoke: async (command, args) => { calls.push({ command, args }); return report(); } });
    await client.inspect();
    await client.inspect("opaque-token", null);
    await client.inspect(null, "explicit-secret");
    expect(calls).toEqual([
      { command: "obs_integration_report", args: { password: "stored-secret", comparisonToken: null } },
      { command: "obs_integration_report", args: { password: null, comparisonToken: "opaque-token" } },
      { command: "obs_integration_report", args: { password: "explicit-secret", comparisonToken: null } },
    ]);
  });
  test("preserves spaces in stored and explicitly supplied OBS passwords", async () => {
    const passwords: Array<string | null> = [];
    const client = createObsIntegrationClient({
      available: () => true,
      password: () => " stored ",
      invoke: async (_, args) => { passwords.push(args.password); return report(); },
    });
    await client.inspect();
    await client.inspect(null, " explicit ");
    expect(passwords).toEqual([" stored ", " explicit "]);
  });
  test("busy, timeout, stale, authentication, and partial stay distinct", async () => {
    for (const status of ["busy", "timeout", "stale", "authentication-required"] as const) {
      const client = createObsIntegrationClient({ available: () => true, password: () => null, invoke: async () => failure(status) });
      expect((await client.inspect()).status).toBe(status);
    }
    const client = createObsIntegrationClient({ available: () => true, password: () => null, invoke: async () => report(null, "partial") });
    expect((await client.inspect()).report?.status).toBe("partial");
  });
  test("a stuck invoke times out and raw errors never escape", async () => {
    const timeout = createObsIntegrationClient({ available: () => true, password: () => null, timeoutMs: 1, invoke: () => new Promise(() => undefined) });
    expect(await timeout.inspect()).toEqual(failure("timeout"));
    const error = createObsIntegrationClient({ available: () => true, password: () => null, invoke: async () => { throw new Error("secret raw settings path"); } });
    expect(await error.inspect()).toEqual(failure("unavailable"));
  });
});

describe("OBS integration mounted lifetime", () => {
  test("nothing invokes on construction; failures clear display while retaining the mounted baseline", async () => {
    const calls: Array<string | null | undefined> = [];
    let next = report("baseline");
    const client: ObsIntegrationClient = { inspect: async (token) => { calls.push(token); return next; } };
    const screens: Array<{ loading: boolean; result: IntegrationResult | null }> = [];
    const controller = new ObsIntegrationController(client, (screen) => screens.push(screen));
    expect(calls).toEqual([]);
    controller.refresh(); await tick();
    expect(screens.at(-1)?.result?.report?.comparisonToken).toBe("baseline");
    for (const state of ["busy", "timeout", "stale", "authentication-required", "unavailable"] as const) {
      next = failure(state);
      controller.refresh();
      expect(screens.at(-1)).toEqual({ loading: true, result: null });
      await tick();
      expect(screens.at(-1)?.result).toEqual(failure(state));
      expect(calls.at(-1)).toBe("baseline");
    }
    next = report(null, "partial");
    controller.refresh(); await tick();
    expect(screens.at(-1)?.result?.report?.status).toBe("partial");
    controller.refresh(); await tick();
    expect(calls.at(-1)).toBe("baseline");
    controller.dispose();
  });
  test("duplicate pending checks coalesce, retain the successful reply, and unmount cannot repaint", async () => {
    const first = deferred<IntegrationResult>();
    const second = deferred<IntegrationResult>();
    let issued = 0;
    const screens: IntegrationResult[] = [];
    const controller = new ObsIntegrationController({ inspect: () => (++issued === 1 ? first.promise : second.promise) }, (state) => { if (state.result) screens.push(state.result); });
    controller.refresh(); controller.refresh();
    expect(issued).toBe(1);
    first.resolve(report("first")); await tick();
    expect(screens).toHaveLength(1);
    expect(screens[0].report?.comparisonToken).toBe("first");
    controller.refresh();
    expect(issued).toBe(2);
    controller.dispose(); second.resolve(report("late")); await tick();
    expect(screens).toHaveLength(1);
  });
  test("component mounts manually with no on-mount call, text-only labels and no persistence/report logging", () => {
    const component = src("components/settings/ObsIntegrationReport.tsx");
    const mount = src("components/settings/AutomationSettings.tsx");
    const ipc = src("ipc/obsIntegration.ts");
    expect(mount).toContain('<ObsIntegrationReport client={props.integrationClient} />');
    expect(component).toContain('disabled={screen().loading} onClick={() => controller.refresh()}');
    expect(component).not.toContain("onMount(");
    expect(component).not.toContain("innerHTML");
    expect(component).not.toContain("—");
    expect(component).not.toContain("comparisonToken}");
    expect(ipc).not.toContain("setItem(");
    expect(ipc).not.toContain("log.");
    expect(component).not.toContain("JSON.stringify");
  });
});
