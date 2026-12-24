#!/usr/bin/env node
/**
 * Generate and verify THIRD_PARTY_NOTICES.txt from local Cargo metadata
 * (default release features), production npm dependencies, and bundled assets.
 *
 * Uses only license and notice files already present on disk
 * (~/.cargo/registry, ~/.cargo/git, node_modules, and tracked repo assets).
 * Never invents license texts or copyright lines.
 */

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
export const DEFAULT_REPO_ROOT = path.resolve(__dirname, "..");

export const DEFAULT_RELEASE_TARGETS = [
  "x86_64-unknown-linux-gnu",
  "x86_64-pc-windows-msvc",
  "aarch64-apple-darwin",
];

export const TRACKED_INPUT_FILES = [
  "src-tauri/Cargo.lock",
  "src-tauri/Cargo.toml",
  "package-lock.json",
  "package.json",
  "src/assets/fonts/OFL.txt",
];

const LICENSE_FILE_PATTERN =
  /^(licen[sc]e|copying|notice|unlicense|copyright)(?:[._-].*)?$/i;
const IGNORED_EXTENSIONS = new Set([".json", ".toml", ".rs", ".js", ".ts", ".mjs", ".cjs", ".png", ".svg", ".woff2"]);

export function sha256File(filePath) {
  const hash = createHash("sha256");
  hash.update(fs.readFileSync(filePath));
  return hash.digest("hex");
}

export function sha256Text(text) {
  return createHash("sha256").update(text, "utf8").digest("hex");
}

export function normalizeLicenseText(raw) {
  return raw.replace(/\r\n/g, "\n").replace(/\r/g, "\n").trim();
}

export function computeInputFingerprints(repoRoot, inputFiles = TRACKED_INPUT_FILES) {
  const fingerprints = {};
  for (const relPath of inputFiles) {
    const absPath = path.resolve(repoRoot, relPath);
    if (!fs.existsSync(absPath)) {
      throw new Error(`Required input file is missing: ${relPath}`);
    }
    fingerprints[relPath] = sha256File(absPath);
  }
  return fingerprints;
}

export function parseInputFingerprints(noticesText) {
  const result = {};
  const lines = noticesText.replace(/\r\n/g, "\n").split("\n");
  let inBlock = false;
  for (const line of lines) {
    if (line.trim() === "INPUT FINGERPRINTS (SHA-256)") {
      inBlock = true;
      continue;
    }
    if (inBlock) {
      if (line.trim() === "" || line.startsWith("====")) {
        if (Object.keys(result).length > 0) break;
        continue;
      }
      const match = line.match(/^([A-Za-z0-9_./-]+):\s+([0-9a-f]{64})$/);
      if (match) {
        result[match[1]] = match[2];
      }
    }
  }
  return result;
}

export function findLicenseFilesInDir(dirPath, declaredLicenseFile = null) {
  const found = [];
  const seen = new Set();

  const tryAdd = (absPath) => {
    const resolved = path.resolve(absPath);
    if (seen.has(resolved)) return;
    if (!fs.existsSync(resolved)) return;
    const stat = fs.statSync(resolved);
    if (!stat.isFile()) return;
    seen.add(resolved);
    found.push(resolved);
  };

  if (declaredLicenseFile) {
    tryAdd(path.resolve(dirPath, declaredLicenseFile));
  }

  if (fs.existsSync(dirPath) && fs.statSync(dirPath).isDirectory()) {
    const entries = fs.readdirSync(dirPath).sort();
    for (const entry of entries) {
      if (!LICENSE_FILE_PATTERN.test(entry)) continue;
      const ext = path.extname(entry).toLowerCase();
      if (IGNORED_EXTENSIONS.has(ext)) continue;
      tryAdd(path.join(dirPath, entry));
    }
  }

  return found;
}

/**
 * Locate license and notice files for a package directory.
 * For git workspace checkouts (e.g. ~/.cargo/git/checkouts/<repo>/<rev>/crates/<crate>),
 * walks up to the checkout root when the member crate directory omits top-level license files.
 */
export function resolvePackageLicenseFiles(dirPath, declaredLicenseFile = null) {
  const direct = findLicenseFilesInDir(dirPath, declaredLicenseFile);
  if (direct.length > 0) {
    return { files: direct, inheritedFromWorkspace: false };
  }

  const normalized = dirPath.replace(/\\/g, "/");
  const gitMarker = "/.cargo/git/checkouts/";
  const markerIdx = normalized.indexOf(gitMarker);
  if (markerIdx !== -1) {
    const afterMarker = normalized.slice(markerIdx + gitMarker.length).split("/");
    if (afterMarker.length > 2) {
      const checkoutRoot = normalized.slice(0, markerIdx) + gitMarker + afterMarker.slice(0, 2).join("/");
      let current = path.dirname(dirPath);
      while (current.replace(/\\/g, "/").startsWith(checkoutRoot)) {
        const inherited = findLicenseFilesInDir(current, null);
        if (inherited.length > 0) {
          return { files: inherited, inheritedFromWorkspace: true };
        }
        const parent = path.dirname(current);
        if (parent === current) break;
        current = parent;
      }
    }
  }

  return { files: [], inheritedFromWorkspace: false };
}

export function extractNormalCargoClosure(metadata) {
  const rootId = metadata?.resolve?.root;
  if (!rootId) {
    throw new Error("Cargo metadata resolve.root is missing");
  }
  const nodesById = new Map((metadata.resolve.nodes || []).map((node) => [node.id, node]));
  const pkgsById = new Map((metadata.packages || []).map((pkg) => [pkg.id, pkg]));
  const visited = new Set();

  function walk(id) {
    if (visited.has(id)) return;
    visited.add(id);
    const node = nodesById.get(id);
    if (!node) return;
    for (const dep of node.deps || []) {
      const kinds = dep.dep_kinds || [];
      const isNormalRuntime = kinds.length === 0 || kinds.some((kind) => kind.kind === null);
      if (isNormalRuntime) {
        walk(dep.pkg);
      }
    }
  }

  walk(rootId);
  visited.delete(rootId);

  return [...visited]
    .map((id) => pkgsById.get(id))
    .filter(Boolean)
    .sort((a, b) => `${a.name}@${a.version}`.localeCompare(`${b.name}@${b.version}`));
}

export function loadCargoDependencies(repoRoot, targets = DEFAULT_RELEASE_TARGETS, options = {}) {
  const manifestPath = path.resolve(repoRoot, "src-tauri/Cargo.toml");
  const runCargo = options.runCargo ?? ((args) =>
    execFileSync("cargo", args, {
      cwd: repoRoot,
      encoding: "utf8",
      maxBuffer: 64 * 1024 * 1024,
      stdio: ["ignore", "pipe", "pipe"],
    }));

  const packagesById = new Map();
  const includedTargets = [];
  const skippedTargets = [];

  for (const target of targets) {
    const args = [
      "metadata",
      "--offline",
      "--locked",
      "--format-version",
      "1",
      "--filter-platform",
      target,
      "--manifest-path",
      manifestPath,
    ];
    try {
      const stdout = runCargo(args);
      const metadata = JSON.parse(stdout);
      const closure = extractNormalCargoClosure(metadata);
      includedTargets.push({ target, count: closure.length });
      for (const pkg of closure) {
        if (!packagesById.has(pkg.id)) {
          packagesById.set(pkg.id, {
            ecosystem: "cargo",
            id: pkg.id,
            name: pkg.name,
            version: pkg.version,
            license: pkg.license || null,
            licenseFile: pkg.license_file || null,
            authors: Array.isArray(pkg.authors) ? pkg.authors : [],
            repository: pkg.repository || pkg.homepage || null,
            directory: path.dirname(pkg.manifest_path),
            targets: [target],
          });
        } else {
          packagesById.get(pkg.id).targets.push(target);
        }
      }
    } catch (error) {
      const stderr = String(error?.stderr || error?.message || error).trim();
      const firstLine = stderr.split("\n").find((line) => line.trim().length > 0) || stderr;
      skippedTargets.push({ target, reason: firstLine });
    }
  }

  if (includedTargets.length === 0) {
    throw new Error(
      `Failed to load offline Cargo metadata for all requested targets (${targets.join(", ")}).`,
    );
  }

  return {
    packages: [...packagesById.values()].sort((a, b) =>
      `${a.name}@${a.version}`.localeCompare(`${b.name}@${b.version}`),
    ),
    includedTargets,
    skippedTargets,
  };
}

export function loadNpmProductionDependencies(repoRoot) {
  const lockPath = path.resolve(repoRoot, "package-lock.json");
  if (!fs.existsSync(lockPath)) {
    throw new Error(`Missing package-lock.json at ${lockPath}`);
  }
  const lock = JSON.parse(fs.readFileSync(lockPath, "utf8"));
  const packages = [];

  for (const [pkgPath, info] of Object.entries(lock.packages || {})) {
    if (!pkgPath || info.dev || info.devOptional) continue;
    const directory = path.resolve(repoRoot, pkgPath);
    const derivedName = pkgPath.replace(/^.*node_modules\//, "");
    const name = info.name || derivedName;
    let repository = null;
    let license = info.license || null;
    let authors = [];

    const pkgJsonPath = path.join(directory, "package.json");
    if (fs.existsSync(pkgJsonPath)) {
      const pkgJson = JSON.parse(fs.readFileSync(pkgJsonPath, "utf8"));
      if (!license && typeof pkgJson.license === "string") {
        license = pkgJson.license;
      }
      if (typeof pkgJson.repository === "string") {
        repository = pkgJson.repository;
      } else if (pkgJson.repository?.url) {
        repository = pkgJson.repository.url;
      } else if (pkgJson.homepage) {
        repository = pkgJson.homepage;
      }
      if (typeof pkgJson.author === "string") {
        authors = [pkgJson.author];
      } else if (pkgJson.author?.name) {
        authors = [pkgJson.author.name];
      }
    }

    const note =
      name === "lucide-solid"
        ? "Covers both the lucide-solid npm dependency and Lucide SVG icon paths copied into src/components/library/LibraryIcons.tsx."
        : null;

    packages.push({
      ecosystem: "npm",
      id: `npm:${name}@${info.version}`,
      name,
      version: info.version,
      license,
      licenseFile: null,
      authors,
      repository,
      directory,
      note,
    });
  }

  return packages.sort((a, b) => `${a.name}@${a.version}`.localeCompare(`${b.name}@${b.version}`));
}

export function loadBundledAssets(repoRoot) {
  const interOflPath = path.resolve(repoRoot, "src/assets/fonts/OFL.txt");
  const interFontPath = path.resolve(repoRoot, "src/assets/fonts/inter-variable.woff2");
  if (!fs.existsSync(interFontPath)) {
    throw new Error(`Expected Inter font asset at ${interFontPath}`);
  }
  const assets = [
    {
      ecosystem: "asset",
      id: "asset:inter-variable-font@4.001",
      name: "Inter Variable Font (src/assets/fonts/inter-variable.woff2)",
      version: "4.001",
      license: "OFL-1.1",
      authors: ["The Inter Project Authors"],
      repository: "https://github.com/rsms/inter",
      directory: path.dirname(interOflPath),
      explicitFiles: fs.existsSync(interOflPath) ? [interOflPath] : [],
      note: "Bundled font asset referenced by src/styles.css.",
    },
  ];
  return assets;
}

export function collectNoticesData(repoRoot, options = {}) {
  const targets = options.targets ?? DEFAULT_RELEASE_TARGETS;
  const fingerprints = computeInputFingerprints(repoRoot);
  const cargoResult = loadCargoDependencies(repoRoot, targets, options);
  const npmPackages = loadNpmProductionDependencies(repoRoot);
  const assetPackages = loadBundledAssets(repoRoot);

  const allPackages = [...assetPackages, ...npmPackages, ...cargoResult.packages];
  const covered = [];
  const missingLicenseFiles = [];
  const spdxMetadataOnly = [];
  const textGroups = new Map();

  for (const pkg of allPackages) {
    let files = [];
    let inheritedFromWorkspace = false;
    if (Array.isArray(pkg.explicitFiles)) {
      files = pkg.explicitFiles;
    } else if (fs.existsSync(pkg.directory)) {
      const resolved = resolvePackageLicenseFiles(pkg.directory, pkg.licenseFile);
      files = resolved.files;
      inheritedFromWorkspace = resolved.inheritedFromWorkspace;
    }

    if (files.length === 0) {
      missingLicenseFiles.push({
        ecosystem: pkg.ecosystem,
        name: pkg.name,
        version: pkg.version,
        license: pkg.license || "UNKNOWN",
        authors: pkg.authors || [],
        repository: pkg.repository || null,
        reason: fs.existsSync(pkg.directory)
          ? "No license or notice file present in local package directory"
          : "Local package directory not found on disk",
      });
      continue;
    }

    const onlySpdxFiles = files.every((f) => path.extname(f).toLowerCase() === ".spdx");
    if (onlySpdxFiles) {
      spdxMetadataOnly.push({
        ecosystem: pkg.ecosystem,
        name: pkg.name,
        version: pkg.version,
        license: pkg.license || "UNKNOWN",
        files: files.map((f) => path.basename(f)),
        repository: pkg.repository || null,
        reason: "Package directory contains SPDX metadata (.spdx) only, without full prose license text",
      });
    }

    covered.push({
      ...pkg,
      files: files.map((f) => path.basename(f)),
      inheritedFromWorkspace,
    });

    for (const filePath of files) {
      const raw = fs.readFileSync(filePath, "utf8");
      const text = normalizeLicenseText(raw);
      if (!text) continue;
      const digest = sha256Text(text);
      if (!textGroups.has(digest)) {
        textGroups.set(digest, {
          digest,
          text,
          entries: [],
        });
      }
      textGroups.get(digest).entries.push({
        ecosystem: pkg.ecosystem,
        name: pkg.name,
        version: pkg.version,
        license: pkg.license || "UNSPECIFIED",
        fileName: path.basename(filePath),
        note: pkg.note || null,
        inheritedFromWorkspace,
      });
    }
  }

  const mplPackages = cargoResult.packages
    .filter((pkg) => /\bMPL-2\.0\b/.test(pkg.license || ""))
    .map((pkg) => ({
      name: pkg.name,
      version: pkg.version,
      license: pkg.license,
      repository: pkg.repository,
      cratesIoUrl: `https://crates.io/crates/${pkg.name}/${pkg.version}`,
    }));

  const sortedGroups = [...textGroups.values()]
    .map((group) => ({
      ...group,
      entries: group.entries.sort((a, b) =>
        `${a.ecosystem}:${a.name}@${a.version}:${a.fileName}`.localeCompare(
          `${b.ecosystem}:${b.name}@${b.version}:${b.fileName}`,
        ),
      ),
    }))
    .sort((a, b) => {
      const aFirst = a.entries[0];
      const bFirst = b.entries[0];
      const ecoOrder = { asset: 0, npm: 1, cargo: 2 };
      const diff = (ecoOrder[aFirst.ecosystem] ?? 9) - (ecoOrder[bFirst.ecosystem] ?? 9);
      if (diff !== 0) return diff;
      return `${aFirst.name}@${aFirst.version}:${aFirst.fileName}`.localeCompare(
        `${bFirst.name}@${bFirst.version}:${bFirst.fileName}`,
      );
    });

  return {
    fingerprints,
    cargoTargets: {
      included: cargoResult.includedTargets,
      skipped: cargoResult.skippedTargets,
    },
    counts: {
      total: allPackages.length,
      covered: covered.length,
      missingLicenseFiles: missingLicenseFiles.length,
      spdxMetadataOnly: spdxMetadataOnly.length,
      cargoTotal: cargoResult.packages.length,
      npmTotal: npmPackages.length,
      assetTotal: assetPackages.length,
      uniqueLicenseTexts: sortedGroups.length,
    },
    covered,
    missingLicenseFiles,
    spdxMetadataOnly,
    mplPackages,
    textGroups: sortedGroups,
  };
}

export function renderThirdPartyNotices(data) {
  const lines = [];
  lines.push("RETAKEFORGE THIRD-PARTY SOFTWARE NOTICES AND LICENSES");
  lines.push("=====================================================");
  lines.push("");
  lines.push(
    "This file lists third-party software, fonts, and icons bundled into RetakeForge",
  );
  lines.push(
    "default release builds (Cargo default features, production npm dependencies, and",
  );
  lines.push(
    "bundled frontend assets). The Linux AppImage also bundles system libraries, which are",
  );
  lines.push(
    "listed inside it in usr/share/doc/retakeforge/bundled. License and notice texts below",
  );
  lines.push(
    "are copied verbatim from",
  );
  lines.push(
    "upstream files on disk. Regenerate with: node scripts/generate-third-party-notices.mjs",
  );
  lines.push("");
  lines.push("INPUT FINGERPRINTS (SHA-256)");
  for (const [relPath, digest] of Object.entries(data.fingerprints)) {
    lines.push(`${relPath}: ${digest}`);
  }
  lines.push("");
  lines.push("COVERAGE SUMMARY");
  lines.push(`Total components inspected: ${data.counts.total}`);
  lines.push(`  Bundled assets (fonts): ${data.counts.assetTotal}`);
  lines.push(`  Production npm packages: ${data.counts.npmTotal}`);
  lines.push(`  Cargo runtime crates (default features): ${data.counts.cargoTotal}`);
  lines.push(`Components with license/notice text on disk: ${data.counts.covered}`);
  lines.push(
    `Components without a license file in local package directory: ${data.counts.missingLicenseFiles}`,
  );
  if (data.counts.spdxMetadataOnly > 0) {
    lines.push(
      `Components with SPDX metadata (.spdx) only in local package directory: ${data.counts.spdxMetadataOnly}`,
    );
  }
  lines.push(`Distinct verbatim license/notice texts included: ${data.counts.uniqueLicenseTexts}`);
  lines.push(
    `Cargo release targets resolved offline: ${data.cargoTargets.included
      .map((t) => `${t.target} (${t.count} crates)`)
      .join(", ")}`,
  );
  if (data.cargoTargets.skipped.length > 0) {
    lines.push("Cargo release targets not cached on the generating host:");
    for (const skipped of data.cargoTargets.skipped) {
      lines.push(`  - ${skipped.target}: ${skipped.reason}`);
    }
  }
  lines.push("");

  if (data.mplPackages.length > 0) {
    lines.push("================================================================================");
    lines.push("MPL-2.0 SOURCE CODE AVAILABILITY (UNMODIFIED DEPENDENCIES)");
    lines.push("================================================================================");
    lines.push("");
    lines.push(
      "RetakeForge uses the following Mozilla Public License 2.0 crates unmodified.",
    );
    lines.push(
      "Source code for each exact version is available at the upstream locations below:",
    );
    lines.push("");
    for (const pkg of data.mplPackages) {
      const repoPart = pkg.repository ? ` | repository: ${pkg.repository}` : "";
      lines.push(`- ${pkg.name}@${pkg.version} (${pkg.license}): ${pkg.cratesIoUrl}${repoPart}`);
    }
    lines.push("");
  }

  if (data.missingLicenseFiles.length > 0) {
    lines.push("================================================================================");
    lines.push("PACKAGES WITH DECLARED SPDX LICENSE BUT NO BUNDLED LICENSE FILE ON DISK");
    lines.push("================================================================================");
    lines.push("");
    lines.push(
      "The upstream packages below did not include a standalone LICENSE or NOTICE file in",
    );
    lines.push(
      "their published local package directory. No license text or copyright line was",
    );
    lines.push(
      "invented. Their declared SPDX license metadata from Cargo/npm is listed verbatim:",
    );
    lines.push("");
    for (const pkg of data.missingLicenseFiles) {
      const parts = [`- [${pkg.ecosystem}] ${pkg.name}@${pkg.version}`, `License: ${pkg.license}`];
      if (pkg.authors.length > 0) {
        parts.push(`Authors: ${pkg.authors.join(", ")}`);
      }
      if (pkg.repository) {
        parts.push(`Source: ${pkg.repository}`);
      }
      lines.push(parts.join(" | "));
    }
    lines.push("");
  }

  if (data.spdxMetadataOnly.length > 0) {
    lines.push("================================================================================");
    lines.push("PACKAGES WITH SPDX METADATA FILE ONLY IN LOCAL PACKAGE DIRECTORY");
    lines.push("================================================================================");
    lines.push("");
    lines.push(
      "The upstream packages below shipped an SPDX metadata file (.spdx) instead of full",
    );
    lines.push(
      "prose license text in their local package directory. The SPDX file is reproduced",
    );
    lines.push(
      "verbatim below, and the referenced Apache-2.0 / MIT full texts appear in this file.",
    );
    lines.push("");
    for (const pkg of data.spdxMetadataOnly) {
      const repoPart = pkg.repository ? ` | Source: ${pkg.repository}` : "";
      lines.push(
        `- [${pkg.ecosystem}] ${pkg.name}@${pkg.version} | License: ${pkg.license} | Files: ${pkg.files.join(", ")}${repoPart}`,
      );
    }
    lines.push("");
  }

  lines.push("================================================================================");
  lines.push("VERBATIM THIRD-PARTY LICENSE AND NOTICE TEXTS");
  lines.push("================================================================================");
  lines.push("");

  for (let i = 0; i < data.textGroups.length; i++) {
    const group = data.textGroups[i];
    lines.push(`--------------------------------------------------------------------------------`);
    lines.push(`NOTICE GROUP ${i + 1} OF ${data.textGroups.length}`);
    for (const entry of group.entries) {
      const sourceTag = entry.inheritedFromWorkspace
        ? `${entry.fileName} (workspace root)`
        : entry.fileName;
      lines.push(
        `  - [${entry.ecosystem}] ${entry.name}@${entry.version} (${entry.license}) [${sourceTag}]`,
      );
      if (entry.note) {
        lines.push(`    Note: ${entry.note}`);
      }
    }
    lines.push(`--------------------------------------------------------------------------------`);
    lines.push("");
    lines.push(group.text);
    lines.push("");
  }

  return `${lines.join("\n").trimEnd()}\n`;
}

export function checkNoticesFreshness(repoRoot, noticesRelPath = "THIRD_PARTY_NOTICES.txt") {
  const noticesPath = path.resolve(repoRoot, noticesRelPath);
  if (!fs.existsSync(noticesPath)) {
    return {
      ok: false,
      reason: `Notices file is missing: ${noticesRelPath}`,
      mismatches: [{ file: noticesRelPath, expected: "present", actual: "missing" }],
    };
  }
  const currentFingerprints = computeInputFingerprints(repoRoot);
  const noticesText = fs.readFileSync(noticesPath, "utf8");
  const recordedFingerprints = parseInputFingerprints(noticesText);
  const mismatches = [];

  for (const [relPath, actualHash] of Object.entries(currentFingerprints)) {
    const recordedHash = recordedFingerprints[relPath] || null;
    if (recordedHash !== actualHash) {
      mismatches.push({
        file: relPath,
        recorded: recordedHash,
        actual: actualHash,
      });
    }
  }

  if (mismatches.length > 0) {
    return {
      ok: false,
      reason:
        `THIRD_PARTY_NOTICES.txt is stale because input files changed: ` +
        mismatches.map((m) => m.file).join(", "),
      mismatches,
    };
  }

  return { ok: true, reason: null, mismatches: [] };
}

function parseCliArgs(argv) {
  const opts = {
    repoRoot: DEFAULT_REPO_ROOT,
    output: "THIRD_PARTY_NOTICES.txt",
    check: false,
    checkExact: false,
    failOnMissing: false,
    strictTargets: false,
    targets: DEFAULT_RELEASE_TARGETS,
  };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--check") opts.check = true;
    else if (arg === "--check-exact") {
      opts.check = true;
      opts.checkExact = true;
    } else if (arg === "--fail-on-missing") opts.failOnMissing = true;
    else if (arg === "--strict-targets") opts.strictTargets = true;
    else if (arg === "--root" && argv[i + 1]) opts.repoRoot = path.resolve(argv[++i]);
    else if (arg === "--output" && argv[i + 1]) opts.output = argv[++i];
    else if (arg === "--targets" && argv[i + 1]) {
      opts.targets = argv[++i]
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean);
    } else if (arg === "--help" || arg === "-h") {
      console.log(
        [
          "Usage: node scripts/generate-third-party-notices.mjs [options]",
          "  --check            Verify lockfile and input SHA-256 fingerprints in THIRD_PARTY_NOTICES.txt",
          "  --check-exact      Also regenerate from local caches and verify byte-for-byte match",
          "  --fail-on-missing  Exit non-zero if any package lacks a license file on disk",
          "  --strict-targets   Exit non-zero if any requested Cargo target cannot resolve offline",
          "  --targets <list>   Comma-separated Rust target triples",
          "  --output <path>    Output path relative to repo root (default: THIRD_PARTY_NOTICES.txt)",
        ].join("\n"),
      );
      process.exit(0);
    } else {
      throw new Error(`Unknown option: ${arg}`);
    }
  }
  return opts;
}

if (process.argv[1] && path.resolve(process.argv[1]) === __filename) {
  const opts = parseCliArgs(process.argv.slice(2));

  if (opts.check && !opts.checkExact) {
    const result = checkNoticesFreshness(opts.repoRoot, opts.output);
    if (!result.ok) {
      console.error(result.reason);
      console.error("Run: node scripts/generate-third-party-notices.mjs");
      process.exit(1);
    }
    console.log(`${opts.output} matches current lockfile and asset fingerprints.`);
    process.exit(0);
  }

  const data = collectNoticesData(opts.repoRoot, { targets: opts.targets });
  const rendered = renderThirdPartyNotices(data);

  if (opts.strictTargets && data.cargoTargets.skipped.length > 0) {
    console.error(
      `Skipped uncached Cargo targets: ${data.cargoTargets.skipped.map((t) => t.target).join(", ")}`,
    );
    process.exit(2);
  }

  if (opts.checkExact) {
    const outPath = path.resolve(opts.repoRoot, opts.output);
    const existing = fs.existsSync(outPath) ? fs.readFileSync(outPath, "utf8") : "";
    if (existing !== rendered) {
      console.error(
        `${opts.output} differs from freshly generated notices. Run: node scripts/generate-third-party-notices.mjs`,
      );
      process.exit(1);
    }
    console.log(`${opts.output} is up to date (exact match).`);
    process.exit(0);
  }

  const outPath = path.resolve(opts.repoRoot, opts.output);
  fs.writeFileSync(outPath, rendered, "utf8");

  console.log(
    `Wrote ${opts.output}: ${data.counts.covered}/${data.counts.total} components with license files on disk ` +
      `(${data.counts.assetTotal} asset, ${data.counts.npmTotal} npm, ${data.counts.cargoTotal} cargo; ` +
      `${data.counts.missingLicenseFiles} without local license file, ${data.counts.spdxMetadataOnly} SPDX-only, ` +
      `${data.counts.uniqueLicenseTexts} unique texts).`,
  );

  if (opts.failOnMissing && data.counts.missingLicenseFiles > 0) {
    console.error(
      `Missing local license files for ${data.counts.missingLicenseFiles} package(s):`,
    );
    for (const pkg of data.missingLicenseFiles) {
      console.error(`  - [${pkg.ecosystem}] ${pkg.name}@${pkg.version} (${pkg.license})`);
    }
    process.exit(2);
  }
}
