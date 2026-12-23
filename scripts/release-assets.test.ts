import { describe, expect, test } from "bun:test";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  assembleRelease,
  assertMonotonicPromotion,
  buildChannelManifest,
  collectReleaseInventory,
  compareSemver,
  generateChecksums,
  parseReleaseTag,
  shouldCascadeStable,
  verifyChecksums,
} from "./release-assets.mjs";

function withTempDir(run: (dir: string) => Promise<void> | void) {
  const dir = mkdtempSync(join(tmpdir(), "rf-release-assets-"));
  return Promise.resolve()
    .then(() => run(dir))
    .finally(() => rmSync(dir, { recursive: true, force: true }));
}

// Same layout as a real Tauri .sig file; only the signed filename matters to these tests.
function fakeSig(signedName: string) {
  const text = `untrusted comment: signature from tauri secret key\nRUTEST\ntrusted comment: timestamp:1797992511\tfile:${signedName}\nTEST\n`;
  return Buffer.from(text).toString("base64");
}

function seedSignedReleaseDir(dir: string, version = "0.2.0-alpha.1") {
  const files: Record<string, string> = {
    [`RetakeForge_${version}_amd64.AppImage`]: "appimage-binary-bytes-v1",
    [`RetakeForge_${version}_amd64.AppImage.sig`]: `${fakeSig(`RetakeForge_${version}_amd64.AppImage`)}\n`,
    [`RetakeForge_${version}_amd64.deb`]: "deb-package-bytes-v1",
    [`RetakeForge_${version}_x86_64.rpm`]: "rpm-package-bytes-v1",
    [`RetakeForge_${version}_x86_64.rpm.sig`]: `${fakeSig(`RetakeForge_${version}_x86_64.rpm`)}\n`,
    [`RetakeForge_${version}_x64-setup.exe`]: "nsis-installer-bytes-v1",
    [`RetakeForge_${version}_x64-setup.exe.sig`]: `${fakeSig(`RetakeForge_${version}_x64-setup.exe`)}\n`,
    [`RetakeForge_${version}_aarch64.app.tar.gz`]: "macos-updater-tarball-v1",
    [`RetakeForge_${version}_aarch64.app.tar.gz.sig`]: `${fakeSig(`RetakeForge_${version}_aarch64.app.tar.gz`)}\n`,
    [`RetakeForge_${version}_aarch64.dmg`]: "macos-dmg-bytes-v1",
  };
  for (const [name, content] of Object.entries(files)) {
    writeFileSync(join(dir, name), content, "utf8");
  }
  return files;
}

describe("release tag parsing and SemVer monotonicity", () => {
  test("parses alpha, beta, and stable tags with exact channel flags", () => {
    expect(parseReleaseTag("v0.2.0-alpha.1")).toMatchObject({
      tag: "v0.2.0-alpha.1",
      version: "0.2.0-alpha.1",
      channel: "alpha",
      manifestFilename: "latest-alpha.json",
      holderTag: "channel-alpha",
      prerelease: true,
      makeLatest: false,
    });
    expect(parseReleaseTag("v0.2.0-beta.12")).toMatchObject({
      tag: "v0.2.0-beta.12",
      version: "0.2.0-beta.12",
      channel: "beta",
      manifestFilename: "latest-beta.json",
      holderTag: "channel-beta",
      prerelease: true,
      makeLatest: false,
    });
    expect(parseReleaseTag("v1.0.0")).toMatchObject({
      tag: "v1.0.0",
      version: "1.0.0",
      channel: "stable",
      manifestFilename: "latest-stable.json",
      holderTag: "channel-stable",
      prerelease: false,
      makeLatest: true,
    });
  });

  test("rejects malformed, unprefixed, or unknown-channel tags", () => {
    for (const bad of ["0.2.0", "v0.2", "v0.2.0-rc.1", "v0.2.0-alpha", "v0.2.0-alpha.01", "feat/ci-cd"]) {
      expect(() => parseReleaseTag(bad)).toThrow();
    }
  });

  test("orders SemVer 2.0.0 numerically and promotes stable over prereleases", () => {
    expect(compareSemver("0.2.0-alpha.10", "0.2.0-alpha.2")).toBe(1);
    expect(compareSemver("0.2.0-beta.1", "0.2.0-alpha.99")).toBe(1);
    expect(compareSemver("0.2.0", "0.2.0-beta.5")).toBe(1);
    expect(compareSemver("0.2.0", "0.2.0")).toBe(0);
    expect(compareSemver("0.2.0", "0.3.0-alpha.1")).toBe(-1);

    expect(assertMonotonicPromotion("0.2.0-alpha.2", "0.2.0-alpha.1", "alpha")).toBe(true);
    expect(() => assertMonotonicPromotion("0.2.0-alpha.1", "0.2.0-alpha.1", "alpha")).toThrow(/non-monotonic/);
    expect(() => assertMonotonicPromotion("0.2.0-alpha.1", "0.2.0-alpha.2", "alpha")).toThrow(/non-monotonic/);

    expect(shouldCascadeStable("0.2.0", "0.2.0-alpha.3")).toBe(true);
    expect(shouldCascadeStable("0.2.0", "0.3.0-alpha.1")).toBe(false);
    expect(shouldCascadeStable("0.2.0", null)).toBe(true);
  });
});

describe("release assembly, manifest schema, and checksums", () => {
  test("assembles Tauri v2 static manifest and deterministic sorted SHA256SUMS.txt", async () => {
    await withTempDir(async root => {
      const src = join(root, "in");
      const out = join(root, "out");
      mkdirSync(src);
      seedSignedReleaseDir(src, "0.2.0-alpha.1");

      const result = await assembleRelease({
        tag: "v0.2.0-alpha.1",
        inputDir: src,
        outDir: out,
        baseUrl: "https://github.com/cybersader/retakeforge/releases/download/v0.2.0-alpha.1",
        pubDate: "2026-12-20T18:00:00Z",
        currentChannelVersion: "0.1.0-alpha.9",
      });

      expect(result.manifest?.version).toBe("0.2.0-alpha.1");
      expect(Object.keys(result.manifest?.platforms ?? {})).toEqual([
        "darwin-aarch64",
        "linux-x86_64",
        "windows-x86_64",
      ]);
      expect(result.manifest?.platforms["linux-x86_64"]).toEqual({
        signature: fakeSig("RetakeForge_0.2.0-alpha.1_amd64.AppImage"),
        url: "https://github.com/cybersader/retakeforge/releases/download/v0.2.0-alpha.1/RetakeForge_0.2.0-alpha.1_amd64.AppImage",
      });

      const sumsText = readFileSync(join(out, "SHA256SUMS.txt"), "utf8");
      expect(sumsText).not.toContain("SHA256SUMS.txt");
      expect(sumsText).toContain("latest-alpha.json");
      const verified = await verifyChecksums(out, sumsText);
      expect(verified.size).toBe(11);
      // The .rpm is a manual installer: published, signed and listed, but never an updater payload.
      expect([...verified.keys()]).toContain("RetakeForge_0.2.0-alpha.1_x86_64.rpm");
      expect([...verified.keys()]).toContain("RetakeForge_0.2.0-alpha.1_x86_64.rpm.sig");
      expect(JSON.stringify(result.manifest)).not.toContain(".rpm");
    });
  });

  test("fails closed on missing signature, empty signature, duplicate platform, missing platform, or symlink", async () => {
    await withTempDir(async dir => {
      seedSignedReleaseDir(dir);
      writeFileSync(join(dir, "RetakeForge_0.2.0-alpha.1_amd64.AppImage.sig"), "   \n", "utf8");
      expect(() => collectReleaseInventory(dir)).toThrow(/Missing or empty signature/);
    });

    await withTempDir(async dir => {
      seedSignedReleaseDir(dir);
      writeFileSync(join(dir, "RetakeForge_extra_amd64.AppImage"), "dup", "utf8");
      writeFileSync(join(dir, "RetakeForge_extra_amd64.AppImage.sig"), "sig", "utf8");
      expect(() => collectReleaseInventory(dir)).toThrow(/Duplicate updater payload/);
    });

    await withTempDir(async dir => {
      writeFileSync(join(dir, "RetakeForge_0.2.0-alpha.1_amd64.AppImage"), "ok", "utf8");
      writeFileSync(join(dir, "RetakeForge_0.2.0-alpha.1_amd64.AppImage.sig"), "sig", "utf8");
      expect(() => collectReleaseInventory(dir)).toThrow(/Missing required platform/);
    });

    await withTempDir(async dir => {
      seedSignedReleaseDir(dir);
      symlinkSync("/etc/hostname", join(dir, "evil.deb"));
      expect(() => collectReleaseInventory(dir)).toThrow(/symlink/i);
    });
  });

  test("refuses to publish a payload that installed apps would reject as unversioned or relabelled", async () => {
    const version = "0.2.0-alpha.1";
    const mac = `RetakeForge_${version}_aarch64.app.tar.gz`;
    const linux = `RetakeForge_${version}_amd64.AppImage`;
    const cases: [string, string, string][] = [
      // Tauri's own macOS name, as shipped in alpha.4 and alpha.5.
      [mac, "RetakeForge.app.tar.gz", "RetakeForge.app.tar.gz"],
      // Renamed after signing.
      [mac, mac, "RetakeForge.app.tar.gz"],
      // Left over from an older build.
      [linux, linux, "RetakeForge_0.1.0-alpha.9_amd64.AppImage"],
    ];
    for (const [original, filename, signedName] of cases) {
      await withTempDir(async root => {
        const src = join(root, "in");
        const out = join(root, "out");
        mkdirSync(src);
        seedSignedReleaseDir(src, version);
        rmSync(join(src, original));
        rmSync(join(src, `${original}.sig`));
        writeFileSync(join(src, filename), "payload", "utf8");
        writeFileSync(join(src, `${filename}.sig`), fakeSig(signedName), "utf8");
        await expect(
          assembleRelease({ tag: `v${version}`, inputDir: src, outDir: out, baseUrl: "https://example.ts.net/rf" }),
        ).rejects.toThrow(/Installed apps would refuse/);
        expect(existsSync(out)).toBe(false);
      });
    }
  });

  test("verifyChecksums detects tampered file bytes", async () => {
    await withTempDir(async dir => {
      writeFileSync(join(dir, "installer.AppImage"), "original-bytes", "utf8");
      const sums = await generateChecksums(dir, ["installer.AppImage"]);
      expect((await verifyChecksums(dir, sums)).size).toBe(1);
      writeFileSync(join(dir, "installer.AppImage"), "tampered-bytes", "utf8");
      await expect(verifyChecksums(dir, sums)).rejects.toThrow(/SHA-256 mismatch/);
    });
  });

  test("buildChannelManifest preserves exact signature and rejects empty signature", () => {
    const manifest = buildChannelManifest({
      tag: "v0.2.0-beta.1",
      baseUrl: "https://example.ts.net/rf/",
      pubDate: "2026-12-20T19:00:00Z",
      platforms: {
        "linux-x86_64": { filename: "RetakeForge_0.2.0-beta.1_amd64.AppImage", signature: "sig-line-1\nsig-line-2" },
      },
    });
    expect(manifest.platforms["linux-x86_64"].signature).toBe("sig-line-1\nsig-line-2");
    expect(manifest.platforms["linux-x86_64"].url).toBe(
      "https://example.ts.net/rf/RetakeForge_0.2.0-beta.1_amd64.AppImage",
    );
    expect(() =>
      buildChannelManifest({
        tag: "v0.2.0-beta.1",
        baseUrl: "https://example.ts.net/rf",
        platforms: { "linux-x86_64": { filename: "a.AppImage", signature: "   " } },
      }),
    ).toThrow(/Missing signature/);
  });
});
