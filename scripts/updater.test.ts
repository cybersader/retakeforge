import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { formatUpdateBytes, hasTauriUpdaterHost } from "../src/ipc/updater";

describe("updater IPC helpers and pubkey parity", () => {
  test("formatUpdateBytes formats B, KiB, and MiB cleanly", () => {
    expect(formatUpdateBytes(512)).toBe("512 B");
    expect(formatUpdateBytes(2048)).toBe("2.0 KiB");
    expect(formatUpdateBytes(38 * 1024 * 1024)).toBe("38.0 MiB");
  });

  test("hasTauriUpdaterHost is false in plain test runtime", () => {
    expect(hasTauriUpdaterHost()).toBe(false);
  });

  test("tauri.conf.json plugins.updater.pubkey matches updater/mod.rs EMBEDDED_UPDATER_PUBKEY", () => {
    const conf = JSON.parse(
      readFileSync(fileURLToPath(new URL("../src-tauri/tauri.conf.json", import.meta.url)), "utf8"),
    );
    const modRs = readFileSync(
      fileURLToPath(new URL("../src-tauri/src/updater/mod.rs", import.meta.url)),
      "utf8",
    );
    const pubkey = conf?.plugins?.updater?.pubkey;
    expect(typeof pubkey).toBe("string");
    expect(pubkey.length).toBeGreaterThan(20);
    expect(modRs).toContain(`pub const EMBEDDED_UPDATER_PUBKEY: &str = "${pubkey}";`);
  });
});
