import { expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { licenseNames, payloadOffset, PLUGINS, problems, SYSTEM_LIBRARIES } from "./appimage/finish.mjs";

const folder = resolve(import.meta.dir, "appimage");

/** Run the start script around a fake app that prints the environment it was given. */
function start(env: Record<string, string>) {
  const root = mkdtempSync(join(tmpdir(), "retakeforge-apprun-"));
  try {
    mkdirSync(join(root, "usr/bin"), { recursive: true });
    copyFileSync(join(folder, "AppRun"), join(root, "AppRun"));
    chmodSync(join(root, "AppRun"), 0o755);
    writeFileSync(join(root, "usr/bin/retakeforge"), '#!/bin/sh\necho "args=$*"\necho "cwd=$(pwd)"\nenv\n', { mode: 0o755 });
    const result = spawnSync(join(root, "AppRun"), ["--launcher", "replay"], {
      encoding: "utf8",
      env: { PATH: process.env.PATH ?? "", HOME: root, ...env },
    });
    expect(result.status).toBe(0);
    const seen: Record<string, string> = {};
    for (const line of result.stdout.split("\n")) {
      const at = line.indexOf("=");
      if (at > 0) seen[line.slice(0, at)] = line.slice(at + 1);
    }
    return { root, seen };
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

const linuxTest = process.platform === "linux" ? test : test.skip;

linuxTest("the AppImage start script never sets a library path and remembers what it changes", () => {
  const { root, seen } = start({ GTK_PATH: "/mine/gtk", GST_PLUGIN_PATH: "", LD_LIBRARY_PATH: "/mine/lib" });
  expect(seen.args).toBe("--launcher replay");
  expect(seen.cwd).toEndWith("/usr");
  expect(seen.LD_LIBRARY_PATH).toBe("/mine/lib");
  expect(seen.PATH).toBe(process.env.PATH ?? "");

  const changed = seen.RETAKEFORGE_HOST_ENV.trim().split(" ");
  expect(changed).toContain("GTK_PATH");
  // WebKit uses OpenGL ES, and NVIDIA's driver refuses to share pictures between that and OpenGL.
  expect(changed).toContain("GST_GL_API");
  expect(seen.GST_GL_API).toBe("gles2");
  // The app decides about WebKit and NVIDIA for every package. A second rule here could disagree with it.
  expect(Object.keys(seen).filter(name => name.includes("WEBKIT_"))).toEqual([]);
  // Everything that points into the AppImage has to be on the list, or OBS and FFmpeg would get it.
  const pointing = Object.keys(seen).filter(name =>
    seen[name].includes(`${root}/usr`) && !["cwd", "PWD", "_"].includes(name));
  expect(pointing.length).toBeGreaterThan(5);
  expect(pointing.filter(name => !changed.includes(name))).toEqual([]);
  expect(seen.RETAKEFORGE_HOST_GTK_PATH).toBe("/mine/gtk");
  expect(seen.RETAKEFORGE_HOST_GST_PLUGIN_PATH).toBe("");
  expect(seen).not.toHaveProperty("RETAKEFORGE_HOST_GST_REGISTRY_1_0");
  expect(seen).not.toHaveProperty("GST_PLUGIN_PATH");
});

function goodFile() {
  const files = [
    "AppRun", "usr/bin/retakeforge", "usr/libexec/gst-plugin-scanner", "usr/lib/libgtk-3.so.0",
    ...PLUGINS.map(name => `usr/lib/gstreamer-1.0/libgst${name}.so`),
  ];
  const elf: Record<string, string[]> = { "usr/lib/libgtk-3.so.0": ["libc.so.6", "libwayland-client.so.0"] };
  return { files, elf, listed: new Map(files.slice(2).map(file => [file, "hash"])) };
}

test("a complete AppImage has no problems", () => {
  expect(problems(goodFile())).toEqual([]);
});

test("a library without a licence entry stops the build", () => {
  const file = goodFile();
  file.files.push("usr/lib/libsurprise.so.1");
  expect(problems(file)).toEqual(["usr/lib/libsurprise.so.1 has no licence entry."]);
});

test("a graphics library, a missing decoder plugin and an unknown dependency stop the build", () => {
  const file = goodFile();
  file.files.push("usr/lib/libwayland-client.so.0");
  file.listed.set("usr/lib/libwayland-client.so.0", "hash");
  file.files = file.files.filter(name => !name.endsWith("libgstlibav.so"));
  file.listed.delete("usr/lib/gstreamer-1.0/libgstlibav.so");
  file.elf["usr/bin/retakeforge"] = ["libonly-on-the-build-computer.so.3"];
  const found = problems(file).join("\n");
  expect(found).toContain("libwayland-client.so.0 must come from the system");
  expect(found).toContain("libonly-on-the-build-computer.so.3, which is neither bundled nor a known system library");
  expect(found).toContain("The GStreamer plugin libav is missing.");
  expect(SYSTEM_LIBRARIES).toContain("libEGL.so.1");
});

test("licence names come from machine-readable copyright files only", () => {
  expect(licenseNames("Format: https://example.org/1.0/\n\nFiles: *\nLicense: LGPL-2.1+\n text\n\nFiles: a\nLicense: Expat\n"))
    .toEqual(["Expat", "LGPL-2.1+"]);
  expect(licenseNames("This package was made by hand.\nLicense: see below\n")).toBeNull();
});

test("the packed files start after the section table of the runtime", () => {
  const header = Buffer.alloc(64);
  header.writeBigUInt64LE(1000n, 0x28);
  header.writeUInt16LE(64, 0x3a);
  header.writeUInt16LE(5, 0x3c);
  expect(payloadOffset(header)).toBe(1320);
});

test("everything the AppImage build downloads is pinned and checked", () => {
  const tools = readFileSync(join(folder, "fetch-tools.sh"), "utf8");
  const fetches = tools.match(/^\s*fetch "[^\n]+\\\n\s+https:\S+$/gm) ?? [];
  expect(fetches.length).toBe(6);
  expect(tools.match(/https:/g)?.length).toBe(6);
  for (const entry of fetches) {
    expect(entry).toMatch(/ [0-9a-f]{64} \\/);
    expect(entry).not.toMatch(/\/(master|main|continuous)\//);
  }
  const decoders = readFileSync(join(folder, "build-decoders.sh"), "utf8");
  expect(decoders.match(/^[0-9a-f]{64} {2}ffmpeg_/gm)?.length).toBe(2);
  expect(decoders).toContain("sha256sum --check --strict");
  expect(existsSync(join(folder, "runtime-licenses.txt"))).toBe(true);
});
