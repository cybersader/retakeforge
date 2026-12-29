import { For, Match, Show, Switch, createEffect, createSignal, onCleanup, type JSX } from "solid-js";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { ChevronRight } from "../library/LibraryIcons";
import {
  RELEASES_PAGE,
  compareVersions,
  formatUpdateBytes,
  hasTauriUpdaterHost,
  installKind,
  updaterPortLive,
  versionChannel,
  type UpdateChannel,
  type UpdaterActionReply,
  type UpdaterPort,
  type UpdaterStatusDto,
} from "../../ipc/updater";

const CHANNELS: readonly { id: UpdateChannel; label: string; desc: string }[] = [
  { id: "off", label: "Off", desc: "RetakeForge never looks for new versions." },
  { id: "stable", label: "Stable", desc: "Finished versions only. You never get test versions." },
  { id: "beta", label: "Beta", desc: "Test versions that are nearly finished, and newer Stable versions." },
  { id: "alpha", label: "Alpha", desc: "The newest test versions. They can have problems, so try them out before an important practice." },
];
const channelName = (id: UpdateChannel) => CHANNELS.find((ch) => ch.id === id)?.label ?? id;

const PRIVATE_SCREEN =
  "Updates can only be managed on a private screen. This screen is shared or mirrored, or RetakeForge could not confirm that it is private.";

const PRIMARY = "rf-update-primary rounded bg-accent px-3 py-1.5 text-sm font-medium disabled:opacity-50";
const SECONDARY =
  "rounded border border-border bg-surface-inset px-3 py-1.5 text-sm font-medium text-text-primary hover:bg-surface-hover disabled:opacity-50";

type Notice = { tone: "ok" | "warn" | "error"; title?: string; text: string };
type Task = "check" | "download" | "install" | "folder" | "channel" | "save";
/** What the last check said. Replies that need no lasting view become a notice instead. */
type CheckResult = Extract<
  UpdaterActionReply,
  { kind: "update_available" | "up_to_date" | "nothing_on_channel" | "refused_downgrade" }
>;

/** Tone colors are too pale for text in the light theme, so they only mark the border. */
const NOTICE_BORDER = { ok: "border-success", warn: "border-warn", error: "border-danger" };

const FAILED_TITLE: Record<Task, string> = {
  check: "RetakeForge could not check for updates",
  download: "RetakeForge could not get this update ready to install",
  install: "RetakeForge could not finish this step",
  folder: "The update in this folder could not be used",
  channel: "RetakeForge could not save this change",
  save: "RetakeForge could not save this change",
};

/** These outlive the window. An update keeps running when it is closed, and a reopened window must show it. */
const [status, setStatus] = createSignal<UpdaterStatusDto | null>(null);
const [task, setTask] = createSignal<Task | null>(null);
const [result, setResult] = createSignal<CheckResult | null>(null);
const [handoff, setHandoff] = createSignal<Extract<UpdaterActionReply, { kind: "applied" }> | null>(null);
const [notice, setNotice] = createSignal<Notice | null>(null);
/** The SHA-256 of a download that turned out to be missing or damaged. */
const [badFile, setBadFile] = createSignal<string | null>(null);
/** The kind of version the person picked last, until it is saved. */
const [wanted, setWanted] = createSignal<UpdateChannel | null>(null);

/** Set after an install. The app keeps running the old version until it restarts, so this must outlive the window. */
const [installed, setInstalled] = createSignal<Extract<UpdaterActionReply, { kind: "applied" }> | null>(null);

export interface UpdateSettingsProps {
  port?: UpdaterPort;
}

/** The first line is for everyone. Later lines hold a file location or a technical detail. */
function Message(props: { text: string }) {
  const lines = () => props.text.split("\n");
  return (
    <>
      <p class="text-sm text-text-secondary">{lines()[0]}</p>
      <For each={lines().slice(1)}>
        {(line) => <p class="select-text break-words text-xs text-text-secondary">{line}</p>}
      </For>
    </>
  );
}

export function UpdateSettings(props: UpdateSettingsProps) {
  const port = props.port ?? updaterPortLive;
  const isDesktop = () => Boolean(props.port) || hasTauriUpdaterHost();

  const [loading, setLoading] = createSignal(false);
  const [mirrorInput, setMirrorInput] = createSignal("");
  /** Read aloud when the view changes. The view itself is no live region, because it contains buttons. */
  const [heading, setHeading] = createSignal("");
  let panel: HTMLDivElement | undefined;
  let top: HTMLDivElement | undefined;

  function fail(which: Task, err: unknown) {
    setNotice({ tone: "error", title: FAILED_TITLE[which], text: String(err) });
  }

  async function refresh() {
    if (!isDesktop()) return;
    setLoading(true);
    try {
      const next = await port.status();
      setStatus(next);
      setMirrorInput(next.settings.customMirrorUrl ?? "");
    } catch (err) {
      setNotice({ tone: "error", title: "RetakeForge could not read the update information", text: String(err) });
    } finally {
      setLoading(false);
    }
  }

  createEffect(() => {
    void refresh();
  });
  onCleanup(() => {
    // The person has seen these. While something runs, keep them and whatever it still reports.
    if (task()) return;
    setNotice(null);
    setResult(null);
    setHandoff(null);
  });

  /** Runs one action. Buttons disappear when the view changes, so move keyboard focus to the result. */
  async function run(which: Task, action: () => Promise<void>) {
    if (task()) return;
    const hadFocus = Boolean(panel?.contains(document.activeElement));
    setTask(which);
    setNotice(null);
    try {
      await action();
    } catch (err) {
      fail(which, err);
    } finally {
      setTask(null);
      queueMicrotask(() => {
        if (hadFocus && !panel?.contains(document.activeElement)) top?.focus({ preventScroll: true });
        // Choosing with the arrow keys must not move the list away.
        if (which !== "channel" || notice()) top?.scrollIntoView({ block: "nearest" });
      });
    }
  }

  async function saveConfig(channel: UpdateChannel, mirrorRaw: string) {
    const cleaned = mirrorRaw.trim();
    const updated = await port.setConfig({
      channel,
      customMirrorUrl: cleaned.length > 0 ? cleaned : null,
      autoCheckOnIdle: channel !== "off" && (status()?.settings.autoCheckOnIdle ?? false),
    });
    setStatus(updated);
    setMirrorInput(updated.settings.customMirrorUrl ?? "");
    setResult(null);
  }
  const saveAddress = () =>
    run("save", async () => {
      await saveConfig(channel(), mirrorInput());
      setNotice({ tone: "ok", text: "The address is saved." });
    });
  /**
   * Arrow keys can pick faster than a save finishes, so one run saves until the last pick is stored.
   * It keeps the saved address, so a half-typed one in the closed section cannot block the choice.
   */
  function chooseChannel(next: UpdateChannel) {
    setWanted(next);
    return run("channel", async () => {
      try {
        for (let pick = wanted(); pick && pick !== channel(); pick = wanted()) {
          await saveConfig(pick, status()?.settings.customMirrorUrl ?? "");
        }
      } finally {
        setWanted(null);
      }
    });
  }

  /** A download that waits stays on screen, so an answer about anything else has to be a notice. */
  function showAnswer(which: Task, reply: CheckResult, text: string) {
    const file = staged();
    if (which !== "check" && which !== "download") setNotice({ tone: "ok", text });
    else if (file) {
      setResult(null);
      setNotice({ tone: "ok", text: `${text} Version ${file.version} is still downloaded.` });
    } else setResult(reply);
  }

  async function handleReply(which: Task, reply: UpdaterActionReply) {
    switch (reply.kind) {
      case "blocked_by_display":
        setNotice({ tone: "warn", title: FAILED_TITLE[which], text: PRIVATE_SCREEN });
        break;
      case "disabled":
        setNotice({
          tone: "warn",
          title: "Updates are off",
          text: "Choose Stable, Beta or Alpha first.",
        });
        break;
      case "paused_for_practice":
        // Show the reasons from this reply. A fresh status could already say something else.
        setStatus((st) =>
          st && { ...st, interlock: { safe: false, blockers: reply.blockers, blockerLabels: reply.blocker_labels } },
        );
        if (!waiting()) {
          setNotice({ tone: "warn", title: "Updates have to wait", text: `${reasons().join(" ")} ${tryAgainText()}` });
        }
        return;
      case "up_to_date":
        showAnswer(which, reply, `The newest version offered is ${reply.manifest_version}, which you are already using.`);
        break;
      case "update_available":
        if (status()?.staged?.version === reply.candidate_version) {
          setResult(null);
          setNotice({ tone: "ok", text: `You already downloaded version ${reply.candidate_version}. There is no newer one.` });
        } else setResult(reply);
        break;
      case "nothing_on_channel":
        showAnswer(which, reply, `${source()} does not offer ${channelName(reply.channel)} versions at the moment.`);
        break;
      case "refused_downgrade":
        if (which === "check" || which === "download") showAnswer(which, reply, olderText(reply));
        else setNotice({ tone: "warn", title: "This update was refused", text: olderText(reply) });
        break;
      case "staged":
        setResult(null);
        setHandoff(null);
        setBadFile(null);
        break;
      case "applied":
        if (reply.mode === "appimage_atomic_swap") setInstalled(reply);
        else setHandoff(reply);
        break;
      case "download_unusable":
        setBadFile(status()?.staged?.sha256 ?? null);
        setHandoff(null);
        fail(which, reply.message);
        break;
      case "error":
        fail(which, reply.message);
        break;
    }
    await refresh();
  }

  const act = (which: Task, call: () => Promise<UpdaterActionReply>) =>
    run(which, async () => handleReply(which, await call()));

  async function chooseFolder() {
    setNotice(null);
    let selected: unknown;
    try {
      selected = await openDialog({ directory: true, multiple: false, title: "Choose the folder with the update" });
    } catch (err) {
      fail("folder", err);
      return;
    }
    if (typeof selected !== "string" || !selected) return;
    const folder = selected;
    await act("folder", () => port.verifyLocalBundle(folder));
  }

  const removeDownload = () =>
    run("save", async () => {
      setStatus(await port.discardStaged());
      setHandoff(null);
      setResult(null);
      setNotice({ tone: "ok", text: "The download was removed. Your installed version did not change." });
    });

  const current = () => status()?.currentVersion ?? "";
  const channel = () => status()?.settings.channel ?? "off";
  const source = () => status()?.settings.customMirrorUrl ?? "GitHub";
  const kind = () => installKind(status());
  const busy = () => task() !== null;
  /** A download at or below the running version is left over, for example after installing it by hand. */
  const staged = () => {
    const file = status()?.staged;
    return file && compareVersions(file.version, current()) > 0 ? file : null;
  };
  /** The chosen kind when it would not offer the waiting download, for example Stable for an Alpha version. */
  const otherKind = () => {
    const file = staged();
    const chosen = channel();
    if (!file || chosen === "off" || chosen === "alpha") return null;
    const has = versionChannel(file.version);
    return has === "alpha" || (has === "beta" && chosen === "stable") ? { has, chosen } : null;
  };
  const found = <K extends CheckResult["kind"]>(which: K) => {
    const reply = result();
    return reply?.kind === which ? (reply as Extract<CheckResult, { kind: K }>) : null;
  };
  /** The capture hold is on whenever another reason is, so it only says something new when it is alone. */
  const reasons = () => {
    const lock = status()?.interlock;
    if (!lock) return [];
    return lock.blockerLabels.filter((_, i) => lock.blockers[i] !== "capture_hold_active" || lock.blockers.length === 1);
  };
  const waiting = () => {
    const st = status();
    return Boolean(st && !st.interlock.safe && (st.settings.channel !== "off" || staged()));
  };
  const tryAgainText = () =>
    status()?.interlock.blockers.includes("mirrored_room_tv")
      ? "Use a private screen that is not mirrored, then select Try again."
      : "When you have finished and stopped this, select Try again.";
  const TryAgainButton = (p: { class: string }) => (
    <button type="button" disabled={busy() || loading()} onClick={() => void run("save", refresh)} class={p.class}>
      Try again
    </button>
  );
  const lastChecked = () => {
    const last = status()?.lastCheck;
    const date = last && last.channel === channel() ? new Date(last.checkedAtUtc) : null;
    return date && !Number.isNaN(date.getTime())
      ? date.toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" })
      : null;
  };

  function olderText(reply: Extract<UpdaterActionReply, { kind: "refused_downgrade" }>) {
    const seen = compareVersions(reply.floor_version, current()) > 0;
    return seen
      ? `Version ${reply.candidate_version} was offered, but this computer has already received version ${reply.floor_version}. RetakeForge does not go back to an older version, so nothing was changed.`
      : `Version ${reply.candidate_version} was offered, and you already have the newer version ${current()}. RetakeForge does not go back to an older version, so nothing was changed.`;
  }

  const CheckButton = (p: { primary?: boolean }) => (
    <button
      type="button"
      disabled={busy()}
      onClick={() => void act("check", () => port.check())}
      class={p.primary ? PRIMARY : SECONDARY}
    >
      Check now
    </button>
  );
  const RemoveButton = () => (
    <button type="button" disabled={busy()} onClick={() => void removeDownload()} class={SECONDARY}>
      Remove download
    </button>
  );
  const View = (p: { state: string; title: string; children: JSX.Element; actions?: JSX.Element }) => {
    createEffect(() => setHeading(p.title));
    return (
      <div class="flex flex-col gap-2" data-rf-update-state={p.state}>
        <h3 class="text-base font-semibold text-text-primary">{p.title}</h3>
        {p.children}
        <Show when={p.actions}>
          <div class="flex flex-wrap items-center gap-2 pt-1">{p.actions}</div>
        </Show>
      </div>
    );
  };
  const Text = (p: { children: JSX.Element }) => <p class="text-sm text-text-secondary">{p.children}</p>;
  const ReleasesPage = () => <span class="select-text font-medium text-text-primary">{RELEASES_PAGE}</span>;

  return (
    <Show
      when={isDesktop()}
      fallback={
        <p class="text-sm text-text-secondary">
          You can check for updates in the desktop app. This page is running in a browser.
        </p>
      }
    >
      <div ref={panel} class="flex flex-col gap-4" data-rf-updates-panel="true">
        <div ref={top} tabindex="-1" class="flex flex-col gap-3 outline-none">
          <p role="status" class="sr-only">{heading()}</p>
          <Show when={notice()}>
            {(n) => (
              <div role="status" class={`flex flex-col gap-1 rounded border bg-surface-inset px-3 py-2 ${NOTICE_BORDER[n().tone]}`}>
                <Show when={n().title} fallback={<p class="text-sm text-text-primary">{n().text}</p>}>
                  <p class="text-sm font-medium text-text-primary">{n().title}</p>
                  <Message text={n().text} />
                </Show>
              </div>
            )}
          </Show>
          <Show when={!loading() || status()} fallback={<p role="status" class="text-sm text-text-secondary">Loading update information...</p>}>
            <Show when={status()}>
              {(st) => (
                <div class="flex flex-col gap-3">
                  <p class="text-sm text-text-secondary">
                    You are using version <strong class="text-text-primary">{current()}</strong>
                  </p>
                  <Switch
                    fallback={
                      <View state="ready-to-check" title="Look for a new version" actions={<CheckButton primary />}>
                        <Text>
                          Check now asks {source()} whether there is a newer {channelName(channel())} version. It does not
                          download or install the update.
                        </Text>
                        <Show when={lastChecked()}>
                          {(date) => <p class="text-xs text-text-secondary">Last checked: {date()}</p>}
                        </Show>
                      </View>
                    }
                  >
                    <Match when={installed()}>
                      {(done) => (
                        <View state="installed" title="Close and reopen RetakeForge to finish">
                          <Message text={done().message} />
                        </View>
                      )}
                    </Match>
                    <Match when={task() === "check"}>
                      <View state="checking" title="Checking for a new version">
                        <Text>RetakeForge is asking {source()}. This does not download or install the update.</Text>
                      </View>
                    </Match>
                    <Match when={task() === "download"}>
                      <View state="downloading" title={`Downloading version ${found("update_available")?.candidate_version ?? ""}`}>
                        <Text>
                          This can take several minutes on slow internet. RetakeForge then checks that the file is genuine.
                          Nothing is installed yet. Keep RetakeForge open until this is finished.
                        </Text>
                      </View>
                    </Match>
                    <Match when={task() === "folder"}>
                      <View state="checking-folder" title="Checking the update in the folder">
                        <Text>RetakeForge copies the update to this computer if it is genuine. Nothing is installed yet.</Text>
                      </View>
                    </Match>
                    <Match when={task() === "install"}>
                      <View state="installing" title={`Checking version ${staged()?.version ?? ""} once more`}>
                        <Text>
                          {kind() === "replaces-itself"
                            ? "If the file is still unchanged, RetakeForge installs it now. Keep RetakeForge open until this is finished."
                            : "RetakeForge is making sure that the file did not change since the download."}
                        </Text>
                      </View>
                    </Match>
                    <Match when={waiting()}>
                      <View
                        state="waiting"
                        title="Updates have to wait"
                        actions={<TryAgainButton class={PRIMARY} />}
                      >
                        <Text>RetakeForge does not check for, download or install updates right now, because:</Text>
                        <ul class="list-disc pl-5 text-sm text-text-primary">
                          <For each={reasons()}>{(reason) => <li>{reason}</li>}</For>
                        </ul>
                        <Text>
                          {tryAgainText()}
                          <Show when={staged()}>{(file) => <> Version {file().version} stays downloaded until then.</>}</Show>
                        </Text>
                      </View>
                    </Match>
                    <Match when={!st().pubkey.configured}>
                      <View state="cannot-verify" title="This copy of RetakeForge cannot be updated here">
                        <Text>
                          It cannot tell whether an update is genuine, so it will not download or install one. Get the official
                          version from <ReleasesPage />.
                        </Text>
                      </View>
                    </Match>
                    <Match when={found("update_available")}>
                      {(update) => (
                        <View
                          state="available"
                          title={`Version ${update().candidate_version} is available`}
                          actions={
                            <button
                              type="button"
                              disabled={busy()}
                              onClick={() => void act("download", () => port.stage())}
                              class={kind() === "linux-other" ? SECONDARY : PRIMARY}
                            >
                              {kind() === "linux-other" ? "Download the AppImage" : `Download version ${update().candidate_version}`}
                            </button>
                          }
                        >
                          <Show when={kind() === "linux-other"}>
                            <Text>
                              If you installed RetakeForge from a .rpm or .deb package, get the newer package from{" "}
                              <ReleasesPage /> and install it the same way as before. The button below downloads the AppImage
                              instead. That file is for technicians and does not replace your installed version.
                            </Text>
                          </Show>
                          <Text>
                            Downloading does not change your current version. RetakeForge checks that the file is genuine, and
                            nothing is installed until you choose to. The download can take several minutes on slow internet.
                          </Text>
                          <Show when={kind() === "replaces-itself"}>
                            <Text>After you install it, you close and reopen RetakeForge.</Text>
                          </Show>
                          <Show when={kind() === "windows"}>
                            <Text>After the download, you close RetakeForge and run the installer yourself.</Text>
                          </Show>
                          <Show when={kind() === "mac"}>
                            <Text>After the download, you close RetakeForge and replace the app yourself.</Text>
                          </Show>
                        </View>
                      )}
                    </Match>
                    <Match when={staged()?.sha256 === badFile() ? staged() : null}>
                      {(file) => (
                        <View
                          state="download-unusable"
                          title={`The download of version ${file().version} cannot be used`}
                          actions={
                            <button type="button" disabled={busy()} onClick={() => void removeDownload()} class={PRIMARY}>
                              Remove download
                            </button>
                          }
                        >
                          <Text>You are still using your current version. Remove this download, and then get the update again.</Text>
                        </View>
                      )}
                    </Match>
                    <Match when={staged() && handoff()}>
                      {(next) => (
                        <View state="handoff" title="Finish the update yourself" actions={<RemoveButton />}>
                          <Message text={next().message} />
                        </View>
                      )}
                    </Match>
                    <Match when={staged()}>
                      {(file) => (
                        <View
                          state="downloaded"
                          title={kind() === "replaces-itself" ? `Version ${file().version} is ready to install` : `Version ${file().version} is downloaded`}
                          actions={
                            <>
                              <button type="button" disabled={busy()} onClick={() => void act("install", () => port.applyStaged())} class={PRIMARY}>
                                {kind() === "replaces-itself" ? `Install version ${file().version}` : "Show the next steps"}
                              </button>
                              <RemoveButton />
                              <Show when={channel() !== "off"}>
                                <CheckButton />
                              </Show>
                            </>
                          }
                        >
                          <Text>
                            The file ({formatUpdateBytes(file().bytes)}) passed its safety check. You are still running your
                            current version.
                          </Text>
                          <Text>
                            {kind() === "replaces-itself"
                              ? "Installing replaces the RetakeForge file on this computer and keeps your current version next to it as a backup. You then close and reopen RetakeForge."
                              : kind() === "linux-other"
                                ? "The file is an AppImage, which does not replace a version installed from a .rpm or .deb package. The next steps explain how to update."
                                : "RetakeForge cannot install it for you on this computer. The next steps show where the file is and what to do with it."}
                          </Text>
                          <Show when={otherKind()}>
                            {(other) => (
                              <p class="text-sm text-text-primary">
                                This download is {channelName(other().has)}, but you have chosen {channelName(other().chosen)}{" "}
                                versions. You can still use it, or remove it.
                              </p>
                            )}
                          </Show>
                        </View>
                      )}
                    </Match>
                    <Match when={channel() === "off"}>
                      <View
                        state="off"
                        title="Updates are off"
                        actions={
                          <button type="button" disabled={busy()} onClick={() => void chooseChannel(versionChannel(current()))} class={PRIMARY}>
                            Turn on {channelName(versionChannel(current()))} updates
                          </button>
                        }
                      >
                        <Text>
                          RetakeForge does not look for new versions. The version you have is {channelName(versionChannel(current()))}, so turn on {channelName(versionChannel(current()))} updates to be offered newer ones like it.
                          Turning updates on does not download anything.
                        </Text>
                      </View>
                    </Match>
                    <Match when={found("up_to_date")}>
                      <View state="up-to-date" title="You are up to date" actions={<CheckButton />}>
                        <Text>
                          {source()} has no newer {channelName(channel())} version.
                        </Text>
                      </View>
                    </Match>
                    <Match when={found("nothing_on_channel")}>
                      {(none) => (
                        <View state="nothing-on-channel" title={`No ${channelName(none().channel)} version is available`} actions={<CheckButton />}>
                          <Text>
                            {source()} does not offer {channelName(none().channel)} versions at the moment. Choose another kind of
                            version below, or check again later.
                          </Text>
                        </View>
                      )}
                    </Match>
                    <Match when={found("refused_downgrade")}>
                      {(older) => (
                        <View state="older-refused" title="There is no newer version for you" actions={<CheckButton />}>
                          <Text>{olderText(older())}</Text>
                        </View>
                      )}
                    </Match>
                  </Switch>
                  <Show when={!staged() && !waiting() && st().staged}>
                    {(file) => (
                      <div class="flex flex-wrap items-center gap-2">
                        <Text>The downloaded file for version {file().version} is no longer needed.</Text>
                        <RemoveButton />
                      </div>
                    )}
                  </Show>
                </div>
              )}
            </Show>
          </Show>
        </div>
        <Show when={status()}>
          {(st) => (
            <>
              <fieldset class="flex flex-col gap-2" disabled={busy() && task() !== "channel"}>
                <legend class="mb-2 text-sm font-medium text-text-primary">Which versions do you want?</legend>
                <div class="divide-y divide-border rounded border border-border bg-surface-inset">
                  <For each={CHANNELS}>
                    {(ch) => (
                      <label class="flex cursor-pointer gap-3 px-3 py-2">
                        <input
                          type="radio"
                          name="update-channel"
                          class="mt-0.5 self-start accent-accent"
                          checked={(wanted() ?? channel()) === ch.id}
                          onChange={() => void chooseChannel(ch.id)}
                        />
                        <span>
                          <span class="block text-sm text-text-primary">{ch.label}</span>
                          <span class="block text-xs text-text-secondary">{ch.desc}</span>
                        </span>
                      </label>
                    )}
                  </For>
                </div>
                <p class="text-xs text-text-secondary">
                  Some of these may not have a version yet. Check now tells you if that is the case.
                </p>
              </fieldset>

              <details class="group rounded border border-border">
                <summary class="flex cursor-pointer list-none items-center gap-1.5 px-3 py-2 text-sm text-text-primary focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent [&::-webkit-details-marker]:hidden [&::marker]:hidden">
                  <ChevronRight class="h-3.5 w-3.5 shrink-0 transition-transform motion-reduce:transition-none group-open:rotate-90" />
                  <span>For technicians: other update sources and file details</span>
                </summary>
                <div class="flex flex-col gap-4 border-t border-border p-3">
                  <div class="flex flex-col gap-1.5">
                    <label class="text-sm font-medium text-text-primary" for="rf-update-mirror-url">
                      Get updates from another address
                    </label>
                    <div class="flex gap-2">
                      <input
                        id="rf-update-mirror-url"
                        type="url"
                        value={mirrorInput()}
                        onInput={(e) => setMirrorInput(e.currentTarget.value)}
                        placeholder="http://192.168.1.42:8092"
                        disabled={busy()}
                        class="min-w-0 flex-1 rounded border border-border bg-surface-inset px-2.5 py-1.5 font-mono text-xs text-text-primary placeholder:text-text-secondary"
                      />
                      <button type="button" disabled={busy()} onClick={() => void saveAddress()} class={SECONDARY}>
                        Save address
                      </button>
                    </div>
                    <p class="text-xs text-text-secondary">
                      Use this if your venue keeps its own copy of the updates (a mirror). Leave it empty to use GitHub. An
                      address that starts with http:// must be on your local network, on Tailscale or on this computer. Files
                      from any address must pass the same safety check.
                    </p>
                  </div>
                  <div class="flex flex-col items-start gap-1.5">
                    <p class="text-sm font-medium text-text-primary">Use an update from a folder or USB drive</p>
                    <button
                      type="button"
                      disabled={busy() || Boolean(installed()) || !st().interlock.safe || !st().pubkey.configured}
                      onClick={() => void chooseFolder()}
                      class={SECONDARY}
                    >
                      Choose folder
                    </button>
                    <Show when={!st().interlock.safe && !waiting()}>
                      <p class="text-xs text-text-primary">
                        This has to wait. {reasons().join(" ")} {tryAgainText()}
                      </p>
                      <TryAgainButton class={SECONDARY} />
                    </Show>
                    <p class="text-xs text-text-secondary">
                      RetakeForge checks the update and copies it to this computer. It does not install anything until you
                      choose to. This works without internet and while updates are off.
                    </p>
                  </div>
                  <dl class="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1 text-xs text-text-secondary">
                    <dt>System</dt>
                    <dd class="select-text font-mono text-text-primary">{st().targetPlatform}</dd>
                    <Show when={st().pubkey.keyId}>
                      <dt>Signing key built into this version</dt>
                      <dd class="select-text break-all font-mono text-text-primary">{st().pubkey.keyId}</dd>
                    </Show>
                    <Show when={found("update_available")}>
                      {(update) => (
                        <>
                          <dt>Available file</dt>
                          <dd class="select-text break-all font-mono text-text-primary">{update().artifact_filename}</dd>
                        </>
                      )}
                    </Show>
                    <Show when={st().staged}>
                      {(file) => (
                        <>
                          <dt>Downloaded file</dt>
                          <dd class="select-text break-all font-mono text-text-primary">{file().stagedPath}</dd>
                          <dt>SHA-256</dt>
                          <dd class="select-text break-all font-mono text-text-primary">{file().sha256}</dd>
                          <Show when={file().notes}>
                            <dt>Release note</dt>
                            <dd class="select-text break-words text-text-primary">{file().notes}</dd>
                          </Show>
                        </>
                      )}
                    </Show>
                  </dl>
                </div>
              </details>
            </>
          )}
        </Show>
      </div>
    </Show>
  );
}
