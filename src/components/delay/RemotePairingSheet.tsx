import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import type { RemoteHostPort } from "../../lib/remoteBridge";
import { renderQrSvg } from "../../lib/qrSvg";
import type { RemoteControlReply } from "../../types/remote";

export interface RemotePairingSheetProps {
  open: boolean;
  port: RemoteHostPort;
  onClose: () => void;
  onStatusChange?: (status: Extract<RemoteControlReply, { kind: "status" }>) => void;
}

export function RemotePairingSheet(props: RemotePairingSheetProps) {
  const [status, setStatus] = createSignal<Extract<RemoteControlReply, { kind: "status" }> | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  let closeBtn: HTMLButtonElement | undefined;
  let dialogEl: HTMLElement | undefined;

  async function runControl(op: "status" | "start" | "stop" | "rotate_pairing" | "revoke_all") {
    setBusy(true);
    setError(null);
    try {
      const reply = await props.port.control({ op });
      if (reply.kind === "blocked" || reply.kind === "disabled") {
        setStatus(null);
        props.onClose();
        return;
      }
      setStatus(reply);
      props.onStatusChange?.(reply);
      if (reply.bind_error) {
        setError(reply.bind_error);
      }
    } catch {
      setError("Could not reach remote control service.");
    } finally {
      setBusy(false);
    }
  }

  createEffect(() => {
    if (!props.open) {
      setStatus(null);
      setError(null);
      return;
    }
    void runControl("status");
    queueMicrotask(() => closeBtn?.focus());

    const poll = setInterval(() => {
      if (!busy()) void runControl("status");
    }, 2000);

    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        props.onClose();
        return;
      }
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
      clearInterval(poll);
      window.removeEventListener("keydown", onKeyDown, { capture: true });
    });
  });

  const qrMarkup = createMemo(() => {
    const url = status()?.pairing?.url;
    if (!url) return "";
    try {
      return renderQrSvg(url, { quietZone: 4 });
    } catch {
      return "";
    }
  });

  const connectedLabel = () => {
    const n = status()?.connected_count ?? 0;
    if (n === 1) return "1 phone connected";
    return `${n} phones connected`;
  };

  return (
    <Show when={props.open}>
      <div
        data-overlay=""
        class="rf-pair-backdrop"
        data-rf-pairing-backdrop="true"
        onClick={event => {
          if (event.target === event.currentTarget) props.onClose();
        }}
      >
        <section
          ref={dialogEl}
          role="dialog"
          aria-modal="true"
          aria-labelledby="rf-pair-sheet-title"
          data-rf-pairing-sheet="true"
          class="rf-pair-sheet"
        >
          <header class="rf-pair-head">
            <h2 id="rf-pair-sheet-title" class="rf-pair-title">Use a phone as the remote</h2>
            <button
              ref={closeBtn}
              type="button"
              class="rf-pair-close"
              aria-label="Close the phone remote window"
              onClick={props.onClose}
            >
              Close
            </button>
          </header>

          <div class="rf-pair-row rf-pair-row--toggle">
            <div class="rf-pair-toggle-copy">
              <span class="rf-pair-label">Phone remote on local Wi-Fi</span>
              <span class="rf-pair-sub">Off by default. Stays on your local network only.</span>
            </div>
            <button
              type="button"
              role="switch"
              aria-label="Enable phone remote"
              aria-checked={status()?.enabled ?? false}
              disabled={busy()}
              class="rf-pair-switch"
              data-rf-pair-toggle="true"
              onClick={() => void runControl(status()?.enabled ? "stop" : "start")}
            >
              <span class="rf-pair-switch-knob" aria-hidden="true" />
            </button>
          </div>

          <Show when={error()}>
            {msg => (
              <p class="rf-pair-error" role="alert">
                {msg()}
              </p>
            )}
          </Show>

          <Show when={status()?.enabled && status()?.pairing}>
            {pairing => (
              <div class="rf-pair-body">
                <div class="rf-pair-qr-wrap" data-rf-pair-qr="true" innerHTML={qrMarkup()} />

                <div class="rf-pair-details">
                  <div class="rf-pair-field">
                    <span class="rf-pair-field-label">Address</span>
                    <span class="rf-pair-url rf-num" data-rf-pair-url="true">{pairing().base_url}</span>
                  </div>
                  <div class="rf-pair-field">
                    <span class="rf-pair-field-label">Fallback code</span>
                    <span class="rf-pair-code rf-num" data-rf-pair-code="true">{pairing().manual_code}</span>
                  </div>
                </div>

                <div class="rf-pair-caps">
                  <span class="rf-pair-field-label">This remote can</span>
                  <ul class="rf-pair-cap-list">
                    <For each={pairing().capabilities}>{cap => <li>{cap}</li>}</For>
                  </ul>
                </div>

                <div class="rf-pair-meta rf-num" data-rf-pair-connected="true">
                  {connectedLabel()}
                </div>

                <footer class="rf-pair-actions">
                  <button
                    type="button"
                    class="rf-pair-btn"
                    disabled={busy()}
                    data-rf-pair-rotate="true"
                    onClick={() => void runControl("rotate_pairing")}
                  >
                    New code
                  </button>
                  <button
                    type="button"
                    class="rf-pair-btn rf-pair-btn--danger"
                    disabled={busy()}
                    data-rf-pair-revoke="true"
                    onClick={() => void runControl("revoke_all")}
                  >
                    Disconnect all
                  </button>
                </footer>
              </div>
            )}
          </Show>
        </section>
      </div>
    </Show>
  );
}
