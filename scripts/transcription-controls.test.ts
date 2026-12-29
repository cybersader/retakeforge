import { describe, expect, test } from "bun:test";
import type { TakeOwnershipId, TakeRef } from "../src/types/primitives";
import type {
  TranscriptUpdatedPayload,
  TranscriptionModelImportPayload,
  TranscriptionModelStatusPayload,
} from "../src/types/transcript";
import type { TranscriptionCancelRequest } from "../src/ipc/transcript";
import {
  TranscriptController,
  TranscriptionModelController,
  compareU64Decimal,
  safeUserFailure,
  shouldAutomaticallyCheckModel,
  transcriptActionLabel,
  transcriptDisabledReason,
  transcriptStatusText,
  wrappedDialogFocusIndex,
  type TranscriptControlApi,
  type TranscriptSubscription,
  type TranscriptTarget,
  type TranscriptionModelApi,
} from "../src/lib/transcriptionController";

const OWNER_A = "11111111111111111111111111111111" as TakeOwnershipId;
const OWNER_B = "22222222222222222222222222222222" as TakeOwnershipId;
const TAKE_REF: TakeRef = { project: 7, segment: 3, take: 9 };
const TARGET_A: TranscriptTarget = { takeRef: TAKE_REF, takeOwnershipId: OWNER_A };
const TARGET_B: TranscriptTarget = { takeRef: TAKE_REF, takeOwnershipId: OWNER_B };

function deferred<T>() {
  let resolve!: (value: T | PromiseLike<T>) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

const tick = async () => {
  await Promise.resolve();
  await Promise.resolve();
  await Promise.resolve();
};

function payload(overrides: Partial<TranscriptUpdatedPayload> = {}): TranscriptUpdatedPayload {
  return {
    projectId: 7,
    takeId: 9,
    generation: "0",
    status: "none",
    phase: null,
    progress: null,
    activeRunId: null,
    artifactSchemaVersion: null,
    staleArtifactAvailable: false,
    error: null,
    ...overrides,
  };
}

interface FakeSubscriptionRecord {
  listener: (update: TranscriptUpdatedPayload) => void;
  disposed: boolean;
}

class FakeTranscriptApi implements TranscriptControlApi {
  readonly startCalls: Array<{ takeRef: TakeRef; owner: TakeOwnershipId }> = [];
  readonly statusCalls: Array<{ takeRef: TakeRef; owner: TakeOwnershipId }> = [];
  readonly cancelCalls: TranscriptionCancelRequest[] = [];
  readonly subscriptions: FakeSubscriptionRecord[] = [];
  readonly readyQueue: Promise<void>[] = [];
  subscriptionDisposals = 0;
  startImpl: TranscriptControlApi["start"] = async () => payload();
  statusImpl: TranscriptControlApi["status"] = async () => payload();
  cancelImpl: TranscriptControlApi["cancel"] = async () => payload();

  start(takeRef: TakeRef, owner: TakeOwnershipId) {
    this.startCalls.push({ takeRef, owner });
    return this.startImpl(takeRef, owner);
  }

  status(takeRef: TakeRef, owner: TakeOwnershipId) {
    this.statusCalls.push({ takeRef, owner });
    return this.statusImpl(takeRef, owner);
  }

  cancel(request: TranscriptionCancelRequest) {
    this.cancelCalls.push(request);
    return this.cancelImpl(request);
  }

  subscribe(listener: (update: TranscriptUpdatedPayload) => void): TranscriptSubscription {
    const record: FakeSubscriptionRecord = { listener, disposed: false };
    this.subscriptions.push(record);
    const ready = this.readyQueue.shift() ?? Promise.resolve();
    return {
      ready,
      dispose: () => {
        if (record.disposed) return;
        record.disposed = true;
        this.subscriptionDisposals += 1;
      },
    };
  }

  emit(update: TranscriptUpdatedPayload) {
    for (const subscription of this.subscriptions) {
      if (!subscription.disposed) subscription.listener(update);
    }
  }

  emitFrom(index: number, update: TranscriptUpdatedPayload) {
    this.subscriptions[index]?.listener(update);
  }
}

function mount(api: FakeTranscriptApi, target: TranscriptTarget = TARGET_A) {
  const controller = new TranscriptController(api);
  controller.setTarget(target);
  controller.setEnabled(true);
  return controller;
}

const MODEL_INSTALLED: TranscriptionModelStatusPayload = {
  runtimeStatus: "available",
  modelStatus: "installed",
  attribution: {
    modelId: "nvidia/parakeet-tdt-0.6b-v3",
    artifactName: "ggml-parakeet-tdt-0.6b-v3-q8_0.bin",
    creator: "NVIDIA",
    license: "CC-BY-4.0",
    conversionCreator: "ggml-org",
    modificationStatement: "Byte-preserving verified local import.",
    noEndorsementStatement: "No endorsement.",
  },
  error: null,
};

const MODEL_NOT_INSTALLED: TranscriptionModelStatusPayload = {
  ...MODEL_INSTALLED,
  modelStatus: "not-installed",
};

class FakeModelApi implements TranscriptionModelApi {
  statusCalls = 0;
  importCalls: Array<{ sourcePath: string; attributionConfirmed: boolean }> = [];
  statusImpl = async (): Promise<TranscriptionModelStatusPayload> => MODEL_INSTALLED;
  importImpl = async (): Promise<TranscriptionModelImportPayload> => ({
    status: "installed",
    model: MODEL_INSTALLED,
  });

  modelStatus() {
    this.statusCalls += 1;
    return this.statusImpl();
  }

  importModel(sourcePath: string, attributionConfirmed: boolean) {
    this.importCalls.push({ sourcePath, attributionConfirmed });
    return this.importImpl();
  }
}

describe("owner-qualified transcript controller", () => {
  test("resets on a same-number owner replacement and rejects late old responses and events", async () => {
    const api = new FakeTranscriptApi();
    const oldStatus = deferred<TranscriptUpdatedPayload>();
    api.statusImpl = async (_takeRef, owner) => {
      if (owner === OWNER_A) return oldStatus.promise;
      return payload({ generation: "4", status: "ok", activeRunId: "run-b", artifactSchemaVersion: 1 });
    };
    const controller = mount(api, TARGET_A);
    await tick();
    expect(api.statusCalls).toHaveLength(1);

    controller.setTarget(TARGET_B);
    await tick();
    expect(api.statusCalls).toHaveLength(2);
    expect(controller.snapshot().target?.takeOwnershipId).toBe(OWNER_B);
    expect(controller.snapshot().payload?.activeRunId).toBe("run-b");

    oldStatus.resolve(payload({ generation: "99", status: "failed", activeRunId: "run-a" }));
    await tick();
    api.emit(payload({ generation: "100", status: "failed", activeRunId: "run-a" }));
    await tick();

    expect(controller.snapshot().target?.takeOwnershipId).toBe(OWNER_B);
    expect(controller.snapshot().payload?.activeRunId).toBe("run-b");
    expect(api.statusCalls.every((call, index) => index === 0 || call.owner === OWNER_B)).toBe(true);
    controller.dispose();
  });

  test("asks again when Undo changes the footage, and says that the old transcript is out of date", async () => {
    const api = new FakeTranscriptApi();
    let words = payload({ generation: "4", status: "ok", activeRunId: "run-a", artifactSchemaVersion: 1 });
    api.statusImpl = async () => words;
    const controller = mount(api, { ...TARGET_A, footage: "0-13" });
    await tick();
    expect(transcriptStatusText(controller.snapshot().payload)).toBe("Transcript is ready.");
    controller.setTarget({ ...TARGET_A, footage: "0-13" });
    expect(api.statusCalls).toHaveLength(1);
    words = payload({ generation: "4", status: "none", artifactSchemaVersion: 1, staleArtifactAvailable: true });
    controller.setTarget({ ...TARGET_A, footage: "0-19" });
    await tick();
    expect(api.statusCalls).toHaveLength(2);
    expect(transcriptStatusText(controller.snapshot().payload)).toBe(
      "No transcript yet. The previous transcript was preserved.",
    );
    controller.dispose();
  });

  test("makes the current owner ready when target changes during unresolved listener registration", async () => {
    const api = new FakeTranscriptApi();
    const listenerReady = deferred<void>();
    api.readyQueue.push(listenerReady.promise);
    api.statusImpl = async (_takeRef, owner) =>
      payload({
        generation: owner === OWNER_B ? "2" : "1",
        status: "pending",
        phase: "queued",
        activeRunId: owner === OWNER_B ? "run-b" : "run-a",
      });

    const controller = mount(api, TARGET_A);
    controller.setTarget(TARGET_B);
    expect(controller.snapshot().ready).toBe(false);
    expect(api.statusCalls).toHaveLength(0);

    listenerReady.resolve();
    await tick();

    expect(controller.snapshot().ready).toBe(true);
    expect(api.statusCalls).toEqual([{ takeRef: TAKE_REF, owner: OWNER_B }]);
    expect(controller.snapshot().payload?.activeRunId).toBe("run-b");
    controller.dispose();
  });

  test("latches listener rejection until an explicit retry, then queries the current owner", async () => {
    const api = new FakeTranscriptApi();
    const firstReady = deferred<void>();
    const secondReady = deferred<void>();
    api.readyQueue.push(firstReady.promise, secondReady.promise);
    api.statusImpl = async () => payload({ generation: "8", status: "ok", activeRunId: "run-b" });
    const controller = mount(api, TARGET_A);

    firstReady.reject(new Error("listen failed at /media/private name/socket"));
    await tick();
    expect(controller.snapshot().connectionError?.message).toBe("Transcript updates could not be connected.");
    expect(api.subscriptions).toHaveLength(1);

    controller.setTarget(TARGET_B);
    await tick();
    expect(api.subscriptions).toHaveLength(1);
    expect(api.statusCalls).toHaveLength(0);

    expect(controller.ensureSubscription()).toBe(true);
    expect(api.subscriptions).toHaveLength(2);
    secondReady.resolve();
    await tick();

    expect(controller.snapshot().ready).toBe(true);
    expect(controller.snapshot().connectionError).toBeNull();
    expect(api.statusCalls).toEqual([{ takeRef: TAKE_REF, owner: OWNER_B }]);
    controller.dispose();
  });

  test("ignores an old subscription that resolves and emits after a replacement is ready", async () => {
    const api = new FakeTranscriptApi();
    const oldReady = deferred<void>();
    api.readyQueue.push(oldReady.promise, Promise.resolve());
    api.statusImpl = async () => payload({
      generation: "1",
      status: "pending",
      phase: "transcribing",
      progress: 0.4,
      activeRunId: "run-b",
    });
    const controller = mount(api, TARGET_A);

    controller.setEnabled(false);
    controller.setTarget(TARGET_B);
    controller.setEnabled(true);
    await tick();
    expect(controller.snapshot().payload?.progress).toBe(0.4);
    expect(api.subscriptionDisposals).toBe(1);

    oldReady.resolve();
    await tick();
    api.emitFrom(0, payload({
      generation: "2",
      status: "failed",
      activeRunId: "run-b",
      error: { code: "native-transcription-failed", message: "/opt/private/output" },
    }));
    await tick();

    expect(controller.snapshot().payload).toMatchObject({
      generation: "1",
      status: "pending",
      progress: 0.4,
    });
    controller.dispose();
    expect(api.subscriptionDisposals).toBe(2);
  });

  test("quarantines queued-before-start, then performs a post-response status query", async () => {
    const api = new FakeTranscriptApi();
    const unknownRefresh = deferred<TranscriptUpdatedPayload>();
    const startResponse = deferred<TranscriptUpdatedPayload>();
    let statusCall = 0;
    api.statusImpl = async () => {
      statusCall += 1;
      if (statusCall === 1) return payload();
      if (statusCall === 2) return unknownRefresh.promise;
      return payload({
        generation: "1",
        status: "pending",
        phase: "resolving-media",
        progress: null,
        activeRunId: "run-1",
      });
    };
    api.startImpl = async () => startResponse.promise;
    const controller = mount(api);
    await tick();

    const starting = controller.start();
    api.emit(payload({ generation: "1", status: "pending", phase: "queued", activeRunId: "run-1" }));
    await tick();
    expect(controller.snapshot().payload?.status).toBe("none");

    startResponse.resolve(payload({ generation: "1", status: "pending", phase: "queued", activeRunId: "run-1" }));
    await tick();
    unknownRefresh.resolve(payload());
    await starting;

    expect(statusCall).toBe(3);
    expect(controller.snapshot().payload).toMatchObject({
      generation: "1",
      status: "pending",
      phase: "resolving-media",
      activeRunId: "run-1",
    });
    controller.dispose();
  });

  test("rejects late lower-generation status and event updates without numeric conversion", async () => {
    const api = new FakeTranscriptApi();
    const lateStatus = deferred<TranscriptUpdatedPayload>();
    let calls = 0;
    api.statusImpl = async () => {
      calls += 1;
      if (calls === 1) {
        return payload({
          generation: "18446744073709551614",
          status: "pending",
          phase: "decoding-audio",
          progress: 0.25,
          activeRunId: "run-max",
        });
      }
      return lateStatus.promise;
    };
    const controller = mount(api);
    await tick();

    const refresh = controller.refresh();
    api.emit(payload({
      generation: "18446744073709551615",
      status: "pending",
      phase: "transcribing",
      progress: 0.5,
      activeRunId: "run-max",
    }));
    lateStatus.resolve(payload({
      generation: "18446744073709551614",
      status: "pending",
      phase: "queued",
      progress: 0,
      activeRunId: "run-max",
    }));
    await refresh;
    api.emit(payload({
      generation: "9007199254740993",
      status: "failed",
      activeRunId: "run-max",
    }));

    expect(controller.snapshot().payload).toMatchObject({
      generation: "18446744073709551615",
      phase: "transcribing",
      progress: 0.5,
    });
    expect(compareU64Decimal("18446744073709551615", "9007199254740993")).toBe(1);
    controller.dispose();
  });

  test("does not erase numeric progress within one phase but permits a null reset after phase advance", async () => {
    const api = new FakeTranscriptApi();
    api.statusImpl = async () => payload({
      generation: "12",
      status: "pending",
      phase: "transcribing",
      progress: 0.5,
      activeRunId: "run-progress",
    });
    const controller = mount(api);
    await tick();

    api.emit(payload({
      generation: "12",
      status: "pending",
      phase: "transcribing",
      progress: null,
      activeRunId: "run-progress",
    }));
    expect(controller.snapshot().payload?.progress).toBe(0.5);

    api.statusImpl = async () => payload({
      generation: "12",
      status: "pending",
      phase: "transcribing",
      progress: null,
      activeRunId: "run-progress",
    });
    await controller.refresh();
    expect(controller.snapshot().payload?.progress).toBe(0.5);

    api.emit(payload({
      generation: "12",
      status: "pending",
      phase: "writing-artifact",
      progress: null,
      activeRunId: "run-progress",
    }));
    expect(controller.snapshot().payload).toMatchObject({ phase: "writing-artifact", progress: null });
    controller.dispose();
  });

  test("disposes an unresolved subscription once", async () => {
    const api = new FakeTranscriptApi();
    const ready = deferred<void>();
    api.readyQueue.push(ready.promise);
    const controller = mount(api);
    let notifications = 0;
    controller.subscribe(() => {
      notifications += 1;
    });

    controller.dispose();
    ready.resolve();
    await tick();

    expect(api.subscriptionDisposals).toBe(1);
    expect(api.statusCalls).toHaveLength(0);
    expect(notifications).toBe(1);
  });

  test("ignores an isolated owner-qualified status response after disposal", async () => {
    const api = new FakeTranscriptApi();
    const lateStatus = deferred<TranscriptUpdatedPayload>();
    api.statusImpl = async () => lateStatus.promise;
    const controller = mount(api);
    let notifications = 0;
    controller.subscribe(() => {
      notifications += 1;
    });
    await tick();
    expect(api.statusCalls).toHaveLength(1);
    const notificationsBeforeDispose = notifications;

    controller.dispose();
    lateStatus.resolve(payload({ generation: "40", status: "ok", activeRunId: "run-after-dispose" }));
    await tick();

    expect(controller.snapshot().payload).toBeNull();
    expect(notifications).toBe(notificationsBeforeDispose);
    expect(api.subscriptionDisposals).toBe(1);
  });

  test("cancels with the exact owner, generation, and established run", async () => {
    const api = new FakeTranscriptApi();
    const failed = payload({
      generation: "18446744073709551615",
      status: "failed",
      activeRunId: "run-exact",
      error: { code: "cancelled", message: "untrusted cancellation detail" },
    });
    api.statusImpl = async () =>
      payload({
        generation: "18446744073709551615",
        status: "pending",
        phase: "transcribing",
        progress: 0.75,
        activeRunId: "run-exact",
      });
    api.cancelImpl = async () => failed;
    const controller = mount(api);
    await tick();
    await controller.cancel();

    expect(api.cancelCalls).toEqual([
      {
        projectId: 7,
        takeId: 9,
        takeOwnershipId: OWNER_A,
        generation: "18446744073709551615",
        activeRunId: "run-exact",
      },
    ]);
    controller.dispose();
  });

  test("deduplicates start double-clicks and preserves a product-owned capacity rejection", async () => {
    const api = new FakeTranscriptApi();
    const startResult = deferred<TranscriptUpdatedPayload>();
    api.statusImpl = async () => payload();
    api.startImpl = async () => startResult.promise;
    const controller = mount(api);
    await tick();

    const first = controller.start();
    const second = controller.start();
    expect(api.startCalls).toHaveLength(1);
    startResult.reject({
      code: "transcription-capacity",
      message: "malicious native detail at /media/private name/source.wav",
    });
    await Promise.all([first, second]);

    expect(controller.snapshot().error).toEqual({
      code: "transcription-capacity",
      message: "One transcription is active and one is pending. Try again later.",
    });
    expect(api.statusCalls).toHaveLength(1);
    controller.dispose();
  });

  test("surfaces capture preemption as a manual-retry outcome without auto-retry", async () => {
    const api = new FakeTranscriptApi();
    api.statusImpl = async () => payload();
    api.startImpl = async () => {
      throw {
        code: "preempted",
        message: "private runtime output",
      };
    };
    const controller = mount(api);
    await tick();
    await controller.start();

    expect(controller.snapshot().error?.message).toBe(
      "Capture or Delay Loop started. Retry transcription manually.",
    );
    expect(api.startCalls).toHaveLength(1);
    controller.dispose();
  });
});

describe("global model setup state", () => {
  test("gates automatic model IPC on an explicit persisted finished target", async () => {
    const api = new FakeModelApi();
    const controller = new TranscriptionModelController(api);
    controller.setPlatformAvailable(true);
    const base = {
      desktopAvailable: true,
      sourceStatus: "live" as const,
      hasSelection: true,
      takeOwnershipId: OWNER_A,
      recordingTake: false,
    };
    const candidates = [
      { ...base, hasSelection: false },
      { ...base, takeOwnershipId: undefined },
      { ...base, recordingTake: true },
      { ...base, sourceStatus: "loading" as const },
      { ...base, desktopAvailable: false },
    ];

    for (const candidate of candidates) {
      if (shouldAutomaticallyCheckModel(candidate)) await controller.ensureLoaded();
    }
    expect(api.statusCalls).toBe(0);

    if (shouldAutomaticallyCheckModel(base)) await controller.ensureLoaded();
    expect(api.statusCalls).toBe(1);
  });

  test("latches a failed automatic check across selection loops until one manual retry", async () => {
    const api = new FakeModelApi();
    api.statusImpl = async () => {
      throw new Error("failed at /opt/private/model.bin");
    };
    const controller = new TranscriptionModelController(api);
    controller.setPlatformAvailable(true);

    await controller.ensureLoaded();
    await controller.ensureLoaded();
    controller.setPlatformAvailable(true);
    await controller.ensureLoaded();
    expect(api.statusCalls).toBe(1);
    expect(controller.snapshot().error?.message).toBe("The local transcription model could not be checked.");

    api.statusImpl = async () => MODEL_NOT_INSTALLED;
    await controller.refresh();
    expect(api.statusCalls).toBe(2);
    expect(controller.snapshot().payload?.modelStatus).toBe("not-installed");
  });

  test("deduplicates simultaneous explicit status checks", async () => {
    const api = new FakeModelApi();
    const status = deferred<TranscriptionModelStatusPayload>();
    api.statusImpl = async () => status.promise;
    const controller = new TranscriptionModelController(api);
    controller.setPlatformAvailable(true);

    const first = controller.refresh();
    const second = controller.refresh();
    expect(api.statusCalls).toBe(1);
    status.resolve(MODEL_INSTALLED);
    await Promise.all([first, second]);
    expect(controller.snapshot().payload?.modelStatus).toBe("installed");
  });

  test("keeps one truthful import across platform and project-view transitions", async () => {
    const api = new FakeModelApi();
    const importResult = deferred<TranscriptionModelImportPayload>();
    api.importImpl = async () => importResult.promise;
    const controller = new TranscriptionModelController(api);
    controller.setPlatformAvailable(true);

    const first = controller.importLocal("/private/source-a.bin", true);
    expect(controller.snapshot().importing).toBe(true);
    controller.setPlatformAvailable(false);
    expect(controller.snapshot().importing).toBe(true);
    controller.setPlatformAvailable(true);
    const duplicate = controller.importLocal("/private/source-b.bin", true);
    await controller.ensureLoaded();
    expect(api.importCalls).toEqual([
      { sourcePath: "/private/source-a.bin", attributionConfirmed: true },
    ]);
    expect(api.statusCalls).toBe(0);

    importResult.resolve({ status: "installed", model: MODEL_INSTALLED });
    expect(await first).toBe(true);
    expect(await duplicate).toBe(true);
    expect(controller.snapshot()).toMatchObject({
      importing: false,
      platformAvailable: true,
      payload: { modelStatus: "installed" },
    });
  });

  test("does no model IPC while platform-unavailable and requires attribution confirmation", async () => {
    const api = new FakeModelApi();
    const controller = new TranscriptionModelController(api);

    await controller.ensureLoaded();
    await controller.importLocal("/home/user/model.bin", true);
    expect(api.statusCalls).toBe(0);
    expect(api.importCalls).toHaveLength(0);

    controller.setPlatformAvailable(true);
    const imported = await controller.importLocal("/home/user/model.bin", false);
    expect(imported).toBe(false);
    expect(api.importCalls).toHaveLength(0);
    expect(controller.snapshot().error?.code).toBe("attribution-confirmation-required");
  });

  test("passes one confirmed local path to the pinned endpoint but never exposes its native error text", async () => {
    const api = new FakeModelApi();
    api.importImpl = async () => {
      throw {
        code: "model-mismatch",
        message: "The selected file /home/private/person/model.bin does not match.",
      };
    };
    const controller = new TranscriptionModelController(api);
    controller.setPlatformAvailable(true);
    const imported = await controller.importLocal("/home/private/person/model.bin", true);

    expect(imported).toBe(false);
    expect(api.importCalls).toEqual([
      { sourcePath: "/home/private/person/model.bin", attributionConfirmed: true },
    ]);
    expect(controller.snapshot().error).toEqual({
      code: "model-mismatch",
      message: "The selected file does not match the pinned model identity.",
    });
  });
});

describe("safe presentation and accessibility helpers", () => {
  const model = (overrides: Partial<TranscriptionModelStatusPayload> = {}) => ({
    platformAvailable: true,
    loading: false,
    importing: false,
    error: null,
    payload: { ...MODEL_INSTALLED, ...overrides },
  });

  test("maps known error codes to product copy and drops arbitrary path-bearing details", () => {
    const throwingCode = Object.defineProperty({}, "code", {
      get() {
        throw new Error("getter leaked /private/model.bin");
      },
    });
    const maliciousErrors: unknown[] = [
      new Error("picker failed at /media/private name/models/model.bin"),
      throwingCode,
      { code: "unknown-native-code", message: "/opt/private/model.bin\nsecret second line" },
      JSON.stringify({ code: "unknown-native-code", message: "/arbitrary-root/person/audio.wav" }),
      { message: "\\\\server name\\private share\\model.bin" },
      "C:\\Users\\Private Person\\model.bin\nplugin output",
    ];
    for (const error of maliciousErrors) {
      const failure = safeUserFailure(error, "The local model file picker could not be opened.");
      expect(failure).toEqual({
        code: "transcription-unavailable",
        message: "The local model file picker could not be opened.",
      });
      expect(failure.message).not.toContain("private");
      expect(failure.message).not.toContain("model.bin");
    }

    expect(safeUserFailure(
      { code: "model-mismatch", message: "/media/private name/model.bin" },
      "fallback",
    )).toEqual({
      code: "model-mismatch",
      message: "The selected file does not match the pinned model identity.",
    });

    const status = transcriptStatusText(payload({
      generation: "3",
      status: "failed",
      error: { code: "unknown-native-code", message: "/opt/private/transcript.json\nraw native output" },
    }));
    expect(status).toBe("Transcription did not complete.");
  });

  test("explains every frontend-known disabled state", () => {
    const base = {
      desktopAvailable: true,
      sourceStatus: "live" as const,
      hasSelection: true,
      takeOwnershipId: OWNER_A,
      recordingTake: false,
      model: model(),
    };

    expect(transcriptDisabledReason({ ...base, desktopAvailable: false })).toContain("desktop app");
    expect(transcriptDisabledReason({ ...base, sourceStatus: "demo" })).toContain("desktop app");
    expect(transcriptDisabledReason({ ...base, sourceStatus: "loading" })).toContain("finish loading");
    expect(transcriptDisabledReason({ ...base, sourceStatus: "error" })).toContain("Reopen");
    expect(transcriptDisabledReason({ ...base, hasSelection: false })).toContain("Select a finished take");
    expect(transcriptDisabledReason({ ...base, takeOwnershipId: undefined })).toContain("persisted ownership");
    expect(transcriptDisabledReason({ ...base, recordingTake: true })).toContain("even while capture is paused");
    expect(transcriptDisabledReason({ ...base, model: { ...model(), importing: true } })).toContain("does not cancel");
    expect(transcriptDisabledReason({ ...base, model: model({ runtimeStatus: "not-built" }) })).toContain("does not include");
    expect(transcriptDisabledReason({ ...base, model: model({ runtimeStatus: "unsupported-runtime" }) })).toContain("not supported");
    expect(transcriptDisabledReason({ ...base, model: model({ runtimeStatus: "sidecar-missing" }) })).toContain("runtime is missing");
    expect(transcriptDisabledReason({ ...base, model: model({ modelStatus: "not-installed" }) })).toContain("exact pinned local model");
    expect(transcriptDisabledReason({ ...base, model: model({ modelStatus: "invalid" }) })).toContain("does not match");
    expect(transcriptDisabledReason(base)).toBeNull();
  });

  test("uses status-dependent actions and only measured phase progress", () => {
    expect(transcriptActionLabel(undefined)).toBe("Transcribe");
    expect(transcriptActionLabel("failed")).toBe("Retry");
    expect(transcriptActionLabel("ok")).toBe("Retranscribe");
    expect(
      transcriptStatusText(
        payload({
          generation: "2",
          status: "pending",
          phase: "transcribing",
          progress: 0.426,
          activeRunId: "run-progress",
        }),
      ),
    ).toBe("Transcribing · 43%");
    expect(
      transcriptStatusText(
        payload({
          generation: "2",
          status: "pending",
          phase: "decoding-audio",
          progress: null,
          activeRunId: "run-progress",
        }),
      ),
    ).toBe("Preparing audio.");
  });

  test("wraps focus in both directions and handles dynamic focusable counts", () => {
    expect(wrappedDialogFocusIndex(0, -1, false)).toBe(-1);
    expect(wrappedDialogFocusIndex(4, -1, false)).toBe(0);
    expect(wrappedDialogFocusIndex(4, -1, true)).toBe(3);
    expect(wrappedDialogFocusIndex(4, 3, false)).toBe(0);
    expect(wrappedDialogFocusIndex(4, 0, true)).toBe(3);
    expect(wrappedDialogFocusIndex(2, 1, false)).toBe(0);
    expect(wrappedDialogFocusIndex(1, 0, true)).toBe(0);
  });
});
