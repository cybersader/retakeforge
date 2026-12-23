import { For, Show, createEffect, createSignal } from "solid-js";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import {
  formatUpdateBytes,
  hasTauriUpdaterHost,
  updaterPortLive,
  type UpdateChannel,
  type UpdaterActionReply,
  type UpdaterPort,
  type UpdaterStatusDto,
} from "../../ipc/updater";

const CHANNELS: readonly { id: UpdateChannel; label: string; desc: string }[] = [
  { id: "off", label: "Off (Manual / USB)", desc: "Zero network checks. Verify signed local or USB bundles only." },
  { id: "stable", label: "Stable", desc: "Verified releases only. Never pulls prerelease builds." },
  { id: "beta", label: "Beta", desc: "Pre-release testing builds plus newer stable releases." },
  { id: "alpha", label: "Alpha (On-site)", desc: "Rapid developer and venue test builds from GitHub or a local LAN mirror." },
];

export interface UpdateSettingsProps {
  port?: UpdaterPort;
}

export function UpdateSettings(props: UpdateSettingsProps) {
  const port = props.port ?? updaterPortLive;
  const isDesktop = () => Boolean(props.port) || hasTauriUpdaterHost();

  const [status, setStatus] = createSignal<UpdaterStatusDto | null>(null);
  const [loading, setLoading] = createSignal(false);
  const [busy, setBusy] = createSignal<string | null>(null);
  const [mirrorInput, setMirrorInput] = createSignal("");
  const [available, setAvailable] = createSignal<Extract<UpdaterActionReply, { kind: "update_available" }> | null>(null);
  const [feedback, setFeedback] = createSignal<{ tone: "ok" | "warn" | "error"; text: string } | null>(null);

  async function refresh() {
    if (!isDesktop()) return;
    setLoading(true);
    try {
      const next = await port.status();
      setStatus(next);
      setMirrorInput(next.settings.customMirrorUrl ?? "");
    } catch (err) {
      setFeedback({ tone: "error", text: String(err) });
    } finally {
      setLoading(false);
    }
  }

  createEffect(() => {
    void refresh();
  });

  async function saveConfig(nextChannel: UpdateChannel, nextMirrorRaw: string, nextAutoCheck: boolean) {
    setBusy("Saving update preferences...");
    setFeedback(null);
    setAvailable(null);
    try {
      const cleaned = nextMirrorRaw.trim();
      const updated = await port.setConfig({
        channel: nextChannel,
        customMirrorUrl: cleaned.length > 0 ? cleaned : null,
        autoCheckOnIdle: nextChannel !== "off" && nextAutoCheck,
      });
      setStatus(updated);
      setMirrorInput(updated.settings.customMirrorUrl ?? "");
      setFeedback({ tone: "ok", text: "Update preferences saved." });
    } catch (err) {
      setFeedback({ tone: "error", text: String(err) });
    } finally {
      setBusy(null);
    }
  }

  function handleReply(reply: UpdaterActionReply) {
    switch (reply.kind) {
      case "blocked_by_display":
        setFeedback({ tone: "warn", text: "Updates are blocked on a mirrored Room TV display." });
        break;
      case "disabled":
        setFeedback({ tone: "warn", text: "Updates are Off. Choose a channel or verify a local USB bundle." });
        break;
      case "paused_for_practice":
        setFeedback({
          tone: "warn",
          text: `Paused for practice: ${reply.blocker_labels.join(", ")}.`,
        });
        break;
      case "up_to_date":
        setAvailable(null);
        setFeedback({ tone: "ok", text: `Up to date on ${reply.current_version}.` });
        break;
      case "update_available":
        setAvailable(reply);
        setFeedback({
          tone: "ok",
          text: `Update ${reply.candidate_version} is available (${reply.artifact_filename}).`,
        });
        break;
      case "refused_downgrade":
        setAvailable(null);
        setFeedback({
          tone: "warn",
          text: `Refused downgrade: ${reply.candidate_version} is older than version floor ${reply.floor_version}.`,
        });
        break;
      case "staged":
        setAvailable(null);
        setFeedback({
          tone: "ok",
          text: `Verified and staged ${reply.staged.version} (${formatUpdateBytes(reply.staged.bytes)}).`,
        });
        break;
      case "applied":
        setFeedback({ tone: "ok", text: reply.message });
        break;
      case "error":
        setFeedback({ tone: "error", text: reply.message });
        break;
    }
  }

  async function runCheck() {
    setBusy("Checking channel manifest...");
    setFeedback(null);
    try {
      const reply = await port.check();
      handleReply(reply);
      await refresh();
    } catch (err) {
      setFeedback({ tone: "error", text: String(err) });
    } finally {
      setBusy(null);
    }
  }

  async function runStage() {
    setBusy("Downloading and verifying signature...");
    setFeedback(null);
    try {
      const reply = await port.stage();
      handleReply(reply);
      await refresh();
    } catch (err) {
      setFeedback({ tone: "error", text: String(err) });
    } finally {
      setBusy(null);
    }
  }

  async function runVerifyUsb() {
    setFeedback(null);
    try {
      const selected = await openDialog({
        directory: true,
        multiple: false,
        title: "Select signed update folder or USB bundle",
      });
      if (!selected || typeof selected !== "string") return;
      setBusy("Verifying signed local bundle...");
      const reply = await port.verifyLocalBundle(selected);
      handleReply(reply);
      await refresh();
    } catch (err) {
      setFeedback({ tone: "error", text: String(err) });
    } finally {
      setBusy(null);
    }
  }

  async function runApply() {
    setBusy("Verifying staged update before apply...");
    setFeedback(null);
    try {
      const reply = await port.applyStaged();
      handleReply(reply);
      await refresh();
    } catch (err) {
      setFeedback({ tone: "error", text: String(err) });
    } finally {
      setBusy(null);
    }
  }

  async function toggleDefer(defer: boolean) {
    setBusy("Updating schedule...");
    setFeedback(null);
    try {
      const updated = await port.setDeferApply(defer);
      setStatus(updated);
      setFeedback({
        tone: "ok",
        text: defer ? "Queued to apply once practice stops." : "Cleared post-practice schedule.",
      });
    } catch (err) {
      setFeedback({ tone: "error", text: String(err) });
    } finally {
      setBusy(null);
    }
  }

  async function runDiscard() {
    setBusy("Removing staged update...");
    setFeedback(null);
    try {
      const updated = await port.discardStaged();
      setStatus(updated);
      setFeedback({ tone: "ok", text: "Staged update removed." });
    } catch (err) {
      setFeedback({ tone: "error", text: String(err) });
    } finally {
      setBusy(null);
    }
  }

  return (
    <Show
      when={isDesktop()}
      fallback={
        <p class="text-sm text-text-secondary">
          Signed updates and local USB verification run in the desktop app.
        </p>
      }
    >
      <div class="flex flex-col gap-4" data-rf-updates-panel="true">
        <Show when={!loading() || status()} fallback={<p role="status" class="text-sm text-text-secondary">Checking update status...</p>}>
          <Show when={status()}>
            {(st) => (
              <>
                <div class="flex flex-wrap items-center justify-between gap-2 border-b border-border pb-2.5 text-xs text-text-secondary">
                  <span>
                    Current build: <strong class="font-mono text-text-primary">{st().currentVersion}</strong> ({st().targetPlatform})
                  </span>
                  <span class={st().interlock.safe ? "text-success" : "text-warning"}>
                    {st().interlock.safe ? "Practice idle, safe to stage" : `Paused: ${st().interlock.blockerLabels.join(", ")}`}
                  </span>
                </div>

                <Show when={!st().pubkey.configured}>
                  <p role="status" class="rounded border border-border bg-surface-inset px-3 py-2 text-xs text-warning">
                    Release signing public key is not embedded in this build. Staging requires an official signed build with a compile-time pinned Minisign key.
                  </p>
                </Show>

                <Show when={st().pubkey.configured}>
                  <p class="text-xs text-text-secondary">
                    Trusted signing key active: <code class="font-mono text-text-primary">{st().pubkey.keyId}</code> (compile-time pinned)
                  </p>
                </Show>

                <fieldset
                  aria-label="Update channel"
                  class="divide-y divide-border rounded border border-border bg-surface-inset"
                  disabled={Boolean(busy())}
                >
                  <For each={CHANNELS}>
                    {(ch) => (
                      <label class="flex cursor-pointer gap-3 px-3 py-2.5">
                        <input
                          type="radio"
                          name="update-channel"
                          class="mt-0.5 self-start accent-accent"
                          checked={st().settings.channel === ch.id}
                          onClick={(e) => {
                            e.preventDefault();
                            void saveConfig(ch.id, mirrorInput(), st().settings.autoCheckOnIdle);
                          }}
                        />
                        <span>
                          <span class="block text-sm text-text-primary">{ch.label}</span>
                          <span class="block text-xs text-text-secondary">{ch.desc}</span>
                        </span>
                      </label>
                    )}
                  </For>
                </fieldset>

                <div class="flex flex-col gap-1.5">
                  <label class="text-xs font-medium text-text-primary" for="rf-update-mirror-url">
                    On-site venue mirror URL (optional)
                  </label>
                  <div class="flex gap-2">
                    <input
                      id="rf-update-mirror-url"
                      type="url"
                      value={mirrorInput()}
                      onInput={(e) => setMirrorInput(e.currentTarget.value)}
                      placeholder="http://192.168.1.42:8092 or https://your-host.ts.net/rf-alpha"
                      disabled={Boolean(busy())}
                      class="min-w-0 flex-1 rounded border border-border bg-surface-inset px-2.5 py-1.5 font-mono text-xs text-text-primary placeholder:text-text-secondary"
                    />
                    <button
                      type="button"
                      disabled={Boolean(busy())}
                      onClick={() => void saveConfig(st().settings.channel, mirrorInput(), st().settings.autoCheckOnIdle)}
                      class="rounded border border-border bg-surface-inset px-3 py-1.5 text-xs font-medium text-text-primary hover:bg-surface-hover"
                    >
                      Save URL
                    </button>
                  </div>
                  <p class="text-xs text-text-secondary">
                    Leave blank to use GitHub Releases static channel manifests. Plain HTTP is allowed only for private LAN, Tailscale, or loopback mirrors; every file still requires a valid Minisign signature.
                  </p>
                </div>

                <div class="flex flex-wrap items-center gap-2 pt-1">
                  <button
                    type="button"
                    disabled={Boolean(busy()) || st().settings.channel === "off"}
                    onClick={() => void runCheck()}
                    class="rounded bg-accent px-3 py-1.5 text-xs font-medium text-accent-contrast disabled:opacity-50"
                  >
                    Check now
                  </button>
                  <Show when={available()}>
                    <button
                      type="button"
                      disabled={Boolean(busy()) || !st().interlock.safe || !st().pubkey.configured}
                      onClick={() => void runStage()}
                      class="rounded border border-border bg-surface-inset px-3 py-1.5 text-xs font-medium text-text-primary hover:bg-surface-hover disabled:opacity-50"
                    >
                      Download and verify {available()?.candidate_version}
                    </button>
                  </Show>
                  <button
                    type="button"
                    disabled={Boolean(busy()) || !st().interlock.safe || !st().pubkey.configured}
                    onClick={() => void runVerifyUsb()}
                    class="rounded border border-border bg-surface-inset px-3 py-1.5 text-xs font-medium text-text-primary hover:bg-surface-hover disabled:opacity-50"
                  >
                    Verify local folder / USB
                  </button>
                </div>

                <Show when={st().staged}>
                  {(staged) => (
                    <div class="flex flex-col gap-2 rounded border border-border bg-surface-inset p-3 text-xs">
                      <div class="flex flex-wrap items-center justify-between gap-2">
                        <span class="font-medium text-text-primary">
                          Staged and verified: <code class="font-mono">{staged().version}</code> ({formatUpdateBytes(staged().bytes)})
                        </span>
                        <span class="font-mono text-text-secondary">SHA-256 {staged().sha256.slice(0, 12)}...</span>
                      </div>
                      <Show when={staged().notes}>
                        <p class="text-text-secondary">{staged().notes}</p>
                      </Show>
                      <div class="flex flex-wrap items-center gap-2 pt-1">
                        <Show
                          when={st().interlock.safe}
                          fallback={
                            <button
                              type="button"
                              disabled={Boolean(busy())}
                              onClick={() => void toggleDefer(!staged().applyAfterPractice)}
                              class="rounded border border-border bg-surface px-3 py-1.5 font-medium text-text-primary hover:bg-surface-hover"
                            >
                              {staged().applyAfterPractice ? "Cancel after-practice schedule" : "Apply after practice ends"}
                            </button>
                          }
                        >
                          <button
                            type="button"
                            disabled={Boolean(busy())}
                            onClick={() => void runApply()}
                            class="rounded bg-accent px-3 py-1.5 font-medium text-accent-contrast"
                          >
                            Apply verified update
                          </button>
                        </Show>
                        <button
                          type="button"
                          disabled={Boolean(busy())}
                          onClick={() => void runDiscard()}
                          class="rounded border border-border px-3 py-1.5 text-text-secondary hover:text-text-primary"
                        >
                          Discard staged
                        </button>
                      </div>
                    </div>
                  )}
                </Show>

                <Show when={busy()}>
                  <p role="status" class="text-xs text-text-secondary">{busy()}</p>
                </Show>
                <Show when={feedback()}>
                  {(fb) => (
                    <p
                      role="status"
                      class={
                        fb().tone === "error"
                          ? "text-xs text-danger"
                          : fb().tone === "warn"
                            ? "text-xs text-warning"
                            : "text-xs text-success"
                      }
                    >
                      {fb().text}
                    </p>
                  )}
                </Show>
              </>
            )}
          </Show>
        </Show>
      </div>
    </Show>
  );
}
