import { describe, expect, test } from "bun:test";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  generateDesktopEntries,
  renderReplayDesktopEntry,
  renderStudioDesktopEntry,
  REPLAY_DESKTOP_ID,
  sanitizeDesktopValue,
  STUDIO_DESKTOP_ID,
} from "./generate-desktop-entries.mjs";

const repoRoot = fileURLToPath(new URL("..", import.meta.url));

function withTempDir(run: (dir: string) => void) {
  const dir = mkdtempSync(join(tmpdir(), "rf-launcher-updater-"));
  try {
    run(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

describe("separate RetakeForge and Replay launchers", () => {
  test("generates distinct Linux .desktop entries for RetakeForge and Replay", () => {
    const execPath = "/opt/Retake Forge/scripts/launch-retakeforge.sh";
    const studio = renderStudioDesktopEntry({ execPath, includeRebuildAction: true });
    const replay = renderReplayDesktopEntry({ execPath, includeRebuildAction: false });

    expect(studio).toContain("\nName=RetakeForge\n");
    expect(studio).toContain(`Exec="${execPath}" --launcher studio`);
    expect(studio).toContain("[Desktop Action Rebuild]");
    expect(studio).not.toMatch(/[\u00b7\u2022\u2219\u2014]/);

    expect(replay).toContain("Name=RetakeForge Replay");
    expect(replay).toContain("GenericName=RF Replay");
    expect(replay).toContain(`Exec="${execPath}" --launcher replay`);
    expect(replay).not.toContain("[Desktop Action Rebuild]");
    expect(replay).not.toMatch(/[\u00b7\u2022\u2219\u2014]/);
  });

  test("rejects control characters in desktop entry fields and writes both files cleanly", () => {
    expect(() => sanitizeDesktopValue("RetakeForge\nExec=evil")).toThrow(/control character/i);
    expect(() => sanitizeDesktopValue("   ")).toThrow(/Empty/);

    withTempDir(dir => {
      const dry = generateDesktopEntries({
        outDir: dir,
        execPath: "/usr/bin/retakeforge",
        dryRun: true,
      });
      expect(dry.map(e => e.filename)).toEqual([
        "com.retakeforge.app.desktop",
        "com.retakeforge.replay.desktop",
      ]);
      expect(dry.map(e => e.name)).toEqual(["RetakeForge", "RetakeForge Replay"]);
      expect(existsSync(join(dir, STUDIO_DESKTOP_ID))).toBe(false);

      generateDesktopEntries({
        outDir: dir,
        execPath: "/usr/bin/retakeforge",
        dryRun: false,
      });
      expect(existsSync(join(dir, STUDIO_DESKTOP_ID))).toBe(true);
      expect(existsSync(join(dir, REPLAY_DESKTOP_ID))).toBe(true);
      expect(readFileSync(join(dir, REPLAY_DESKTOP_ID), "utf8")).toContain("--launcher replay");
    });
  });

  test("preserves Option C launcher boundary with zero cross-navigation and safe package scripts", () => {
    const pkg = JSON.parse(readFileSync(join(repoRoot, "package.json"), "utf8")) as {
      scripts: Record<string, string>;
    };
    expect(pkg.scripts["launch:studio"]).toBe("bash scripts/launch-retakeforge.sh --launcher studio");
    expect(pkg.scripts["launch:replay"]).toBe("bash scripts/launch-retakeforge.sh --launcher replay");
    expect(pkg.scripts["desktop:entries"]).toBe("node scripts/generate-desktop-entries.mjs");

    const appFrame = readFileSync(join(repoRoot, "src/components/AppFrame.tsx"), "utf8");
    const workspacePicker = readFileSync(join(repoRoot, "src/components/WorkspacePicker.tsx"), "utf8");
    expect(appFrame).not.toContain("DelayStage");
    expect(appFrame).not.toContain("Live Delay");
    expect(workspacePicker).not.toContain("DelayStage");
    expect(workspacePicker).not.toContain("Live Delay");
  });
});

describe("compile-time pinned updater pubkey contract", () => {
  test("enforces compile-time pinned pubkey with zero runtime env override in updater", () => {
    const updaterMod = readFileSync(join(repoRoot, "src-tauri/src/updater/mod.rs"), "utf8");
    const updaterVerify = readFileSync(join(repoRoot, "src-tauri/src/updater/verify.rs"), "utf8");
    const tsUpdater = readFileSync(join(repoRoot, "src/ipc/updater.ts"), "utf8");
    expect(updaterMod).toContain("pub const EMBEDDED_UPDATER_PUBKEY: &str =");
    expect(updaterMod).not.toContain("std::env::var");
    expect(updaterMod).not.toContain("option_env!");
    expect(updaterVerify).not.toContain("std::env::var");
    expect(updaterVerify).not.toContain("option_env!");
    expect(tsUpdater).not.toContain("import.meta.env");
    expect(tsUpdater).not.toContain("process.env");
  });
});
