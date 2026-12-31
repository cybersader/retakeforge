import { describe, expect, test } from "bun:test";
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = fileURLToPath(new URL("..", import.meta.url));
const launchersDir = join(repoRoot, "src-tauri", "resources", "launchers");
const forbiddenSeparators = /[\u00b7\u2022\u2219\u2014]/;

function parseDesktopEntry(filePath: string): Map<string, string> {
  const raw = readFileSync(filePath, "utf8");
  expect(raw, `${filePath} must avoid middle dots and em dashes`).not.toMatch(forbiddenSeparators);
  const lines = raw.split(/\r?\n/).filter(line => line.trim().length > 0 && !line.trim().startsWith("#"));
  expect(lines[0], `${filePath} must begin with [Desktop Entry]`).toBe("[Desktop Entry]");
  const fields = new Map<string, string>();
  for (const line of lines.slice(1)) {
    const eq = line.indexOf("=");
    expect(eq, `${filePath} has malformed line: ${line}`).toBeGreaterThan(0);
    const key = line.slice(0, eq).trim();
    const value = line.slice(eq + 1).trim();
    expect(fields.has(key), `${filePath} duplicates key ${key}`).toBe(false);
    fields.set(key, value);
  }
  return fields;
}

describe("Dual desktop launcher contract (RetakeForge and Replay)", () => {
  const studioDesktopPath = join(launchersDir, "com.retakeforge.studio.desktop");
  const replayDesktopPath = join(launchersDir, "com.retakeforge.replay.desktop");

  test("Linux .desktop templates exist, share one binary, and isolate Studio from Replay", () => {
    expect(existsSync(studioDesktopPath)).toBe(true);
    expect(existsSync(replayDesktopPath)).toBe(true);

    const studio = parseDesktopEntry(studioDesktopPath);
    const replay = parseDesktopEntry(replayDesktopPath);

    expect(studio.get("Type")).toBe("Application");
    expect(studio.get("Name")).toBe("RetakeForge");
    expect(studio.get("Exec")).toBe("retakeforge --launcher studio");
    expect(studio.get("TryExec")).toBe("retakeforge");
    expect(studio.get("Icon")).toBe("retakeforge");
    expect(studio.get("Terminal")).toBe("false");
    expect(studio.get("StartupWMClass")).toBe("RetakeForge");

    expect(replay.get("Type")).toBe("Application");
    expect(replay.get("Name")).toBe("RetakeForge Replay");
    expect(replay.get("Exec")).toBe("retakeforge --launcher replay");
    expect(replay.get("TryExec")).toBe("retakeforge");
    expect(replay.get("Icon")).toBe("retakeforge");
    expect(replay.get("Terminal")).toBe("false");
    expect(replay.get("StartupWMClass")).toBe("com.retakeforge.replay");

    expect(studio.get("Name")).not.toBe(replay.get("Name"));
    expect(studio.get("Exec")).not.toBe(replay.get("Exec"));
    expect(studio.get("StartupWMClass")).not.toBe(replay.get("StartupWMClass"));

    for (const file of [studioDesktopPath, replayDesktopPath]) {
      const content = readFileSync(file, "utf8").toLowerCase();
      expect(content, `${file} must remain sport-agnostic (P01)`).not.toMatch(/\b(dive|diving|pool|springboard)\b/);
    }
  });

  test("tauri.conf.json bundles launcher templates alongside the shared binary", () => {
    const conf = JSON.parse(readFileSync(join(repoRoot, "src-tauri", "tauri.conf.json"), "utf8"));
    expect(Array.isArray(conf?.bundle?.resources)).toBe(true);
    expect(conf.bundle.resources).toContain("resources/launchers/**/*");
    // Both Linux packages install the Replay menu entry next to the main one.
    for (const kind of ["deb", "rpm"]) {
      expect(conf.bundle.linux[kind].files).toEqual({
        "/usr/share/applications/com.retakeforge.replay.desktop": "resources/launchers/com.retakeforge.replay.desktop",
      });
    }
    // Each window sends the name of its own menu entry. Tauri names the main one after the product.
    const names = /fn desktop_entry[\s\S]*?Self::Studio => "([^"]+)",\s*Self::Replay => "([^"]+)"/
      .exec(readFileSync(join(repoRoot, "src-tauri", "src", "launcher.rs"), "utf8"));
    expect(names?.slice(1)).toEqual([conf.productName, "com.retakeforge.replay"]);

    // Windows NSIS hooks create, preserve on update, and uninstall the Replay shortcut.
    expect(conf?.bundle?.windows?.nsis?.installerHooks).toBe("windows/hooks.nsh");
    const hooksPath = join(repoRoot, "src-tauri", conf.bundle.windows.nsis.installerHooks);
    expect(existsSync(hooksPath)).toBe(true);
    const hooks = readFileSync(hooksPath, "utf8");
    expect(hooks).not.toMatch(forbiddenSeparators);
    expect(hooks.toLowerCase()).not.toMatch(/\b(dive|diving|pool|springboard)\b/);
    expect(hooks).toContain("!macro NSIS_HOOK_PREFINISHPAGE");
    expect(hooks).toContain("!macro NSIS_HOOK_POSTINSTALL");
    expect(hooks).toContain("!macro NSIS_HOOK_POSTUNINSTALL");
    expect(hooks).toContain('--launcher replay');
    expect(hooks).toContain('com.retakeforge.replay');
    expect(hooks).toContain("MUI_FINISHPAGE_RUN_NOTCHECKED");
  });

  test("Linux packages require the decoders Live Delay needs", () => {
    const conf = JSON.parse(readFileSync(join(repoRoot, "src-tauri", "tauri.conf.json"), "utf8"));
    // plugins-bad has the H.264 parser and gl the video output that WebKit uses. Playback stalls without them.
    for (const name of ["gstreamer1.0-libav", "gstreamer1.0-plugins-bad", "gstreamer1.0-gl"]) {
      expect(conf.bundle.linux.deb.depends).toContain(name);
    }
    expect(conf.bundle.linux.rpm.depends).toContain("gstreamer1-plugins-bad-free");
    expect(conf.bundle.linux.rpm.depends).toContain("gstreamer1-plugin-openh264");
    // Fedora also has noopenh264, a stub that satisfies the library but cannot decode. Name the real one.
    expect(conf.bundle.linux.rpm.depends).toContain("openh264");
  });

  test("creator title and launch messages use RetakeForge", () => {
    const index = readFileSync(join(repoRoot, "src/index.tsx"), "utf8");
    const launchScript = readFileSync(join(repoRoot, "scripts/launch-retakeforge.sh"), "utf8");
    const mirror = readFileSync(join(repoRoot, "scripts/alpha-mirror.mjs"), "utf8");
    expect(index).toContain('document.title = "RetakeForge";');
    expect(launchScript).toContain('studio) app_display_name="RetakeForge" ;;');
    expect(launchScript).toContain('replay) app_display_name="RetakeForge Replay" ;;');
    expect(mirror).toContain("Static offline mirror for RetakeForge and RetakeForge Replay.");
  });

  test("Rust launcher wiring keeps separate single-instance locks and Room TV fences intact", () => {
    const launcherRs = readFileSync(join(repoRoot, "src-tauri", "src", "launcher.rs"), "utf8");
    const mainRs = readFileSync(join(repoRoot, "src-tauri", "src", "main.rs"), "utf8");

    expect(launcherRs).toContain('pub const STUDIO_TITLE: &str = "RetakeForge";');
    expect(launcherRs).toContain('pub const REPLAY_TITLE: &str = "RetakeForge Replay";');
    expect(launcherRs).toContain('pub const STUDIO_LOCK_ID: &str = "com.retakeforge.studio";');
    expect(launcherRs).toContain('pub const REPLAY_LOCK_ID: &str = "com.retakeforge.replay";');
    expect(launcherRs).toContain('pub const LEGACY_REPLAY_ENV: &str = "RETAKEFORGE_DVR_PILOT";');

    expect(mainRs).toContain("mod launcher;");
    expect(mainRs).toContain("launcher::resolve_from_env()");
    expect(mainRs).toContain("launcher::configure_tauri_config(context.config_mut(), launcher::LauncherProfile::Replay)");
    expect(mainRs).toContain("launcher::single_instance_plugin(");
    expect(mainRs).toContain("delay::should_start_fullscreen()");
    expect(mainRs).toContain(".incognito(true)");
    expect(mainRs).toContain("delay::playhead::trusted_document(url)");
  });

  test("Creator Studio chrome has no in-app cross-navigation to Replay or Live Delay", () => {
    for (const relPath of ["src/components/WorkspacePicker.tsx", "src/components/AppFrame.tsx"]) {
      const content = readFileSync(join(repoRoot, relPath), "utf8");
      expect(content, `${relPath} must not add a Live Delay or Replay cross-navigation entry`).not.toMatch(
        /\b(RetakeForge Replay|Live Delay|DelayStage|--launcher replay)\b/,
      );
    }
  });
});
