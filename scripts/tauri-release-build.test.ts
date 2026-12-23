import { expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const wrapper = fileURLToPath(new URL("./tauri-release-build.mjs", import.meta.url));

for (const flags of [
  ["--features", "media-libav"],
  ["--debug", "--features=media-craft,media-libav"],
  ["-f", "retakeforge/media-libav"],
  ["-fmedia-libav"],
  ["--", "--all-features"],
]) {
  test(`release build rejects ${flags.join(" ")}`, () => {
    const result = spawnSync("node", [wrapper, ...flags], { encoding: "utf8" });
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("media-libav is developer-only and cannot be bundled");
  });
}
