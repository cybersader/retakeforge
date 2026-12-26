import { batch, createRenderEffect, createSignal, on, onCleanup } from "solid-js";
import type { PackSlot } from "../../lib/packs";
import type { NoteDraft } from "../../lib/privateReview";
import { normalizeDraft, scalarCount, type DivingBoard, type DivingNoteData, type DivingNoteInput } from "./types";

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
  const typed = (): DivingNoteInput => ({ dive_code: code(), board: board(), note: note() });
  const draft = () => normalizeDraft(typed());
  const empty = () => !code().trim() && !note().trim() && !board();
  function changed() {
    const data = draft(), original = saved();
    if (!data || !original) return !empty() || !!original;
    return data.dive_code !== original.dive_code || data.board !== original.board || data.note !== original.note;
  }
  /** Call after each change. Text that is back to what is saved is not unsaved. */
  function setEdited() {
    const now = changed();
    if (now && !edited()) setBaseRevision(revision());
    slot.setDirty(now);
  }
  function fill(data?: Partial<DivingNoteInput>) {
    setCode(data?.dive_code ?? "");
    setBoard(data?.board ?? null);
    setNote(data?.note ?? "");
  }
  // A newer note from elsewhere never replaces typed text. `stale` tells the person instead.
  createRenderEffect(on([takeId, annotation] as const, ([id], previous) => {
    if (id === previous?.[0] && edited()) return;
    batch(() => {
      fill(saved());
      setBaseRevision(revision());
      slot.setDirty(false);
    });
  }));
  onCleanup(() => slot.setDirty(false));
  /** The revision from back then stays with the text, so it cannot replace a newer note unseen. */
  function resume(from: NoteDraft) {
    batch(() => {
      fill(from.data);
      setBaseRevision(from.base_revision);
      slot.setDirty(changed());
    });
  }
  const textProblem = () => draft() || empty() ? "" :
    scalarCount(code()) > 24 ? "Use at most 24 characters for the dive code." :
    scalarCount(note()) > 500 ? "Use at most 500 characters for the note." :
    "Check the text for unsupported characters.";
  function problem() {
    if (stale()) return "This note was changed somewhere else. Copy your text, then cancel and open the note again.";
    return textProblem() || (empty() ? "The note is empty. Choose Clear note to remove it." :
      slot.error() || "The note could not be saved right now. Try again.");
  }
  async function save() {
    const data = draft();
    if (edited() && data && !stale()) await slot.write(takeId(), data, baseRevision());
    return !edited();
  }
  return { saved, code, setCode, board, setBoard, note, setNote, edited, setEdited, baseRevision, stale, draft, textProblem, problem, save, resume,
    read: () => ({ data: { ...typed() }, base_revision: baseRevision() }) };
}
