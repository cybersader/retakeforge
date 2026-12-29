import { describe, expect, test } from "bun:test";
import {
  browserStartSettings, delayFrom, openStartSettings, parseStartSettingsReply, rememberDelay, rememberVideo, startSettingValues, type SettingName, type StartSettingsPort,
} from "../src/ipc/startSettings";
import { createRoot } from "solid-js";
import { createHints, type Hints, type HintName } from "../src/lib/hint";
import { NativeStartSettings, usualChoices } from "./fixtures/start-settings-native";

const names = Object.keys(startSettingValues) as SettingName[];
const wait = (ms = 5) => new Promise(done => setTimeout(done, ms));
const show = (hints: Hints, name: HintName) => createRoot(dispose => ({ dispose, name: hints.during(() => name)() }));
const check = (hints: Hints, name: HintName) => { const slot = show(hints, name); slot.dispose(); return slot.name; };
const portOf = (native: NativeStartSettings): StartSettingsPort => ({
  read: async () => parseStartSettingsReply(native.read()),
  set: async (name, value) => parseStartSettingsReply(native.set(name, value)),
});
/** A new start of the app. */
const open = (native: NativeStartSettings) => { native.boot(); return openStartSettings(portOf(native)); };
/** Lets the test decide when an answer arrives. */
function gate() {
  let letGo!: () => void;
  const opened = new Promise<void>(done => { letGo = done; });
  return { opened, letGo };
}
const saved = (choices: Record<string, string>) => JSON.stringify({ version: 1, settings: { ...usualChoices(), ...choices } });

describe("the settings of Replay", () => {
  test("the page and the desktop side know the same names and values", async () => {
    const shared: unknown = await Bun.file(new URL("./fixtures/replay-settings.json", import.meta.url)).json();
    expect(startSettingValues as unknown).toEqual(shared);
  });

  test("every choice is there again after a restart", async () => {
    const native = new NativeStartSettings(), first = await open(native);
    expect(names.map(name => first.get(name))).toEqual(names.map(name => startSettingValues[name][0]));
    for (const name of names) first.set(name, startSettingValues[name][1]);
    await wait();
    const second = await open(native);
    expect(names.map(name => second.get(name))).toEqual(names.map(name => startSettingValues[name][1]));
    expect([second.unreadable(), ...names.map(second.notStored)]).toEqual([false, ...names.map(() => false)]);
  });

  test("learning two hints and asking to see them again survives closing Replay", async () => {
    const native = new NativeStartSettings('{"version":1,"settings":{"adjustOnTv":"off","delaySeconds":"7"}}');
    const first = createHints(await open(native));
    for (const name of ["play", "start", "gallery"] as const) {
      const slot = show(first, name);
      await wait(520); first.learned(name); first.learned(name); slot.dispose();
    }
    await wait();
    const second = createHints(await open(native));
    const places: HintName[] = ["play", "drag", "start", "end", "save", "buttons", "gallery"];
    expect(places.map(name => check(second, name))).toEqual([undefined, "drag", undefined, "end", "save", "buttons", undefined]);
    expect(native.writes.length).toBe(3);
    second.again(); await wait();
    const settings = await open(native), third = createHints(settings);
    expect(places.map(name => check(third, name))).toEqual(places);
    expect([settings.get("adjustOnTv"), settings.get("delaySeconds")]).toEqual(["off", "7"]);
    for (const bad of ["", "1", "111111111111x", "11111111111111", 1111111111111]) {
      expect(() => parseStartSettingsReply({ ...native.read(), chosen: { ...usualChoices(), learnedHints: bad } })).toThrow();
    }
  });

  test("an unseen, fleeting or covered hint cannot be retired by a press", async () => {
    const native = new NativeStartSettings(), hints = createHints(await open(native));
    hints.learned("start");
    const first = show(hints, "start");
    hints.learned("start"); await wait(300); first.dispose();
    await wait(250); hints.learned("start");
    expect(native.writes).toEqual([]);
    const second = show(hints, "start");
    expect(second.name).toBe("start");
    await wait(250); hints.learned("start"); second.dispose(); await wait();
    expect(check(createHints(await open(native)), "start")).toBeUndefined();
  });

  test("a failed hint write stays local and a damaged file is left alone", async () => {
    const native = new NativeStartSettings();
    native.full = true;
    const settings = await open(native), hints = createHints(settings);
    const picture = show(hints, "picture");
    await wait(520); hints.learned("picture"); picture.dispose(); await wait();
    expect(settings.get("learnedHints")).toBe("0010000000000");
    expect(names.filter(settings.notStored)).toEqual(["learnedHints"]);
    expect((await open(native)).get("learnedHints")).toBe("0000000000000");
    const broken = new NativeStartSettings("{"), safe = await open(broken);
    const local = createHints(safe), drag = show(local, "drag");
    await wait(520); drag.dispose(); local.learned("drag"); await wait();
    expect(check(local, "drag")).toBeUndefined();
    expect([safe.unreadable(), broken.file, broken.writes]).toEqual([true, "{", []]);
  });

  test("Save on the TV stays limited whenever nobody can say what was chosen", async () => {
    const answers = (reply: unknown): StartSettingsPort => ({ ...portOf(new NativeStartSettings()), read: async () => parseStartSettingsReply(reply) });
    const lifted = { revision: 0, chosen: usualChoices(), stored: usualChoices(), readable: false };
    const cases: [string, StartSettingsPort][] = [
      ["a damaged file", portOf(new NativeStartSettings("{"))],
      ["no answer", { ...portOf(new NativeStartSettings()), read: () => new Promise(() => {}) }],
      ["an error", { ...portOf(new NativeStartSettings()), read: async () => { throw new Error("gone"); } }],
      ["an unreadable file without values", answers({ settings: {}, ok: false })],
      ["an unreadable file, but lifted", answers(lifted)],
      ["a value that nobody knows", answers({ ...lifted, readable: true, chosen: { ...usualChoices(), adjustOnTv: "maybe" } })],
    ];
    for (const [what, port] of cases) {
      const settings = await openStartSettings(port, 20);
      expect([what, settings.get("adjustOnTv"), settings.get("liveCorner"), settings.unreadable()]).toEqual([what, "off", "hide_10s", true]);
    }
    expect((await open(new NativeStartSettings())).get("adjustOnTv")).toBe("on");
  });

  test("an answer that comes late is still used, but not for what the person chose meanwhile", async () => {
    const native = new NativeStartSettings(saved({ delaySeconds: "45", liveBeforeStart: "off" })), late = gate();
    native.boot();
    const reply = native.read();
    const settings = await openStartSettings({ ...portOf(native), read: async () => { await late.opened; return parseStartSettingsReply(reply); } }, 5);
    expect([settings.get("adjustOnTv"), settings.get("delaySeconds"), settings.unreadable()]).toEqual(["off", "none", true]);
    late.letGo(); await wait();
    expect([settings.get("adjustOnTv"), settings.get("delaySeconds"), settings.unreadable()]).toEqual(["on", "45", false]);

    // The same, but someone was faster than the answer.
    native.boot();
    const slow = gate(), next = await openStartSettings({ ...portOf(native), read: async () => { await slow.opened; return parseStartSettingsReply(reply); } }, 5);
    next.set("liveBeforeStart", "on"); await wait();
    slow.letGo(); await wait();
    expect(names.map(name => next.get(name))).toEqual(names.map(name => native.read().chosen[name] as never));
    expect([next.get("liveBeforeStart"), next.get("delaySeconds")]).toEqual(["on", "45"]);
  });

  test("a choice that was not saved says so exactly as long as that is true", async () => {
    const native = new NativeStartSettings(), settings = await open(native);
    const marked = () => names.filter(settings.notStored);
    native.full = true;
    settings.set("liveBeforeStart", "off"); await wait();
    settings.set("liveCorner", "stay_up"); await wait();
    expect(marked()).toEqual(["liveBeforeStart", "liveCorner"]);
    // Back to what the file has. Nothing is lost at the next start.
    settings.set("liveBeforeStart", "on"); await wait();
    expect(marked()).toEqual(["liveCorner"]);
    native.full = false;
    settings.set("delaySeconds", "45"); await wait();
    expect(marked()).toEqual([]);
    expect((await open(native)).get("liveCorner")).toBe("stay_up");
  });

  test("a quick second choice does not hide the first one, and nothing is said while a choice is on its way", async () => {
    const native = new NativeStartSettings(), first = gate(), second = gate(), gates = [first, second];
    native.full = true;
    const port = portOf(native), settings = await openStartSettings({ ...port, async set(name, value) {
      await gates.shift()!.opened;
      return port.set(name, value);
    } });
    settings.set("liveBeforeStart", "off");
    settings.set("liveCorner", "stay_up");
    expect(names.filter(settings.notStored)).toEqual([]);
    first.letGo(); await wait();
    expect(names.filter(settings.notStored)).toEqual(["liveBeforeStart"]);
    second.letGo(); await wait();
    expect(names.filter(settings.notStored)).toEqual(["liveBeforeStart", "liveCorner"]);
  });

  test("a choice without an answer stays, says so, and goes along with the next one", async () => {
    const native = new NativeStartSettings(), port = portOf(native);
    let gone = true;
    const settings = await openStartSettings({ ...port, async set(name, value) {
      if (gone) throw new Error("gone");
      return port.set(name, value);
    } });
    settings.set("adjustOnTv", "off"); await wait();
    expect([settings.get("adjustOnTv"), settings.notStored("adjustOnTv")]).toEqual(["off", true]);
    gone = false;
    settings.set("liveBeforeStart", "off"); await wait();
    expect(names.filter(settings.notStored)).toEqual([]);
    expect((await open(native)).get("adjustOnTv")).toBe("off");
  });

  test("the words about the unreadable file go away with the first choice, even if that cannot be saved", async () => {
    const native = new NativeStartSettings("{"), settings = await open(native);
    expect([settings.unreadable(), names.filter(settings.notStored)]).toEqual([true, []]);
    native.full = true;
    settings.set("liveBeforeStart", "off"); await wait();
    expect([settings.unreadable(), names.filter(settings.notStored)]).toEqual([false, ["liveBeforeStart"]]);
  });

  test("a screen that others see cannot lift the limit, and the page shows that", async () => {
    const native = new NativeStartSettings(saved({ adjustOnTv: "off" })), settings = await open(native);
    native.private = false;
    settings.set("adjustOnTv", "on"); await wait();
    expect([settings.get("adjustOnTv"), settings.notStored("adjustOnTv")]).toEqual(["off", false]);
  });

  test("the last of several quick choices is the one that is stored", async () => {
    const native = new NativeStartSettings(), port = portOf(native);
    let slow = 20;
    const settings = await openStartSettings({ ...port, async set(name, value) {
      const ms = slow; slow = 0;
      await wait(ms);
      return port.set(name, value);
    } });
    for (const value of ["stay_up", "hide_10s", "stay_up"] as const) settings.set("liveCorner", value);
    await wait(60);
    expect([native.read().stored.liveCorner, native.writes.at(-1), settings.notStored("liveCorner")]).toEqual(["stay_up", "liveCorner=stay_up", false]);
  });

  test("where the video came from is kept, but never replaces a file that nobody could read", async () => {
    const native = new NativeStartSettings(saved({ liveBeforeStart: "off" })), settings = await open(native);
    rememberVideo(settings, "auto"); await wait();
    expect(native.writes).toEqual([]); // Nothing new, so nothing is written.
    rememberVideo(settings, "obs"); rememberVideo(settings, "obs"); await wait();
    expect(native.writes).toEqual(["videoFrom=obs"]);
    const next = await open(native);
    expect([next.get("videoFrom"), next.get("liveBeforeStart")]).toEqual(["obs", "off"]);
    rememberVideo(next, "auto"); await wait();
    expect((await open(native)).get("videoFrom")).toBe("auto");
    // The person still has to hear about the damaged file.
    const damaged = new NativeStartSettings("{"), unsure = await open(damaged);
    expect(unsure.get("videoFrom")).toBe("auto");
    rememberVideo(unsure, "obs"); await wait();
    expect([damaged.writes, unsure.unreadable(), damaged.file]).toEqual([[], true, "{"]);
  });

  test("the length of the last delay is kept to the millisecond, and only if it is possible", async () => {
    const native = new NativeStartSettings(), settings = await open(native);
    expect(delayFrom(settings.get("delaySeconds"))).toBeUndefined();
    rememberDelay(settings, 7321); rememberDelay(settings, 7321); await wait();
    expect(native.writes).toEqual(["delaySeconds=7.321"]);
    expect(delayFrom((await open(native)).get("delaySeconds"))).toBe(7321);
    for (const ms of [3999, 45001, NaN]) rememberDelay(settings, ms);
    await wait();
    expect(native.writes.length).toBe(1);
    expect(["12", "45", "4", "3", "46", "7.", "x", "none"].map(delayFrom)).toEqual([12000, 45000, 4000, undefined, undefined, undefined, undefined, undefined]);
  });

  test("a full disk does not make another choice look lost", async () => {
    const native = new NativeStartSettings(saved({ delaySeconds: "45" })), settings = await open(native);
    native.full = true;
    rememberVideo(settings, "obs"); await wait();
    expect(names.filter(settings.notStored)).toEqual(["videoFrom"]);
    expect((await open(native)).get("delaySeconds")).toBe("45");
  });

  test("a file from before a setting was added keeps all its choices", async () => {
    const old: Record<string, string> = { ...usualChoices(), liveBeforeStart: "off", delaySeconds: "45" };
    delete old.videoFrom;
    const settings = await open(new NativeStartSettings(JSON.stringify({ version: 1, settings: old })));
    expect([settings.get("videoFrom"), settings.get("liveBeforeStart"), settings.get("delaySeconds"), settings.unreadable()]).toEqual(["auto", "off", "45", false]);
  });

  test("the answer is complete or it is no answer", () => {
    const good = new NativeStartSettings().read();
    expect(parseStartSettingsReply(good)).toEqual(good as never);
    const { adjustOnTv: _, ...some } = usualChoices();
    for (const bad of [null, [], {}, { settings: {}, ok: false }, { ...good, stored: some }, { ...good, chosen: { ...good.chosen, title: "A name" } },
      { ...good, revision: "1" }, { ...good, readable: 1 }, { ...good, readable: false }, { ...good, path: "x" }]) {
      expect(() => parseStartSettingsReply(bad)).toThrow();
    }
  });

  test("a browser without storage uses the usual values, and a fixture can fix one", () => {
    const settings = browserStartSettings({ liveCorner: "stay_up" });
    expect(names.map(name => settings.get(name))).toEqual(names.map(name => name === "liveCorner" ? "stay_up" : startSettingValues[name][0]));
    settings.set("delaySeconds", "45");
    expect(settings.get("delaySeconds")).toBe("45");
  });
});
