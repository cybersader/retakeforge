import { createSignal, For, Match, Show, Switch } from "solid-js";
import type { RemoteClient, RemoteClientSnapshot } from "../../lib/remoteClient";
import type { ReplayRate } from "../../types/delayLoop";

const SPEEDS: readonly ReplayRate[] = [1, 0.5, 0.25];

export interface RemotePhonePanelProps {
  client: RemoteClient;
  snapshot: () => RemoteClientSnapshot;
  compact?: boolean;
}

export function RemotePhonePanel(props: RemotePhonePanelProps) {
  const [codeInput, setCodeInput] = createSignal("");

  const snap = () => props.snapshot();
  const state = () => snap().state;
  const conn = () => snap().connection;
  const isOnline = () => conn() === "connected";
  const isLookBack = () => state().mode === "look_back";
  const canControl = () => isOnline() && state().can_control;

  const connLabel = () => {
    const c = conn();
    if (c === "connected") return "Connected";
    if (c === "reconnecting" || c === "connecting") return "Reconnecting";
    if (c === "revoked") return "Disconnected";
    if (c === "unpaired") return "Not paired";
    return "Connection lost";
  };

  const connTone = () => {
    const c = conn();
    if (c === "connected") return "ok";
    if (c === "reconnecting" || c === "connecting" || c === "unpaired") return "warn";
    return "err";
  };

  const timeReadout = () => {
    const s = state();
    if (s.mode === "look_back") {
      const offSec = Math.max(0, (s.lookback_offset_ms ?? 0) / 1000);
      return `-${offSec.toFixed(1)}s`;
    }
    return `${Math.round(s.configured_delay_ms / 1000)}s`;
  };

  const contextLine = () => {
    if (!isOnline()) return "The TV keeps running locally.";
    const s = state();
    if (s.signal_lost) return "Waiting for camera signal.";
    if (s.mode === "look_back") return "Behind Live Delay";
    if (s.mode === "warming") return "Buffering delayed video";
    if (s.mode === "idle" || s.mode === "stopped") return "Waiting for Live Delay";
    return "Behind the camera";
  };

  const saveBusy = () => {
    const k = snap().receipt.kind;
    return k === "queued" || k === "saving" || k === "unconfirmed";
  };

  const saveLabel = () => {
    const sw = state().save_window;
    if (!sw) return "Save 6s";
    const secs = Math.round(sw.available_ms / 100) / 10;
    return `Save ${secs}s`;
  };

  const canTapSave = () => {
    const s = state();
    return Boolean(s.save_window) && s.can_save && !saveBusy() && conn() !== "revoked" && conn() !== "unpaired";
  };

  const receiptText = () => {
    const r = snap().receipt;
    if (r.kind === "queued") return "Queued on phone";
    if (r.kind === "saving") return "Saving on station";
    if (r.kind === "saved") return "Saved clip";
    if (r.kind === "expired") return "Footage expired";
    if (r.kind === "unconfirmed") return "Couldn't confirm save";
    if (r.kind === "failed") return r.message;
    return "";
  };

  function submitCode() {
    void props.client.pairWithCode(codeInput());
  }

  return (
    <section
      class="rf-remote"
      classList={{ "rf-remote--compact": Boolean(props.compact) }}
      data-rf-remote-panel="true"
      data-connection={conn()}
      aria-label="Phone remote control"
    >
      <header class="rf-remote-top" data-rf-remote-top="true">
        <span class="rf-remote-station">{state().station_label}</span>
        <span class="rf-remote-conn" data-rf-remote-conn="true">
          <i class="rf-remote-dot" data-tone={connTone()} aria-hidden="true" />
          <span>{connLabel()}</span>
        </span>
      </header>

      <Switch>
        <Match when={conn() === "revoked"}>
          <div class="rf-remote-gate" data-rf-remote-revoked="true">
            <h2 class="rf-remote-gate-title">Remote access ended</h2>
            <p class="rf-remote-gate-body">This phone was disconnected by the desk station.</p>
            <button
              type="button"
              class="rf-remote-gate-btn"
              data-rf-remote-pair-again="true"
              onClick={() => {
                setCodeInput("");
                props.client.resetToPair();
              }}
            >
              Pair again
            </button>
          </div>
        </Match>

        <Match when={conn() === "unpaired" || conn() === "connecting"}>
          <div class="rf-remote-gate" data-rf-remote-pair="true">
            <h2 class="rf-remote-gate-title">Pair this phone</h2>
            <p class="rf-remote-gate-body">Enter the 6-character code shown on the desk screen.</p>
            <input
              type="text"
              class="rf-remote-code-input rf-num"
              aria-label="Pairing code"
              autocomplete="off"
              autocapitalize="characters"
              maxLength={7}
              placeholder="ABC123"
              value={codeInput()}
              onInput={e => setCodeInput(e.currentTarget.value)}
              onKeyDown={e => {
                if (e.key === "Enter") submitCode();
              }}
            />
            <button
              type="button"
              class="rf-remote-gate-btn"
              disabled={conn() === "connecting"}
              onClick={submitCode}
            >
              {conn() === "connecting" ? "Connecting" : "Connect"}
            </button>
            <p class="rf-remote-pair-error" role="alert">
              {snap().pairError ?? ""}
            </p>
          </div>
        </Match>

        <Match when={true}>
          <div class="rf-remote-plane" data-rf-remote-plane="true">
            <div class="rf-remote-readout" data-rf-remote-readout="true">
              <div class="rf-remote-mode" data-mode={isLookBack() ? "look_back" : "live_delay"}>
                {isLookBack() ? "Look-Back" : "Live Delay"}
              </div>
              <div class="rf-remote-time rf-num" data-rf-remote-time="true">
                {timeReadout()}
              </div>
              <div class="rf-remote-ctx" data-rf-remote-ctx="true">
                {contextLine()}
              </div>
            </div>

            <div class="rf-remote-controls" data-rf-remote-controls="true" role="group" aria-label="TV playback controls">
              <div class="rf-remote-row">
                <button
                  type="button"
                  class="rf-remote-btn rf-remote-btn--primary rf-num"
                  aria-label="Rewind 10 seconds"
                  disabled={!canControl()}
                  data-rf-remote-rewind="true"
                  onClick={() => void props.client.rewind10s()}
                >
                  -10s
                </button>
                <button
                  type="button"
                  class="rf-remote-btn rf-remote-btn--primary"
                  aria-label={state().paused ? "Play" : "Pause"}
                  disabled={!canControl()}
                  data-rf-remote-play="true"
                  onClick={() => void props.client.togglePause()}
                >
                  {state().paused ? "Play" : "Pause"}
                </button>
                <button
                  type="button"
                  class="rf-remote-btn rf-remote-btn--primary"
                  aria-label="Return to Live Delay"
                  aria-pressed={!isLookBack()}
                  disabled={!canControl()}
                  data-rf-remote-live="true"
                  onClick={() => void props.client.returnLive()}
                >
                  Live
                </button>
              </div>

              <div class="rf-remote-row" role="group" aria-label="Playback speed">
                <For each={SPEEDS}>
                  {rate => (
                    <button
                      type="button"
                      class="rf-remote-btn rf-remote-btn--speed rf-num"
                      aria-pressed={state().speed === rate}
                      disabled={!canControl()}
                      data-rf-remote-speed={String(rate)}
                      onClick={() => void props.client.setSpeed(rate)}
                    >
                      {rate}x
                    </button>
                  )}
                </For>
              </div>

              <button
                type="button"
                class="rf-remote-save rf-num"
                disabled={!canTapSave()}
                data-rf-remote-save="true"
                onClick={() => void props.client.save6s()}
              >
                {saveLabel()}
              </button>

              <div
                class="rf-remote-receipt"
                role="status"
                aria-live="polite"
                data-rf-remote-receipt="true"
                data-receipt-kind={snap().receipt.kind}
              >
                <Show when={receiptText()}>
                  <span>{receiptText()}</span>
                </Show>
                <Show when={snap().receipt.kind === "unconfirmed" && snap().pendingSave}>
                  <button
                    type="button"
                    class="rf-remote-retry"
                    data-rf-remote-retry="true"
                    onClick={() => void props.client.retrySave()}
                  >
                    Retry
                  </button>
                </Show>
              </div>
            </div>
          </div>
        </Match>
      </Switch>
    </section>
  );
}
