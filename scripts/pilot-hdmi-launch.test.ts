import { afterAll, expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { once } from "node:events";
import { createServer } from "node:net";
import { mkdtempSync, readFileSync, readdirSync, rmdirSync, unlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const dotSeparators = /[\u{b7}\u{2022}\u{2219}]/u;
const launcher = join(import.meta.dir, "pilot-hdmi-launch.sh");
const home = mkdtempSync(join(tmpdir(), "rf-hdmi-check-"));
const creator = join(home, "project.json");
const binary = join(home, "desktop stub");
const ss = join(home, "ss");
writeFileSync(creator, "untouched");
writeFileSync(binary, '#!/bin/sh\nprintf launched > "$CREATOR"\nexit 99\n', { mode: 0o700 });
writeFileSync(ss, `#!/bin/sh
case "$PORT_STATE" in
  busy) printf 'LISTEN 0 128 127.0.0.1:1935 0.0.0.0:*\\n' ;;
  unknown) exit 1 ;;
esac
`, { mode: 0o700 });
const files = readdirSync(home);

afterAll(() => {
  for (const file of [creator, binary, ss]) unlinkSync(file);
  rmdirSync(home);
});

function check(args: string[], status: number, port = "free") {
  const result = spawnSync("bash", [launcher, "--binary", "./desktop stub", ...args], {
    cwd: home,
    encoding: "utf8",
    env: {
      PATH: `${home}:${process.env.PATH}`, HOME: home, TMPDIR: home, XDG_DATA_HOME: home,
      XDG_CONFIG_HOME: home, XDG_CACHE_HOME: home, XDG_STATE_HOME: home, CREATOR: creator, PORT_STATE: port,
    },
  });
  const output = result.stdout + result.stderr;
  expect(readFileSync(creator, "utf8")).toBe("untouched");
  expect(readdirSync(home)).toEqual(files);
  expect(output).not.toMatch(dotSeparators);
  expect(result.status, output).toBe(status);
  return output;
}

test("HDMI pilot help is non-launching and the script has no dot separators", () => {
  expect(readFileSync(launcher, "utf8")).not.toMatch(dotSeparators);
  const help = check(["--help"], 0);
  for (const flag of ["--check-only", "--binary", "--delay 12|45"]) expect(help).toContain(flag);
});

test("read-only preflight describes OBS and the manual Stage selection", () => {
  const output = check(["--check-only"], 0);
  for (const hint of ["12 seconds late", "Start the delay", "rtmp://127.0.0.1:1935/live", "key retake", "1080p30 CFR",
    "zerolatency", "30 frames", "0 B-frames", "AAC-LC 48 kHz stereo 160 kbps", "HDMI", "ffmpeg", "ffprobe"]) {
    expect(output).toContain(hint);
  }
  expect(check(["--delay", "45", "--check-only"], 0)).toContain("45 seconds late");
});

test("preflight refuses busy or uncheckable RTMP ports and missing builds", () => {
  expect(check(["--check-only"], 1, "busy")).toContain("port 1935 is busy");
  expect(check(["--check-only"], 1, "unknown")).toContain("Cannot check TCP port 1935");
  expect(check(["--check-only", "--binary", "missing"], 1)).toContain(
    "bun run tauri:build:app",
  );
});

test("invalid or missing arguments exit 2 rather than falling through to launch", () => {
  for (const args of [["--delay"], ["--delay", "13"], ["--binary"], ["--binary", "--check-only"], ["--unknown"]]) {
    expect(check(args, 2)).toContain("See --help");
  }
});

test("source defaults to OBS and accepts only documented modes", () => {
  expect(check(["--help"], 0)).toContain("--source obs|direct");
  for (const args of [["--source"], ["--source", "foo"], ["--source", "--check-only"]]) {
    expect(check(args, 2)).toContain("See --help");
  }
  for (const port of ["free", "busy", "unknown"]) {
    const status = port === "free" ? 0 : 1;
    expect(check(["--source", "obs", "--check-only"], status, port)).toBe(check(["--check-only"], status, port));
  }
});

const bash = Bun.which("bash")!;
const ffmpeg = join(home, "ffmpeg");

// Only our stubs are on PATH, regardless of what is installed on the test host.
function preflight(source: string, port: string, status: number, extra: string[] = []) {
  const result = spawnSync(bash, [launcher, "--binary", binary, "--source", source, "--check-only", ...extra], {
    cwd: home, encoding: "utf8",
    env: { PATH: home, PORT_STATE: port, HOME: home, TMPDIR: home, CREATOR: creator },
  });
  const output = result.stdout + result.stderr;
  expect(result.status, output).toBe(status);
  expect(output).not.toMatch(dotSeparators);
  expect(readFileSync(creator, "utf8")).toBe("untouched");
  return output;
}

test("Direct Camera checks need neither OBS nor a free or verifiable backup port", () => {
  writeFileSync(ffmpeg, "#!/bin/sh\nexit 99\n", { mode: 0o700 });
  try {
    const output = preflight("direct", "busy", 0);
    for (const hint of ["Direct Camera", "start screen on the TV", "USB webcam", "HDMI capture card", "video from OBS",
      "name of the camera", "Test the camera", "Start the delay", "12 seconds late", "Look-Back", "-10s", "0.25x", "0.5x", "Frames", "Live",
      "Advisory: TCP port 1935 is busy", "/dev/dri/renderD128", "No app started"]) {
      expect(output).toContain(hint);
    }
    expect(output).toMatch(/Video node \/dev\/video\d+:|Plug in a USB camera or use the video from OBS/);
    expect(output).not.toContain("OBS Program:");
    const longer = preflight("direct", "unknown", 0, ["--delay", "45"]);
    expect(longer).toContain("Advisory: Cannot check TCP port 1935");
    expect(longer).toContain("45 seconds late");
    expect(preflight("direct", "free", 1, ["--binary", "missing"])).toContain("No executable desktop build");
  } finally {
    unlinkSync(ffmpeg);
  }
  expect(readdirSync(home)).toEqual(files);
});

test("missing ffmpeg blocks only Direct Camera", () => {
  const output = preflight("direct", "free", 1);
  expect(output).toContain("Error: ffmpeg not found on PATH");
  expect(output).not.toContain("Launcher checks passed");
  expect(preflight("obs", "free", 0)).toContain("Advisory: ffmpeg not found on PATH");
});

test.each([
  ["", "", `${home}/.local/share/retakeforge/dvr-library`],
  ["../clips", "", `${home}/.local/share/retakeforge/dvr-library`],
  ["rel/data", "", `${home}/.local/share/retakeforge/dvr-library`],
  [`${home}/data/../clips`, "", `${home}/.local/share/retakeforge/dvr-library`],
  [`${home}/data/..`, "", `${home}/.local/share/retakeforge/dvr-library`],
  [`${home}/data..`, "", `${home}/data../retakeforge/dvr-library`],
  [`${home}/user data`, "", `${home}/user data/retakeforge/dvr-library`],
  [`${home}/user data`, `${home}/saved clips`, `${home}/saved clips`],
  ["", "relative clips", `${home}/relative clips`],
])("Direct Camera keeps its clip library outside the disposable profile (data=%s, override=%s)", (data, override, expected) => {
  const stub = join(home, "inspect launch");
  writeFileSync(stub, `#!/bin/sh
printf 'pilot=%s source=%s port=%s\\n' "$RETAKEFORGE_DVR_PILOT" "$RETAKEFORGE_DVR_SOURCE" "$RETAKEFORGE_RTMP_PORT"
printf 'runtime=%s\\n' "$XDG_RUNTIME_DIR"
printf 'library=%s\\n' "$RETAKEFORGE_DVR_LIBRARY_DIR"
printf 'exports=%s\\n' "$RETAKEFORGE_DVR_EXPORT_DIR"
case "$RETAKEFORGE_DVR_EXPORT_DIR" in "$HOME"|"$HOME"/*) exit 91 ;; esac
case "$RETAKEFORGE_DVR_LIBRARY_DIR" in "$HOME"|"$HOME"/*) exit 90 ;; esac
[ "$PWD" = "$HOME" ] && [ "$TMPDIR" = "$HOME" ] && [ "$RETAKEFORGE_DISPOSABLE_PROFILE" = "$HOME" ] && [ "$XDG_CONFIG_HOME" = "$HOME/config" ] &&
[ "$XDG_DATA_HOME" = "$HOME/data" ] && [ "$XDG_CACHE_HOME" = "$HOME/cache" ] && [ "$XDG_STATE_HOME" = "$HOME/state" ]
`, { mode: 0o700 });
  writeFileSync(ffmpeg, "#!/bin/sh\nexit 99\n", { mode: 0o700 });
  try {
    const args = [launcher, "--binary", stub, "--source", "direct"];
    const env = { ...process.env, PATH: `${home}:${process.env.PATH}`, HOME: home, TMPDIR: home, PORT_STATE: "busy",
      XDG_DATA_HOME: data, RETAKEFORGE_DVR_LIBRARY_DIR: override,
      RETAKEFORGE_DVR_EXPORT_DIR: override ? `${home}/export copies` : "" };
    const before = readdirSync(home);
    const pre = spawnSync(bash, [...args, "--check-only"], { cwd: home, encoding: "utf8", env });
    expect(pre.status).toBe(0);
    expect(pre.stdout).toContain(`Persistent clip library: ${expected}\n`);
    expect(pre.stdout).not.toContain("Disposable profile (left in place)");
    expect(readdirSync(home)).toEqual(before);
    const result = spawnSync(bash, args, { cwd: home, encoding: "utf8", env });
    const output = result.stdout + result.stderr;
    expect(output).toContain(`Persistent clip library: ${expected}\n`);
    if (process.getuid?.() === 0) {
      expect(result.status).toBe(1);
      expect(output).toContain("not root");
      expect(output).not.toContain("pilot=1");
    } else {
      expect(result.status, output).toBe(0);
      expect(output).toContain("pilot=1 source=direct port=1935");
      expect(output).toContain(`library=${expected}\n`);
      const exports = override ? `${home}/export copies` : expected.replace(/dvr-library$/, "exports");
      expect(output).toContain(`exports=${exports}\n`);
      expect(output).toContain(`runtime=${process.env.XDG_RUNTIME_DIR ?? ""}\n`);
      expect(output).toContain(`Disposable profile (left in place): ${home}/retakeforge-hdmi-pilot.`);
    }
    expect(readFileSync(creator, "utf8")).toBe("untouched");
  } finally {
    unlinkSync(stub);
    unlinkSync(ffmpeg);
    for (const entry of readdirSync(home)) {
      if (entry.startsWith("retakeforge-hdmi-pilot.")) rmdirSync(join(home, entry));
    }
  }
});

test.skipIf(process.getuid?.() === 0)("pilot defaults explicit sync off only for NVIDIA native Wayland", async () => {
  // Substitute hardware probes in memory, never change the desktop runtime directory.
  const script = readFileSync(launcher, "utf8")
    .replace("/proc/driver/nvidia/version", "$HOME/version")
    .replace("/sys/module/nvidia_drm", "$HOME/nvidia_drm")
    .replaceAll("XDG_RUNTIME_DIR", "SOCKET_DIR");
  const stub = join(home, "inspect sync");
  const driver = join(home, "version");
  const drm = join(home, "nvidia_drm");
  const socket = createServer();
  writeFileSync(stub, `#!/bin/sh
printf 'sync=<%s> display=<%s>\\n' "\${__NV_DISABLE_EXPLICIT_SYNC-unset}" "\${WAYLAND_DISPLAY-unset}"
`, { mode: 0o700 });
  writeFileSync(ffmpeg, "#!/bin/sh\nexit 99\n", { mode: 0o700 });
  function launch(env: Record<string, string>, expected: string) {
    const result = spawnSync(bash, ["-c", script, launcher, "--source", "direct", "--binary", stub], {
      cwd: home, encoding: "utf8",
      env: { PATH: `${home}:${process.env.PATH}`, HOME: home, TMPDIR: home, SOCKET_DIR: home, OSTYPE: "linux-gnu", ...env },
    });
    expect(result.status, result.stdout + result.stderr).toBe(0);
    expect(result.stdout).toContain(`sync=<${expected}> display=<${env.WAYLAND_DISPLAY ?? "unset"}>`);
  }
  try {
    const wayland = { WAYLAND_DISPLAY: "wayland-2" };
    launch(wayland, "unset");
    writeFileSync(driver, "");
    launch({ ...wayland, GDK_BACKEND: "x11, Wayland" }, "1");
    launch({ ...wayland, GDK_BACKEND: "x11" }, "unset");
    launch({ ...wayland, OSTYPE: "darwin" }, "unset");
    for (const value of ["0", "1", ""]) launch({ ...wayland, __NV_DISABLE_EXPLICIT_SYNC: value }, value);
    unlinkSync(driver);
    writeFileSync(drm, "");
    launch({ XDG_SESSION_TYPE: "wayland" }, "1");
    launch({}, "unset");
    socket.listen(join(home, "wayland-0"));
    await once(socket, "listening");
    launch({}, "1");
    launch({ DISPLAY: ":0" }, "unset");
    launch({ XDG_SESSION_TYPE: "x11" }, "unset");
  } finally {
    if (socket.listening) socket.close();
    for (const entry of readdirSync(home)) {
      if (entry.startsWith("retakeforge-hdmi-pilot.")) rmdirSync(join(home, entry));
      if (["inspect sync", "ffmpeg", "version", "nvidia_drm"].includes(entry)) unlinkSync(join(home, entry));
    }
  }
});

test("package scripts offer Direct Camera launch and read-only checks alongside OBS", () => {
  const { scripts } = JSON.parse(readFileSync(join(import.meta.dir, "../package.json"), "utf8"));
  expect(scripts["pilot:direct"]).toBe("bash scripts/pilot-hdmi-launch.sh --source direct");
  expect(scripts["pilot:direct:check"]).toBe("bash scripts/pilot-hdmi-launch.sh --source direct --check-only");
});
