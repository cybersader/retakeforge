import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";

const read = (path: string) =>
  readFileSync(new URL(`../src-tauri/${path}`, import.meta.url), "utf8").replaceAll("\r\n", "\n");

// Copies of the window handle are made on many threads. Before tauri-runtime-wry 2.13.0 each copy also
// copied tao's window target, which has a counter that is not safe for that, and the app ended after a
// while with a memory error. From 2.13.0 on, a copy only holds a thread-safe weak reference to it.
function windowHandleProblem(lock: string): string | null {
  const locked = lock.split("[[package]]").filter(entry => entry.includes('\nname = "tauri-runtime-wry"\n'));
  if (locked.length !== 1) return `Expected one tauri-runtime-wry, found ${locked.length}.`;
  if (!locked[0].includes('\nsource = "registry+https://github.com/rust-lang/crates.io-index"\n')) {
    return "tauri-runtime-wry does not come from crates.io.";
  }
  const version = /\nversion = "([^"]+)"\n/.exec(locked[0])?.[1] ?? "";
  const [, major, minor] = /^(\d+)\.(\d+)\.\d+$/.exec(version) ?? [];
  if (major === "2" && Number(minor) >= 13) {
    // Cargo only lists this optional crate when the feature is on, wherever it was turned on.
    return /\n "tracing[ "]/.test(locked[0])
      ? "Tauri's \"tracing\" feature is on. It puts a counter that threads cannot share back into the window handle."
      : null;
  }
  return `tauri-runtime-wry ${version} can end the app with a memory error, or was never checked for it. ` +
    "Check that Context::main_thread does not own an EventLoopWindowTarget, then change this test.";
}

const entry = (version: string, source = '\nsource = "registry+https://github.com/rust-lang/crates.io-index"') =>
  `[[package]]\nname = "tauri-runtime-wry"\nversion = "${version}"${source}\nchecksum = "0"\n`;

test("the app is built with a window handle that threads can share", () => {
  expect(windowHandleProblem(read("Cargo.lock"))).toBeNull();
  expect(read("Cargo.toml")).not.toContain("[patch.");
});

test("versions with the unsafe counter are refused", () => {
  for (const version of ["2.10.0", "2.11.4", "2.12.5", "3.0.0-alpha.0", "3.0.0"]) {
    expect(windowHandleProblem(entry(version))).toContain(version);
  }
  for (const version of ["2.13.0", "2.14.0"]) expect(windowHandleProblem(entry(version))).toBeNull();
  expect(windowHandleProblem(entry("2.14.0", ""))).toContain("crates.io");
  expect(windowHandleProblem(entry("2.14.0") + 'dependencies = [\n "tao",\n "tracing",\n "url",\n]\n')).toContain("tracing");
  expect(windowHandleProblem(entry("2.10.0") + entry("2.14.0"))).toContain("found 2");
});

// Tauri's "dbus" feature asks the desktop portal on the main thread and waits up to 5 seconds for an answer.
test("no hanging desktop portal can hold up the window", () => {
  expect(read("Cargo.lock")).not.toContain('\nname = "libdbus-sys"\n');
});
