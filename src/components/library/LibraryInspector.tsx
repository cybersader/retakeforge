import { createMemo, For, onCleanup, onMount, Show } from "solid-js";
import {
  AlertTriangle,
  Check,
  Download,
  Info,
  ListVideo,
  Scissors,
  Share2,
  Star,
  Tag,
  Wrench,
  X,
} from "./LibraryIcons";
import { parseTrimRevision } from "../../ipc/remoteShare";
import {
  clipTitle,
  formatClockTime,
  formatSeconds,
  formatTimecode,
  keepStatusLabel,
  markerKindLabel,
  type LibrarySource,
} from "../../lib/librarySource";
import type { ReviewPacks } from "../../lib/packs";
import { cancelRelease, receiptText, releaseDetails } from "../../lib/reviewPlayback";
import type { DetailsDraft } from "../../lib/privateReview";
import type { TakeMetaController } from "../../lib/takeMeta";
import type { Hex } from "../../types/delayLoop";
import type { ReviewTakeDto } from "../../types/review";
import { KeepStatusPill, LibraryMetaEditor, markerDotClass, type DetailsEditor } from "./LibraryMetaEditor";

export type InspectorTab = "queue" | "details" | "export";

export interface LibraryInspectorProps {
  packs: ReviewPacks;
  meta: TakeMetaController;
  queue: readonly ReviewTakeDto[];
  source: LibrarySource;
  mode: "watch" | "forge";
  tab: InspectorTab;
  tabsDisabled: boolean;
  onTabChange: (tab: InspectorTab) => void;
  onSeek: (atMs: number) => void;
  onSelectTake: (takeId: string) => void;
  onDetailsDraft: (draft: DetailsDraft | undefined) => void;
  bindDetails: (editor: DetailsEditor | undefined) => void;
  resumed?: DetailsDraft;
  onOpenForgeDetails: () => void;
  allNumbers: ReadonlyMap<string, number>;
  getExportTrigger: () => HTMLButtonElement | undefined;
  onShareRemote?: (takeId: string, trimRevision: number | null) => void;
}

const TABS: readonly { id: InspectorTab; label: string }[] = [
  { id: "queue", label: "Queue" },
  { id: "details", label: "Details" },
  { id: "export", label: "Export" },
];

export function LibraryInspector(props: LibraryInspectorProps) {
  const packs = props.packs;
  const c = packs.player;
  const clips = () => props.queue;
  const exportEnabled = () => props.source.capabilities?.exportRelease !== false;
  const visibleTabs = createMemo(() =>
    exportEnabled() ? TABS : TABS.filter(t => t.id !== "export"),
  );
  const headers = createMemo(() => {
    const allowed = new Set(props.queue.map(t => t.take_id));
    return new Map(
      packs
        .groups()
        ?.map(group => ({ ...group, takes: group.takes.filter(t => allowed.has(t.take_id)) }))
        .filter(group => group.takes.length > 0)
        .map(group => [group.takes[0]?.take_id, group]),
    );
  });

  const durationText = (take: ReviewTakeDto) => {
    const length = formatSeconds(take.trim_end_ms - take.trim_start_ms);
    return take.trimmed ? `${length} of ${formatSeconds(take.duration_ms)}` : length;
  };

  return (
    <aside
      aria-label={props.mode === "forge" ? "Forge inspector" : "Clip info"}
      class="flex max-h-[42vh] shrink-0 flex-col border-t border-hairline bg-surface-raised md:max-h-none md:min-h-0 md:w-64 md:border-l md:border-t-0 md:bg-surface-raised/60 lg:w-80"
    >
      <Show when={props.mode === "forge"}>
        <div class="flex items-center gap-1 border-b border-hairline px-3 py-2" role="tablist" aria-label="Inspector sections">
          <For each={visibleTabs()}>
            {t => (
              <button
                type="button"
                role="tab"
                disabled={props.tabsDisabled && props.tab !== t.id}
                aria-selected={props.tab === t.id ? "true" : "false"}
                onClick={() => props.onTabChange(t.id)}
                class={`inline-flex h-7 flex-1 items-center justify-center gap-1.5 rounded-md border px-2 text-xs font-medium transition-colors disabled:opacity-40 ${
                  props.tab === t.id
                    ? "border-hairline-strong bg-surface-active text-text-primary"
                    : "border-transparent text-text-secondary hover:bg-surface-hover hover:text-text-primary"
                }`}
              >
                <Show when={t.id === "queue"}>
                  <ListVideo class="h-3.5 w-3.5" aria-hidden="true" />
                </Show>
                <Show when={t.id === "details"}>
                  <Info class="h-3.5 w-3.5" aria-hidden="true" />
                </Show>
                <Show when={t.id === "export"}>
                  <Download class="h-3.5 w-3.5" aria-hidden="true" />
                </Show>
                <span>{t.label}</span>
              </button>
            )}
          </For>
        </div>
      </Show>

      <div class="min-h-0 flex-1 overflow-y-auto p-3 lg:p-3.5">
        <Show when={props.mode === "watch" || props.tab === "details"}>
          <div class="space-y-4">
            <Show when={c.selectedTake()}>
              {take => {
                const num = () => props.allNumbers.get(take().take_id) ?? 0;
                const body = () => props.meta.bodyFor(take().take_id);
                const unreadable = () => props.meta.isUnreadable(take().take_id);
                const defaultName = () => clipTitle(take(), num(), props.source);
                const displayName = () => clipTitle(take(), num(), props.source, body());
                return (
                  <>
                    <section class="space-y-2.5">
                      <h2 class="text-xs font-semibold uppercase tracking-wide text-text-tertiary">Clip details</h2>
                      <dl class="divide-y divide-hairline text-xs">
                        <div class="flex items-baseline justify-between gap-3 py-2">
                          <dt class="text-text-secondary">Clip</dt>
                          <dd class="truncate font-medium text-text-primary">{displayName()}</dd>
                        </div>
                        <div class="flex items-baseline justify-between gap-3 py-2">
                          <dt class="text-text-secondary">Status</dt>
                          <dd class="text-text-primary">
                            {unreadable() ? (
                              <span class="text-danger">Damaged details</span>
                            ) : (
                              keepStatusLabel(body().keep_status)
                            )}
                          </dd>
                        </div>
                        <div class="flex items-baseline justify-between gap-3 py-2">
                          <dt class="text-text-secondary">Captured</dt>
                          <dd class="rf-num text-text-primary">{formatClockTime(take().created_at_utc)}</dd>
                        </div>
                        <div class="flex items-baseline justify-between gap-3 py-2">
                          <dt class="text-text-secondary">Duration</dt>
                          <dd class="rf-num text-text-primary">{durationText(take())}</dd>
                        </div>
                        <div class="flex items-baseline justify-between gap-3 py-2">
                          <dt class="text-text-secondary">Trim</dt>
                          <dd class="text-text-primary">{take().trimmed ? "Trimmed" : "Full clip"}</dd>
                        </div>
                        <div class="flex items-baseline justify-between gap-3 py-2">
                          <dt class="text-text-secondary">Audio</dt>
                          <dd class="text-text-primary">
                            {take().audio_origin === "synthetic_silence" ? "No camera audio" : "Paired audio"}
                          </dd>
                        </div>
                        <Show when={exportEnabled()}>
                          <div class="flex items-baseline justify-between gap-3 py-2">
                            <dt class="text-text-secondary">Exports</dt>
                            <dd class="rf-num text-text-primary">
                              {take().release_authorized ? `${take().release_count} released` : "Private only"}
                            </dd>
                          </div>
                        </Show>
                      </dl>
                    </section>

                    <Show when={props.mode === "watch"}>
                      <Show when={unreadable()}>
                        <div role="alert" class="space-y-2 rounded-lg border border-danger/40 bg-surface-subtle p-2.5 text-xs">
                          <div class="flex items-start gap-2 text-danger">
                            <AlertTriangle class="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                            <span>This clip's details file is damaged and untouched.</span>
                          </div>
                          <button
                            type="button"
                            onClick={props.onOpenForgeDetails}
                            class="inline-flex h-7 items-center gap-1.5 rounded-md border border-hairline-strong bg-surface-raised px-2.5 text-[11px] font-medium text-text-primary hover:bg-surface-hover"
                          >
                            <Wrench class="h-3 w-3" aria-hidden="true" />
                            <span>Recover in Forge</span>
                          </button>
                        </div>
                      </Show>

                      <Show when={!unreadable() && body().tags.length > 0}>
                        <div class="space-y-1.5 border-t border-hairline pt-3">
                          <h3 class="text-xs font-semibold uppercase tracking-wide text-text-tertiary">Tags</h3>
                          <div class="flex flex-wrap gap-1.5">
                            <For each={body().tags}>
                              {tag => (
                                <span class="inline-flex items-center gap-1 rounded-md border border-hairline bg-surface-subtle px-2 py-0.5 text-[11px] text-text-primary">
                                  <Tag class="h-2.5 w-2.5 text-text-tertiary" aria-hidden="true" />
                                  <span>{tag}</span>
                                </span>
                              )}
                            </For>
                          </div>
                        </div>
                      </Show>

                      <Show when={!unreadable() && body().note}>
                        <div class="space-y-1.5 border-t border-hairline pt-3">
                          <h3 class="text-xs font-semibold uppercase tracking-wide text-text-tertiary">Note</h3>
                          <p class="whitespace-pre-wrap text-xs text-text-secondary">{body().note}</p>
                        </div>
                      </Show>

                      <Show when={!unreadable() && body().markers.length > 0}>
                        <div class="space-y-1.5 border-t border-hairline pt-3">
                          <h3 class="text-xs font-semibold uppercase tracking-wide text-text-tertiary">Markers</h3>
                          <div class="divide-y divide-hairline">
                            <For each={body().markers}>
                              {marker => {
                                const outside = () =>
                                  take().trimmed &&
                                  (marker.at_ms < take().trim_start_ms || marker.at_ms > take().trim_end_ms);
                                return (
                                  <button
                                    type="button"
                                    disabled={outside()}
                                    title={outside() ? "Outside trimmed range" : undefined}
                                    onClick={() => props.onSeek(marker.at_ms)}
                                    class="flex w-full items-center gap-2 py-1.5 text-left text-xs hover:text-text-primary disabled:cursor-not-allowed disabled:opacity-45"
                                  >
                                    <span
                                      class={`h-2 w-2 shrink-0 ${markerDotClass(marker.kind)}`}
                                      aria-hidden="true"
                                    />
                                    <span class="rf-num font-medium text-text-primary">
                                      {formatTimecode(marker.at_ms, true)}
                                    </span>
                                    <span class="min-w-0 flex-1 truncate text-text-secondary">
                                      {marker.label || markerKindLabel(marker.kind)}
                                      <Show when={outside()}>
                                        <span class="ml-1 text-text-tertiary">(outside trim)</span>
                                      </Show>
                                    </span>
                                  </button>
                                );
                              }}
                            </For>
                          </div>
                        </div>
                      </Show>

                      <Show when={!unreadable()}>
                        <button
                          type="button"
                          onClick={props.onOpenForgeDetails}
                          class="inline-flex h-8 w-full items-center justify-center gap-1.5 rounded-lg border border-hairline bg-surface-subtle px-3 text-xs font-medium text-text-primary hover:border-hairline-strong hover:bg-surface-hover"
                        >
                          <Wrench class="h-3.5 w-3.5" aria-hidden="true" />
                          <span>Edit details in Forge</span>
                        </button>
                      </Show>
                    </Show>

                    <Show when={props.mode === "forge"}>
                      <LibraryMetaEditor
                        meta={props.meta}
                        takeId={take().take_id as Hex}
                        defaultTitle={defaultName()}
                        durationMs={take().duration_ms}
                        trimmed={take().trimmed && !c.trimOpen()}
                        activeStartMs={c.activeStartMs()}
                        activeEndMs={c.activeEndMs()}
                        currentTimeMs={() => c.currentTimeMs()}
                        disabled={c.savingTrim() || c.exporting() || packs.summaryOpen()}
                        onSeek={props.onSeek}
                        onDraftChange={props.onDetailsDraft}
                        bind={props.bindDetails}
                        resume={props.resumed}
                      />
                    </Show>
                  </>
                );
              }}
            </Show>

            <Show when={props.mode === "forge" && c.mediaGrant()}>
              {grant => (
                <For each={packs.active()}>
                  {slot => {
                    onCleanup(() => slot.dismiss(false));
                    return (
                      <div class="space-y-3 border-t border-hairline pt-3">
                        <Show when={slot.drawerOpen()}>
                          <slot.pack.Drawer slot={slot} takeId={grant().take_id} />
                        </Show>
                        <Show when={slot.pack.SummaryExport} keyed>
                          {Panel => <Panel slot={slot} />}
                        </Show>
                      </div>
                    );
                  }}
                </For>
              )}
            </Show>

            <Show when={props.mode === "watch" && c.selectedTake()}>
              {take => (
                <For each={packs.active()}>
                  {slot => (
                    <Show when={slot.annotation(take().take_id)}>
                      {annotation => (
                        <div class="border-t border-hairline pt-3">
                          <h3 class="mb-2 text-xs font-semibold uppercase tracking-wide text-text-tertiary">
                            {slot.info()?.name ?? slot.pack.id}
                          </h3>
                          <slot.pack.Badge data={annotation().data} />
                        </div>
                      )}
                    </Show>
                  )}
                </For>
              )}
            </Show>
          </div>
        </Show>

        <Show when={props.mode === "forge" && props.tab === "queue"}>
          <nav
            class="space-y-2"
            aria-label={headers().size ? "Saved clips, grouped" : "Saved clips, newest first"}
          >
            <Show when={c.takes().length > 0}>
              <For each={packs.active()}>
                {slot => <slot.pack.Filter slot={slot} />}
              </For>
            </Show>
            <div class="divide-y divide-hairline">
              <For each={clips()}>
                {take => (
                  <>
                    <Show when={headers().get(take.take_id)}>
                      {group => (
                        <h2 class="flex flex-wrap items-baseline justify-between gap-x-2 pb-1.5 pt-3 text-xs">
                          <strong class="break-all font-semibold text-text-primary">{group().title}</strong>
                          <span class="rf-num text-[11px] text-text-tertiary">
                            {group().takes.length} {group().takes.length === 1 ? "clip" : "clips"}
                          </span>
                          <Show when={group().subtitle}>
                            <span class="w-full text-[11px] text-text-secondary">{group().subtitle}</span>
                          </Show>
                        </h2>
                      )}
                    </Show>
                    <button
                      type="button"
                      aria-current={take.take_id === c.selectedId() ? "true" : undefined}
                      disabled={props.tabsDisabled}
                      onClick={() => props.onSelectTake(take.take_id)}
                      class="grid w-full gap-1 rounded-lg px-2.5 py-2.5 text-left text-xs transition-colors hover:bg-surface-hover aria-[current=true]:bg-surface-active disabled:opacity-40"
                    >
                      <span class="flex flex-wrap justify-between gap-2">
                        <strong class="font-medium text-text-primary">
                          {clipTitle(
                            take,
                            props.allNumbers.get(take.take_id) ?? 0,
                            props.source,
                            props.meta.bodyFor(take.take_id),
                          )}
                        </strong>
                        <time dateTime={take.created_at_utc} class="rf-num text-[11px] text-text-tertiary">
                          {formatClockTime(take.created_at_utc)}
                        </time>
                      </span>
                      <span class="rf-num flex flex-wrap items-center gap-1.5 text-[11px] text-text-secondary">
                        <span class="mr-auto">{durationText(take)}</span>
                        <KeepStatusPill status={props.meta.bodyFor(take.take_id).keep_status} />
                        <Show when={props.meta.bodyFor(take.take_id).markers.length > 0}>
                          <span class="inline-flex items-center gap-1 rounded bg-surface-subtle px-1.5 py-0.5 text-text-secondary">
                            <Star class="h-2.5 w-2.5" aria-hidden="true" />
                            <span>{props.meta.bodyFor(take.take_id).markers.length}</span>
                          </span>
                        </Show>
                        <Show when={props.meta.isUnreadable(take.take_id)}>
                          <span class="inline-flex items-center gap-1 rounded bg-surface-subtle px-1.5 py-0.5 text-danger">
                            <AlertTriangle class="h-2.5 w-2.5" aria-hidden="true" />
                            <span>Damaged</span>
                          </span>
                        </Show>
                        <Show when={take.trimmed}>
                          <span class="inline-flex items-center gap-1 rounded bg-surface-subtle px-1.5 py-0.5 text-trim">
                            <Scissors class="h-2.5 w-2.5" aria-hidden="true" />
                            Trimmed
                          </span>
                        </Show>
                        <Show when={exportEnabled() && take.release_authorized}>
                          <span class="inline-flex items-center gap-1 rounded bg-surface-subtle px-1.5 py-0.5 text-take-good">
                            <Share2 class="h-2.5 w-2.5" aria-hidden="true" />
                            Released{take.release_count > 1 ? ` ${take.release_count}` : ""}
                          </span>
                        </Show>
                      </span>
                      <For each={packs.active()}>
                        {slot => (
                          <Show when={slot.annotation(take.take_id)}>
                            {annotation => <slot.pack.Badge data={annotation().data} />}
                          </Show>
                        )}
                      </For>
                      <Show when={take.audio_origin === "synthetic_silence"}>
                        <span class="text-[11px] text-text-tertiary">No camera audio</span>
                      </Show>
                    </button>
                  </>
                )}
              </For>
            </div>
          </nav>
        </Show>

        <Show when={exportEnabled() && props.mode === "forge" && props.tab === "export"}>
          <div class="space-y-3 text-xs">
            <h2 class="text-xs font-semibold uppercase tracking-wide text-text-tertiary">Export copy</h2>
            <p class="text-text-secondary">
              Codec copy only, zero re-encoding. Original clip stays private and unchanged.
            </p>

            <Show
              when={c.preparedExport()}
              keyed
              fallback={
                <button
                  type="button"
                  disabled={
                    packs.summaryOpen() ||
                    !c.selectedTake() ||
                    c.savingTrim() ||
                    c.preparingExport() ||
                    c.exporting()
                  }
                  onClick={() => void c.prepareExport()}
                  class="inline-flex h-8 w-full items-center justify-center gap-1.5 rounded-lg border border-hairline-strong bg-surface-subtle px-3 text-xs font-medium text-text-primary hover:bg-surface-hover disabled:opacity-40"
                >
                  <Download class="h-3.5 w-3.5" aria-hidden="true" />
                  <span>{c.preparingExport() ? "Preparing export…" : "Prepare codec-copy export"}</span>
                </button>
              }
            >
              {copy => {
                const details = releaseDetails(copy);
                let consent!: HTMLInputElement;
                const fallbackFocus = { focus: () => props.getExportTrigger()?.focus() };
                onMount(() => {
                  consent.focus();
                  const keydown = (event: KeyboardEvent) => cancelRelease(c, fallbackFocus, event);
                  window.addEventListener("keydown", keydown);
                  onCleanup(() => window.removeEventListener("keydown", keydown));
                });
                return (
                  <fieldset class="min-w-0 space-y-2.5 border-t border-hairline pt-3" disabled={c.exporting()}>
                    <legend class="sr-only">Release confirmation</legend>
                    <div class="space-y-1">
                      <p class="rf-num font-semibold text-text-primary">{details.range}</p>
                      <p class="text-text-secondary">{details.location}</p>
                      <Show when={copy.audio_origin === "synthetic_silence"}>
                        <p class="text-text-tertiary">No camera audio</p>
                      </Show>
                    </div>
                    <p class="text-text-secondary">No re-encoding. Original clip stays private and unchanged.</p>
                    <p class="break-all text-text-tertiary">{details.filename}</p>
                    <label class="flex items-start gap-2 rounded-lg border border-hairline bg-surface-subtle p-2.5 text-text-primary">
                      <input
                        ref={consent}
                        type="checkbox"
                        checked={c.consentChecked()}
                        onChange={e => c.setConsentChecked(e.currentTarget.checked)}
                        class="mt-0.5 accent-accent"
                      />
                      <span>I understand this creates a shareable copy outside the private library</span>
                    </label>
                    <div class="flex items-center gap-2">
                      <button
                        type="button"
                        disabled={!c.consentChecked() || c.exporting()}
                        onClick={c.confirmExport}
                        class="inline-flex h-8 flex-1 items-center justify-center gap-1.5 rounded-lg bg-accent px-3 text-xs font-semibold text-accent-contrast hover:bg-accent-hover disabled:opacity-40"
                      >
                        <Check class="h-3.5 w-3.5" aria-hidden="true" />
                        <span>{c.exporting() ? "Exporting…" : "Confirm export"}</span>
                      </button>
                      <button
                        type="button"
                        onClick={() => cancelRelease(c, fallbackFocus)}
                        class="inline-flex h-8 items-center gap-1 rounded-lg border border-hairline-strong bg-surface-subtle px-3 text-xs font-medium text-text-primary hover:bg-surface-hover"
                      >
                        <X class="h-3.5 w-3.5" aria-hidden="true" />
                        <span>Cancel</span>
                      </button>
                    </div>
                  </fieldset>
                );
              }}
            </Show>

            <Show when={c.exportError()}>
              <p role="alert" class="rounded-lg border border-danger/40 bg-surface-subtle p-2.5 text-danger">
                {c.exportError()}
              </p>
            </Show>
            <Show when={c.exportReceipt()}>
              {receipt => (
                <div class="space-y-2 rounded-lg border border-hairline bg-surface-subtle p-2.5">
                  <p role="status" class="break-all text-take-good">
                    {receiptText(receipt())}
                  </p>
                  <button
                    type="button"
                    data-rf-open-export-folder="true"
                    disabled={c.openingExportFolder()}
                    onClick={() => void c.openExportFolder()}
                    class="inline-flex h-7 items-center gap-1.5 rounded-md border border-hairline-strong bg-surface-raised px-2.5 text-[11px] font-medium text-text-primary hover:bg-surface-hover disabled:opacity-40"
                  >
                    <span>{c.openingExportFolder() ? "Opening…" : "Open folder"}</span>
                  </button>
                  <Show when={c.openFolderError()}>
                    <p role="alert" class="text-danger">
                      {c.openFolderError()}
                    </p>
                  </Show>
                </div>
              )}
            </Show>

            <Show when={Boolean(props.onShareRemote) && c.selectedTake()}>
              {take => (
                <div class="space-y-2.5 border-t border-hairline pt-3">
                  <h2 class="text-xs font-semibold uppercase tracking-wide text-text-tertiary">
                    Remote share
                  </h2>
                  <p class="text-text-secondary">
                    Send an encrypted copy directly to an enrolled device or your configured mailbox after a two-step confirmation.
                  </p>
                  <button
                    type="button"
                    data-rf-library-share-remote="true"
                    disabled={
                      packs.summaryOpen() ||
                      c.hasUnsavedTrim() ||
                      c.savingTrim() ||
                      c.preparingExport() ||
                      c.exporting() ||
                      !!c.preparedExport()
                    }
                    onClick={() =>
                      props.onShareRemote?.(take().take_id, parseTrimRevision(take().trim_revision))
                    }
                    class="inline-flex h-8 w-full items-center justify-center gap-1.5 rounded-lg border border-hairline-strong bg-surface-subtle px-3 text-xs font-medium text-text-primary hover:bg-surface-hover disabled:opacity-40"
                  >
                    <Share2 class="h-3.5 w-3.5" aria-hidden="true" />
                    <span>Share remotely</span>
                  </button>
                  <Show when={c.hasUnsavedTrim()}>
                    <p class="text-text-tertiary">
                      Save or discard your trim changes before sharing remotely.
                    </p>
                  </Show>
                </div>
              )}
            </Show>
          </div>
        </Show>

        <div class="mt-3 space-y-2 text-xs">
          <For each={packs.slots}>
            {slot => (
              <Show when={slot.error()}>
                <p role="alert" class="rounded-lg border border-danger/40 bg-surface-subtle p-2 text-danger">
                  {slot.error()}
                </p>
              </Show>
            )}
          </For>
          <Show when={c.error() && !c.trimError()}>
            <p role="alert" class="rounded-lg border border-danger/40 bg-surface-subtle p-2 text-danger">
              {c.error()}
            </p>
          </Show>
          <Show when={c.trimNotice()}>
            <p role="status" class="rounded-lg border border-hairline bg-surface-subtle p-2 text-text-secondary">
              {c.trimNotice()}
            </p>
          </Show>
        </div>
      </div>
    </aside>
  );
}
