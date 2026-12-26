import { batch, createSignal } from "solid-js";
import { metaPortLive, type MetaPort } from "../ipc/takeMeta";
import type { Hex } from "../types/delayLoop";
import {
  emptyMetaBody,
  metaBodiesEqual,
  type KeepStatus,
  type MetaBody,
  type MetaReply,
  type MetaRequest,
  type TakeMetaDto,
} from "../types/takeMeta";
import type { PrivateReviewController } from "./privateReview";

export type MetaOutcome = "saved" | "stale" | "error";

export function createTakeMeta(
  review: Pick<PrivateReviewController, "availability" | "revokePrivacy" | "checkAvailability">,
  port: MetaPort = metaPortLive,
) {
  const [records, setRecords] = createSignal<Map<string, TakeMetaDto>>(new Map());
  const [unreadableIds, setUnreadableIds] = createSignal<Set<string>>(new Set());
  const [loading, setLoading] = createSignal(false);
  const [saving, setSaving] = createSignal(false);
  const [error, setError] = createSignal("");
  const [outcome, setOutcome] = createSignal<MetaOutcome>();
  const [outcomeTakeId, setOutcomeTakeId] = createSignal<string>();
  let closed = false;
  let session = 0;
  let queue: Promise<unknown> = Promise.resolve();

  const ready = () => !closed && review.availability() === "ready";

  function enqueue<T>(work: () => Promise<T>): Promise<T> {
    const next = queue.then(work, work);
    queue = next.then(
      () => undefined,
      () => undefined,
    );
    return next;
  }

  function close() {
    if (closed) return;
    closed = true;
    session++;
    batch(() => {
      setRecords(new Map());
      setUnreadableIds(new Set<string>());
      setLoading(false);
      setSaving(false);
      setError("");
      setOutcome(undefined);
      setOutcomeTakeId(undefined);
    });
  }

  /** Give up on a save that never answered. Its late answer changes nothing here. */
  function abandonSave() {
    if (!saving()) return;
    session++;
    queue = Promise.resolve();
    batch(() => {
      setLoading(false);
      setSaving(false);
      clearOutcome();
    });
  }

  function startSave(work: () => Promise<boolean>): Promise<boolean> {
    if (!ready() || saving()) return Promise.resolve(false);
    setSaving(true);
    const epoch = session;
    return enqueue(() => epoch === session ? work() : Promise.resolve(false));
  }

  function clearOutcome(takeId?: string) {
    if (takeId && outcomeTakeId() !== takeId) return;
    batch(() => {
      setError("");
      setOutcome(undefined);
      setOutcomeTakeId(undefined);
    });
  }

  async function dispatch(request: MetaRequest): Promise<MetaReply | undefined> {
    if (!ready()) return;
    const epoch = session;
    let reply: MetaReply;
    try {
      reply = await port.step(request);
    } catch {
      reply = {
        kind: "rejected",
        code: "storage_error",
        message: "The local library could not verify or save these details.",
      };
    }
    if (closed || epoch !== session) return;
    if (
      reply.kind === "rejected" &&
      (reply.code === "mirrored_display" || reply.code === "tv_only_screen" || reply.code === "playback_active" || reply.code === "denied")
    ) {
      const { code, message } = reply;
      batch(() => {
        close();
        review.revokePrivacy(code, message);
      });
      return;
    }
    if (!ready() || reply.kind === "disabled") {
      close();
      if (reply.kind === "disabled") void review.checkAvailability();
      return;
    }
    return reply;
  }

  async function refreshLocked(): Promise<boolean> {
    if (!ready()) return false;
    setLoading(true);
    setError("");
    const reply = await dispatch({ op: "list_meta" });
    if (!reply) return false;
    setLoading(false);
    if (reply.kind !== "meta_list") {
      setError(reply.kind === "rejected" ? reply.message : "Could not load clip details.");
      return false;
    }
    batch(() => {
      setRecords(new Map(reply.metas.map(m => [m.take_id, m])));
      setUnreadableIds(new Set<string>(reply.unreadable));
      setError("");
    });
    return true;
  }

  function refresh(): Promise<boolean> {
    if (!ready()) return Promise.resolve(false);
    return enqueue(refreshLocked);
  }

  async function reloadTakeLocked(takeId: Hex): Promise<TakeMetaDto | null | undefined> {
    if (!ready()) return undefined;
    const reply = await dispatch({ op: "get_meta", take_id: takeId });
    if (!reply) return undefined;
    if (reply.kind === "meta") {
      batch(() => {
        const next = new Map(records());
        if (reply.meta) next.set(takeId, reply.meta);
        else next.delete(takeId);
        setRecords(next);
        const bad = new Set(unreadableIds());
        bad.delete(takeId);
        setUnreadableIds(bad);
      });
      return reply.meta;
    }
    if (reply.kind === "rejected" && reply.code === "storage_error") {
      const bad = new Set(unreadableIds());
      bad.add(takeId);
      setUnreadableIds(bad);
    }
    return undefined;
  }

  function reloadTake(takeId: Hex): Promise<TakeMetaDto | null | undefined> {
    if (!ready()) return Promise.resolve(undefined);
    return enqueue(() => reloadTakeLocked(takeId));
  }

  async function saveLocked(
    takeId: Hex,
    body: MetaBody,
    expectedRevision: string,
  ): Promise<boolean> {
    if (!ready()) {
      setSaving(false);
      return false;
    }
    const epoch = session;
    setError("");
    setOutcome(undefined);
    setOutcomeTakeId(takeId);
    const reply = await dispatch({
      op: "set_meta",
      take_id: takeId,
      expected_revision: expectedRevision,
      body,
    });
    if (!reply) return false;
    if (reply.kind === "meta_saved") {
      batch(() => {
        const next = new Map(records());
        next.set(reply.meta.take_id, reply.meta);
        setRecords(next);
        const bad = new Set(unreadableIds());
        bad.delete(reply.meta.take_id);
        setUnreadableIds(bad);
        setSaving(false);
        setOutcomeTakeId(takeId);
        setOutcome("saved");
      });
      return true;
    }
    if (reply.kind === "rejected" && reply.code === "stale_revision") {
      const latest = await reloadTakeLocked(takeId);
      if (closed || epoch !== session) return false;
      setSaving(false);
      setOutcomeTakeId(takeId);
      if (latest && metaBodiesEqual(latest.body, body)) {
        setOutcome("saved");
        return true;
      }
      setOutcome("stale");
      setError(reply.message);
      return false;
    }
    if (reply.kind === "rejected" && reply.code === "storage_error") {
      await reloadTakeLocked(takeId);
      if (closed || epoch !== session) return false;
      setSaving(false);
      setOutcomeTakeId(takeId);
      setOutcome("error");
      setError(reply.message);
      return false;
    }
    setSaving(false);
    setOutcomeTakeId(takeId);
    setOutcome("error");
    setError(reply.kind === "rejected" ? reply.message : "Could not save clip details.");
    return false;
  }

  function save(takeId: Hex, body: MetaBody, expectedRevision: string): Promise<boolean> {
    return startSave(() => saveLocked(takeId, body, expectedRevision));
  }

  const metaFor = (takeId: string) => records().get(takeId);
  const bodyFor = (takeId: string) => metaFor(takeId)?.body ?? emptyMetaBody();
  const revisionFor = (takeId: string) => metaFor(takeId)?.meta_revision ?? "0";
  const isUnreadable = (takeId: string) => unreadableIds().has(takeId);

  function setKeepStatus(takeId: Hex, keepStatus: KeepStatus): Promise<boolean> {
    return startSave(() =>
      saveLocked(takeId, { ...bodyFor(takeId), keep_status: keepStatus }, revisionFor(takeId)),
    );
  }

  async function replaceDamagedLocked(takeId: Hex, body: MetaBody): Promise<boolean> {
    if (!ready()) {
      setSaving(false);
      return false;
    }
    const epoch = session;
    setError("");
    setOutcome(undefined);
    setOutcomeTakeId(takeId);
    const reply = await dispatch({
      op: "replace_damaged_meta",
      take_id: takeId,
      body,
    });
    if (!reply) return false;
    if (reply.kind === "meta_saved") {
      batch(() => {
        const next = new Map(records());
        next.set(reply.meta.take_id, reply.meta);
        setRecords(next);
        const bad = new Set(unreadableIds());
        bad.delete(reply.meta.take_id);
        setUnreadableIds(bad);
        setSaving(false);
        setOutcomeTakeId(takeId);
        setOutcome("saved");
      });
      return true;
    }
    if (reply.kind === "rejected" && reply.code === "stale_revision") {
      await reloadTakeLocked(takeId);
      if (closed || epoch !== session) return false;
      setSaving(false);
      setOutcomeTakeId(takeId);
      setOutcome("stale");
      setError(reply.message);
      return false;
    }
    if (reply.kind === "rejected" && reply.code === "storage_error") {
      await reloadTakeLocked(takeId);
      if (closed || epoch !== session) return false;
      setSaving(false);
      setOutcomeTakeId(takeId);
      setOutcome("error");
      setError(reply.message);
      return false;
    }
    setSaving(false);
    setOutcomeTakeId(takeId);
    setOutcome("error");
    setError(reply.kind === "rejected" ? reply.message : "Could not replace damaged clip details.");
    return false;
  }

  function replaceDamaged(takeId: Hex, body: MetaBody = emptyMetaBody()): Promise<boolean> {
    return startSave(() => replaceDamagedLocked(takeId, body));
  }

  const outcomeFor = (takeId: string) => (outcomeTakeId() === takeId ? outcome() : undefined);
  const errorFor = (takeId: string) => (outcomeTakeId() === takeId ? error() : "");

  return {
    records,
    unreadableIds,
    loading,
    saving,
    error,
    outcome,
    outcomeFor,
    errorFor,
    clearOutcome,
    metaFor,
    bodyFor,
    revisionFor,
    isUnreadable,
    refresh,
    reloadTake,
    save,
    abandonSave,
    setKeepStatus,
    replaceDamaged,
    close,
  };
}

export type TakeMetaController = ReturnType<typeof createTakeMeta>;
