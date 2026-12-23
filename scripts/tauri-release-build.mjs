import { spawnSync } from "node:child_process";
import { createRequire } from "node:module";

const args = process.argv.slice(2);
const namesLibav = (list) => list?.split(/[\s,]+/).some(
  (feature) => feature === "media-libav" || feature.endsWith("/media-libav"),
);
const requestsLibav = args.some((arg, i) => {
  if (arg === "--all-features") return true;
  if (arg === "--features" || arg === "-f") return namesLibav(args[i + 1]);
  if (arg.startsWith("--features=")) return namesLibav(arg.slice("--features=".length));
  if (arg.startsWith("-f")) return namesLibav(arg.slice(2).replace(/^=/, ""));
  return false;
});

if (requestsLibav) {
  console.error("media-libav is developer-only and cannot be bundled. Remove the feature or use bun run tauri:dev:libav.");
  process.exitCode = 1;
} else {
  const cli = createRequire(import.meta.url).resolve("@tauri-apps/cli/tauri.js");
  const result = spawnSync(process.execPath, [cli, "build", ...args], {
    stdio: "inherit",
    // Cargo also checks the resolved feature set when the feature comes from configuration.
    env: { ...process.env, RETAKEFORGE_RELEASE_BUNDLE: "1" },
  });
  if (result.error) console.error(result.error.message);
  process.exitCode = result.status ?? 1;
}
