import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { compareVersions, formatUpdateBytes, hasTauriUpdaterHost, installKind, versionChannel } from "../src/ipc/updater";

describe("updater IPC helpers and pubkey parity", () => {
  test("formatUpdateBytes uses the units people see for downloads", () => {
    expect(formatUpdateBytes(512)).toBe("512 bytes");
    expect(formatUpdateBytes(2048)).toBe("2 KB");
    expect(formatUpdateBytes(97_000_000)).toBe("97 MB");
  });

  test("compareVersions orders versions like the Rust updater", () => {
    const ordered = ["0.1.0-alpha.2", "0.1.0-alpha.12", "0.1.0-beta.1", "0.1.0", "0.1.1-alpha.1", "0.10.0"];
    for (let i = 1; i < ordered.length; i++) {
      expect(compareVersions(ordered[i - 1]!, ordered[i]!)).toBe(-1);
      expect(compareVersions(ordered[i]!, ordered[i - 1]!)).toBe(1);
    }
    expect(compareVersions("0.1.0-alpha.12", "0.1.0-alpha.12")).toBe(0);
    expect(compareVersions("v0.1.0-alpha.12", "0.1.0-alpha.12")).toBe(0);
    expect(ordered.map(versionChannel)).toEqual(["alpha", "alpha", "beta", "stable", "alpha", "stable"]);
  });

  test("only an AppImage is described as replacing itself", () => {
    expect(installKind({ targetPlatform: "linux-x86_64", installsInPlace: true })).toBe("replaces-itself");
    expect(installKind({ targetPlatform: "linux-x86_64", installsInPlace: false })).toBe("linux-other");
    expect(installKind({ targetPlatform: "windows-x86_64", installsInPlace: false })).toBe("windows");
    expect(installKind({ targetPlatform: "darwin-aarch64", installsInPlace: false })).toBe("mac");
  });

  test("the update window and the messages from Rust avoid updater jargon", () => {
    const read = (path: string) => readFileSync(fileURLToPath(new URL(path, import.meta.url)), "utf8");
    const errors = [...read("../src-tauri/src/updater/mod.rs").matchAll(/#\[error\(\s*"([^"]*)"/g)].map((m) => m[1]!);
    const labels = [...read("../src-tauri/src/updater/interlock.rs").matchAll(/Self::\w+ => (?:\{\s*)?"([^"]*)"/g)].map((m) => m[1]!);
    expect(errors.length).toBeGreaterThan(15);
    expect(labels).toHaveLength(7);
    // Only the first line is for everyone. The technical detail follows on its own line.
    const plain = [...errors.map((text) => text.split("\\n")[0]!), ...labels];
    for (const text of plain) {
      expect(text).not.toMatch(/\b(stag(ed|ing)|manifest|minisign|checksum|payload|artifact|downgrade|RTMP|I\/O)\b/i);
    }
    const sheet = read("../src/components/settings/UpdateSettings.tsx");
    expect(sheet).not.toMatch(/Practice idle|Minisign|compile-time|channel manifest|Apply verified|Discard staged/i);
  });

  test("disclosure summaries replace the font triangle with an SVG chevron that respects reduced motion", () => {
    const read = (path: string) => readFileSync(fileURLToPath(new URL(path, import.meta.url)), "utf8");
    for (const file of [
      "../src/components/settings/UpdateSettings.tsx",
      "../src/components/shared/IssueCaptureSheet.tsx",
    ]) {
      const source = read(file);
      expect(source).toContain("ChevronRight");
      expect(source).toContain("list-none");
      expect(source).toContain("[&::-webkit-details-marker]:hidden");
      expect(source).toContain("group-open:rotate-90");
      expect(source).toContain("motion-reduce:transition-none");
    }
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
