import { describe, expect, test } from "bun:test";
import {
  browserStartSettings, openStartSettings, parseStartSettingsReply, startSettingValues, type SettingName, type StartSettingsPort,
} from "../src/ipc/startSettings";

/** The desktop side, as in start_settings.rs. */
function desktop(settings: Record<string, unknown> = {}, ok = true) {
  const native = { settings, ok, full: false, writes: [] as string[] };
  const port: StartSettingsPort = {
    read: async () => ({ settings: { ...native.settings }, ok: native.ok }),
    async set(name, value) {
      native.writes.push(`${name}=${value}`);
      native.settings[name] = value;
      return { settings: { ...native.settings }, ok: !native.full };
    },
  };
  return { native, port };
}
const names = Object.keys(startSettingValues) as SettingName[];
const quiet = () => new Promise(done => setTimeout(done, 5));

describe("the settings of Replay", () => {
  test("the page and the desktop side know the same names and values", async () => {
    const shared: unknown = await Bun.file(new URL("./fixtures/replay-settings.json", import.meta.url)).json();
    expect(startSettingValues as unknown).toEqual(shared);
  });

  test("every choice is there again after a restart", async () => {
    const { port } = desktop();
    const first = await openStartSettings(port);
    for (const name of names) {
      expect(first.get(name)).toBe(startSettingValues[name][0]);
      first.set(name, startSettingValues[name][1]);
      expect(first.get(name)).toBe(startSettingValues[name][1]);
    }
    await quiet();
    const second = await openStartSettings(port);
    expect(names.map(name => second.get(name))).toEqual(names.map(name => startSettingValues[name][1]));
    expect([second.unreadable(), ...names.map(second.notStored)]).toEqual([false, ...names.map(() => false)]);
  });

  test("Save on the TV stays limited whenever nobody can say what was chosen", async () => {
    const cases: [string, StartSettingsPort][] = [
      ["a damaged file", desktop({ adjustOnTv: "off" }, false).port],
      ["no answer", { ...desktop().port, read: () => new Promise(() => {}) }],
      ["an error", { ...desktop().port, read: async () => { throw new Error("gone"); } }],
      ["an unknown value", desktop({ adjustOnTv: "maybe" }).port],
    ];
    for (const [what, port] of cases) {
      const settings = await openStartSettings(port, 20);
      expect([what, settings.get("adjustOnTv"), settings.get("startView")]).toEqual([what, "off", "ring"]);
    }
    expect((await openStartSettings(desktop().port)).get("adjustOnTv")).toBe("on");
  });

  test("a choice that could not be stored counts and says so until it is stored", async () => {
    const { native, port } = desktop({}, false);
    native.full = true;
    const settings = await openStartSettings(port);
    expect(settings.unreadable()).toBe(true);
    settings.set("startView", "held_frame");
    await quiet();
    expect([settings.get("startView"), settings.notStored("startView"), settings.notStored("delaySeconds")]).toEqual(["held_frame", true, false]);
    native.full = false;
    settings.set("delaySeconds", "45");
    await quiet();
    expect([settings.notStored("startView"), settings.notStored("delaySeconds"), settings.unreadable()]).toEqual([false, false, false]);
  });

  test("a choice that never arrived is not reported as stored by a later one", async () => {
    const { port } = desktop();
    let gone = true;
    const settings = await openStartSettings({ ...port, set: (name, value) => {
      if (gone) { gone = false; throw new Error("gone"); }
      return port.set(name, value);
    } });
    settings.set("adjustOnTv", "off");
    settings.set("startView", "held_frame");
    await quiet();
    expect([settings.notStored("adjustOnTv"), settings.notStored("startView")]).toEqual([true, false]);
  });

  test("two quick choices are stored in their order", async () => {
    const { native, port } = desktop();
    let slow = 20;
    const settings = await openStartSettings({ ...port, async set(name, value) {
      const wait = slow; slow = 0;
      await new Promise(done => setTimeout(done, wait));
      return port.set(name, value);
    } });
    settings.set("startMode", "manual");
    settings.set("startMode", "early_play");
    await new Promise(done => setTimeout(done, 60));
    expect(native.writes).toEqual(["startMode=manual", "startMode=early_play"]);
  });

  test("the answer has exactly two parts, and a browser without storage uses the usual values", () => {
    expect(parseStartSettingsReply({ settings: {}, ok: true })).toEqual({ settings: {}, ok: true });
    for (const bad of [null, [], {}, { settings: {} }, { settings: [], ok: true }, { settings: {}, ok: 1 }, { settings: {}, ok: true, path: "x" }]) {
      expect(() => parseStartSettingsReply(bad)).toThrow();
    }
    const settings = browserStartSettings();
    expect(names.map(name => settings.get(name))).toEqual(names.map(name => startSettingValues[name][0]));
  });
});
