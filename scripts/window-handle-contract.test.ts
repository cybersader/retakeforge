import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";

const read = (path: string) =>
  readFileSync(new URL(`../src-tauri/${path}`, import.meta.url), "utf8").replaceAll("\r\n", "\n");

// Copies of the window handle are made on many threads. With the published crate they share a counter
// that is not safe for that, and the app ends after a while. See vendor/tauri-runtime-wry/CHANGES.md.
test("the app is built with the corrected window handle", () => {
  expect(read("Cargo.toml")).toMatch(/\n\[patch\.crates-io\]\ntauri-runtime-wry = \{ path = "vendor\/tauri-runtime-wry" \}\n/);
  const locked = read("Cargo.lock").split("[[package]]").filter(entry => entry.includes('\nname = "tauri-runtime-wry"\n'));
  expect(locked).toHaveLength(1);
  if (locked[0].includes("source = ")) {
    throw new Error("Cargo uses the published tauri-runtime-wry. Keep the correction, or confirm that this version no longer needs it.");
  }
  expect(read("vendor/tauri-runtime-wry/src/lib.rs")).toMatch(/\n {2}main_thread: Arc<DispatcherMainThreadContext<T>>,\n/);
});
