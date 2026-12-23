import type { RemoteHostPort } from "../lib/remoteBridge";
import {
  parsePublicRemoteState,
  parseRemoteAck,
  parseRemoteCommandEnvelope,
  parseRemoteControlReply,
  parseRemoteControlRequest,
  parseRemoteSaveStatus,
  type PublicRemoteState,
  type RemoteAck,
  type RemoteCommandEnvelope,
  type RemoteControlReply,
  type RemoteControlRequest,
  type RemoteSaveStatus,
} from "../types/remote";

const REMOTE_COMMAND_EVENT = "remote:command";

function hasTauriRuntime(): boolean {
  return typeof window !== "undefined" && ("__TAURI_INTERNALS__" in window || ("isTauri" in window && window.isTauri === true));
}

export const remoteHostPortLive: RemoteHostPort = {
  async control(request: RemoteControlRequest): Promise<RemoteControlReply> {
    parseRemoteControlRequest(request);
    if (!hasTauriRuntime()) {
      return { kind: "disabled", reason: "not_pilot" };
    }
    const { invoke } = await import("@tauri-apps/api/core");
    try {
      const reply = await invoke("remote_control", { request });
      return parseRemoteControlReply(reply);
    } catch (error) {
      if (/command ["'`]?remote_control["'`]? not found/i.test(String(error))) {
        return { kind: "disabled", reason: "not_pilot" };
      }
      throw error;
    }
  },

  async publishState(state: PublicRemoteState): Promise<void> {
    parsePublicRemoteState(state);
    if (!hasTauriRuntime()) return;
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("remote_publish_state", { state });
  },

  async ackCommand(ack: RemoteAck): Promise<void> {
    parseRemoteAck(ack);
    if (!hasTauriRuntime()) return;
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("remote_ack_command", { ack });
  },

  async reportSaveOutcome(status: RemoteSaveStatus): Promise<void> {
    parseRemoteSaveStatus(status);
    if (!hasTauriRuntime()) return;
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("remote_report_save_outcome", { status });
  },

  async onCommand(handler: (envelope: RemoteCommandEnvelope) => void): Promise<() => void> {
    if (!hasTauriRuntime()) return () => {};
    const { listen } = await import("@tauri-apps/api/event");
    const unlisten = await listen<RemoteCommandEnvelope>(REMOTE_COMMAND_EVENT, event => {
      try {
        handler(parseRemoteCommandEnvelope(event.payload));
      } catch {
        // Ignore malformed command frames.
      }
    });
    return unlisten;
  },
};
