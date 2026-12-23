import { expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { planBuild, rpmVersion } from "./tauri-release-build.mjs";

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

test("the .rpm version has no hyphen and leaves room for the final release", () => {
  expect(rpmVersion("0.1.0-alpha.7")).toEqual({ version: "0.1.0", release: "0.alpha.7" });
  expect(rpmVersion("0.2.0-beta.12")).toEqual({ version: "0.2.0", release: "0.beta.12" });
  expect(rpmVersion("1.0.0")).toEqual({ version: "1.0.0", release: "1" });
  expect(() => rpmVersion("1.0.0-rc.1")).toThrow(/RPM version/);
});

test("only the .rpm is packaged with RPM version metadata, from the binary already built", () => {
  const [build, rpm, ...more] = planBuild(
    ["--ci", "--no-sign", "--bundles", "appimage,deb,rpm", "--config", "overlay.json"],
    { version: "0.1.0-alpha.7", platform: "linux" },
  );
  expect(more).toEqual([]);
  expect(build).toEqual(["build", "--ci", "--no-sign", "--config", "overlay.json", "--bundles", "appimage,deb"]);
  expect(rpm.slice(0, 8)).toEqual(["bundle", "--ci", "--no-sign", "--config", "overlay.json", "--bundles", "rpm", "--config"]);
  expect(JSON.parse(rpm[8])).toEqual({ version: "0.1.0", bundle: { linux: { rpm: { release: "0.alpha.7" } } } });
});

test("a Linux build without --bundles still gets a correctly versioned .rpm", () => {
  const plan = planBuild(["--features", "x", "--", "--locked"], { version: "1.2.3", platform: "linux" });
  expect(plan[0]).toEqual(["build", "--features", "x", "--bundles", "appimage,deb", "--", "--locked"]);
  expect(plan[1].slice(0, 3)).toEqual(["bundle", "--bundles", "rpm"]);
});

test("builds without an .rpm are passed through unchanged", () => {
  const options = { version: "0.1.0-alpha.7", platform: "win32" };
  for (const args of [[], ["--ci", "--bundles", "nsis"], ["--no-bundle"], ["--bundles=app,dmg"]]) {
    expect(planBuild(args, options)).toEqual([["build", ...args]]);
  }
  expect(planBuild(["-b", "rpm"], options)[0]).toEqual(["build", "--no-bundle"]);
});
