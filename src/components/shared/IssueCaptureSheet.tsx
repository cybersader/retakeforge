import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import { ChevronRight } from "../library/LibraryIcons";
import {
  diagPortLive,
  hasTauriDiagHost,
  SYMPTOM_CHIPS,
  type DiagFreezeReply,
  type DiagPort,
  type FeBundleInput,
  type LauncherKind,
  type SymptomTag,
} from "../../ipc/diag";
import {
  buildLocalRfbugBundle,
  exportDiagnosticsBundle,
  flightRecorder,
  formatBytes,
  type FlightRecorder,
  type RfbugBundleFiles,
} from "../../lib/flightRecorder";
import { ISSUE_SHEET_UNAVAILABLE, sanitizeLogError } from "../../lib/failureMessages";
import { log } from "../../logger";

const FILE_TABS: readonly { key: keyof RfbugBundleFiles; label: string }[] = [
  { key: "manifest.json", label: "manifest.json" },
  { key: "consent.json", label: "consent.json" },
  { key: "timeline/fe_rects.ndjson", label: "fe_rects.ndjson" },
  { key: "timeline/fe.ndjson", label: "fe.ndjson" },
  { key: "timeline/rust.ndjson", label: "rust.ndjson" },
  { key: "dom/skeleton.json", label: "skeleton.json" },
];

export interface IssueCaptureSheetProps {
  open: boolean;
  launcher: LauncherKind;
  onClose: () => void;
  onUnavailable?: (message: string) => void;
  recorder?: FlightRecorder;
  port?: DiagPort;
}

export function IssueCaptureSheet(props: IssueCaptureSheetProps) {
  const recorder = props.recorder ?? flightRecorder;
  const port = props.port ?? diagPortLive;

  const [symptoms, setSymptoms] = createSignal<SymptomTag[]>([]);
  const [frozenFe, setFrozenFe] = createSignal<FeBundleInput | null>(null);
  const [rustFreeze, setRustFreeze] = createSignal<Extract<DiagFreezeReply, { kind: "frozen" }> | null>(null);
  const [authorized, setAuthorized] = createSignal(false);
  const [freezing, setFreezing] = createSignal(false);
  const [exporting, setExporting] = createSignal(false);
  const [exportedOnce, setExportedOnce] = createSignal(false);
  const [exportStatus, setExportStatus] = createSignal<{ kind: "ok" | "error"; text: string } | null>(null);
  const [inspectOpen, setInspectOpen] = createSignal(false);
  const [activeFile, setActiveFile] = createSignal<keyof RfbugBundleFiles>("manifest.json");
  let closeBtn: HTMLButtonElement | undefined;
  let dialogEl: HTMLElement | undefined;

  function discardActiveNativeFreeze() {
    const active = rustFreeze();
    if (active && hasTauriDiagHost() && !exportedOnce()) {
      void port.discard(active.freeze_id).catch(() => {});
    }
  }

  function handleClose() {
    discardActiveNativeFreeze();
    props.onClose();
  }

  createEffect(() => {
    if (!props.open) {
      setFrozenFe(null);
      setRustFreeze(null);
      setAuthorized(false);
      setExportStatus(null);
      setSymptoms([]);
      setFreezing(false);
      setExporting(false);
      setExportedOnce(false);
      setInspectOpen(false);
      return;
    }

    let cancelled = false;
    setExportStatus(null);
    setExportedOnce(false);
    recorder.recordAction("sheet_opened");
    const recoveredFe = recorder.consumePendingMirrored();
    const feSnap = recoveredFe ?? recorder.snapshot([]);

    if (hasTauriDiagHost()) {
      setAuthorized(false);
      setFreezing(true);
      setFrozenFe(null);
      setRustFreeze(null);
      void port
        .freeze()
        .then(reply => {
          if (cancelled) {
            if (reply.kind === "frozen") void port.discard(reply.freeze_id).catch(() => {});
            return;
          }
          if (reply.kind === "blocked") {
            setAuthorized(false);
            setFrozenFe(null);
            setRustFreeze(null);
            props.onClose();
            return;
          }
          setRustFreeze(reply);
          setFrozenFe(feSnap);
          setAuthorized(true);
          queueMicrotask(() => closeBtn?.focus());
        })
        .catch((error) => {
          if (cancelled) return;
          log.warn("diag", "Report issue not opened", {
            command: "diag_freeze_bundle",
            error: sanitizeLogError(error),
          });
          // Fail closed on desktop if native freeze authorization fails or rejects.
          setAuthorized(false);
          setFrozenFe(null);
          setRustFreeze(null);
          props.onUnavailable?.(ISSUE_SHEET_UNAVAILABLE);
          props.onClose();
        })
        .finally(() => {
          if (!cancelled) setFreezing(false);
        });
    } else {
      setFrozenFe(feSnap);
      setAuthorized(true);
      setFreezing(false);
      queueMicrotask(() => closeBtn?.focus());
    }

    const onKeyDown = (event: KeyboardEvent) => {
      if (document.querySelector("[data-rf-unsaved]")) return; // A question on top has its own keys.
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        handleClose();
        return;
      }
      // Own keyboard focus while modal is open so playback shortcuts never fire behind the sheet.
      const inside = dialogEl && event.target instanceof Node && dialogEl.contains(event.target);
      if (!inside || (event.key !== "Tab" && event.key !== "Enter" && event.key !== " ")) {
        event.stopPropagation();
      }
      if (!inside && event.key !== "Tab") {
        event.preventDefault();
      }
    };
    window.addEventListener("keydown", onKeyDown, { capture: true });

    onCleanup(() => {
      cancelled = true;
      window.removeEventListener("keydown", onKeyDown, { capture: true });
      const active = rustFreeze();
      if (active && hasTauriDiagHost() && !exportedOnce()) {
        void port.discard(active.freeze_id).catch(() => {});
      }
    });
  });

  const currentPayload = createMemo<FeBundleInput | null>(() => {
    const base = frozenFe();
    if (!base) return null;
    return {
      ...base,
      symptoms: symptoms(),
    };
  });

  const previewArchive = createMemo(() => {
    if (!inspectOpen()) return null;
    const fe = currentPayload();
    if (!fe) return null;
    const rs = rustFreeze();
    return buildLocalRfbugBundle(fe, {
      launcher: rs?.launcher ?? props.launcher,
      platform: rs?.platform,
      arch: rs?.arch,
      appVersion: rs?.app_version,
      capturedDay: rs?.captured_day,
      capturedNodeUs: rs?.captured_node_us,
      rustEventsNdjson: rs?.rust_ndjson,
      rustEventCount: rs?.rust_event_count ?? 0,
      rustStickyCount: rs?.rust_sticky_count ?? 0,
      rustStreamCount: rs?.rust_stream_count ?? 0,
      rustDroppedByCategory: rs?.dropped_by_category,
      streamShedActive: rs?.stream_shed_active ?? false,
    });
  });

  const totalEvents = () => {
    const fe = currentPayload();
    if (!fe) return 0;
    return (rustFreeze()?.rust_event_count ?? 0) + fe.events.length + fe.rects.length;
  };
  const totalBytes = () => {
    const pre = previewArchive();
    if (pre) return pre.total_bytes;
    const fe = currentPayload();
    if (!fe) return 0;
    return (
      (rustFreeze()?.rust_bytes ?? 0) +
      fe.events.length * 110 +
      fe.rects.length * 140 +
      fe.skeleton.nodes.length * 90 +
      768
    );
  };
  const droppedTotal = () => {
    const fe = currentPayload();
    const feDrops = fe
      ? fe.dropped.frame_strip +
        fe.dropped.layout_rect +
        fe.dropped.input_pointer +
        fe.dropped.ui_action +
        fe.dropped.state_transition +
        fe.dropped.ipc_delay +
        fe.dropped.diag_meta
      : 0;
    return feDrops + (rustFreeze()?.dropped_total ?? 0);
  };

  function toggleSymptom(tag: SymptomTag) {
    setSymptoms(prev => (prev.includes(tag) ? prev.filter(item => item !== tag) : [...prev, tag]));
  }

  async function handleExport() {
    const fe = currentPayload();
    if (!fe || exporting() || !authorized()) return;
    if (hasTauriDiagHost() && !rustFreeze()) {
      props.onClose();
      return;
    }
    setExporting(true);
    setExportStatus(null);
    try {
      const result = await exportDiagnosticsBundle(fe, {
        launcher: rustFreeze()?.launcher ?? props.launcher,
        freezeId: rustFreeze()?.freeze_id,
        port,
      });
      if (result.kind === "exported") {
        setExportedOnce(true);
        setExportStatus({
          kind: "ok",
          text: `Saved locally to ${result.location} (${result.totalEvents} events, ${formatBytes(result.totalBytes)})`,
        });
      } else if (result.kind === "blocked") {
        setExportStatus({
          kind: "error",
          text: "Display is not private. Export cancelled.",
        });
        props.onClose();
      } else {
        setExportStatus({ kind: "error", text: result.message });
      }
    } catch {
      setExportStatus({ kind: "error", text: "Could not save local .rfbug bundle." });
    } finally {
      setExporting(false);
    }
  }

  return (
    <Show when={props.open && authorized() && !freezing()}>
      <div
        data-overlay=""
        class="fixed inset-0 z-50 flex items-center justify-center bg-[var(--token-surface)]/80 p-4 backdrop-blur-sm"
        data-rf-issue-sheet-backdrop="true"
        onClick={event => {
          if (event.target === event.currentTarget) handleClose();
        }}
      >
        <section
          ref={dialogEl}
          role="dialog"
          aria-modal="true"
          aria-labelledby="rf-issue-sheet-title"
          data-fr="issue-sheet"
          data-rf-issue-sheet="true"
          class="flex max-h-[88dvh] w-full max-w-2xl flex-col overflow-hidden rounded-xl border border-[var(--token-hairline-strong)] bg-[var(--token-surface-raised)] text-[var(--token-text-primary)] shadow-2xl"
        >
          <header class="flex items-start justify-between gap-4 px-5 py-4">
            <div class="min-w-0 space-y-1">
              <h2 id="rf-issue-sheet-title" class="text-base font-semibold tracking-tight text-[var(--token-text-primary)]">
                Report issue from last 60 seconds
              </h2>
              <p class="rf-num text-xs text-[var(--token-text-secondary)]" data-rf-issue-summary="true">
                {`60s timeline, ${totalEvents()} events, 0 personal files, 0 video frames`}
              </p>
            </div>
            <button
              ref={closeBtn}
              type="button"
              onClick={handleClose}
              aria-label="Close issue report"
              class="inline-flex h-8 items-center rounded-lg px-2.5 text-xs font-medium text-[var(--token-text-secondary)] transition-colors hover:bg-[var(--token-surface-hover)] hover:text-[var(--token-text-primary)]"
            >
              Close
            </button>
          </header>

          <div class="flex-1 space-y-5 overflow-y-auto border-t border-[var(--token-hairline)] px-5 py-4">
            <div class="grid grid-cols-2 gap-x-6 gap-y-2 text-xs sm:grid-cols-4">
              <div>
                <div class="text-[var(--token-text-tertiary)]">Timeline window</div>
                <div class="rf-num font-medium text-[var(--token-text-primary)]">
                  {rustFreeze()?.recovered_mirrored ? "60s recovered" : "60s frozen"}
                </div>
              </div>
              <div>
                <div class="text-[var(--token-text-tertiary)]">Bundle size</div>
                <div class="rf-num font-medium text-[var(--token-text-primary)]">{formatBytes(totalBytes())}</div>
              </div>
              <div>
                <div class="text-[var(--token-text-tertiary)]">Data class</div>
                <div class="font-medium text-[var(--token-text-primary)]">C0 typed events only</div>
              </div>
              <div>
                <div class="text-[var(--token-text-tertiary)]">Destination</div>
                <div class="font-medium text-[var(--token-text-primary)]">Local file only</div>
              </div>
            </div>

            <Show when={droppedTotal() > 0 || rustFreeze()?.stream_shed_active}>
              <p class="rf-num border-t border-[var(--token-hairline)] pt-3 text-xs text-[var(--token-text-secondary)]">
                {rustFreeze()?.stream_shed_active
                  ? `${droppedTotal()} session stream events were shed under load to keep capture responsive.`
                  : `${droppedTotal()} session events exceeded bounded buffer caps and were dropped.`}
              </p>
            </Show>

            <div class="space-y-2.5 border-t border-[var(--token-hairline)] pt-4">
              <div class="text-xs font-medium text-[var(--token-text-secondary)]">
                Optional symptom tags (closed labels, no free text)
              </div>
              <div class="flex flex-wrap gap-2" role="group" aria-label="Symptom tags">
                <For each={SYMPTOM_CHIPS}>
                  {chip => {
                    const selected = () => symptoms().includes(chip.id);
                    return (
                      <button
                        type="button"
                        aria-pressed={selected()}
                        onClick={() => toggleSymptom(chip.id)}
                        class={
                          "inline-flex h-8 items-center rounded-lg px-3 text-xs font-medium transition-colors " +
                          (selected()
                            ? "bg-[var(--token-accent-soft)] text-[var(--token-accent-text)] ring-1 ring-inset ring-[var(--token-accent-border)]"
                            : "bg-[var(--token-surface-subtle)] text-[var(--token-text-secondary)] hover:bg-[var(--token-surface-hover)] hover:text-[var(--token-text-primary)]")
                        }
                      >
                        {chip.label}
                      </button>
                    );
                  }}
                </For>
              </div>
            </div>

            <details
              class="group border-t border-[var(--token-hairline)] pt-4"
              data-rf-issue-inspect="true"
              open={inspectOpen()}
            >
              <summary
                onClick={e => {
                  e.preventDefault();
                  setInspectOpen(open => !open);
                }}
                class="flex cursor-pointer list-none select-none items-center gap-1.5 text-xs font-medium text-[var(--token-text-secondary)] hover:text-[var(--token-text-primary)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--token-accent)] [&::-webkit-details-marker]:hidden [&::marker]:hidden"
              >
                <ChevronRight class="h-3.5 w-3.5 shrink-0 transition-transform motion-reduce:transition-none group-open:rotate-90" />
                <span>Inspect raw contents (6 files, zero raw logs, zero pixels)</span>
              </summary>
              <div class="mt-3 space-y-2.5">
                <div class="flex flex-wrap gap-1.5" role="tablist" aria-label="Bundle files">
                  <For each={FILE_TABS}>
                    {tab => (
                      <button
                        type="button"
                        role="tab"
                        aria-selected={activeFile() === tab.key}
                        onClick={() => setActiveFile(tab.key)}
                        class={
                          "rounded-md px-2.5 py-1 text-[11px] font-medium transition-colors " +
                          (activeFile() === tab.key
                            ? "bg-[var(--token-surface-active)] text-[var(--token-text-primary)]"
                            : "text-[var(--token-text-secondary)] hover:bg-[var(--token-surface-hover)] hover:text-[var(--token-text-primary)]")
                        }
                      >
                        {tab.label}
                      </button>
                    )}
                  </For>
                </div>
                <pre class="rf-num max-h-56 overflow-auto rounded-lg bg-[var(--token-surface)] p-3 font-mono text-[11px] leading-relaxed text-[var(--token-text-secondary)]">
                  {previewArchive()?.files[activeFile()] || "(empty)"}
                </pre>
              </div>
            </details>

            <Show when={exportStatus()}>
              {status => (
                <p
                  role="status"
                  data-rf-issue-export-status="true"
                  class={
                    "rf-num border-t border-[var(--token-hairline)] pt-3 text-xs " +
                    (status().kind === "ok" ? "text-[var(--token-text-primary)]" : "text-[var(--token-accent-text)]")
                  }
                >
                  {status().text}
                </p>
              )}
            </Show>
          </div>

          <footer class="flex flex-wrap items-center justify-between gap-3 border-t border-[var(--token-hairline)] px-5 py-3.5">
            <span class="text-[11px] text-[var(--token-text-tertiary)]">
              Nothing is uploaded. Save stays local unless you choose to share the file.
            </span>
            <div class="flex items-center gap-2">
              <button
                type="button"
                onClick={handleClose}
                class="inline-flex h-9 items-center rounded-lg bg-[var(--token-surface-subtle)] px-3.5 text-xs font-medium text-[var(--token-text-primary)] transition-colors hover:bg-[var(--token-surface-hover)]"
              >
                Cancel
              </button>
              <button
                type="button"
                disabled={exporting() || exportedOnce() || !currentPayload()}
                onClick={() => void handleExport()}
                class="inline-flex h-9 items-center rounded-lg bg-[var(--token-accent)] px-4 text-xs font-semibold text-[var(--token-accent-contrast)] transition-colors hover:bg-[var(--token-accent-hover)] disabled:opacity-45"
              >
                {exporting() ? "Exporting..." : exportedOnce() ? "Exported" : "Export .rfbug"}
              </button>
            </div>
          </footer>
        </section>
      </div>
    </Show>
  );
}
