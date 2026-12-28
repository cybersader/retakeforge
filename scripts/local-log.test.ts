import { expect, test } from "bun:test";
import { readFileSync, readdirSync } from "node:fs";
import { cameraMessage, invoke, pageEvent, watchPage } from "../src/logger";

test("page faults keep their code and line but cannot send private text or call arguments", async () => {
  const previous = Object.getOwnPropertyDescriptor(globalThis, "window");
  const secret = "Test Person /home/example/movie.mp4 cookie=12345 10.20.30.40";
  const calls: { message: string; line?: number }[] = [];
  const events = new EventTarget();
  const host = Object.assign(events, { __TAURI_INTERNALS__: {
    async invoke(command: string, args: { message: string }) {
      if (command !== "log_frontend") throw new Error(secret);
      calls.push(args);
      throw new Error("Logging unavailable");
    },
  } });
  try {
    Object.defineProperty(globalThis, "window", { value: host, configurable: true });
    watchPage();
    watchPage();
    for (let i = 0; i < 2; i++) {
      events.dispatchEvent(Object.assign(new Event("error"), { message: secret, lineno: 47 }));
      events.dispatchEvent(Object.assign(new Event("unhandledrejection"), { reason: secret }));
      await expect(invoke("capture_step", { name: secret })).rejects.toThrow(secret);
    }
    let displayed = "";
    cameraMessage(text => { displayed = text; }, {})(`The camera did not open. ${secret}`);
    expect(displayed).toContain(secret);
    // Two failed Undos in a row are two answers, and neither is swallowed as a repetition.
    const before = calls.length; pageEvent("undo_no_camera", true); pageEvent("undo_no_camera", true);
    expect(calls.splice(before).map(call => call.message)).toEqual(["undo_no_camera", "undo_no_camera"]);
    expect(calls.map(call => call.message)).toEqual(["page_error", "unhandled_rejection", "capture_step", "camera_open_failed"]);
    expect(calls[0].line).toBe(47);
    expect(JSON.stringify(calls)).not.toContain(secret);
  } finally {
    if (previous) Object.defineProperty(globalThis, "window", previous);
    else Reflect.deleteProperty(globalThis, "window");
  }
});


test("every page event and wrapped native command has a named code in Rust", () => {
  const read = (path: string) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");
  const allowed = new Set(read("src-tauri/src/commands.rs").match(/const CODES: &str = "([^"]+)"/)![1].split(/\s+/));
  const codes = new Set(["update_done", "toggle_pilot_fullscreen", "pilot_window_fullscreen"]);
  const collect = (text: string, pattern: RegExp, prefix = "") => {
    const matches = [...text.matchAll(pattern)];
    expect(matches.length).toBeGreaterThan(0);
    for (const match of matches) codes.add(prefix + match[1]);
  };
  const src = (path: string) => read(`src/${path}`);
  const page = readdirSync(new URL("../src/", import.meta.url), { recursive: true, encoding: "utf8" }).map(String)
    .filter(path => /\.tsx?$/.test(path)).map(src).filter(s => s.includes("/logger\"") || s.includes("function pageEvent("));
  const all = page.join("\n");
  const wrapped = page.filter(s => /(?:import\(|invoke \} from )"[./]+logger"/.test(s)).join("\n");
  collect(wrapped, /\binvoke(?:<[^\n(]+>)?\("(\w+)"/g);
  for (const [, argument] of all.matchAll(/pageEvent\(([^,\n)]+)/g)) {
    if (argument.includes('"') && !argument.includes('`')) collect(argument, /"(\w+)"/g);
  }
  const union = (path: string, type: string) => src(path).split(`type ${type} = `)[1].split(";")[0];
  collect(union("lib/delayStage.ts", "StageStatus") + union("components/delay/DelayStage.tsx", "SessionStatus"), /"(\w+)"/g, "playback_");
  collect(src("lib/startLog.ts").split("const presses = {")[1].split("}")[0].replace(/undo: \d+,/, ""), /(\w+):/g, "press_");
  for (const way of ["undo_from_", "undo_to_"]) collect(src("lib/startLog.ts").split("const screens = {")[1].split("}")[0].replace(way === "undo_to_" ? /, other: \d+/ : /$^/, ""), /(\w+):/g, way);
  collect(union("lib/startLog.ts", "LiveOff"), /"(\w+)"/g, "live_off_");
  collect(union("lib/wakeRestart.ts", "WakeProblem"), /"(\w+)"/g, "wake_");
  collect(src("ipc/updater.ts"), /kind: "(\w+)"/g, "update_");
  collect(src("lib/delaySave.ts").split("const saveText = {")[1].split("} as const")[0], /^  (\w+):/gm, "save_");
  collect(src("components/delay/CameraSetup.tsx").split("const rejection:")[1].split("};")[0], /^  (\w+):/gm, "camera_");
  collect(src("logger.ts").split("const prefixes:")[1].split("};")[0], /": "(\w+)"/g, "camera_");
  expect([...codes].filter(code => !allowed.has(code))).toEqual([]);
});
