import { batch, createSignal } from "solid-js";
import { MAX_PLAY_MS, MIN_PLAY_MS } from "../types/delayLoop";
import { hasDelayHost } from "./delayLoop";

/** Every setting that Replay keeps, with its allowed values. The first one counts until a person chooses.
 * `start_settings.rs` has the same list. */
export const startSettingValues = {
  liveBeforeStart: ["on", "off"],
  liveCorner: ["hide_10s", "stay_up"],
  adjustOnTv: ["on", "off"],
  remoteButtons: ["as_now", "back_replays", "left_replays"],
  /** How late Live Delay was last, for "Same as before". Any other length that is possible fits too, in seconds. */
  delaySeconds: ["none", "12", "45"],
  /** Nobody sets this one. It says whether Live Delay last showed the video from OBS. */
  videoFrom: ["auto", "obs"],
  /** Thirteen yes/no answers in the order in hint.ts. Resetting all of them takes one write. */
  learnedHints: ["0000000000000", "1111111111111"],
  /** Opaque 64-hex camera IDs with experimental deinterlacing turned on (at most 16). */
  deinterlaceCameras: ["", "0000000000000000000000000000000000000000000000000000000000000001"],
} as const;
export type SettingName = keyof typeof startSettingValues;
export type SettingValue<N extends SettingName> = N extends "delaySeconds" | "learnedHints" | "deinterlaceCameras" ? string : typeof startSettingValues[N][number];
const HEX_CAMERA_ID = /^[0-9a-f]{64}$/;
export function isStoredCameraId(id: string): boolean {
  return HEX_CAMERA_ID.test(id);
}
export function deinterlaceCamerasOk(value: unknown): value is string {
  if (typeof value !== "string") return false;
  if (value === "") return true;
  const parts = value.split(",");
  return parts.length <= 16 && new Set(parts).size === parts.length && parts.every(isStoredCameraId);
}
export function parseDeinterlaceCameras(raw: string): string[] {
  return raw && deinterlaceCamerasOk(raw) ? raw.split(",") : [];
}
export function toggleDeinterlaceCamera(raw: string, deviceId: string, on: boolean): string {
  const list = parseDeinterlaceCameras(raw).filter(id => id !== deviceId);
  if (on && isStoredCameraId(deviceId)) list.push(deviceId);
  return list.slice(-16).join(",");
}
/** Milliseconds from a text such as "7" or "7.321". */
export function delayFrom(value: string): number | undefined {
  if (!/^\d{1,6}(\.\d{1,3})?$/.test(value)) return;
  const ms = Math.round(Number(value) * 1000);
  return ms >= MIN_PLAY_MS && ms <= MAX_PLAY_MS ? ms : undefined;
}
const allowed = (name: SettingName, value: unknown) => (startSettingValues[name] as readonly unknown[]).includes(value) ||
  (name === "learnedHints" && typeof value === "string" && /^[01]{13}$/.test(value)) ||
  (name === "deinterlaceCameras" && deinterlaceCamerasOk(value)) ||
  (name === "delaySeconds" && typeof value === "string" && delayFrom(value) !== undefined);

type Choices = { [N in SettingName]: SettingValue<N> };
const names = Object.keys(startSettingValues) as SettingName[];

/** A choice is saved exactly if it is the same in `chosen` and in `stored`, which is what the next start would use.
 * `revision` grows with every change, so an old answer that arrives late is recognized. */
export interface StartSettingsReply { revision: number; chosen: Choices; stored: Choices; readable: boolean }
export interface StartSettingsPort {
  read(): Promise<StartSettingsReply>;
  set(name: SettingName, value: string): Promise<StartSettingsReply>;
}
export interface StartSettings {
  get<N extends SettingName>(name: N): SettingValue<N>;
  set<N extends SettingName>(name: N, value: SettingValue<N>): void;
  /** What counts now is not what the next start would use, and no change of it is on its way. */
  notStored(name: SettingName): boolean;
  /** Something is stored that nobody can read, and the person has not chosen anything since. */
  unreadable(): boolean;
}

function choices(value: (name: SettingName) => unknown): Choices {
  return Object.fromEntries(names.map(name => [name, value(name)])) as Choices;
}
function complete(v: unknown): v is Choices {
  return typeof v === "object" && v !== null && Object.keys(v).length === names.length &&
    names.every(name => allowed(name, (v as Record<string, unknown>)[name]));
}
export function parseStartSettingsReply(v: unknown): StartSettingsReply {
  const r = v as StartSettingsReply | null;
  if (typeof r === "object" && r !== null && Object.keys(r).length === 4 && Number.isSafeInteger(r.revision) &&
    complete(r.chosen) && complete(r.stored) && typeof r.readable === "boolean" &&
    // Nobody can say that the limit was lifted if nobody could read it.
    (r.readable || r.stored.adjustOnTv === "off")) return r;
  throw new TypeError("Invalid start_settings_step reply");
}

async function step(request: { op: "read" } | { op: "set"; name: SettingName; value: string }) {
  if (!hasDelayHost()) throw new Error("The settings require the desktop app.");
  const { invoke } = await import("../logger");
  return parseStartSettingsReply(await invoke("start_settings_step", { request }));
}
export const startSettingsPortLive: StartSettingsPort = {
  read: () => step({ op: "read" }),
  set: (name, value) => step({ op: "set", name, value }),
};

/** The app. Its window forgets everything when it closes, so the desktop side keeps the choices.
 * It never waits longer than `patience`, because Replay has to start in any case. */
export async function openStartSettings(port: StartSettingsPort, patience = 2000): Promise<StartSettings> {
  // Someone may have limited what people can do on the TV. Until there is an answer, the limit counts.
  const safe = choices(name => name === "adjustOnTv" ? "off" : startSettingValues[name][0]);
  const [last, setLast] = createSignal<StartSettingsReply>({ revision: 0, chosen: safe, stored: safe, readable: false });
  /** Chosen here and not answered yet. Everything else is what the desktop side says. */
  const [open, setOpen] = createSignal<Partial<Record<SettingName, string>>>({});
  const [sending, setSending] = createSignal(false), [touched, setTouched] = createSignal(false);
  const used = (name: SettingName) => open()[name] ?? last().chosen[name];
  const take = (reply: StartSettingsReply) => { if (reply.revision >= last().revision) setLast(reply); };

  /** One after the other. A choice without an answer stays open and is sent again with the next one. */
  async function send() {
    if (sending()) return;
    setSending(true);
    const sent: Partial<Record<SettingName, string>> = {};
    for (;;) {
      const name = names.find(n => open()[n] !== undefined && open()[n] !== sent[n]);
      if (!name) break;
      const value = sent[name] = open()[name]!;
      const reply = await port.set(name, value).catch(() => undefined);
      if (reply) batch(() => {
        take(reply);
        if (open()[name] === value) setOpen(({ [name]: _, ...rest }) => rest);
      });
    }
    setSending(false);
  }

  let timer: ReturnType<typeof setTimeout> | undefined;
  await Promise.race([
    port.read().then(take, () => {}), // An answer that comes late still counts.
    new Promise<void>(done => { timer = setTimeout(() => done(), patience); }),
  ]);
  clearTimeout(timer);
  return {
    get: <N extends SettingName>(name: N) => used(name) as SettingValue<N>,
    set(name, value) {
      batch(() => { setTouched(true); setOpen(old => ({ ...old, [name]: value })); });
      void send();
    },
    notStored: name => used(name) !== last().stored[name] && !(sending() && open()[name] !== undefined),
    unreadable: () => !last().readable && !touched(),
  };
}

/** Live Delay shows video from there. A file that nobody can read stays as it is until a person chooses something. */
export function rememberVideo(settings: StartSettings, from: SettingValue<"videoFrom">) {
  if (!settings.unreadable() && settings.get("videoFrom") !== from) settings.set("videoFrom", from);
}

/** The next start can offer the same length again. */
export function rememberDelay(settings: StartSettings, ms: number) {
  const value = String(ms / 1000);
  if (!settings.unreadable() && delayFrom(value) !== undefined && settings.get("delaySeconds") !== value) settings.set("delaySeconds", value);
}

/** The simulator. The browser keeps the choices, except how late the picture is and those in `silent`. */
export function browserStartSettings(start: Partial<Choices> = {}, silent: readonly SettingName[] = []): StartSettings {
  const key = (name: SettingName) => `rf.delay.${name}`;
  const [used, setUsed] = createSignal(choices(name => {
    let value: unknown = start[name];
    if (!value && name !== "delaySeconds") try { value = localStorage.getItem(key(name)); } catch { /* Optional in sandboxed contexts. */ }
    return allowed(name, value) ? value : startSettingValues[name][0];
  }));
  return {
    get: name => used()[name],
    set(name, value) {
      setUsed(old => ({ ...old, [name]: value }));
      if (start[name] || name === "delaySeconds" || silent.includes(name)) return;
      try { localStorage.setItem(key(name), value); } catch { /* Optional in sandboxed contexts. */ }
    },
    notStored: () => false,
    unreadable: () => false,
  };
}
