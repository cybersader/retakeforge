import { hasTauri } from "../lib/globalKeymap";
import { currentDataMode, type DataMode } from "../lib/dataMode";
import { storedObsPassword } from "./obsAutomation";

/** The report is an observation, never a qualified Capture Profile or recording permission. */
export type EvidenceState = "observed" | "unsupported" | "timeout" | "disconnected" | "request-failed" | "unrecognized" | "not-attempted";
export interface ReportField<T> { state: EvidenceState; value: T | null }
export interface VersionView { obs: string; websocket: string; rpc: number }
export interface FilterView { name: string; kind: string; enabled: boolean; uuidState: EvidenceState }
export interface InputView {
  uuid: string; name: string; kind: string;
  audioTracks: ReportField<number[]>; filters: ReportField<FilterView[]>;
  suggestedRole: string | null;
}
export interface OutputView {
  name: string; kind: string; active: boolean;
  statusState: EvidenceState; settingsState: EvidenceState;
}
export interface AdapterView {
  key: string; presenceState: EvidenceState; buildState: EvidenceState; capabilityState: EvidenceState;
}
export interface CaptureProfileDraft {
  schemaVersion: number;
  roles: Array<{
    roleId: string; mediaKind: string; sourceUuidHint: string | null;
    sourceNameHint: string | null; requirement: string; confirmed: boolean;
  }>;
  filterIntent: "unresolved"; trackIntent: "unresolved";
  adapterIntent: "unresolved"; filenameIntent: "unresolved";
}
export interface IntegrationReport {
  status: "observed" | "partial";
  comparison: "not-compared" | "context-changed" | "indeterminate" | "changes-detected" | "no-change-detected";
  comparisonToken: string | null;
  collectedAt: string;
  version: ReportField<VersionView>;
  profile: ReportField<string>;
  collection: ReportField<string>;
  inputs: ReportField<InputView[]>;
  outputs: ReportField<OutputView[]>;
  adapters: AdapterView[];
  truncation: { inputs: boolean; outputs: boolean; filters: boolean };
  draft: CaptureProfileDraft;
}
export type IntegrationResult = {
  status: "report" | "busy" | "timeout" | "authentication-required" | "unavailable" | "stale";
  report: IntegrationReport | null;
};
export interface ObsIntegrationClient {
  inspect: (comparisonToken?: string | null, password?: string | null) => Promise<IntegrationResult>;
}

// Reuses the existing guarded credential accessor; no report or token is persisted.
export const DESKTOP_ONLY: IntegrationResult = { status: "unavailable", report: null };
const REPORT_TIMEOUT_MS = 22_000; // backend owns the 20-second deadline; this only unsticks a wedged invoke

/** Inject the bridge and credential reader for deterministic tests, without a second credential store. */
export function createObsIntegrationClient(deps: {
  available: () => boolean;
  invoke: (command: string, args: { password: string | null; comparisonToken: string | null }) => Promise<IntegrationResult>;
  password: () => string | null;
  timeoutMs?: number;
}): ObsIntegrationClient {
  return {
    inspect: async (comparisonToken = null, password) => {
      if (!deps.available()) return DESKTOP_ONLY;
      let timer: ReturnType<typeof setTimeout> | undefined;
      try {
        const work = deps.invoke("obs_integration_report", {
          password: password === undefined ? deps.password() : password,
          comparisonToken,
        });
        return await Promise.race([
          work,
          new Promise<IntegrationResult>((resolve) => {
            timer = setTimeout(() => resolve({ status: "timeout", report: null }), deps.timeoutMs ?? REPORT_TIMEOUT_MS);
          }),
        ]);
      } catch {
        // Never expose or log a framework rejection: it may include raw request data.
        return DESKTOP_ONLY;
      } finally {
        if (timer) clearTimeout(timer);
      }
    },
  };
}

export const integrationReportAvailable = (inTauri: boolean, mode: DataMode): boolean =>
  inTauri && mode === "live";

export const obsIntegrationIpc = createObsIntegrationClient({
  available: () => integrationReportAvailable(hasTauri(), currentDataMode()),
  password: storedObsPassword,
  invoke: async (command, args) => {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<IntegrationResult>(command, args);
  },
});

export type ReportScreen = { loading: boolean; result: IntegrationResult | null };
/** Mounted-memory comparison token; generations ensure a late reply cannot repaint a newer check. */
export class ObsIntegrationController {
  private generation = 0;
  private disposed = false;
  private token: string | null = null;
  private state: ReportScreen = { loading: false, result: null };
  constructor(private client: ObsIntegrationClient, private change: (screen: ReportScreen) => void) {}
  refresh(): void {
    if (this.disposed || this.state.loading) return;
    const generation = ++this.generation;
    this.publish({ loading: true, result: null });
    void this.client.inspect(this.token).then((result) => {
      if (this.disposed || generation !== this.generation) return;
      if (result.status === "report" && result.report) {
        // An incomplete observation cannot replace the last complete backend baseline.
        if (result.report.comparisonToken) this.token = result.report.comparisonToken;
        this.publish({ loading: false, result });
      } else {
        this.publish({ loading: false, result: { status: result.status === "report" ? "unavailable" : result.status, report: null } });
      }
    }).catch(() => {
      if (!this.disposed && generation === this.generation) this.publish({ loading: false, result: DESKTOP_ONLY });
    });
  }
  dispose(): void {
    this.disposed = true;
    ++this.generation;
    this.token = null;
  }
  private publish(next: ReportScreen): void {
    this.state = next;
    this.change(this.state);
  }
}
