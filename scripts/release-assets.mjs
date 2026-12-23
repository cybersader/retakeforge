#!/usr/bin/env node
import { createHash } from "node:crypto";
import {
  copyFileSync,
  createReadStream,
  existsSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  writeFileSync,
} from "node:fs";
import { basename, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export const CHANNELS = ["alpha", "beta", "stable"];
export const REQUIRED_PLATFORMS = ["linux-x86_64", "windows-x86_64", "darwin-aarch64"];

const TAG_REGEX = /^v(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-(alpha|beta)\.(0|[1-9]\d*))?$/;
const SAFE_NAME_REGEX = /^[A-Za-z0-9._-]+$/;

export function parseReleaseTag(tag) {
  if (typeof tag !== "string") {
    throw new Error("Release tag must be a string.");
  }
  const trimmed = tag.trim();
  const match = TAG_REGEX.exec(trimmed);
  if (!match) {
    throw new Error(
      `Invalid release tag "${tag}". Expected vX.Y.Z, vX.Y.Z-alpha.N, or vX.Y.Z-beta.N.`,
    );
  }
  const major = Number(match[1]);
  const minor = Number(match[2]);
  const patch = Number(match[3]);
  const preKind = match[4] ?? null;
  const preNum = match[5] !== undefined ? Number(match[5]) : null;
  const channel = preKind ?? "stable";
  const version = trimmed.slice(1);
  return {
    tag: trimmed,
    version,
    channel,
    manifestFilename: `latest-${channel}.json`,
    holderTag: `channel-${channel}`,
    prerelease: channel !== "stable",
    makeLatest: channel === "stable",
    semver: { major, minor, patch, preKind, preNum },
  };
}

export function parseSemver(version) {
  if (typeof version !== "string") {
    throw new Error("Version must be a string.");
  }
  const clean = version.trim().replace(/^v/, "");
  return parseReleaseTag(`v${clean}`).semver;
}

export function compareSemver(a, b) {
  const sa = typeof a === "string" ? parseSemver(a) : a;
  const sb = typeof b === "string" ? parseSemver(b) : b;
  if (sa.major !== sb.major) return sa.major > sb.major ? 1 : -1;
  if (sa.minor !== sb.minor) return sa.minor > sb.minor ? 1 : -1;
  if (sa.patch !== sb.patch) return sa.patch > sb.patch ? 1 : -1;

  const aStable = sa.preKind === null;
  const bStable = sb.preKind === null;
  if (aStable && bStable) return 0;
  if (aStable !== bStable) return aStable ? 1 : -1;

  if (sa.preKind !== sb.preKind) {
    return sa.preKind > sb.preKind ? 1 : -1;
  }
  if (sa.preNum !== sb.preNum) {
    return sa.preNum > sb.preNum ? 1 : -1;
  }
  return 0;
}

export function assertMonotonicPromotion(nextVersion, currentVersion, label = "channel") {
  if (!currentVersion) return true;
  const cmp = compareSemver(nextVersion, currentVersion);
  if (cmp <= 0) {
    throw new Error(
      `Refusing non-monotonic ${label} update: candidate ${nextVersion} is not strictly newer than current ${currentVersion}.`,
    );
  }
  return true;
}

export function shouldCascadeStable(stableVersion, targetCurrentVersion) {
  if (!targetCurrentVersion) return true;
  return compareSemver(stableVersion, targetCurrentVersion) > 0;
}

export function assertSafeFilename(name) {
  if (!name || name === "." || name === ".." || name.startsWith(".") || !SAFE_NAME_REGEX.test(name)) {
    throw new Error(`Unsafe artifact filename: "${name}"`);
  }
  return name;
}

export function classifyUpdaterPlatform(filename) {
  const name = basename(filename);
  if (name.endsWith(".sig")) return null;
  if (name.endsWith(".AppImage") || name.endsWith(".AppImage.tar.gz")) {
    return "linux-x86_64";
  }
  if (name.endsWith("-setup.exe") || name.endsWith(".nsis.zip")) {
    return "windows-x86_64";
  }
  if (name.endsWith(".app.tar.gz")) {
    return "darwin-aarch64";
  }
  return null;
}

// Must match `release_artifact_filename` in src-tauri/src/updater/manifest.rs. Installed clients
// refuse any other name, because the signed name is what ties an installer to its version.
const RELEASE_NAME_SUFFIXES = {
  "linux-x86_64": "amd64.AppImage",
  "windows-x86_64": "x64-setup.exe",
  "darwin-aarch64": "aarch64.app.tar.gz",
};

function releaseArtifactFilename(target, version) {
  const suffix = RELEASE_NAME_SUFFIXES[target];
  if (!suffix) throw new Error(`No release filename is defined for platform ${target}.`);
  return `RetakeForge_${version}_${suffix}`;
}

// Reads the name Tauri signed: base64 minisign text with "trusted comment: timestamp:<t>\tfile:<name>".
function signedFilename(signature) {
  const comment = Buffer.from(signature, "base64").toString("utf8").split(/\r?\n/)[2] ?? "";
  const prefix = "trusted comment: ";
  if (!comment.startsWith(prefix)) return null;
  const names = comment.slice(prefix.length).split("\t").filter(field => field.startsWith("file:"));
  return names.length === 1 ? names[0].slice("file:".length) : null;
}

function assertSignedForVersion(platforms, version) {
  for (const [target, entry] of Object.entries(platforms)) {
    const expected = releaseArtifactFilename(target, version);
    const signed = signedFilename(entry.signature);
    if (entry.filename !== expected || signed !== expected) {
      throw new Error(
        `Installed apps would refuse the ${target} update: expected a file named and signed as "${expected}", got file "${entry.filename}" signed as "${signed}". Rename the payload before signing it.`,
      );
    }
  }
}

export function isManualInstaller(filename) {
  const name = basename(filename);
  if (name.endsWith(".sig")) return false;
  return name.endsWith(".deb") || name.endsWith(".dmg") || name.endsWith(".msi") || name.endsWith(".rpm");
}

function walkRegularFiles(rootDir, currentDir = rootDir, out = []) {
  for (const entry of readdirSync(currentDir)) {
    const full = join(currentDir, entry);
    const st = lstatSync(full);
    if (st.isSymbolicLink()) {
      throw new Error(`Refusing symlink in release artifact directory: ${full}`);
    }
    if (st.isDirectory()) {
      walkRegularFiles(rootDir, full, out);
    } else if (st.isFile()) {
      out.push(full);
    }
  }
  return out;
}

export function collectReleaseInventory(inputDir, options = {}) {
  const requiredPlatforms = options.requiredPlatforms ?? REQUIRED_PLATFORMS;
  const requireSignatures = options.requireSignatures ?? true;
  const resolved = resolve(inputDir);
  if (!existsSync(resolved)) {
    throw new Error(`Input directory does not exist: ${resolved}`);
  }

  const allPaths = walkRegularFiles(resolved).sort((a, b) => a.localeCompare(b));
  const byName = new Map();
  for (const filePath of allPaths) {
    const name = basename(filePath);
    if (name === "SHA256SUMS.txt" || /^latest-(alpha|beta|stable)\.json$/.test(name) || name === "index.html") {
      continue;
    }
    assertSafeFilename(name);
    if (byName.has(name)) {
      throw new Error(`Duplicate artifact filename discovered in input tree: ${name}`);
    }
    byName.set(name, filePath);
  }

  const platforms = {};
  const publishFiles = new Map();

  for (const [name, filePath] of byName.entries()) {
    const target = classifyUpdaterPlatform(name);
    if (target) {
      if (platforms[target]) {
        throw new Error(
          `Duplicate updater payload for ${target}: "${platforms[target].filename}" and "${name}".`,
        );
      }
      const sigName = `${name}.sig`;
      const sigPath = byName.get(sigName);
      let signature = "";
      if (sigPath) {
        signature = readFileSync(sigPath, "utf8").trim();
      }
      if (requireSignatures && !signature) {
        throw new Error(`Missing or empty signature file for ${target}: expected ${sigName}`);
      }
      platforms[target] = {
        target,
        filename: name,
        path: filePath,
        sigFilename: sigPath ? sigName : null,
        sigPath: sigPath ?? null,
        signature,
      };
      publishFiles.set(name, filePath);
      if (sigPath) publishFiles.set(sigName, sigPath);
      continue;
    }

    if (isManualInstaller(name)) {
      publishFiles.set(name, filePath);
      const sigName = `${name}.sig`;
      if (byName.has(sigName)) {
        publishFiles.set(sigName, byName.get(sigName));
      }
    }
  }

  for (const required of requiredPlatforms) {
    if (!platforms[required]) {
      throw new Error(`Missing required platform updater payload: ${required}`);
    }
  }

  return { platforms, publishFiles };
}

export function buildAssetUrl(baseUrl, filename) {
  assertSafeFilename(filename);
  const cleanBase = String(baseUrl ?? "").replace(/\/+$/, "");
  if (!cleanBase) {
    throw new Error("Base URL is required to build manifest URLs.");
  }
  return `${cleanBase}/${encodeURIComponent(filename)}`;
}

export function buildChannelManifest({ tag, notes, pubDate, baseUrl, platforms }) {
  const parsed = parseReleaseTag(tag);
  const isoDate = pubDate ?? new Date().toISOString();
  if (Number.isNaN(Date.parse(isoDate))) {
    throw new Error(`Invalid pubDate: "${isoDate}"`);
  }

  const orderedPlatforms = {};
  for (const target of Object.keys(platforms).sort()) {
    const entry = platforms[target];
    if (!entry?.filename) {
      throw new Error(`Missing filename for platform ${target}`);
    }
    if (!entry.signature || typeof entry.signature !== "string" || !entry.signature.trim()) {
      throw new Error(`Missing signature for platform ${target}`);
    }
    orderedPlatforms[target] = {
      signature: entry.signature.trim(),
      url: buildAssetUrl(baseUrl, entry.filename),
    };
  }

  if (Object.keys(orderedPlatforms).length === 0) {
    throw new Error("Cannot build a channel manifest with zero platforms.");
  }

  return {
    version: parsed.version,
    notes: (notes && String(notes).trim()) || `RetakeForge ${parsed.tag} (${parsed.channel} channel)`,
    pub_date: new Date(isoDate).toISOString(),
    platforms: orderedPlatforms,
  };
}

export function hashFileStream(filePath) {
  return new Promise((resolveHash, rejectHash) => {
    const hash = createHash("sha256");
    const stream = createReadStream(filePath);
    stream.on("data", chunk => hash.update(chunk));
    stream.on("error", rejectHash);
    stream.on("end", () => resolveHash(hash.digest("hex")));
  });
}

export async function generateChecksums(rootDir, filenames) {
  const sorted = [...filenames]
    .filter(name => name !== "SHA256SUMS.txt")
    .sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
  const lines = [];
  for (const name of sorted) {
    assertSafeFilename(name);
    const fullPath = join(rootDir, name);
    const st = lstatSync(fullPath);
    if (st.isSymbolicLink() || !st.isFile()) {
      throw new Error(`Cannot hash non-regular file: ${name}`);
    }
    const digest = await hashFileStream(fullPath);
    lines.push(`${digest}  ${name}`);
  }
  return `${lines.join("\n")}\n`;
}

export function parseChecksumsText(text) {
  const entries = new Map();
  const lines = String(text ?? "").split(/\r?\n/);
  for (const raw of lines) {
    const line = raw.trim();
    if (!line) continue;
    const match = /^([0-9a-f]{64})  (.+)$/.exec(line);
    if (!match) {
      throw new Error(`Malformed SHA256SUMS line: "${raw}"`);
    }
    const [, digest, filename] = match;
    assertSafeFilename(filename);
    if (entries.has(filename)) {
      throw new Error(`Duplicate entry in SHA256SUMS.txt: ${filename}`);
    }
    entries.set(filename, digest);
  }
  if (entries.size === 0) {
    throw new Error("SHA256SUMS.txt contains no entries.");
  }
  return entries;
}

export async function verifyChecksums(rootDir, sumsText) {
  const expected = parseChecksumsText(sumsText);
  const verified = new Map();
  for (const [filename, expectedHash] of expected.entries()) {
    const fullPath = join(rootDir, filename);
    if (!existsSync(fullPath)) {
      throw new Error(`Missing file listed in SHA256SUMS.txt: ${filename}`);
    }
    const st = lstatSync(fullPath);
    if (st.isSymbolicLink() || !st.isFile()) {
      throw new Error(`Refusing symlink or non-regular file in verified set: ${filename}`);
    }
    const actualHash = await hashFileStream(fullPath);
    if (actualHash !== expectedHash) {
      throw new Error(
        `SHA-256 mismatch for ${filename}: expected ${expectedHash}, got ${actualHash}.`,
      );
    }
    verified.set(filename, actualHash);
  }
  return verified;
}

export function checkVersionAlignment(repoRoot, tag) {
  const parsed = parseReleaseTag(tag);
  const pkg = JSON.parse(readFileSync(join(repoRoot, "package.json"), "utf8"));
  const tauriConf = JSON.parse(readFileSync(join(repoRoot, "src-tauri", "tauri.conf.json"), "utf8"));
  const mismatches = [];
  if (pkg.version !== parsed.version) {
    mismatches.push(`package.json (${pkg.version}) != ${parsed.version}`);
  }
  if (tauriConf.version !== parsed.version) {
    mismatches.push(`src-tauri/tauri.conf.json (${tauriConf.version}) != ${parsed.version}`);
  }
  if (mismatches.length > 0) {
    throw new Error(`Release tag ${parsed.tag} does not match manifest versions: ${mismatches.join(", ")}`);
  }
  return parsed;
}

export async function assembleRelease({
  tag,
  inputDir,
  outDir,
  baseUrl,
  notes,
  pubDate,
  requiredPlatforms = REQUIRED_PLATFORMS,
  requireSignatures = true,
  currentChannelVersion = null,
}) {
  const parsed = parseReleaseTag(tag);
  assertMonotonicPromotion(parsed.version, currentChannelVersion, parsed.channel);
  const { platforms, publishFiles } = collectReleaseInventory(inputDir, {
    requiredPlatforms,
    requireSignatures,
  });
  if (requireSignatures) assertSignedForVersion(platforms, parsed.version);

  const resolvedOut = resolve(outDir);
  mkdirSync(resolvedOut, { recursive: true });

  const stagedNames = [];
  for (const [name, srcPath] of publishFiles.entries()) {
    const dest = join(resolvedOut, name);
    copyFileSync(srcPath, dest);
    stagedNames.push(name);
  }

  let manifest = null;
  if (requireSignatures) {
    manifest = buildChannelManifest({
      tag: parsed.tag,
      notes,
      pubDate,
      baseUrl,
      platforms,
    });
    const manifestPath = join(resolvedOut, parsed.manifestFilename);
    writeFileSync(manifestPath, `${JSON.stringify(manifest, null, 2)}\n`, "utf8");
    stagedNames.push(parsed.manifestFilename);
  }

  const checksums = await generateChecksums(resolvedOut, stagedNames);
  writeFileSync(join(resolvedOut, "SHA256SUMS.txt"), checksums, "utf8");

  return {
    parsed,
    manifest,
    checksums,
    files: [...stagedNames.sort(), "SHA256SUMS.txt"],
    outDir: resolvedOut,
  };
}

function parseCliFlags(argv) {
  const flags = {};
  const positionals = [];
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg.startsWith("--")) {
      const eq = arg.indexOf("=");
      if (eq !== -1) {
        flags[arg.slice(2, eq)] = arg.slice(eq + 1);
      } else {
        const key = arg.slice(2);
        const next = argv[i + 1];
        if (next === undefined || next.startsWith("--")) {
          flags[key] = true;
        } else {
          flags[key] = next;
          i += 1;
        }
      }
    } else {
      positionals.push(arg);
    }
  }
  return { command: positionals[0] ?? "", positionals: positionals.slice(1), flags };
}

async function runCli(argv) {
  const { command, flags } = parseCliFlags(argv);
  const repoRoot = resolve(fileURLToPath(new URL("..", import.meta.url)));

  if (command === "parse-tag") {
    const parsed = flags["check-version"]
      ? checkVersionAlignment(repoRoot, flags.tag)
      : parseReleaseTag(flags.tag);
    if (flags["github-output"]) {
      const lines = [
        `tag=${parsed.tag}`,
        `version=${parsed.version}`,
        `channel=${parsed.channel}`,
        `manifest_filename=${parsed.manifestFilename}`,
        `holder_tag=${parsed.holderTag}`,
        `prerelease=${parsed.prerelease}`,
        `make_latest=${parsed.makeLatest}`,
      ];
      writeFileSync(flags["github-output"], `${lines.join("\n")}\n`, { flag: "a" });
    }
    console.log(JSON.stringify(parsed, null, 2));
    return;
  }

  if (command === "verify-monotonic") {
    const candidate = parseReleaseTag(flags.tag).version;
    const current = flags.current ? String(flags.current).trim() : null;
    assertMonotonicPromotion(candidate, current, flags.channel ?? "channel");
    console.log(JSON.stringify({ ok: true, candidate, current }));
    return;
  }

  if (command === "should-cascade") {
    const stableVersion = parseReleaseTag(flags.tag).version;
    const current = flags.current ? String(flags.current).trim() : null;
    const cascade = shouldCascadeStable(stableVersion, current);
    console.log(cascade ? "true" : "false");
    return;
  }

  if (command === "assemble") {
    const parsed = parseReleaseTag(flags.tag);
    const baseUrl =
      flags["base-url"] ??
      (flags.repo
        ? `https://github.com/${flags.repo}/releases/download/${encodeURIComponent(parsed.tag)}`
        : null);
    if (!baseUrl) {
      throw new Error("Provide --base-url or --repo when running assemble.");
    }
    const requiredPlatforms = flags.platforms
      ? String(flags.platforms).split(",").map(s => s.trim()).filter(Boolean)
      : REQUIRED_PLATFORMS;
    const result = await assembleRelease({
      tag: parsed.tag,
      inputDir: flags.dir,
      outDir: flags.out,
      baseUrl,
      notes: flags.notes,
      pubDate: flags["pub-date"],
      requiredPlatforms,
      requireSignatures: flags.unsigned !== true,
      currentChannelVersion: flags["current-version"] || null,
    });
    console.log(
      JSON.stringify(
        {
          tag: result.parsed.tag,
          channel: result.parsed.channel,
          manifest: result.parsed.manifestFilename,
          fileCount: result.files.length,
          files: result.files,
        },
        null,
        2,
      ),
    );
    return;
  }

  throw new Error(
    `Unknown command "${command}". Supported: parse-tag, verify-monotonic, should-cascade, assemble.`,
  );
}

const isDirect = process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isDirect) {
  runCli(process.argv.slice(2)).catch(err => {
    console.error(`release-assets: ${err.message}`);
    process.exitCode = 1;
  });
}
