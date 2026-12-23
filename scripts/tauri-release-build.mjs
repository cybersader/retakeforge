import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const LINUX_BUNDLES = ["appimage", "deb", "rpm"];

const namesLibav = (list) => list?.split(/[\s,]+/).some(
  (feature) => feature === "media-libav" || feature.endsWith("/media-libav"),
);

function requestsLibav(args) {
  return args.some((arg, i) => {
    if (arg === "--all-features") return true;
    if (arg === "--features" || arg === "-f") return namesLibav(args[i + 1]);
    if (arg.startsWith("--features=")) return namesLibav(arg.slice("--features=".length));
    if (arg.startsWith("-f")) return namesLibav(arg.slice(2).replace(/^=/, ""));
    return false;
  });
}

/**
 * RPM versions cannot contain a hyphen, and a prerelease must sort before the final release.
 * "0.1.0-alpha.7" becomes version 0.1.0, release 0.alpha.7, which sorts after 0.alpha.6 and before
 * the final 0.1.0-1. The app itself keeps its normal version; only the package metadata changes.
 */
export function rpmVersion(version) {
  const match = /^(\d+\.\d+\.\d+)(?:-((?:alpha|beta)\.\d+))?$/.exec(version);
  if (!match) throw new Error(`Cannot express version "${version}" as an RPM version.`);
  return { version: match[1], release: match[2] ? `0.${match[2]}` : "1" };
}

/**
 * Returns the Tauri commands for one release build. The .rpm is packaged by a second command,
 * from the binary the first one built, because only the .rpm needs different version metadata.
 */
export function planBuild(args, { version, platform = process.platform } = {}) {
  const end = args.indexOf("--");
  const own = end === -1 ? args : args.slice(0, end);
  const cargoArgs = end === -1 ? [] : args.slice(end);

  const rest = [];
  const shared = [];
  let bundles = null;
  let noBundle = false;
  for (let i = 0; i < own.length; i += 1) {
    const arg = own[i];
    const [flag, inline] = arg.startsWith("--") && arg.includes("=")
      ? [arg.slice(0, arg.indexOf("=")), arg.slice(arg.indexOf("=") + 1)]
      : [arg, null];
    if (flag === "--bundles" || flag === "-b") {
      const value = inline ?? own[++i];
      if (!value) throw new Error("--bundles needs a value.");
      bundles = [...(bundles ?? []), ...value.split(",").map(name => name.trim()).filter(Boolean)];
    } else if (["--config", "-c", "--target", "-t"].includes(flag)) {
      const pair = inline === null ? [arg, own[++i]] : [arg];
      rest.push(...pair);
      shared.push(...pair);
    } else {
      if (flag === "--no-bundle") noBundle = true;
      if (["--ci", "--no-sign", "--debug", "-d", "--verbose", "-v"].includes(flag)) shared.push(arg);
      rest.push(arg);
    }
  }

  if (noBundle) return [["build", ...args]];
  if (!bundles && platform === "linux") bundles = LINUX_BUNDLES;
  if (!bundles?.includes("rpm")) return [["build", ...args]];

  const others = bundles.filter(name => name !== "rpm");
  const rpm = rpmVersion(version);
  const overlay = JSON.stringify({
    version: rpm.version,
    bundle: { linux: { rpm: { release: rpm.release } } },
  });
  return [
    ["build", ...rest, ...(others.length ? ["--bundles", others.join(",")] : ["--no-bundle"]), ...cargoArgs],
    ["bundle", ...shared, "--bundles", "rpm", "--config", overlay],
  ];
}

function run(args) {
  if (requestsLibav(args)) {
    console.error("media-libav is developer-only and cannot be bundled. Remove the feature or use bun run tauri:dev:libav.");
    return 1;
  }
  const conf = fileURLToPath(new URL("../src-tauri/tauri.conf.json", import.meta.url));
  const { version } = JSON.parse(readFileSync(conf, "utf8"));
  const cli = createRequire(import.meta.url).resolve("@tauri-apps/cli/tauri.js");
  for (const command of planBuild(args, { version })) {
    const result = spawnSync(process.execPath, [cli, ...command], {
      stdio: "inherit",
      // Cargo also checks the resolved feature set when the feature comes from configuration.
      env: { ...process.env, RETAKEFORGE_RELEASE_BUNDLE: "1" },
    });
    if (result.error) console.error(result.error.message);
    if (result.status !== 0) return result.status ?? 1;
  }
  return 0;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.exitCode = run(process.argv.slice(2));
}
