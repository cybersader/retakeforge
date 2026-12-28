import { createSignal } from "solid-js";
import { hasDelayHost } from "./delayLoop";

/** Every setting that Replay keeps, with its allowed values. The first one counts until a person chooses.
 * `start_settings.rs` has the same list. */
export const startSettingValues = {
  startView: ["ring", "held_frame"],
  startMode: ["auto", "manual", "early_play"],
  liveCorner: ["hide_10s", "stay_up", "buffering_only"],
  previewBeforeStart: ["off", "desk"],
  adjustOnTv: ["on", "off"],
  delaySeconds: ["12", "45"],
} as const;
export type SettingName = keyof typeof startSettingValues;
export type SettingValue<N extends SettingName> = typeof startSettingValues[N][number];

/** `ok` is false if the file could not be read, or if this change could not be stored. */
export interface StartSettingsReply { settings: Record<string, unknown>; ok: boolean }
export interface StartSettingsPort {
  read(): Promise<StartSettingsReply>;
  set(name: SettingName, value: string): Promise<StartSettingsReply>;
}
export interface StartSettings {
  get<N extends SettingName>(name: N): SettingValue<N>;
  set<N extends SettingName>(name: N, value: SettingValue<N>): void;
  /** The newest choice counts, but only until Replay closes. */
  notStored(name: SettingName): boolean;
  /** Something is stored that nobody can read. */
  unreadable(): boolean;
}

function known<N extends SettingName>(name: N, value: unknown): SettingValue<N> | undefined {
  return (startSettingValues[name] as readonly SettingValue<N>[]).find(v => v === value);
}

export function parseStartSettingsReply(v: unknown): StartSettingsReply {
  const r = v as StartSettingsReply | null;
  if (typeof r === "object" && r !== null && Object.keys(r).length === 2 && typeof r.ok === "boolean" &&
    typeof r.settings === "object" && r.settings !== null && !Array.isArray(r.settings)) return r;
  throw new TypeError("Invalid start_settings_step reply");
}

async function step(request: { op: "read" } | { op: "set"; name: SettingName; value: string }) {
  if (!hasDelayHost()) throw new Error("The settings require the desktop app.");
  const { invoke } = await import("@tauri-apps/api/core");
  return parseStartSettingsReply(await invoke("start_settings_step", { request }));
}
export const startSettingsPortLive: StartSettingsPort = {
  read: () => step({ op: "read" }),
  set: (name, value) => step({ op: "set", name, value }),
};

/** The app. Its window forgets everything when it closes, so the desktop side keeps the choices.
 * It never waits longer than `patience`, because Replay has to start in any case. */
export async function openStartSettings(port: StartSettingsPort, patience = 2000): Promise<StartSettings> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = new Promise<undefined>(done => { timer = setTimeout(() => done(undefined), patience); });
  const before = await Promise.race([port.read().catch(() => undefined), late]);
  clearTimeout(timer);
  const chosen: Partial<Record<SettingName, string>> = {};
  for (const name of Object.keys(startSettingValues) as SettingName[]) chosen[name] = known(name, before?.settings[name]);
  // Someone may have limited what people can do on the TV. Without a clear answer, the limit stays.
  if (!chosen.adjustOnTv && (!before || before.settings.adjustOnTv !== undefined)) chosen.adjustOnTv = "off";
  const [unreadable, setUnreadable] = createSignal(!before?.ok);
  const [failed, setFailed] = createSignal<readonly SettingName[]>([]);
  // One after the other, so the newest choice is also the one that is stored last.
  let line: Promise<unknown> = Promise.resolve();
  return {
    get: name => known(name, chosen[name]) ?? startSettingValues[name][0],
    set(name, value) {
      chosen[name] = value;
      line = line.then(() => port.set(name, value)).catch(() => undefined).then(reply => {
        if (!reply?.ok) return void setFailed(old => [...old.filter(n => n !== name), name]);
        setUnreadable(false);
        // The file holds everything, so an earlier choice can be stored now as well.
        setFailed(old => old.filter(n => n !== name && reply.settings[n] !== chosen[n]));
      });
    },
    notStored: name => failed().includes(name),
    unreadable,
  };
}

/** The simulator. The browser keeps the choices. */
export function browserStartSettings(): StartSettings {
  const key = (name: SettingName) => `rf.delay.${name}`;
  return {
    get(name) {
      let value: unknown;
      try { value = localStorage.getItem(key(name)); } catch { /* Optional in sandboxed contexts. */ }
      return known(name, value) ?? startSettingValues[name][0];
    },
    set(name, value) {
      try { localStorage.setItem(key(name), value); } catch { /* Optional in sandboxed contexts. */ }
    },
    notStored: () => false,
    unreadable: () => false,
  };
}
