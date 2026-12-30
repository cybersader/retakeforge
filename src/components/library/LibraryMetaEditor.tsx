import { batch, createEffect, createMemo, createSignal, For, on, onCleanup, onMount, Show } from "solid-js";
import { AlertTriangle, Check, Plus, RotateCcw, Star, Tag, X } from "./LibraryIcons";
import { formatTimecode, keepStatusLabel, markerKindLabel } from "../../lib/librarySource";
import type { DetailsDraft } from "../../lib/privateReview";
import type { TakeMetaController } from "../../lib/takeMeta";
import type { Hex } from "../../types/delayLoop";
import {
  emptyMetaBody,
  KEEP_STATUSES,
  MARKER_KINDS,
  MAX_MARKER_LABEL_SCALARS,
  MAX_MARKERS,
  MAX_NOTE_SCALARS,
  MAX_TAG_SCALARS,
  MAX_TAGS,
  MAX_TITLE_SCALARS,
  metaBodiesEqual,
  normalizeMetaBody,
  type KeepStatus,
  type MarkerDto,
  type MarkerKind,
  type MetaBody,
} from "../../types/takeMeta";

export function keepStatusToneClass(status: KeepStatus): string {
  switch (status) {
    case "good":
      return "text-take-good border-take-good/35";
    case "alternative":
      return "text-take-alternative border-take-alternative/35";
    case "discarded":
      return "text-take-discarded border-take-discarded/35";
    default:
      return "text-text-secondary border-hairline";
  }
}

export function markerDotClass(kind: MarkerKind): string {
  switch (kind) {
    case "highlight":
      return "bg-marker-highlight rounded-full";
    case "chapter":
      return "bg-marker-chapter rounded-xs";
    case "retry":
      return "bg-marker-retry rotate-45 rounded-[1px]";
    case "note":
      return "bg-marker-note rounded-full";
  }
}

export function KeepStatusPill(props: { status: KeepStatus }) {
  return (
    <Show when={props.status !== "unreviewed"}>
      <span
        class={`inline-flex items-center rounded-md border bg-surface-subtle px-1.5 py-0.5 text-[11px] font-medium ${keepStatusToneClass(props.status)}`}
      >
        {keepStatusLabel(props.status)}
      </span>
    </Show>
  );
}

export interface LibraryMetaEditorProps {
  meta: TakeMetaController;
  takeId: Hex;
  defaultTitle: string;
  durationMs: number;
  trimmed: boolean;
  activeStartMs: number;
  activeEndMs: number;
  currentTimeMs: () => number;
  disabled: boolean;
  onSeek: (atMs: number) => void;
  /** Everything typed and not saved, or undefined. */
  onDraftChange: (draft: DetailsDraft | undefined) => void;
  /** Hands out the two ways to settle the draft from outside. */
  bind: (editor: DetailsEditor | undefined) => void;
  /** Work from before the private screen closed. */
  resume?: DetailsDraft;
}

export interface DetailsEditor {
  /** True only after the library confirmed it. Otherwise the text stays and `problem` says why. */
  save(): Promise<boolean>;
  discard(): void;
  problem(): string;
}

export function LibraryMetaEditor(props: LibraryMetaEditorProps) {
  const [keepStatus, setKeepStatus] = createSignal<KeepStatus>("unreviewed");
  const [title, setTitle] = createSignal("");
  const [note, setNote] = createSignal("");
  const [tags, setTags] = createSignal<string[]>([]);
  const [markers, setMarkers] = createSignal<MarkerDto[]>([]);
  const [baseBody, setBaseBody] = createSignal<MetaBody>(emptyMetaBody());
  const [baseRevision, setBaseRevision] = createSignal("0");
  const [tagDraft, setTagDraft] = createSignal("");
  const [markerKind, setMarkerKind] = createSignal<MarkerKind>("highlight");
  const [markerLabel, setMarkerLabel] = createSignal("");
  const [localError, setLocalError] = createSignal("");
  const [replaceConfirmed, setReplaceConfirmed] = createSignal(false);
  let syncedKey = "";

  const confirmed = () => props.meta.bodyFor(props.takeId);
  const revision = () => props.meta.revisionFor(props.takeId);
  const unreadable = () => props.meta.isUnreadable(props.takeId);
  const hasSavedRecord = () => !!props.meta.metaFor(props.takeId);
  const takeOutcome = () => props.meta.outcomeFor(props.takeId);
  const takeError = () => props.meta.errorFor(props.takeId);
  const isOutsideTrim = (atMs: number) =>
    props.trimmed && (atMs < props.activeStartMs || atMs > props.activeEndMs);

  function loadFromConfirmed(clearTakeOutcome = false, keepTyped = false) {
    const body = confirmed();
    const rev = revision();
    setKeepStatus(body.keep_status);
    setTitle(body.title);
    setNote(body.note);
    setTags([...body.tags]);
    setMarkers(body.markers.map(m => ({ ...m })));
    setBaseBody({
      keep_status: body.keep_status,
      title: body.title,
      note: body.note,
      tags: [...body.tags],
      markers: body.markers.map(m => ({ ...m })),
    });
    setBaseRevision(rev);
    if (!keepTyped) {
      setTagDraft("");
      setMarkerLabel("");
    }
    setLocalError("");
    setReplaceConfirmed(false);
    if (clearTakeOutcome) props.meta.clearOutcome(props.takeId);
    syncedKey = `${props.takeId}:${rev}`;
  }

  const draftBody = createMemo<MetaBody>(() => ({
    keep_status: keepStatus(),
    title: title(),
    note: note(),
    tags: tags(),
    markers: markers(),
  }));

  const dirty = createMemo(() => {
    if (unreadable()) return false;
    return !metaBodiesEqual(draftBody(), baseBody());
  });

  createEffect(() => {
    const key = `${props.takeId}:${revision()}`;
    const takeChanged = syncedKey.split(":")[0] !== props.takeId;
    if (takeChanged || (!dirty() && key !== syncedKey)) {
      loadFromConfirmed(false, !takeChanged);
    }
  });

  /** A typed tag or marker label counts too, although it is not part of the clip yet. */
  const unsaved = createMemo(() => !unreadable() && (dirty() || !!tagDraft().trim() || !!markerLabel().trim()));

  createEffect(on(() => props.resume, draft => {
    if (!draft || draft.take_id !== props.takeId) return;
    batch(() => {
      setKeepStatus(draft.body.keep_status);
      setTitle(draft.body.title);
      setNote(draft.body.note);
      setTags([...draft.body.tags]);
      setMarkers(draft.body.markers.map(m => ({ ...m })));
      setBaseBody(draft.base_body);
      setBaseRevision(draft.base_revision);
      setTagDraft(draft.tag);
      setMarkerLabel(draft.marker_label);
    });
  }));

  createEffect(() => {
    props.onDraftChange(unsaved() ? {
      take_id: props.takeId,
      base_revision: baseRevision(),
      base_body: baseBody(),
      body: draftBody(),
      tag: tagDraft(),
      marker_label: markerLabel(),
    } : undefined);
  });

  onMount(() => props.bind({
    save: saveBeforeLeaving,
    discard: () => loadFromConfirmed(true),
    problem: () => localError() || draftValidationError() || takeError(),
  }));
  onCleanup(() => {
    props.bind(undefined);
    props.onDraftChange(undefined);
  });

  const normalizedDraft = createMemo(() => normalizeMetaBody(draftBody(), props.durationMs));
  const draftValidationError = createMemo(() => {
    if (!dirty() || normalizedDraft()) return "";
    if ([...title()].length > MAX_TITLE_SCALARS) {
      return `Title must be ${MAX_TITLE_SCALARS} characters or fewer.`;
    }
    if ([...note()].length > MAX_NOTE_SCALARS) {
      return `Note must be ${MAX_NOTE_SCALARS} characters or fewer.`;
    }
    return "Check title, note, tags, and markers for unsupported characters.";
  });
  const canClear = createMemo(
    () => !unreadable() && !dirty() && hasSavedRecord() && !metaBodiesEqual(confirmed(), emptyMetaBody()),
  );
  const staleConflict = () => takeOutcome() === "stale" && baseRevision() !== revision();

  /** False if the typed tag could not be added. It stays in its field then. */
  function addTag(): boolean {
    setLocalError("");
    const raw = tagDraft().trim();
    if (!raw) return true;
    if (tags().length >= MAX_TAGS) {
      setLocalError(`Maximum ${MAX_TAGS} tags per clip.`);
      return false;
    }
    if ([...raw].length > MAX_TAG_SCALARS) {
      setLocalError(`Tags must be ${MAX_TAG_SCALARS} characters or fewer.`);
      return false;
    }
    const candidate = [...tags(), raw];
    const validated = normalizeMetaBody({ ...emptyMetaBody(), tags: candidate }, props.durationMs);
    if (!validated) {
      setLocalError("Duplicate or invalid tag.");
      return false;
    }
    setTags(validated.tags);
    setTagDraft("");
    return true;
  }

  function removeTag(index: number) {
    setLocalError("");
    setTags(prev => prev.filter((_, i) => i !== index));
  }

  function addMarkerAtCurrent() {
    setLocalError("");
    if (markers().length >= MAX_MARKERS) {
      setLocalError(`Maximum ${MAX_MARKERS} markers per clip.`);
      return;
    }
    const kind = markerKind();
    const label = markerLabel().trim();
    if (kind === "note" && !label) {
      setLocalError("Note markers need a short label.");
      return;
    }
    if ([...label].length > MAX_MARKER_LABEL_SCALARS) {
      setLocalError(`Marker labels must be ${MAX_MARKER_LABEL_SCALARS} characters or fewer.`);
      return;
    }
    const atMs = Math.max(0, Math.min(props.durationMs, Math.round(props.currentTimeMs())));
    const nextMarkers = [...markers(), { kind, at_ms: atMs, label }];
    const validated = normalizeMetaBody({ ...emptyMetaBody(), markers: nextMarkers }, props.durationMs);
    if (!validated) {
      setLocalError("A marker of that kind already exists at this timestamp.");
      return;
    }
    setMarkers(validated.markers);
    setMarkerLabel("");
  }

  function removeMarker(index: number) {
    setLocalError("");
    setMarkers(prev => prev.filter((_, i) => i !== index));
  }

  async function selectKeepStatus(status: KeepStatus) {
    setLocalError("");
    if (unreadable() || props.disabled || props.meta.saving() || props.meta.loading()) return;
    if (dirty()) {
      setKeepStatus(status);
      return;
    }
    if (confirmed().keep_status === status) return;
    await props.meta.setKeepStatus(props.takeId, status);
  }

  async function saveDraft(): Promise<boolean> {
    if (!addTag()) return false;
    const normalized = normalizedDraft();
    if (!normalized) {
      setLocalError(draftValidationError() || "Check title, note, tags, and markers before saving.");
      return false;
    }
    const takeId = props.takeId;
    const ok = await props.meta.save(takeId, normalized, baseRevision());
    // A slow answer can arrive after the person went on to another clip.
    if (ok && takeId === props.takeId) {
      loadFromConfirmed(false, true);
    }
    return ok;
  }

  async function saveBeforeLeaving(): Promise<boolean> {
    if (markerLabel().trim()) {
      setLocalError("You typed a marker label, but there is no marker for it yet. Add the marker or clear the label first.");
      return false;
    }
    return saveDraft();
  }

  async function clearDetails() {
    setLocalError("");
    const ok = await props.meta.save(props.takeId, emptyMetaBody(), baseRevision());
    if (ok) {
      loadFromConfirmed(false);
    }
  }

  async function confirmReplaceDamaged() {
    if (!replaceConfirmed() || props.meta.saving()) return;
    setLocalError("");
    const ok = await props.meta.replaceDamaged(props.takeId, emptyMetaBody());
    if (ok) {
      loadFromConfirmed(false);
    } else {
      setReplaceConfirmed(false);
    }
  }

  return (
    <section class="space-y-4 border-t border-hairline pt-3.5 text-xs" aria-label="Clip curation details">
      <Show
        when={!unreadable()}
        fallback={
          <div role="alert" class="space-y-3 rounded-lg border border-danger/40 bg-surface-subtle p-3">
            <div class="flex items-start gap-2 text-danger">
              <AlertTriangle class="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />
              <div class="space-y-1">
                <p class="font-semibold">Clip details file is damaged</p>
                <p class="text-text-secondary">
                  The saved video clip is intact. Nothing has been overwritten. You can replace the damaged details file
                  with blank details to edit this clip again.
                </p>
              </div>
            </div>
            <label class="flex items-start gap-2 text-text-primary">
              <input
                type="checkbox"
                checked={replaceConfirmed()}
                disabled={props.disabled || props.meta.saving()}
                onChange={e => setReplaceConfirmed(e.currentTarget.checked)}
                class="mt-0.5 accent-accent"
              />
              <span>I understand this replaces the damaged details file with blank details</span>
            </label>
            <button
              type="button"
              disabled={!replaceConfirmed() || props.disabled || props.meta.saving()}
              onClick={() => void confirmReplaceDamaged()}
              class="inline-flex h-8 w-full items-center justify-center gap-1.5 rounded-lg border border-danger/50 bg-surface-raised px-3 text-xs font-medium text-danger hover:bg-surface-hover disabled:opacity-40"
            >
              <RotateCcw class="h-3.5 w-3.5" aria-hidden="true" />
              <span>{props.meta.saving() ? "Replacing…" : "Replace damaged details"}</span>
            </button>
            <Show when={localError() || takeError()}>
              <p class="border-t border-danger/30 pt-2 text-danger">
                {localError() || takeError()}
              </p>
            </Show>
          </div>
        }
      >
        <div class="space-y-1.5">
          <span class="block text-[11px] font-medium text-text-secondary">Keep status</span>
          <div
            role="group"
            aria-label="Keep status"
            class="grid grid-cols-4 gap-1 rounded-lg border border-hairline bg-surface-subtle p-0.5"
          >
            <For each={KEEP_STATUSES}>
              {status => (
                <button
                  type="button"
                  aria-pressed={keepStatus() === status}
                  disabled={props.disabled || props.meta.saving() || props.meta.loading()}
                  onClick={() => void selectKeepStatus(status)}
                  class={`h-7 rounded-md px-1.5 text-[11px] font-medium transition-colors disabled:opacity-40 ${
                    keepStatus() === status
                      ? status === "good"
                        ? "bg-surface-active text-take-good"
                        : status === "alternative"
                          ? "bg-surface-active text-take-alternative"
                          : status === "discarded"
                            ? "bg-surface-active text-take-discarded"
                            : "bg-surface-active text-text-primary"
                      : "text-text-secondary hover:text-text-primary"
                  }`}
                >
                  {keepStatusLabel(status)}
                </button>
              )}
            </For>
          </div>
        </div>

        <label class="block space-y-1">
          <span class="flex items-baseline justify-between text-[11px] text-text-secondary">
            <span>Title</span>
            <Show when={[...title()].length > MAX_TITLE_SCALARS - 20}>
              <span class="rf-num text-text-tertiary">
                {[...title()].length}/{MAX_TITLE_SCALARS}
              </span>
            </Show>
          </span>
          <input
            type="text"
            value={title()}
            maxLength={MAX_TITLE_SCALARS}
            disabled={props.disabled || props.meta.saving()}
            placeholder={props.defaultTitle}
            aria-label="Clip title"
            onInput={e => {
              setLocalError("");
              setTitle(e.currentTarget.value);
            }}
            class="h-8 w-full rounded-lg border border-hairline bg-surface-subtle px-2.5 text-xs text-text-primary placeholder:text-text-tertiary focus:border-accent-border focus:outline-none disabled:opacity-45"
          />
        </label>

        <div class="space-y-1.5">
          <span class="flex items-baseline justify-between text-[11px] text-text-secondary">
            <span>Tags</span>
            <Show when={tags().length > 0}>
              <span class="rf-num text-text-tertiary">
                {tags().length}/{MAX_TAGS}
              </span>
            </Show>
          </span>
          <Show when={tags().length > 0}>
            <div class="flex flex-wrap gap-1.5">
              <For each={tags()}>
                {(tag, idx) => (
                  <span class="inline-flex items-center gap-1 rounded-md border border-hairline bg-surface-subtle px-2 py-0.5 text-[11px] text-text-primary">
                    <Tag class="h-2.5 w-2.5 text-text-tertiary" aria-hidden="true" />
                    <span>{tag}</span>
                    <button
                      type="button"
                      disabled={props.disabled || props.meta.saving()}
                      aria-label={`Remove tag ${tag}`}
                      onClick={() => removeTag(idx())}
                      class="rounded text-text-tertiary hover:text-text-primary disabled:opacity-40"
                    >
                      <X class="h-2.5 w-2.5" aria-hidden="true" />
                    </button>
                  </span>
                )}
              </For>
            </div>
          </Show>
          <div class="flex items-center gap-1.5">
            <input
              type="text"
              value={tagDraft()}
              maxLength={MAX_TAG_SCALARS}
              disabled={props.disabled || props.meta.saving() || tags().length >= MAX_TAGS}
              placeholder="Add tag"
              aria-label="Add tag"
              onInput={e => {
                setLocalError("");
                setTagDraft(e.currentTarget.value);
              }}
              onKeyDown={e => {
                if (e.key === "Enter" || e.key === ",") {
                  e.preventDefault();
                  addTag();
                }
              }}
              class="h-7 min-w-0 flex-1 rounded-lg border border-hairline bg-surface-subtle px-2.5 text-xs text-text-primary placeholder:text-text-tertiary focus:border-accent-border focus:outline-none disabled:opacity-45"
            />
            <button
              type="button"
              disabled={props.disabled || props.meta.saving() || !tagDraft().trim() || tags().length >= MAX_TAGS}
              onClick={addTag}
              class="inline-flex h-7 items-center gap-1 rounded-lg border border-hairline bg-surface-subtle px-2 text-[11px] font-medium text-text-primary hover:border-hairline-strong hover:bg-surface-hover disabled:opacity-40"
            >
              <Plus class="h-3 w-3" aria-hidden="true" />
              <span>Add</span>
            </button>
          </div>
        </div>

        <label class="block space-y-1">
          <span class="flex items-baseline justify-between text-[11px] text-text-secondary">
            <span>Note</span>
            <Show when={[...note()].length > MAX_NOTE_SCALARS - 200}>
              <span class="rf-num text-text-tertiary">
                {[...note()].length}/{MAX_NOTE_SCALARS}
              </span>
            </Show>
          </span>
          <textarea
            rows={3}
            value={note()}
            maxLength={MAX_NOTE_SCALARS}
            disabled={props.disabled || props.meta.saving()}
            placeholder="Private note on this clip"
            aria-label="Clip note"
            onInput={e => {
              setLocalError("");
              setNote(e.currentTarget.value);
            }}
            class="w-full resize-y rounded-lg border border-hairline bg-surface-subtle px-2.5 py-2 text-xs text-text-primary placeholder:text-text-tertiary focus:border-accent-border focus:outline-none disabled:opacity-45"
          />
        </label>

        <div class="space-y-2 border-t border-hairline pt-3">
          <div class="flex items-baseline justify-between">
            <span class="text-[11px] font-medium text-text-secondary">Markers</span>
            <span class="rf-num text-[11px] text-text-tertiary">
              {markers().length} {markers().length === 1 ? "moment" : "moments"}
            </span>
          </div>

          <Show when={markers().length > 0}>
            <div class="divide-y divide-hairline">
              <For each={markers()}>
                {(marker, idx) => {
                  const outside = () => isOutsideTrim(marker.at_ms);
                  return (
                    <div class="flex items-center gap-2 py-1.5">
                      <span
                        class={`h-2 w-2 shrink-0 ${markerDotClass(marker.kind)} ${outside() ? "opacity-40" : ""}`}
                        aria-hidden="true"
                      />
                      <button
                        type="button"
                        disabled={outside()}
                        title={outside() ? "Outside trimmed range" : undefined}
                        onClick={() => props.onSeek(marker.at_ms)}
                        class="rf-num shrink-0 rounded px-1 py-0.5 text-[11px] font-medium text-text-primary hover:bg-surface-hover disabled:cursor-not-allowed disabled:text-text-tertiary disabled:hover:bg-transparent"
                      >
                        {formatTimecode(marker.at_ms, true)}
                      </button>
                      <span class="min-w-0 flex-1 truncate text-[11px] text-text-secondary">
                        {marker.label || markerKindLabel(marker.kind)}
                        <Show when={outside()}>
                          <span class="ml-1 text-text-tertiary">(outside trim)</span>
                        </Show>
                      </span>
                      <button
                        type="button"
                        disabled={props.disabled || props.meta.saving()}
                        aria-label={`Remove ${markerKindLabel(marker.kind)} marker at ${formatTimecode(marker.at_ms, true)}`}
                        onClick={() => removeMarker(idx())}
                        class="rounded p-1 text-text-tertiary hover:bg-surface-hover hover:text-text-primary disabled:opacity-40"
                      >
                        <X class="h-3 w-3" aria-hidden="true" />
                      </button>
                    </div>
                  );
                }}
              </For>
            </div>
          </Show>

          <div class="space-y-1.5">
            <div class="flex items-center gap-1.5">
              <select
                aria-label="Marker kind"
                value={markerKind()}
                disabled={props.disabled || props.meta.saving()}
                onChange={e => {
                  setLocalError("");
                  setMarkerKind(e.currentTarget.value as MarkerKind);
                }}
                class="h-7 rounded-lg border border-hairline bg-surface-subtle px-2 text-[11px] text-text-primary focus:border-accent-border focus:outline-none disabled:opacity-45"
              >
                <For each={MARKER_KINDS}>
                  {kind => <option value={kind}>{markerKindLabel(kind)}</option>}
                </For>
              </select>
              <input
                type="text"
                value={markerLabel()}
                maxLength={MAX_MARKER_LABEL_SCALARS}
                disabled={props.disabled || props.meta.saving()}
                placeholder={markerKind() === "note" ? "Note label (required)" : "Optional label"}
                aria-label="Marker label"
                onInput={e => {
                  setLocalError("");
                  setMarkerLabel(e.currentTarget.value);
                }}
                onKeyDown={e => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    addMarkerAtCurrent();
                  }
                }}
                class="h-7 min-w-0 flex-1 rounded-lg border border-hairline bg-surface-subtle px-2 text-xs text-text-primary placeholder:text-text-tertiary focus:border-accent-border focus:outline-none disabled:opacity-45"
              />
            </div>
            <button
              type="button"
              disabled={props.disabled || props.meta.saving() || markers().length >= MAX_MARKERS}
              onClick={addMarkerAtCurrent}
              class="inline-flex h-7 w-full items-center justify-center gap-1.5 rounded-lg border border-hairline bg-surface-subtle px-2.5 text-[11px] font-medium text-text-primary hover:border-hairline-strong hover:bg-surface-hover disabled:opacity-40"
            >
              <Star class="h-3 w-3 text-text-primary" aria-hidden="true" />
              <span class="rf-num">
                Add {markerKindLabel(markerKind()).toLowerCase()} at {formatTimecode(props.currentTimeMs(), true)}
              </span>
            </button>
          </div>
        </div>

        <Show when={localError() || draftValidationError() || takeError() || unsaved()}>
          <div class="sticky bottom-0 z-10 -mx-4 space-y-2 border-t border-hairline bg-surface-raised/95 px-4 py-2.5 backdrop-blur-sm">
            <Show when={localError() || draftValidationError() || takeError()}>
              <p
                ref={el => queueMicrotask(() => el.scrollIntoView?.({ block: "nearest" }))}
                role="alert"
                data-rf-meta-error="true"
                class="rounded-lg border border-danger/40 bg-surface-subtle p-2 text-danger"
              >
                {localError() || draftValidationError() || takeError()}
              </p>
            </Show>

            <Show when={unsaved()}>
              <p class="text-[11px] text-text-secondary">
                Mark and Auto-next wait until you save or discard these changes.
              </p>
              <div class="flex items-center gap-2">
                <button
                  type="button"
                  disabled={props.disabled || props.meta.saving() || !normalizedDraft() || staleConflict()}
                  title={staleConflict() ? "Reload the latest details first." : undefined}
                  onClick={() => void (dirty() || tagDraft().trim() ? saveDraft() : saveBeforeLeaving())}
                  class="inline-flex h-8 flex-1 items-center justify-center gap-1.5 rounded-lg bg-accent px-3 text-xs font-semibold text-accent-contrast hover:bg-accent-hover disabled:opacity-40"
                >
                  <Check class="h-3.5 w-3.5" aria-hidden="true" />
                  <span>{props.meta.saving() ? "Saving…" : "Save details"}</span>
                </button>
                <button
                  type="button"
                  disabled={props.meta.saving()}
                  onClick={() => loadFromConfirmed(true)}
                  class="inline-flex h-8 items-center gap-1 rounded-lg border border-hairline-strong bg-surface-subtle px-2.5 text-xs font-medium text-text-primary hover:bg-surface-hover disabled:opacity-40"
                >
                  <X class="h-3.5 w-3.5" aria-hidden="true" />
                  <span>Discard</span>
                </button>
              </div>
            </Show>
          </div>
        </Show>

        <Show when={canClear()}>
          <button
            type="button"
            disabled={props.disabled || props.meta.saving()}
            onClick={() => void clearDetails()}
            class="inline-flex h-7 items-center gap-1.5 rounded-md border border-hairline bg-surface-subtle px-2.5 text-[11px] font-medium text-text-secondary hover:border-hairline-strong hover:bg-surface-hover hover:text-text-primary disabled:opacity-40"
          >
            <RotateCcw class="h-3 w-3" aria-hidden="true" />
            <span>Clear details</span>
          </button>
        </Show>

        <Show when={takeOutcome() === "stale"}>
          <div role="status" class="flex items-center justify-between gap-2 rounded-lg border border-warn/40 bg-surface-subtle p-2 text-warn">
            <span>Details changed elsewhere.</span>
            <button
              type="button"
              onClick={() => loadFromConfirmed(true)}
              class="rounded border border-hairline-strong px-2 py-0.5 text-[11px] font-medium text-text-primary hover:bg-surface-hover"
            >
              Reload latest
            </button>
          </div>
        </Show>

        <Show when={!dirty() && takeOutcome() === "saved" && !localError() && !takeError()}>
          <p role="status" class="text-[11px] text-take-good">
            Details saved.
          </p>
        </Show>
      </Show>
    </section>
  );
}
