#!/usr/bin/env node
/**
 * Turn the AppImage folder that Tauri leaves behind into the AppImage people download.
 *
 *   node scripts/appimage/finish.mjs build <bundle/appimage folder> <decoders folder> <runtime file>
 *   node scripts/appimage/finish.mjs check <file.AppImage>
 *
 * build: takes out libraries that must come from the system, adds the GStreamer plugins and decoders that
 * video needs, writes the licence list, packs the file again under the same name, and checks the result.
 * check: opens a finished file and fails when a library is missing, unlisted, or must not be there.
 *
 * Run it on Ubuntu 22.04, where Tauri collected the libraries. The licence list comes from the package
 * database of that system. Needs patchelf, squashfs-tools, binutils and dpkg.
 */

import { execFileSync } from "node:child_process";
import {
  chmodSync, closeSync, copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, openSync, readFileSync,
  readSync, readdirSync, realpathSync, renameSync, rmSync, statSync, writeFileSync,
} from "node:fs";
import { createHash } from "node:crypto";
import { tmpdir } from "node:os";
import { basename, dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const HOST_LIBS = "/usr/lib/x86_64-linux-gnu";
const NOTICES = "usr/share/doc/retakeforge/bundled";

/**
 * Libraries that stay out of the file and come from the person's system. They belong to the C library, the
 * graphics driver or the font setup, and an older bundled copy breaks those. All of them are on the AppImage
 * project's own list. The other Wayland libraries stay bundled: graphics drivers accept them, and a desktop
 * does not always have libwayland-server.
 * https://github.com/AppImageCommunity/pkg2appimage/blob/master/excludelist
 */
export const SYSTEM_LIBRARIES = [
  "ld-linux-x86-64.so.2", "libc.so.6", "libdl.so.2", "libm.so.6", "libpthread.so.0", "libresolv.so.2", "librt.so.1",
  "libstdc++.so.6", "libgcc_s.so.1",
  "libGL.so.1", "libEGL.so.1", "libdrm.so.2", "libgbm.so.1", "libX11.so.6", "libX11-xcb.so.1", "libxcb.so.1",
  "libfontconfig.so.1", "libfreetype.so.6", "libharfbuzz.so.0", "libfribidi.so.0",
  "libexpat.so.1", "libz.so.1", "libgmp.so.10", "libgpg-error.so.0", "libcom_err.so.2",
  "libwayland-client.so.0",
];

/** The GStreamer plugins WebKit uses to play H.264 and AAC, and nothing else. */
export const PLUGINS = [
  "coreelements", "app", "playback", "typefindfunctions",
  "isomp4", "videoparsersbad", "audioparsers", "libav",
  "videoconvert", "videoscale", "opengl",
  "audioconvert", "audioresample", "audiofx", "interleave", "volume", "autodetect", "pulseaudio",
];

/** Files Tauri's tools add that the app never uses. */
const UNUSED = ["AppRun.wrapped", "apprun-hooks", "usr/lib/girepository-1.0", "usr/share/doc"];

/** Tauri copies every GIO module of the build computer. The app needs only this one, for HTTPS. */
const GIO_MODULE = "libgiognutls.so";

/** Our own files. Everything else in the finished file needs a licence entry. */
const OWN = [
  /^AppRun$/, /^\.DirIcon$/, /^[^/]+\.(png|desktop)$/, /^usr\/bin\/retakeforge(-cli)?$/, /^usr\/lib\/RetakeForge\//,
  /^usr\/share\/(applications|icons)\//,
];

/** Lists made on the build computer by the tools of these packages. */
const GENERATED = {
  "immodules.cache": "libgtk-3-0",
  "loaders.cache": "libgdk-pixbuf-2.0-0",
  "gschemas.compiled": "libglib2.0-0",
};

/** Ubuntu source packages whose copyright file is prose, with the licence of the libraries bundled from them. */
export const PROSE_LICENSES = {
  "atk1.0": ["LGPL-2+"],
  "avahi": ["LGPL-2.1+"],
  "cairo": ["LGPL-2.1 or MPL-1.1"],
  "elfutils": ["LGPL-3+ or GPL-2+"],
  "gcc-12": ["GPL-3+ with the GCC Runtime Library Exception"],
  "glib2.0": ["LGPL-2.1+"],
  "gnutls28": ["LGPL-2.1+"],
  "krb5": ["MIT and other permissive licences"],
  "libffi": ["MIT"],
  "libgcrypt20": ["LGPL-2.1+"],
  "libogg": ["BSD-3-Clause"],
  "libselinux": ["public domain"],
  "libtasn1-6": ["LGPL-2.1+"],
  "libwebp": ["BSD-3-Clause"],
  "libxau": ["MIT"],
  "libxcb": ["MIT"],
  "libxcomposite": ["MIT"],
  "libxcursor": ["MIT"],
  "libxdamage": ["MIT"],
  "libxdmcp": ["MIT"],
  "libxext": ["MIT"],
  "libxfixes": ["MIT"],
  "libxi": ["MIT"],
  "libxinerama": ["MIT"],
  "libxkbcommon": ["MIT"],
  "libxrandr": ["MIT"],
  "libxrender": ["MIT"],
  "libxslt": ["MIT"],
  "opus": ["BSD-3-Clause"],
  "orc": ["BSD-2-Clause and BSD-3-Clause"],
  "pcre2": ["BSD-3-Clause"],
  "pcre3": ["BSD-3-Clause"],
  "pixman": ["MIT"],
  "wayland": ["MIT"],
};

const run = (command, args, options = {}) =>
  execFileSync(command, args, { encoding: "utf8", maxBuffer: 1 << 28, stdio: ["ignore", "pipe", "pipe"], ...options });

function* walk(dir) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) yield* walk(full);
    else yield full;
  }
}

function isElf(file) {
  if (!lstatSync(file).isFile()) return false;
  const fd = openSync(file, "r");
  try {
    const magic = Buffer.alloc(4);
    readSync(fd, magic, 0, 4, 0);
    return magic.toString("latin1") === "\x7fELF";
  } finally {
    closeSync(fd);
  }
}

const neededBy = file => [...run("readelf", ["-dW", file]).matchAll(/\(NEEDED\).*\[(.+)\]/g)].map(match => match[1]);
const buildId = file => /Build ID: ([0-9a-f]+)/.exec(run("readelf", ["-nW", file]))?.[1] ?? null;
const sha256 = file => createHash("sha256").update(readFileSync(file)).digest("hex");

/** Licence names from a machine-readable Debian copyright file, or null when the file is prose. */
export function licenseNames(text) {
  if (!/^Format(-Specification)?:/m.test(text.slice(0, 2000))) return null;
  const names = new Set();
  for (const match of text.matchAll(/^License:[ \t]*(\S.*)$/gm)) names.add(match[1].trim());
  return names.size ? [...names].sort((a, b) => (a < b ? -1 : 1)) : null;
}

/** What is wrong with a set of bundled files, as sentences. An empty list means the file can ship. */
export function problems({ files, links = [], elf, listed }) {
  const found = [];
  const names = new Set([...files, ...links].map(file => basename(file)));
  for (const library of SYSTEM_LIBRARIES) {
    if (names.has(library)) found.push(`${library} must come from the system, but it is bundled.`);
  }
  for (const [file, needed] of Object.entries(elf)) {
    for (const library of needed) {
      if (!names.has(library) && !SYSTEM_LIBRARIES.includes(library)) {
        found.push(`${file} needs ${library}, which is neither bundled nor a known system library.`);
      }
    }
  }
  for (const plugin of PLUGINS) {
    if (!names.has(`libgst${plugin}.so`)) found.push(`The GStreamer plugin ${plugin} is missing.`);
  }
  if (!files.includes("usr/libexec/gst-plugin-scanner")) found.push("The GStreamer plugin scanner is missing.");
  for (const file of files) {
    if (OWN.some(rule => rule.test(file)) || file.startsWith(`${NOTICES}/`)) continue;
    if (!listed.has(file)) found.push(`${file} has no licence entry.`);
  }
  for (const file of listed.keys()) {
    if (!files.includes(file)) found.push(`${file} is in the licence list but not in the file.`);
  }
  return found;
}

/** Look at an unpacked AppImage and return everything that must stop a release. */
function inspect(appDir) {
  const files = [];
  const links = [];
  const elf = {};
  for (const full of walk(appDir)) {
    const file = relative(appDir, full);
    if (lstatSync(full).isSymbolicLink()) {
      // The file it leads to is checked under its own name, so it must be in here too.
      const target = existsSync(full) ? realpathSync(full) : "";
      if (!target.startsWith(`${realpathSync(appDir)}/`)) throw new Error(`${file} leads to nothing in the AppImage.`);
      links.push(file);
      continue;
    }
    files.push(file);
    if (isElf(full)) elf[file] = neededBy(full);
  }
  const list = join(appDir, NOTICES, "files.json");
  const listed = new Map(existsSync(list) ? Object.entries(JSON.parse(readFileSync(list, "utf8"))) : []);
  const found = problems({ files, links, elf, listed });
  for (const [file, hash] of listed) {
    const full = join(appDir, file);
    if (existsSync(full) && lstatSync(full).isFile() && sha256(full) !== hash) {
      found.push(`${file} changed after its licence entry was written.`);
    }
  }
  return { found, libraries: Object.keys(elf).length };
}

/** The packed files start right after the runtime program, at the end of its section table. */
export function payloadOffset(header) {
  return Number(header.readBigUInt64LE(0x28)) + header.readUInt16LE(0x3a) * header.readUInt16LE(0x3c);
}

function unpack(appImage, target) {
  const header = Buffer.alloc(64);
  const fd = openSync(appImage, "r");
  readSync(fd, header, 0, 64, 0);
  closeSync(fd);
  run("unsquashfs", ["-no-progress", "-quiet", "-no-xattrs", "-offset", String(payloadOffset(header)), "-dest", target, appImage]);
}

function check(appImage) {
  const work = mkdtempSync(join(tmpdir(), "retakeforge-appimage-"));
  try {
    unpack(appImage, join(work, "files"));
    const { found, libraries } = inspect(join(work, "files"));
    if (found.length) throw new Error(`${basename(appImage)} cannot ship:\n  ${found.join("\n  ")}`);
    console.log(`${basename(appImage)}: ${libraries} programs and libraries, all listed and complete.`);
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

/** Copy the plugins, the scanner, and every library they need that is not there yet. */
function addPlayback(appDir, decoders) {
  const libDir = join(appDir, "usr/lib");
  const known = new Map(
    [...run("/sbin/ldconfig", ["-p"]).matchAll(/^\s+(\S+) \(libc6,x86-64[^)]*\) => (\S+)$/gm)].map(m => [m[1], m[2]]),
  );
  const find = library => {
    const path = known.get(library) ?? join(HOST_LIBS, "pulseaudio", library);
    if (!existsSync(path)) throw new Error(`${library} is not installed on this computer.`);
    return path;
  };
  const add = (source, target, runPath) => {
    mkdirSync(dirname(target), { recursive: true });
    copyFileSync(realpathSync(source), target);
    chmodSync(target, 0o755);
    run("patchelf", ["--set-rpath", runPath, target]);
    for (const library of neededBy(target)) {
      if (!SYSTEM_LIBRARIES.includes(library) && !existsSync(join(libDir, library))) {
        add(find(library), join(libDir, library), "$ORIGIN");
      }
    }
  };
  // The decoders go first, so the FFmpeg plugin finds these and not the ones installed on this computer.
  const own = readdirSync(join(decoders, "lib"));
  for (const name of own) copyFileSync(join(decoders, "lib", name), join(libDir, name));
  for (const name of own) add(join(decoders, "lib", name), join(libDir, name), "$ORIGIN");
  for (const plugin of PLUGINS) {
    const name = `libgst${plugin}.so`;
    add(join(HOST_LIBS, "gstreamer-1.0", name), join(libDir, "gstreamer-1.0", name), "$ORIGIN/..");
  }
  add(join(HOST_LIBS, "gstreamer1.0/gstreamer-1.0/gst-plugin-scanner"), join(appDir, "usr/libexec/gst-plugin-scanner"), "$ORIGIN/../lib");
  return own.map(name => `usr/lib/${name}`);
}

/** Tauri leaves a few run paths that only work with LD_LIBRARY_PATH, which the start script no longer sets. */
function fixRunPaths(appDir) {
  for (const file of walk(join(appDir, "usr"))) {
    if (!isElf(file)) continue;
    const toLibs = relative(dirname(file), join(appDir, "usr/lib"));
    const wanted = toLibs ? `$ORIGIN/${toLibs}` : "$ORIGIN";
    if (run("patchelf", ["--print-rpath", file]).trim() !== wanted) run("patchelf", ["--set-rpath", wanted, file]);
  }
}

/** Find the Ubuntu package behind every bundled file. Programs must be the same build, not only the same name. */
function findPackages(appDir, files) {
  const owners = new Map();
  const patterns = [...new Set(files.map(file => `*/${basename(file)}`))];
  let output = "";
  try {
    output = run("dpkg-query", ["--search", ...patterns]);
  } catch (error) {
    output = error.stdout; // It also exits with an error when only some of the names are unknown.
  }
  for (const line of output.split("\n")) {
    const match = /^([^\s:]+)(?::\w+)?(?:, .*)?: (\/.+)$/.exec(line);
    if (match) owners.set(match[2], match[1]);
  }
  const byName = Map.groupBy(owners.keys(), path => basename(path));
  const packageOf = new Map();
  for (const file of files) {
    const generated = GENERATED[basename(file)];
    if (generated) {
      packageOf.set(file, generated);
      continue;
    }
    const full = join(appDir, file);
    const id = isElf(full) ? buildId(full) : null;
    const source = (byName.get(basename(file)) ?? []).find(path => {
      if (!existsSync(path) || !statSync(path).isFile()) return false;
      return id ? isElf(realpathSync(path)) && buildId(path) === id : sha256(path) === sha256(full);
    });
    if (source) packageOf.set(file, owners.get(source));
  }
  return packageOf;
}

/** Launchpad keeps the source of every version Ubuntu published. A package from anywhere else is not there. */
async function requirePublishedSource({ source, sourceVersion }) {
  const query = new URLSearchParams({
    "ws.op": "getPublishedSources", source_name: source, version: sourceVersion, exact_match: "true", "ws.size": "1",
  });
  let failure;
  for (let attempt = 0; attempt < 5; attempt += 1) {
    if (attempt) await new Promise(done => setTimeout(done, 2000 * 2 ** attempt));
    try {
      const reply = await fetch(`https://api.launchpad.net/1.0/ubuntu/+archive/primary?${query}`, {
        signal: AbortSignal.timeout(30_000),
      });
      if (!reply.ok) throw new Error(`Launchpad answered ${reply.status}`);
      if ((await reply.json()).entries.length === 0) {
        failure = new Error(`Ubuntu never published the source of ${source} ${sourceVersion}.`);
        break;
      }
      return;
    } catch (error) {
      failure = new Error(`Could not confirm the source of ${source} ${sourceVersion}: ${error.message}`);
    }
  }
  throw failure;
}

async function writeNotices(appDir, decoders, decoderFiles) {
  const out = join(appDir, NOTICES);
  const files = [...walk(appDir)]
    .filter(full => !lstatSync(full).isSymbolicLink())
    .map(full => relative(appDir, full))
    .filter(file => !OWN.some(rule => rule.test(file)));
  const fromUbuntu = files.filter(file => !decoderFiles.includes(file));
  const packageOf = findPackages(appDir, fromUbuntu);
  const unknown = fromUbuntu.filter(file => !packageOf.has(file));
  if (unknown.length) throw new Error(`No Ubuntu package matches these bundled files:\n  ${unknown.join("\n  ")}`);

  mkdirSync(join(out, "copyright"), { recursive: true });
  const packages = [];
  const commonTexts = new Set();
  const names = [...new Set(packageOf.values())].sort();
  const format = "${Package}\t${Version}\t${source:Package}\t${source:Version}\n";
  for (const line of run("dpkg-query", ["--show", `--showformat=${format}`, ...names]).trim().split("\n")) {
    const [name, version, source, sourceVersion] = line.split("\t");
    const text = readFileSync(`/usr/share/doc/${name}/copyright`, "utf8");
    const licenses = licenseNames(text) ?? PROSE_LICENSES[source];
    if (!licenses) throw new Error(`The licence of ${name} (source ${source}) is not known. Add it to PROSE_LICENSES.`);
    writeFileSync(join(out, "copyright", `${name}.txt`), text);
    for (const match of text.matchAll(/\/usr\/share\/common-licenses\/([\w+-]+(?:\.\d+)*)/g)) commonTexts.add(match[1]);
    packages.push({ name, version, source, sourceVersion, licenses, files: fromUbuntu.filter(file => packageOf.get(file) === name) });
  }
  const sources = [...new Map(packages.map(entry => [`${entry.source} ${entry.sourceVersion}`, entry])).values()];
  const queue = [...sources];
  await Promise.all(Array.from({ length: 6 }, async () => {
    while (queue.length) await requirePublishedSource(queue.shift());
  }));

  mkdirSync(join(out, "common-licenses"));
  for (const name of [...commonTexts].sort()) {
    const path = `/usr/share/common-licenses/${name}`;
    if (existsSync(path)) copyFileSync(realpathSync(path), join(out, "common-licenses", `${name}.txt`));
  }
  const decoder = JSON.parse(readFileSync(join(decoders, "component.json"), "utf8"));
  copyFileSync(join(decoders, "LICENSE"), join(out, "copyright", "ffmpeg-decoders.txt"));
  copyFileSync(join(here, "runtime-licenses.txt"), join(out, "copyright", "appimage-runtime.txt"));

  const shortNames = list => list.filter(file => /\.so(\.|$)|^usr\/libexec\//.test(file)).map(file => basename(file));
  const lines = [
    "SOFTWARE BUNDLED IN THE RETAKEFORGE APPIMAGE",
    "",
    "This list was made from the files in this AppImage. RetakeForge itself, and the Rust and JavaScript code",
    "compiled into it, are covered by LICENSE and THIRD_PARTY_NOTICES.txt in usr/lib/RetakeForge/_up_.",
    "",
    "Full copyright and licence texts are in the copyright folder next to this file, one per package. Where they",
    "point to /usr/share/common-licenses, that text is in the common-licenses folder. A Licence line below names",
    "every licence in the package's copyright file, including those of parts that are not bundled.",
    "",
    "To get the source code of a package, open its Source link and download the files listed there. The .dsc file",
    "names the exact upstream source and Ubuntu's changes. RetakeForge changes these files in two ways only: it sets",
    "the path where each library looks for its neighbours, and it replaces /usr with a relative path in WebKitGTK.",
    "The scripts that do this are in scripts/appimage in the RetakeForge source code:",
    "https://github.com/cybersader/retakeforge",
    "",
    "You may replace any library: unpack this file with --appimage-extract, put your version in usr/lib, and start",
    "AppRun in the unpacked folder.",
    "",
    "=".repeat(80),
    `${decoder.name} ${decoder.version}`,
    `  Licence: ${decoder.license}`,
    `  Source:  ${decoder.source}`,
    `  Built by RetakeForge with ${decoder.build}`,
    `  Files:   ${decoderFiles.map(file => basename(file)).join(", ")}`,
    "",
    "AppImage type 2 runtime 20251108, with libfuse, squashfuse, Zstandard, zlib, musl and mimalloc",
    "  Licence: MIT, LGPL-2.1, BSD-2-Clause, BSD-3-Clause, Zlib",
    "  Source:  see copyright/appimage-runtime.txt",
    "",
    "=".repeat(80),
    "Ubuntu 22.04 packages",
    "",
  ];
  for (const entry of packages) {
    lines.push(
      `${entry.name} ${entry.version}`,
      `  Licence: ${entry.licenses.join("; ")}`,
      `  Source:  https://launchpad.net/ubuntu/+source/${entry.source}/${entry.sourceVersion}`,
      `  Files:   ${[...new Set(shortNames(entry.files))].join(", ") || `${entry.files.length} data files`}`,
      "",
    );
  }
  writeFileSync(join(out, "BUNDLED_SOFTWARE.txt"), `${lines.join("\n")}`);
  writeFileSync(join(out, "files.json"), `${JSON.stringify(Object.fromEntries(files.sort().map(file => [file, sha256(join(appDir, file))])), null, 1)}\n`);
  console.log(`Licence list: ${packages.length} Ubuntu packages from ${sources.length} sources, FFmpeg decoders, AppImage runtime.`);
}

async function build(folder, decoders, runtime) {
  const entries = readdirSync(folder);
  const only = suffix => {
    const matches = entries.filter(name => name.endsWith(suffix));
    if (matches.length !== 1) throw new Error(`Expected one ${suffix} in ${folder}, found: ${matches.join(", ") || "none"}`);
    return join(folder, matches[0]);
  };
  const appDir = only(".AppDir");
  const appImage = only(".AppImage");
  const before = statSync(appImage).size;

  for (const path of [...UNUSED, ...SYSTEM_LIBRARIES.map(name => `usr/lib/${name}`)]) {
    rmSync(join(appDir, path), { recursive: true, force: true });
  }
  for (const file of walk(join(appDir, "usr/lib"))) {
    if (file.endsWith(".a")) rmSync(file); // Only useful for compiling.
  }
  const gioModules = join(appDir, "usr/lib/gio/modules");
  if (!existsSync(join(gioModules, GIO_MODULE))) throw new Error(`Tauri did not bundle ${GIO_MODULE}.`);
  for (const name of readdirSync(gioModules)) {
    if (name !== GIO_MODULE) rmSync(join(gioModules, name), { recursive: true });
  }
  rmSync(join(appDir, "usr/lib/libproxy.so.1"), { force: true }); // Only one of those modules needed it.
  copyFileSync(join(here, "AppRun"), join(appDir, "AppRun"));
  chmodSync(join(appDir, "AppRun"), 0o755);
  const decoderFiles = addPlayback(appDir, decoders);
  fixRunPaths(appDir);
  await writeNotices(appDir, decoders, decoderFiles);

  const packed = `${appImage}.packed`;
  rmSync(packed, { force: true });
  // The runtime goes first in the file, so leave exactly that much room and then write it there.
  const program = readFileSync(runtime);
  if (payloadOffset(program) !== program.length) throw new Error("The AppImage runtime has an unexpected layout.");
  run("mksquashfs", [appDir, packed, "-offset", String(program.length), "-root-owned", "-noappend", "-no-xattrs",
    "-no-progress", "-quiet", "-comp", "zstd", "-Xcompression-level", "19"]);
  const fd = openSync(packed, "r+");
  writeFileSync(fd, program);
  closeSync(fd);
  chmodSync(packed, 0o755);
  renameSync(packed, appImage);

  check(appImage);
  const megabytes = size => (size / 1e6).toFixed(1);
  console.log(`${basename(appImage)}: ${megabytes(before)} MB before, ${megabytes(statSync(appImage).size)} MB now.`);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [command, ...args] = process.argv.slice(2);
  try {
    if (command === "build" && args.length === 3) await build(...args.map(arg => resolve(arg)));
    else if (command === "check" && args.length === 1) check(resolve(args[0]));
    else throw new Error("usage: finish.mjs build <bundle/appimage folder> <decoders folder> <runtime file> | check <file.AppImage>");
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
