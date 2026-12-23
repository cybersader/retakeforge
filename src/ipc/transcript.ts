/** Typed transcript IPC foundation. No UI behavior is registered here. */
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { TakeOwnershipId, TakeRef } from "../types/primitives";
import type {
  EvidenceRunId,
  TranscriptLoadPayload,
  TranscriptUpdatedPayload,
  TranscriptionModelImportPayload,
  TranscriptionModelStatusPayload,
  U64Decimal,
} from "../types/transcript";

export interface TranscriptionCancelRequest {
  projectId: number;
  takeId: number;
  takeOwnershipId: TakeOwnershipId;
  generation: U64Decimal;
  activeRunId: EvidenceRunId;
}

export const transcriptIpc = {
  start: (takeRef: TakeRef, expectedTakeOwnershipId: TakeOwnershipId) =>
    invoke<TranscriptUpdatedPayload>("transcription_start", {
      takeRef,
      expectedTakeOwnershipId,
    }),

  cancel: (request: TranscriptionCancelRequest) =>
    invoke<TranscriptUpdatedPayload>("transcription_cancel", { request }),

  status: (takeRef: TakeRef, expectedTakeOwnershipId: TakeOwnershipId) =>
    invoke<TranscriptUpdatedPayload>("transcription_status", {
      takeRef,
      expectedTakeOwnershipId,
    }),

  load: (takeRef: TakeRef, expectedTakeOwnershipId: TakeOwnershipId) =>
    invoke<TranscriptLoadPayload | null>("transcript_load", {
      takeRef,
      expectedTakeOwnershipId,
    }),

  modelStatus: () =>
    invoke<TranscriptionModelStatusPayload>("transcription_model_status"),

  importModel: (sourcePath: string, attributionConfirmed: boolean) =>
    invoke<TranscriptionModelImportPayload>("transcription_model_import", {
      sourcePath,
      attributionConfirmed,
    }),

  subscribe: (onUpdate: (payload: TranscriptUpdatedPayload) => void) => {
    let disposed = false;
    let disposeListener: (() => void) | undefined;
    const ready = listen<TranscriptUpdatedPayload>("transcript-updated", (event) => {
      if (!disposed) onUpdate(event.payload);
    }).then((dispose) => {
      if (disposed) dispose();
      else disposeListener = dispose;
    });
    return {
      ready,
      dispose: () => {
        if (disposed) return;
        disposed = true;
        disposeListener?.();
        disposeListener = undefined;
      },
    };
  },
};

const cancelTypeFixture = {
  projectId: 1,
  takeId: 2,
  takeOwnershipId: "00000000000000000000000000000001",
  generation: "3",
  activeRunId: "run-3",
} satisfies TranscriptionCancelRequest;

void cancelTypeFixture;
