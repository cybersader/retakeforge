import { invoke } from "@tauri-apps/api/core";

export type UpdateChannel = "off" | "stable" | "beta" | "alpha";
export type UpdateSourceKind = "git_hub_releases" | "venue_mirror" | "local_bundle";
export type PubkeySource = "embedded" | "unconfigured";

export type InterlockBlocker =
  | "rtmp_ingest_live"
  | "creator_recording_active"
  | "delay_loop_active"
  | "direct_capture_active"
  | "live_delay_playback_active"
  | "capture_hold_active"
  | "mirrored_room_tv";

export interface UpdateSettingsDto {
  channel: UpdateChannel;
  customMirrorUrl: string | null;
  autoCheckOnIdle: boolean;
}

export interface PubkeyInfoDto {
  configured: boolean;
  source: PubkeySource;
  keyId: string | null;
}

export interface InterlockStatusDto {
  safe: boolean;
  blockers: InterlockBlocker[];
  blockerLabels: string[];
}

export interface StagedUpdateDto {
  version: string;
  channel: UpdateChannel;
  platform: string;
  artifactFilename: string;
  stagedPath: string;
  sha256: string;
  bytes: number;
  verifiedAtUtc: string;
  sourceKind: UpdateSourceKind;
  notes: string;
  applyAfterPractice: boolean;
}

export interface LastCheckRecordDto {
  checkedAtUtc: string;
  channel: UpdateChannel;
  sourceKind: UpdateSourceKind;
  manifestVersion: string;
  updateAvailable: boolean;
  notes: string;
}

export interface UpdaterStatusDto {
  currentVersion: string;
  targetPlatform: string;
  remoteUpdatesCompiled: boolean;
  settings: UpdateSettingsDto;
  defaultGithubUrl: string | null;
  pubkey: PubkeyInfoDto;
  interlock: InterlockStatusDto;
  staged: StagedUpdateDto | null;
  previousVersion: string | null;
  highestSeenVersion: string | null;
  lastCheck: LastCheckRecordDto | null;
  blockedByDisplay: boolean;
}

export type UpdaterActionReply =
  | { kind: "blocked_by_display" }
  | { kind: "disabled" }
  | { kind: "paused_for_practice"; blockers: InterlockBlocker[]; blocker_labels: string[] }
  | { kind: "up_to_date"; current_version: string; manifest_version: string }
  | {
      kind: "update_available";
      current_version: string;
      candidate_version: string;
      channel: UpdateChannel;
      manifest_url: string;
      artifact_filename: string;
      notes: string;
      pub_date: string;
    }
  | { kind: "refused_downgrade"; candidate_version: string; floor_version: string }
  | { kind: "staged"; staged: StagedUpdateDto }
  | { kind: "applied"; mode: string; staged_path: string; message: string; requires_restart: boolean }
  | { kind: "error"; message: string };

export interface UpdaterPort {
  status(): Promise<UpdaterStatusDto>;
  setConfig(config: UpdateSettingsDto): Promise<UpdaterStatusDto>;
  check(): Promise<UpdaterActionReply>;
  stage(): Promise<UpdaterActionReply>;
  verifyLocalBundle(bundleDir: string): Promise<UpdaterActionReply>;
  setDeferApply(defer: boolean): Promise<UpdaterStatusDto>;
  applyStaged(): Promise<UpdaterActionReply>;
  discardStaged(): Promise<UpdaterStatusDto>;
}

export function hasTauriUpdaterHost(): boolean {
  return typeof window !== "undefined" && Boolean((window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__);
}

export const updaterPortLive: UpdaterPort = {
  status: () => invoke<UpdaterStatusDto>("updater_status"),
  setConfig: (config) => invoke<UpdaterStatusDto>("updater_set_config", { config }),
  check: () => invoke<UpdaterActionReply>("updater_check"),
  stage: () => invoke<UpdaterActionReply>("updater_stage"),
  verifyLocalBundle: (bundleDir) => invoke<UpdaterActionReply>("updater_verify_local_bundle", { bundleDir }),
  setDeferApply: (defer) => invoke<UpdaterStatusDto>("updater_set_defer_apply", { defer }),
  applyStaged: () => invoke<UpdaterActionReply>("updater_apply_staged"),
  discardStaged: () => invoke<UpdaterStatusDto>("updater_discard_staged"),
};

export function formatUpdateBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}
