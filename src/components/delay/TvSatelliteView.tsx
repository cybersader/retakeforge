import { createEffect, createMemo, For, onCleanup, onMount, Show, type Accessor } from "solid-js";
import { formatIngestClock, paintScene } from "../../ipc/delayStageSim";
import { isEditableElement } from "../../lib/delayRemoteKeys";
import {
  resolveTvSatelliteKey,
  TV_ACTION_ROW_ITEMS,
  type TvActionRowItem,
  type TvSatelliteKeyAction,
  type TvSatelliteSnapshot,
} from "../../lib/tvSatelliteModel";

export interface TvSatelliteViewProps {
  snapshot: Accessor<TvSatelliteSnapshot>;
  onAction: (action: TvSatelliteKeyAction) => void;
  onTriggerSave: () => void;
  onRetrySave: () => void;
  keyboardActive?: Accessor<boolean>;
}

function formatOffsetSec(offsetMs: number): string {
  const secs = Math.max(0, offsetMs) / 1000;
  return `-${secs.toFixed(1)}s`;
}

function actionLabel(item: TvActionRowItem, snap: TvSatelliteSnapshot): string {
  switch (item) {
    case "toggle_pause":
      return snap.paused ? "Resume" : "Pause";
    case "rewind_10s":
      return "-10s";
    case "cycle_speed":
      return `Speed ${snap.speed}x`;
    case "toggle_frames":
      return snap.framesOpen ? "Hide Frames" : "Frames";
    case "return_live":
      return "Live Delay";
    case "save_clip":
      return "Save 6s";
  }
}

export function TvSatelliteView(props: TvSatelliteViewProps) {
  let canvasRef!: HTMLCanvasElement;
  let rootRef!: HTMLDivElement;

  const isReconnecting = createMemo(() => props.snapshot().connection === "reconnecting");
  const saveReceipt = createMemo(
    () => props.snapshot().saveReceipt,
    undefined,
    {
      equals: (a, b) => a === b || JSON.stringify(a) === JSON.stringify(b),
    },
  );
  const showNotices = createMemo(() => isReconnecting() || saveReceipt().kind !== "idle");

  const isBlanked = () => {
    const conn = props.snapshot().connection;
    return conn === "revoked" || conn === "lease_expired";
  };

  const frameOffsets = () => {
    const snap = props.snapshot();
    const out: number[] = [];
    const base = snap.cursorMs;
    for (let i = -3; i <= 2; i++) {
      const pts = Math.max(snap.oldestMs, Math.min(snap.safeEndMs, base + i * 1_000));
      out.push(pts);
    }
    return out;
  };

  createEffect(() => {
    const snap = props.snapshot();
    if (!canvasRef) return;
    const ctx = canvasRef.getContext("2d");
    if (!ctx) return;
    if (snap.connection === "revoked" || snap.connection === "lease_expired") {
      ctx.clearRect(0, 0, canvasRef.width, canvasRef.height);
      return;
    }
    paintScene(ctx, snap.cursorMs);
  });

  onMount(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (props.keyboardActive && !props.keyboardActive()) return;
      const snap = props.snapshot();
      if (snap.connection !== "connected") return;
      const action = resolveTvSatelliteKey(event, {
        actionRowOpen: snap.actionRowOpen,
        targetEditable: isEditableElement(event.target),
      });
      if (!action) return;
      event.preventDefault();
      event.stopPropagation();
      if (action.kind === "save_clip") {
        props.onTriggerSave();
        return;
      }
      props.onAction(action);
    };
    window.addEventListener("keydown", onKeyDown, { capture: true });
    onCleanup(() => {
      window.removeEventListener("keydown", onKeyDown, { capture: true });
    });
  });

  const connLabel = () => {
    const conn = props.snapshot().connection;
    if (conn === "connected") return "TLS Pinned";
    if (conn === "reconnecting") return "Reconnecting (503)";
    if (conn === "lease_expired") return "Lease expired";
    return "Revoked";
  };

  const connTone = () => {
    const conn = props.snapshot().connection;
    if (conn === "connected") return "ok";
    if (conn === "reconnecting") return "warn";
    return "err";
  };

  const modeReadout = () => {
    const snap = props.snapshot();
    if (snap.mode === "live_delay") {
      return `Live Delay ${Math.round(snap.nominalDelayMs / 1000)}s`;
    }
    const parts = [`Look-Back ${formatOffsetSec(snap.lookbackOffsetMs)}`];
    if (snap.speed !== 1) parts.push(`${snap.speed}x`);
    if (snap.paused) parts.push("Paused");
    return parts.join(", ");
  };

  const idleSeconds = () => Math.ceil(props.snapshot().idleRemainingMs / 1000);

  return (
    <section
      ref={rootRef}
      class="rf-tvsat-stage"
      data-rf-tvsat-view="true"
      data-connection={props.snapshot().connection}
      data-mode={props.snapshot().mode}
      aria-label="Paired TV Satellite 10-foot display"
    >
      <Show when={!isBlanked()}>
        <canvas
          ref={canvasRef}
          class="rf-tvsat-canvas"
          width={960}
          height={540}
          data-rf-tvsat-canvas="true"
        />
      </Show>

      <Show when={isBlanked()}>
        <div class="rf-tvsat-blank" data-rf-tvsat-blank="true" role="alert">
          <h2 class="rf-tvsat-blank-title">
            {props.snapshot().connection === "revoked"
              ? "Access revoked"
              : "Display lease expired"}
          </h2>
          <p class="rf-tvsat-blank-body">
            {props.snapshot().connection === "revoked"
              ? "Video blanked, audio muted, and RAM flushed. Pair again from the Private Desk to reconnect."
              : "No 2s lease renewal from Core Node. Video blanked and RAM flushed while waiting to reconnect."}
          </p>
          <span class="rf-tvsat-blank-meta rf-num">
            RAM flushes: {props.snapshot().ramFlushedCount}
          </span>
        </div>
      </Show>

      <Show when={!isBlanked()}>
        <header class="rf-tvsat-topbar">
          <div class="rf-tvsat-badge" data-mode={props.snapshot().mode} data-rf-tvsat-badge="true">
            <span class="rf-tvsat-badge-dot" data-mode={props.snapshot().mode} />
            <span class="rf-tvsat-badge-scope">This TV</span>
            <span class="rf-tvsat-badge-mode rf-num">{modeReadout()}</span>
          </div>

          <div class="rf-tvsat-meta-group">
            <Show when={props.snapshot().mode === "look_back"}>
              <span class="rf-tvsat-chip rf-num" data-rf-tvsat-idle="true">
                Auto-return {idleSeconds()}s
              </span>
            </Show>
            <span class="rf-tvsat-chip" data-rf-tvsat-conn="true">
              <span class="rf-tvsat-conn-dot" data-tone={connTone()} />
              <span>{connLabel()}</span>
            </span>
          </div>
        </header>

        <Show when={showNotices()}>
          <div class="rf-tvsat-notices">
            <Show when={isReconnecting()}>
              <div class="rf-tvsat-banner" role="status" data-rf-tvsat-reconnecting="true">
                Reconnecting to Core Node (503 shedding). Main HDMI display is unaffected.
              </div>
            </Show>

            <Show when={saveReceipt().kind !== "idle"}>
              <div class="rf-tvsat-receipt" role="status" data-rf-tvsat-receipt="true">
                {(() => {
                  const r = saveReceipt();
                  if (r.kind === "saving") {
                    return <span>Saving {formatIngestClock(r.startMs)} to {formatIngestClock(r.endMs)}</span>;
                  }
                  if (r.kind === "saved") {
                    return (
                      <span class="rf-num">
                        Saved clip ({(r.durationMs / 1000).toFixed(1)}s{r.reused ? ", verified" : ""})
                      </span>
                    );
                  }
                  if (r.kind === "expired") {
                    return <span>Expired: footage rolled out of buffer before commit.</span>;
                  }
                  if (r.kind === "unconfirmed") {
                    return (
                      <>
                        <span>Unconfirmed reply. Check status or retry exact range.</span>
                        <button
                          type="button"
                          class="rf-tvsat-receipt-btn"
                          data-rf-tvsat-retry="true"
                          onClick={() => props.onRetrySave()}
                        >
                          Check / Retry
                        </button>
                      </>
                    );
                  }
                  if (r.kind === "rejected") {
                    return <span>{r.message}</span>;
                  }
                  return null;
                })()}
              </div>
            </Show>
          </div>
        </Show>

        <div class="rf-tvsat-bottom">
          <Show when={props.snapshot().framesOpen}>
            <div class="rf-tvsat-frames" data-rf-tvsat-frames="true" aria-label="Buffered frames strip">
              <For each={frameOffsets()}>
                {(pts) => (
                  <button
                    type="button"
                    class="rf-tvsat-frame-tile rf-num"
                    classList={{ "rf-tvsat-frame-tile--active": Math.abs(pts - props.snapshot().cursorMs) < 500 }}
                    onClick={() =>
                      props.onAction({
                        kind: "scrub_step",
                        deltaMs: Math.round(pts - props.snapshot().cursorMs),
                      })
                    }
                  >
                    {formatIngestClock(pts)}
                  </button>
                )}
              </For>
            </div>
          </Show>

          <Show when={props.snapshot().actionRowOpen}>
            <nav
              class="rf-tvsat-action-row"
              data-rf-tvsat-action-row="true"
              aria-label="10-foot TV actions"
            >
              <For each={TV_ACTION_ROW_ITEMS}>
                {(item, index) => {
                  const focused = () => props.snapshot().focusedIndex === index();
                  const isSave = item === "save_clip";
                  const disabled = () => isSave && !props.snapshot().allowSave;
                  return (
                    <button
                      type="button"
                      class="rf-tvsat-action-btn rf-num"
                      classList={{
                        "rf-tvsat-action-btn--focused": focused(),
                        "rf-tvsat-action-btn--save": isSave,
                      }}
                      disabled={disabled()}
                      data-rf-tvsat-action={item}
                      aria-current={focused() ? "true" : undefined}
                      onClick={() => {
                        if (isSave) {
                          props.onTriggerSave();
                        } else {
                          props.onAction({ kind: item } as TvSatelliteKeyAction);
                        }
                      }}
                    >
                      {actionLabel(item, props.snapshot())}
                    </button>
                  );
                }}
              </For>
            </nav>
          </Show>

          <footer class="rf-tvsat-hints">
            <span class="rf-num">
              Clock {formatIngestClock(props.snapshot().cursorMs)}
            </span>
            <span>
              Space Play/Pause, Left/Right 1s, Up Actions, Down Frames, Back Live Delay, S Save 6s
            </span>
          </footer>
        </div>
      </Show>
    </section>
  );
}
