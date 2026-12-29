import { obsServer, obsWaiting } from "../../lib/obsAddress";
import { createSignal, createEffect, onCleanup, Show, type JSX } from "solid-js";
import { useObsControl } from "../../context/ObsControlProvider";
import { useStreamStats } from "../../lib/useStreamStats";
import { Icon } from "../shared/Icon";
import { monitorFollowView, useMonitorFollow } from "../../context/MonitorFollowProvider";
import { effectiveKeys } from "../../lib/keymap";
import { bindResults, isGlobal, globalComboFor } from "../../lib/globalKeymap";
import { dispatchCommandById, fmtKeys, useCommandRegistry } from "../../lib/commands";
import {
  obsActionFailure,
  obsChipPresentation,
  obsChipTone,
  obsErrorIsAuth,
  obsLocalTargetCopy,
  obsLocalTargetPresentation,
  type ObsActionSurface,
} from "../../lib/obsPresentation";

/** Read once: the platform only qualifies the failure hint, it never gates an action. */
const PLATFORM = typeof navigator !== "undefined" ? navigator.userAgent : "";
/** Same precedence the hook's resource-less actionError() uses. */
const FAILURE_ORDER: ObsActionSurface[] = ["stream", "record", "vcam"];

/** A color-coded, click-to-expand status row (progressive disclosure). */
function StatusBox(props: {
  tone: "ok" | "bad" | "idle";
  label: string;
  open: boolean;
  onToggle: () => void;
  children: JSX.Element;
}) {
  const ring = { ok: "border-success/40 bg-success/5", bad: "border-danger/50 bg-danger/5", idle: "border-border bg-surface-raised/30" };
  const dotc = { ok: "bg-success", bad: "bg-danger", idle: "bg-text-secondary" };
  return (
    <div class={"mt-1.5 rounded-md border " + ring[props.tone]}>
      <button onClick={props.onToggle} class="flex w-full items-center gap-1.5 px-2 py-1.5 text-left text-[11px]">
        <span class={"h-2 w-2 shrink-0 rounded-full " + dotc[props.tone] + (props.tone === "ok" ? " animate-pulse-recording" : "")} />
        <span class="min-w-0 flex-1 truncate font-medium text-text-primary">{props.label}</span>
        <span class="shrink-0 text-text-secondary">{props.open ? "▾" : "▸"}</span>
      </button>
      <Show when={props.open}>
        <div class="px-2 pb-2">{props.children}</div>
      </Show>
    </div>
  );
}

/** Stream key for OBS ingest; the RTMP port is derived from live stats so fallback ports work. */
const STREAM_KEY = "retake";

/** A label + monospace value with a copy button (✓ flash on copy). */
function CopyRow(props: { label: string; value: string }) {
  const [copied, setCopied] = createSignal(false);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(props.value);
      setCopied(true);
      setTimeout(() => setCopied(false), 1200);
    } catch {
      /* clipboard blocked — ignore */
    }
  };
  return (
    <div class="mt-1 flex items-center gap-1.5">
      <span class="w-12 shrink-0 text-[10px] uppercase tracking-wide text-text-secondary">{props.label}</span>
      <code class="min-w-0 flex-1 truncate rounded bg-surface-inset px-1.5 py-0.5 text-[11px] text-text-primary">
        {props.value}
      </code>
      <button
        onClick={copy}
        title={`Copy ${props.label}`}
        class="shrink-0 rounded border border-border px-1.5 py-0.5 text-[10px] text-text-secondary hover:border-accent-border hover:text-accent"
      >
        {copied() ? <Icon name="check" size={11} /> : "copy"}
      </button>
    </div>
  );
}

/**
 * ObsControl renders the top-right OBS status chip and control popover. The chip shows live
 * connection, stream, and record state; clicking opens controls to connect, start or stop
 * streaming and recording, toggle the virtual camera, and manage monitor follow.
 */
export function ObsControl() {
  const obs = useObsControl();
  // Read registry context during component setup rather than inside a click handler:
  // useContext only resolves during setup, so a click-time read returns undefined and
  // command dispatch fails. Fixture renders without a provider remain best-effort.
  const registry = useCommandRegistry();
  const commands = () => registry?.commands() ?? [];
  const monitorFollow = useMonitorFollow();
  const followState = () => monitorFollow.snapshot();
  const followView = () => monitorFollowView(followState());
  // Command id of the popover's follow toggle (command spine; default seeded in globalKeymap).
  const FOLLOW_TOGGLE_ID = "automation.monitor-follow.toggle";
  // Global bind takes display precedence because it fires while OBS is focused; otherwise fall
  // back to the in-app bind, or omit the chip when unbound. On the Wayland portal backend, the
  // desktop owns the actual shortcut, so prefer its triggerDescription over the seeded combo.
  const hotkeyChip = () => {
    const res = bindResults()[FOLLOW_TOGGLE_ID];
    if (res?.backend === "portal" && res.ok && res.triggerDescription?.trim()) {
      return res.triggerDescription.trim();
    }
    const combo = isGlobal(FOLLOW_TOGGLE_ID) ? globalComboFor(FOLLOW_TOGGLE_ID) : effectiveKeys(FOLLOW_TOGGLE_ID, [])[0];
    return combo ? fmtKeys(combo) : undefined;
  };
  const stats = useStreamStats();
  const live = () => stats().is_streaming; // frames currently arriving (not cumulative buffer)
  // Actual RTMP port bound by the backend (1935 by default, higher on fallback).
  const rtmpPort = () => stats().rtmp_port || 1935;
  const rtmpUrl = () => obsServer(stats());
  const portFellBack = () => rtmpPort() !== 1935;
  const [open, setOpen] = createSignal(false);
  // Progressive disclosure — each status box expands on click for its details.
  const [wsOpen, setWsOpen] = createSignal(false);
  const [showPw, setShowPw] = createSignal(false);
  const [vidOpen, setVidOpen] = createSignal(false);
  // The note about the other port names a button in this box.
  createEffect(() => { if (portFellBack()) setVidOpen(true); });
  const authNeeded = () => obsErrorIsAuth(s().error);
  let root: HTMLDivElement | undefined;
  const close = () => setOpen(false);

  createEffect(() => {
    if (!open()) return;
    const onDoc = (e: MouseEvent) => {
      if (root && !root.contains(e.target as Node)) close();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") close();
    };
    document.addEventListener("mousedown", onDoc);
    document.addEventListener("keydown", onKey);
    onCleanup(() => {
      document.removeEventListener("mousedown", onDoc);
      document.removeEventListener("keydown", onKey);
    });
  });

  const s = () => obs.status();
  // Single source of truth for the chip label: never claim "offline" since RetakeForge only
  // observes whether the WebSocket connected, and a rejected password differs from an unreachable socket.
  const chip = () =>
    obsChipPresentation({
      connected: s().connected,
      streaming: s().streaming,
      statusKnown: obs.statusKnown(),
      error: s().error,
      passwordSupplied: obs.password().trim().length > 0,
    });
  const DOT_CLASS = { ok: "bg-success", warn: "bg-warn", bad: "bg-danger", idle: "bg-text-secondary" };
  const dot = () => DOT_CLASS[obsChipTone(chip().kind)];
  const label = () => chip().label;
  // The local-target action rides the same shared per-resource gate as every other stream
  // command, plus proof the backend actually reported a listener port.
  // Action failures used to render as one bare line of whatever OBS said. OBS's message is
  // often generic, so the copy now names the action, says what to check, and keeps the raw
  // text as the detail line (it still never claims a cause).
  const failure = () => {
    const resource = FAILURE_ORDER.find((r) => obs.actionError(r)) ?? null;
    const error = obs.actionError(resource ?? undefined);
    return error ? obsActionFailure({ resource, error, platform: PLATFORM }) : null;
  };
  const localTarget = () =>
    obsLocalTargetPresentation({
      connected: s().connected,
      statusKnown: obs.statusKnown(),
      gate: obs.commandStatus("stream"),
      rtmpPort: stats().rtmp_port,
    });

  return (
    <div ref={root} class="relative">
      <button
        onClick={() => setOpen((o) => !o)}
        title="OBS control"
        aria-haspopup="menu"
        aria-expanded={open()}
        class="flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded px-2 py-0.5 text-xs text-text-secondary hover:bg-surface-inset hover:text-text-primary"
      >
        <span class={"h-2 w-2 shrink-0 rounded-full " + dot() + (s().streaming ? " animate-pulse-recording" : "")} />
        {/* Collapse label text to the status dot below compact widths so the chip does not clip. */}
        <span class="hidden standard:inline">{label()}</span>
        <Show when={s().recording}>
          <span class="rounded bg-danger/20 px-1 text-[9px] font-semibold text-danger">REC</span>
        </Show>
      </button>

      <Show when={open()}>
        <div
          role="menu"
          class="absolute right-0 top-8 z-50 w-64 rounded-lg border border-border bg-surface-overlay p-2 shadow-xl"
        >
          {/* Primary action: launch when offline, stream/record controls when connected.
              Everything else lives in the click-to-expand status boxes below. */}
          <Show
            when={s().connected}
            fallback={
              <button
                onClick={() => obs.launch()}
                class="w-full rounded bg-accent px-2 py-1.5 text-xs font-medium text-accent-contrast hover:bg-accent/90"
              >
                Launch OBS
              </button>
            }
          >
            <div class="flex flex-col gap-1.5">
              <div class="flex gap-1.5">
                <button
                  onClick={() => void obs.toggleStream().catch(() => undefined)}
                  disabled={obs.pending("stream")}
                  title="Start or stop streaming to RetakeForge. This feeds your takes."
                  class={
                    "flex-1 rounded px-2 py-1 text-[11px] font-medium disabled:cursor-not-allowed disabled:opacity-50 " +
                    (s().streaming ? "bg-danger/15 text-danger" : "bg-surface-inset text-text-primary hover:text-success")
                  }
                >
                  {obs.pending("stream") ? "Checking stream…" : s().streaming ? "Stop stream" : "Start stream"}
                </button>
                <button
                  onClick={() => void obs.toggleRecord().catch(() => undefined)}
                  disabled={obs.pending("record")}
                  title="Start or stop OBS recording to a file. This is separate from RetakeForge takes."
                  class={
                    "flex-1 rounded px-2 py-1 text-[11px] font-medium disabled:cursor-not-allowed disabled:opacity-50 " +
                    (s().recording ? "bg-danger/15 text-danger" : "bg-surface-inset text-text-primary hover:text-danger")
                  }
                >
                  {obs.pending("record") ? "Checking recording…" : s().recording ? "Stop OBS rec" : "Record in OBS"}
                </button>
              </div>
              {/* OBS Virtual Camera control for the Camera mirror live monitor. Green while active. */}
              <button
                onClick={() => void obs.toggleVirtualCam().catch(() => undefined)}
                disabled={obs.pending("vcam")}
                title="Start or stop OBS Virtual Camera, the source used by the Camera mirror live monitor (Settings → Appearance → Live view source (experimental))"
                class={
                  "flex items-center justify-center gap-1.5 rounded px-2 py-1 text-[11px] font-medium disabled:cursor-not-allowed disabled:opacity-50 " +
                  (s().virtual_cam ? "bg-success/15 text-success" : "bg-surface-inset text-text-primary hover:text-success")
                }
              >
                <Icon name="film" size={12} />
                {obs.pending("vcam") ? "Checking virtual camera…" : s().virtual_cam ? "Stop virtual camera" : "Start virtual camera"}
              </button>
              {/* The benefit was hover-only text, so the button read as an unexplained extra
                  control. Stated in the open: what it can buy you, what it does NOT touch, and
                  that starting it is not the same as selecting it as your live view. Deliberately
                  "can provide" and "lower-delay": nothing here is measured, and the virtual camera
                  carries composed OBS output, not necessarily a bare camera feed. */}
              <p class="text-[9px] leading-snug text-text-secondary">
                Optional: OBS Virtual Camera can provide a smoother, lower-delay live preview.
                Recording still comes from the OBS stream. Starting it does not change your live view.
                Choose Camera mirror under Settings → Appearance → Live view source (experimental).
              </p>
            </div>
          </Show>
          <Show when={failure()}>
            {(f) => (
              <div class="relative mt-1.5 rounded border border-warn/40 bg-warn/10 py-1 pl-2 pr-7 text-[9px] leading-snug text-warn">
                {/* Dismissable: the failure is presentation, so the user must be able to retire
                    it without issuing another OBS action that would wipe it as a side effect. */}
                <button
                  onClick={() => obs.dismissError(FAILURE_ORDER.find((r) => obs.actionError(r)))}
                  title="Dismiss"
                  aria-label="Dismiss"
                  data-rf-name="Dismiss OBS action error"
                  class="absolute right-1 top-1 shrink-0 rounded px-1.5 py-0.5 text-sm leading-none text-text-secondary hover:bg-surface-inset hover:text-text-primary"
                >
                  <Icon name="x" size={12} />
                </button>
                <p class="font-semibold">{f().summary}</p>
                <p class="mt-0.5">{f().explanation}</p>
                <Show when={f().hint}>{(hint) => <p class="mt-0.5">{hint()}</p>}</Show>
                <p class="mt-0.5 break-words font-mono text-text-secondary">{f().detail}</p>
              </div>
            )}
          </Show>

          <div class="mt-2 rounded-md border border-border bg-surface-raised/30 px-2 py-2">
            <div class="flex items-center gap-2">
              <div class="min-w-0 flex-1">
                <div class="flex items-center gap-1.5">
                  <span class="text-[10px] font-semibold uppercase tracking-wide text-text-secondary">
                    Monitor follow
                  </span>
                  {/* The toggle's hotkey, shown where the toggle lives. Global bind wins the
                      display (it is the one that works while OBS is focused); a local bind
                      shows otherwise. Same read the Hotkeys page edits. */}
                  <Show when={hotkeyChip()}>
                    <kbd
                      title={isGlobal(FOLLOW_TOGGLE_ID) ? "OS-global bind · rebind in Settings · Hotkeys" : "In-app bind · rebind in Settings · Hotkeys"}
                      class="rounded border border-border bg-surface-inset px-1 font-mono text-[9px] font-normal tracking-normal text-text-secondary normal-case"
                    >
                      {hotkeyChip()}
                    </kbd>
                  </Show>
                </div>
                <div class="mt-0.5 text-[11px] font-medium leading-snug text-text-primary">
                  Allow monitor switching this session
                </div>
              </div>
              <button
                type="button"
                role="switch"
                aria-checked={followState().permitAllowed}
                disabled={!followState().desktopAvailable || monitorFollow.busy() !== null}
                onClick={() => void monitorFollow.toggleAllowed()}
                title="Allow RetakeForge to switch between your existing OBS scenes for this app session only."
                class={
                  "relative h-5 w-9 shrink-0 rounded-full border transition-colors disabled:cursor-not-allowed disabled:opacity-50 " +
                  (followState().permitAllowed
                    ? "border-accent bg-accent"
                    : "border-border bg-surface-overlay")
                }
              >
                {/* Anchor the knob with an explicit left offset because button content centers by
                    default, which would shift the checked position past the right edge. With a 34px
                    track and 14px knob, 16px of travel leaves a 2px gap at both ends. The shadow
                    keeps the knob visible against card surfaces of similar tone. */}
                <span
                  class={
                    "absolute left-0.5 top-0.5 h-3.5 w-3.5 rounded-full shadow-md transition-transform " +
                    (followState().permitAllowed
                      ? "translate-x-4 bg-accent-contrast"
                      : "translate-x-0 bg-text-secondary")
                  }
                />
              </button>
            </div>
            <Show when={followView().detail}>
              <p class="mt-1 text-[9px] leading-snug text-text-secondary">
                <span class="font-medium text-text-primary">{followView().headline}.</span> {followView().detail}
              </p>
            </Show>
            <Show when={!followView().detail}>
              <p class="mt-1 text-[9px] leading-snug text-text-secondary">
                <span class="font-medium text-text-primary">{followView().headline}.</span>
              </p>
            </Show>
            {/* Live cursor→scene line: makes follow switching observable while testing. The
                snapshot already knows where the cursor settled (stableOutputId), which output
                it is dwelling on (candidateOutputId), and the scene it switched to
                (desiredSceneName) — none of which was visible anywhere before. */}
            <Show when={followState().permitAllowed && (followState().stableOutputId || followState().candidateOutputId)}>
              <p
                data-rf-name="Monitor follow live status"
                class="mt-1 rounded bg-surface-inset px-1.5 py-1 font-mono text-[9px] leading-snug text-text-secondary"
              >
                <Show when={followState().candidateOutputId && followState().candidateOutputId !== followState().stableOutputId}>
                  <span class="text-warn">pending: {monitorFollow.outputLabel(followState().candidateOutputId)} · </span>
                </Show>
                <span class="text-text-primary">cursor: {followState().stableOutputId ? monitorFollow.outputLabel(followState().stableOutputId) : "…"}</span>
                <Show when={followState().desiredSceneName}>
                  {" · scene: "}
                  {followState().desiredSceneName}
                </Show>
              </p>
            </Show>
            <Show when={monitorFollow.actionError()}>
              {(error) => <p class="mt-1 text-[9px] leading-snug text-warn">{error()}</p>}
            </Show>
            {/* Inline prompt when monitor follow is permitted before display mappings are
                verified, kept quiet so it never interrupts an active recording with a modal. */}
            <Show when={followState().permitAllowed && !followState().topologyAuthorized}>
              <div class="mt-1.5 rounded border border-warn/40 bg-warn/5 px-2 py-1.5">
                <p class="text-[9px] leading-snug text-text-secondary">
                  Following needs this display setup verified once.
                </p>
                <button
                  type="button"
                  onClick={() => void dispatchCommandById(commands(), "app.open-automation-settings", { source: "local" })}
                  class="mt-1 w-full rounded border border-warn/60 bg-warn/15 px-2 py-1 text-[10px] font-semibold text-warn hover:bg-warn/25 hover:text-text-primary"
                >
                  Verify mappings
                </button>
              </div>
            </Show>
            <Show when={followState().resumeRequired}>
              <button
                onClick={() => void monitorFollow.resume()}
                disabled={monitorFollow.busy() !== null}
                class="mt-1.5 w-full rounded border border-border px-2 py-1 text-[10px] text-text-secondary hover:border-accent-border hover:text-text-primary disabled:opacity-50"
              >
                {monitorFollow.busy() === "resume" ? "Resuming…" : "Resume following after manual switch"}
              </button>
            </Show>
            <Show when={followState().permitAllowed}>
              <p class="mt-1 text-[9px] leading-snug text-text-secondary">
                Remember: the monitor scenes are whatever you put in them. A scene with no sources
                shows black in OBS. Bind on/off hotkeys in Settings · Hotkeys · Automation.
              </p>
            </Show>
          </div>

          {/* OBS WebSocket — red when not connected; click to enter password / set path. */}
          <StatusBox
            tone={s().connected ? "ok" : "bad"}
            label={s().connected ? "OBS connected" : authNeeded() ? "OBS · password needed" : "OBS not connected"}
            open={wsOpen()}
            onToggle={() => setWsOpen((v) => !v)}
          >
            <div class="relative">
              <input
                type={showPw() ? "text" : "password"}
                value={obs.password()}
                onInput={(e) => obs.setPassword(e.currentTarget.value)}
                placeholder="WebSocket password (blank if none)"
                class={
                  "w-full rounded border bg-surface-inset py-1 pl-2 pr-7 text-[11px] text-text-primary outline-none focus:border-accent " +
                  (authNeeded() ? "border-danger/60" : "border-border")
                }
              />
              <button
                onClick={() => setShowPw((v) => !v)}
                title={showPw() ? "Hide password" : "Show password"}
                aria-label={showPw() ? "Hide password" : "Show password"}
                class="absolute right-1 top-1/2 -translate-y-1/2 rounded p-0.5 text-text-secondary hover:text-text-primary"
              >
                <Icon name={showPw() ? "eye-off" : "eye"} size={12} />
              </button>
            </div>
            <div class="mt-1 text-[9px] leading-snug text-text-secondary">
              OBS → Tools → WebSocket Server Settings → <span class="text-text-primary">Show Connect Info</span>
            </div>
            <Show when={!s().connected}>
              <div class="mt-1.5 rounded border border-border bg-surface-inset px-2 py-1.5">
                <div class="truncate text-[10px] text-text-secondary" title={obs.path() || "Auto-detect OBS installation"}>
                  OBS location: <span class="text-text-primary">{obs.path() || "Auto-detect"}</span>
                </div>
                <div class="mt-1 flex gap-1.5">
                  <button
                    type="button"
                    onClick={() => void obs.choosePath()}
                    class="flex-1 rounded border border-border bg-surface-overlay px-2 py-1 text-[10px] font-medium text-text-primary hover:border-accent-border"
                  >
                    Choose OBS...
                  </button>
                  <Show when={obs.path()}>
                    <button
                      type="button"
                      onClick={() => void obs.clearPath()}
                      class="rounded border border-border px-2 py-1 text-[10px] text-text-secondary hover:border-accent-border hover:text-text-primary"
                    >
                      Reset
                    </button>
                  </Show>
                </div>
              </div>
            </Show>
          </StatusBox>

          {/* Video ingest — green only while frames are CURRENTLY arriving (is_streaming);
              "Idle" otherwise (never-started OR started-then-stopped read the same). */}
          <StatusBox
            tone={live() ? "ok" : "idle"}
            label={live() ? "Receiving video" : "Idle"}
            open={vidOpen()}
            onToggle={() => setVidOpen((v) => !v)}
          >
            <div class="text-[9px] text-text-secondary">In OBS → Settings → Stream → Service: Custom</div>
            <Show when={rtmpUrl()} fallback={<div role="status" class="mt-1 text-[9px] leading-snug text-text-primary">{obsWaiting(stats())}</div>}>
            <Show when={portFellBack()}>
              <div class="mt-1 rounded border border-warn/40 bg-warn/10 px-1.5 py-1 text-[9px] leading-snug text-text-primary">
                Port 1935 was busy, so we're listening on <b>{rtmpPort()}</b>.
                <Show when={!s().connected}> Set the OBS Server below to match.</Show>
              </div>
            </Show>
            {/* Offered on the normal 1935 port too, not just after a port collision: OBS with
                no saved stream target at all is the common first-run failure, and the action
                that fixes it used to be hidden in exactly that case. Click-only. */}
            <Show when={localTarget().visible}>
              <button
                onClick={() => {
                  const port = localTarget().port;
                  if (port === null) return;
                  void obs.pointStreamToLocal(port).catch(() => undefined);
                }}
                disabled={localTarget().disabled}
                title={localTarget().reason ?? obsLocalTargetCopy(localTarget().port).title}
                class="mt-1.5 block w-full rounded bg-accent px-2 py-1 text-[10px] font-medium text-accent-contrast hover:bg-accent/90 disabled:cursor-not-allowed disabled:opacity-50"
              >
                {obsLocalTargetCopy(localTarget().port).label}
              </button>
              <div class="mt-1 text-[9px] leading-snug text-text-secondary">
                <Show
                  when={localTarget().reason}
                  fallback={
                    <>
                      Stops any current stream, points OBS at <b>{rtmpUrl()}</b> with key{" "}
                      <b>{STREAM_KEY}</b>, then starts streaming.
                    </>
                  }
                >
                  {localTarget().reason}
                </Show>
              </div>
            </Show>
            <CopyRow label="Server" value={rtmpUrl()!} />
            <CopyRow label="Key" value={STREAM_KEY} />
            </Show>
          </StatusBox>
        </div>
      </Show>
    </div>
  );
}
