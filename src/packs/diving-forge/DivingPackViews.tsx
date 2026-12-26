import { For, onCleanup, onMount, Show } from "solid-js";
import type { PackSlot } from "../../lib/packs";
import type { PackData } from "../registry";
import { createDivingEditor } from "./editor";
import { boards, normalizeDraft, parseFinaDiveCodePreview, scalarCount, type DivingBoard, type DivingNoteData } from "./types";

const svgProps = {
  viewBox: "0 0 24 24",
  fill: "none",
  stroke: "currentColor",
  "stroke-width": "1.8",
  "stroke-linecap": "round" as const,
  "stroke-linejoin": "round" as const,
  "aria-hidden": "true" as const,
};
const LayersIcon = (props: { class?: string }) => (
  <svg {...svgProps} class={props.class}><path d="m12 2 9 5-9 5-9-5 9-5Z" /><path d="m3 12 9 5 9-5" /><path d="m3 17 9 5 9-5" /></svg>
);
const FileSheetIcon = (props: { class?: string }) => (
  <svg {...svgProps} class={props.class}><path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z" /><path d="M14 2v4a2 2 0 0 0 2 2h4" /><path d="M8 13h8" /><path d="M8 17h8" /></svg>
);
const DownloadIcon = (props: { class?: string }) => (
  <svg {...svgProps} class={props.class}><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" /><path d="m7 10 5 5 5-5" /><path d="M12 15V3" /></svg>
);
const CheckIcon = (props: { class?: string }) => (
  <svg {...svgProps} class={props.class}><path d="M20 6 9 17l-5-5" /></svg>
);
const TrashIcon = (props: { class?: string }) => (
  <svg {...svgProps} class={props.class}><path d="M3 6h18" /><path d="M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6" /><path d="M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2" /></svg>
);
const CloseIcon = (props: { class?: string }) => (
  <svg {...svgProps} class={props.class}><path d="M18 6 6 18" /><path d="m6 6 12 12" /></svg>
);

const field =
  "min-w-0 rounded-lg border border-hairline-strong bg-surface-subtle px-2.5 py-1.5 text-xs text-text-primary placeholder:text-text-tertiary focus:border-accent-border focus:outline-none disabled:opacity-45";
const button =
  "inline-flex h-8 items-center gap-1.5 rounded-lg border border-hairline bg-surface-subtle px-2.5 text-xs font-medium text-text-primary enabled:hover:border-hairline-strong enabled:hover:bg-surface-hover disabled:opacity-35 focus-visible:outline-2 focus-visible:outline-accent";
const pill = "rounded-md border border-hairline bg-surface-subtle px-1.5 py-0.5 text-[11px] font-medium text-text-primary";
const boardName = (board: DivingBoard) => (board === "dryland" ? "Dryland" : board);

export function DivingBadge(props: { data: PackData }) {
  const data = () => props.data as DivingNoteData;
  return (
    <span class="flex min-w-0 flex-wrap items-center gap-1 text-xs text-text-secondary">
      <Show when={data().dive_code}>
        <span class={`${pill} rf-num max-w-full truncate`}>{data().dive_code}</span>
      </Show>
      <Show when={data().board}>
        {board => <span class={pill}>{boardName(board())}</span>}
      </Show>
      <Show when={data().note}>
        <span class="w-full truncate text-[11px] text-text-tertiary">{data().note}</span>
      </Show>
    </span>
  );
}

export function DivingFilter(props: { slot: PackSlot }) {
  const slot = props.slot;
  const board = () => slot.filter()?.board ?? "";
  const code = () => slot.filter()?.code ?? "";
  function change(nextBoard: string, nextCode: string) {
    slot.changeFilter(nextBoard || nextCode ? { board: nextBoard, code: nextCode } : undefined);
  }
  return (
    <fieldset class="flex min-w-0 flex-wrap items-center gap-2 py-1 text-xs" disabled={slot.locked()}>
      <legend class="sr-only">Filter clips</legend>
      <div
        role="group"
        aria-label="Clip order"
        class="inline-flex items-center gap-0.5 rounded-lg border border-hairline bg-surface-subtle p-0.5"
      >
        <LayersIcon class="mx-1.5 h-3.5 w-3.5 text-text-tertiary" />
        <For each={[false, true]}>
          {grouped => (
            <button
              type="button"
              class="whitespace-nowrap rounded-md px-2.5 py-1 text-xs font-medium text-text-secondary hover:text-text-primary aria-pressed:bg-surface-active aria-pressed:text-text-primary disabled:opacity-45"
              aria-pressed={slot.grouped() === grouped}
              onClick={() => slot.changeGrouping(grouped)}
            >
              {grouped ? "By dive" : "By time"}
            </button>
          )}
        </For>
      </div>
      <span class="text-text-secondary">Filter</span>
      <select
        aria-label="Filter by board"
        class={field}
        value={board()}
        onChange={e => change(e.currentTarget.value, code())}
      >
        <option value="">All</option>
        <For each={boards}>{b => <option value={b}>{boardName(b)}</option>}</For>
      </select>
      <input
        class={`${field} min-w-28 flex-1 sm:max-w-44`}
        type="search"
        aria-label="Filter by dive code"
        placeholder="Dive code"
        autocomplete="off"
        value={code()}
        onInput={e => change(board(), e.currentTarget.value)}
      />
    </fieldset>
  );
}

export function DivingSummaryExport(props: { slot: PackSlot }) {
  const { slot } = props;
  const summary = slot.summary;
  let trigger: HTMLButtonElement | undefined;
  function cancel() {
    if (summary.confirming() || !summary.open()) return;
    void summary.cancel();
    trigger?.focus();
  }
  onMount(() => {
    function escape(event: KeyboardEvent) {
      if (event.key !== "Escape" || event.isComposing || !summary.open()) return;
      event.preventDefault();
      event.stopImmediatePropagation();
      cancel();
    }
    window.addEventListener("keydown", escape, true);
    onCleanup(() => window.removeEventListener("keydown", escape, true));
  });
  return (
    <Show when={slot.annotatedCount() || summary.warning() || slot.dirty()}>
      <div class="space-y-2 py-1 text-xs">
        <Show when={slot.annotatedCount()}>
          <button
            ref={trigger}
            type="button"
            class={button}
            aria-expanded={summary.open()}
            disabled={!summary.canStart() || summary.open()}
            onClick={() => summary.prepare()}
          >
            <FileSheetIcon class="h-3.5 w-3.5 text-text-secondary" />
            <span>{slot.pack.summaryAction}</span>
          </button>
        </Show>
        <Show when={slot.dirty()}>
          <p role="status" class="text-text-secondary">
            Save or cancel your dive note before exporting notes.
          </p>
        </Show>
        <Show when={summary.preparing()}>
          <div class="flex items-center gap-2">
            <span role="status" class="text-text-secondary">Preparing…</span>
            <button type="button" class={button} onClick={cancel}>
              <CloseIcon class="h-3 w-3" />
              <span>Cancel</span>
            </button>
          </div>
        </Show>
        <Show when={summary.prepared()} keyed>
          {plan => {
            let consent!: HTMLInputElement;
            onMount(() => consent.focus());
            return (
              <fieldset
                class="min-w-0 space-y-2 rounded-xl border border-hairline-strong bg-surface-raised p-3"
                disabled={summary.confirming()}
              >
                <legend class="font-semibold text-text-primary">
                  Diving Forge notes ({plan.clip_count} annotated {plan.clip_count === 1 ? "clip" : "clips"},{" "}
                  {plan.format.toUpperCase()})
                </legend>
                <p class="break-words text-text-secondary">{plan.export_location}</p>
                <Show when={slot.filter()}>
                  <p class="text-text-secondary">Includes all saved notes, even for clips hidden by the filter.</p>
                </Show>
                <div
                  class="inline-flex rounded-lg border border-hairline bg-surface-subtle p-0.5"
                  role="group"
                  aria-label="Notes format"
                >
                  <For each={["json", "csv"] as const}>
                    {format => (
                      <button
                        type="button"
                        class="rounded-md px-3 py-1 text-xs font-medium text-text-secondary aria-pressed:bg-surface-active aria-pressed:text-text-primary disabled:opacity-45"
                        aria-pressed={plan.format === format}
                        onClick={() => summary.prepare(format)}
                      >
                        {format.toUpperCase()}
                      </button>
                    )}
                  </For>
                </div>
                <p class="text-text-secondary">Original clips and private notes stay private and unchanged.</p>
                <p class="break-all text-text-tertiary">Suggested filename: {plan.suggested_filename}</p>
                <label class="flex items-start gap-2 rounded-lg border border-hairline bg-surface-subtle p-2 text-text-primary">
                  <input
                    ref={consent}
                    type="checkbox"
                    class="mt-0.5 accent-accent"
                    checked={summary.consent()}
                    onChange={e => summary.check(e.currentTarget.checked)}
                  />
                  <span>I understand this creates a shareable copy of my private notes outside the private library</span>
                </label>
                <div class="flex flex-wrap gap-1.5">
                  <button
                    type="button"
                    class="inline-flex h-8 items-center gap-1.5 rounded-lg bg-accent px-3 text-xs font-semibold text-accent-contrast hover:bg-accent-hover disabled:opacity-40"
                    disabled={!summary.canConfirm()}
                    onClick={summary.confirm}
                  >
                    <DownloadIcon class="h-3.5 w-3.5" />
                    <span>{summary.confirming() ? "Exporting…" : "Confirm export"}</span>
                  </button>
                  <button type="button" class={button} onClick={cancel}>
                    <CloseIcon class="h-3.5 w-3.5" />
                    <span>Cancel</span>
                  </button>
                </div>
              </fieldset>
            );
          }}
        </Show>
        <Show when={summary.warning()}>
          <p role="alert" class="text-danger">{summary.warning()}</p>
        </Show>
        <Show when={summary.receipt()}>
          {receipt => (
            <p class="break-all text-take-good" role="status">
              Exported notes: {receipt().filename} ({receipt().clip_count} {receipt().clip_count === 1 ? "clip" : "clips"})
            </p>
          )}
        </Show>
      </div>
    </Show>
  );
}

export function DivingPackEditor(props: { slot: PackSlot; takeId: string }) {
  const slot = props.slot;
  const { saved, code, setCode, board, setBoard, note, setNote, edited, setEdited, baseRevision, stale } =
    createDivingEditor(slot, () => props.takeId);
  const count = () => scalarCount(note());
  const preview = () => parseFinaDiveCodePreview(code().trim()) ?? "Custom drill label";
  const draft = () => normalizeDraft({ dive_code: code(), board: board(), note: note() });
  const changed = () => {
    const data = draft();
    const original = saved();
    return data && (data.dive_code !== original?.dive_code || data.board !== original?.board || data.note !== original?.note);
  };
  async function save() {
    const data = draft();
    if (!data || !changed()) return !edited();
    await slot.write(props.takeId, data, baseRevision());
    return !edited();
  }
  onCleanup(slot.bindEditor(save, () => ({ dive_code: code(), board: board(), note: note() })));
  let input!: HTMLInputElement;
  onMount(() => {
    const resumed = slot.takeResumedNote() as DivingNoteData | undefined;
    if (resumed) {
      setCode(resumed.dive_code ?? "");
      setBoard(resumed.board);
      setNote(resumed.note ?? "");
      setEdited();
    }
    input.focus();
    function escape(event: KeyboardEvent) {
      if (event.key !== "Escape" || event.isComposing || slot.locked()) return;
      event.preventDefault();
      event.stopPropagation();
      slot.leaveNote();
    }
    window.addEventListener("keydown", escape);
    onCleanup(() => window.removeEventListener("keydown", escape));
  });

  return (
    <fieldset class="min-w-0 space-y-2.5 text-xs" disabled={slot.locked()}>
      <legend class="sr-only">Dive note</legend>
      <label class="grid gap-1">
        <span class="font-medium text-text-secondary">Dive code</span>
        <input
          ref={input}
          class={`${field} w-full`}
          placeholder="e.g. 105B, 5132D, or drill"
          autocomplete="off"
          spellcheck={false}
          disabled={slot.saving()}
          value={code()}
          onInput={e => {
            setCode(e.currentTarget.value);
            setEdited();
          }}
        />
        <Show when={code().trim()}>
          <span class="text-[11px] text-text-secondary" aria-live="polite">{preview()}</span>
        </Show>
      </label>
      <div class="space-y-1" role="group" aria-label="Board">
        <span class="block font-medium text-text-secondary">Board</span>
        <div class="flex flex-wrap items-center gap-1">
          <For each={[null, ...boards]}>
            {b => (
              <button
                type="button"
                class="rounded-md border border-hairline bg-surface-subtle px-2.5 py-1 text-xs text-text-secondary aria-pressed:border-accent-border aria-pressed:bg-accent-soft aria-pressed:text-accent-text enabled:hover:border-hairline-strong enabled:hover:text-text-primary disabled:opacity-45"
                aria-pressed={board() === b}
                disabled={slot.saving()}
                onClick={() => {
                  setBoard(b);
                  setEdited();
                }}
              >
                {b ? boardName(b) : "None"}
              </button>
            )}
          </For>
        </div>
      </div>
      <label class="grid gap-1">
        <span class="flex justify-between font-medium text-text-secondary">
          <span>Coach note</span>
          <Show when={count() > 400}>
            <span class="rf-num">{count()} / 500</span>
          </Show>
        </span>
        <textarea
          rows={3}
          class={`${field} resize-y`}
          autocomplete="off"
          spellcheck={false}
          disabled={slot.saving()}
          value={note()}
          onInput={e => {
            setNote(e.currentTarget.value);
            setEdited();
          }}
        />
      </label>
      <div class="flex flex-wrap items-center gap-1.5">
        <button
          type="button"
          class="inline-flex h-8 items-center gap-1.5 rounded-lg bg-accent px-3 text-xs font-semibold text-accent-contrast hover:bg-accent-hover disabled:opacity-40"
          disabled={slot.saving() || stale() || !changed()}
          onClick={() => void save()}
        >
          <CheckIcon class="h-3.5 w-3.5" />
          <span>{slot.saving() ? "Saving…" : "Save note"}</span>
        </button>
        <Show when={saved()}>
          <button
            type="button"
            class={button}
            disabled={slot.saving() || stale()}
            onClick={() => slot.write(props.takeId, null, baseRevision())}
          >
            <TrashIcon class="h-3.5 w-3.5" />
            <span>Clear note</span>
          </button>
        </Show>
        <button type="button" class={button} onClick={() => slot.dismiss()}>
          <CloseIcon class="h-3.5 w-3.5" />
          <span>Cancel</span>
        </button>
      </div>
      <p role="status" class="text-[11px] text-text-secondary">
        <Show when={stale()}>
          This note changed. Cancel and reopen it to review the latest version before saving.
        </Show>
        <Show when={!edited() && slot.outcome()}>
          {result =>
            result() === "stale"
              ? "This note changed. Review the latest version before saving again."
              : result() === "saved"
                ? "Note saved."
                : "Note cleared."
          }
        </Show>
        <Show when={!draft() && (code().trim() || note().trim() || board())}>
          {scalarCount(code()) > 24
            ? "Use at most 24 characters for the dive code."
            : count() > 500
              ? "Use at most 500 characters for the note."
              : "Check the text for unsupported characters."}
        </Show>
      </p>
    </fieldset>
  );
}
