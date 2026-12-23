import { createRenderEffect, createSignal, on, onCleanup } from "solid-js";
import type { PackSlot } from "../../lib/packs";
import type { DivingBoard, DivingNoteData } from "./types";

export function createDivingEditor(slot: PackSlot, takeId: () => string) {
  const annotation = () => slot.annotation(takeId());
  const saved = () => annotation()?.data as DivingNoteData | undefined;
  const revision = () => annotation()?.revision ?? "0";
  const [baseRevision, setBaseRevision] = createSignal("0");
  const [code, setCode] = createSignal("");
  const [board, setBoard] = createSignal<DivingBoard | null>(null);
  const [note, setNote] = createSignal("");
  const edited = slot.dirty;
  const stale = () => edited() && baseRevision() !== revision();
  function setEdited() {
    if (!edited()) setBaseRevision(revision());
    slot.setDirty(true);
  }
  function reset(data?: DivingNoteData) {
    setCode(data?.dive_code ?? "");
    setBoard(data?.board ?? null);
    setNote(data?.note ?? "");
    setBaseRevision(revision());
    slot.setDirty(false);
  }
  createRenderEffect(on([takeId, annotation, slot.outcome] as const, ([id, , outcome], previous) => {
    const completed = outcome && outcome !== previous?.[2];
    if (id === previous?.[0] && edited() && !completed) return;
    reset(saved());
  }));
  onCleanup(() => slot.setDirty(false));
  return { saved, code, setCode, board, setBoard, note, setNote, edited, setEdited, baseRevision, stale };
}
