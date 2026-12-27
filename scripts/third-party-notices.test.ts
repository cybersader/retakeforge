import { describe, expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import {
  checkNoticesFreshness,
  collectNoticesData,
  parseInputFingerprints,
  renderThirdPartyNotices,
  resolvePackageLicenseFiles,
} from "./generate-third-party-notices.mjs";

const repoRoot = fileURLToPath(new URL("..", import.meta.url));
const generatorScript = join(repoRoot, "scripts", "generate-third-party-notices.mjs");

function countFilesRecursive(dir: string): number {
  let count = 0;
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry);
    if (statSync(full).isDirectory()) count += countFilesRecursive(full);
    else count += 1;
  }
  return count;
}

function makeFixtureRepo(): string {
  const root = mkdtempSync(join(tmpdir(), "rf-notices-fixture-"));
  mkdirSync(join(root, "src-tauri"), { recursive: true });
  mkdirSync(join(root, "src", "assets", "fonts"), { recursive: true });
  mkdirSync(join(root, "node_modules", "lucide-solid"), { recursive: true });
  mkdirSync(join(root, "node_modules", "no-license-pkg"), { recursive: true });
  mkdirSync(join(root, "fake-cargo", "crate-with-lic"), { recursive: true });
  mkdirSync(join(root, "fake-cargo", "crate-no-lic"), { recursive: true });
  mkdirSync(join(root, "fake-cargo", ".cargo", "git", "checkouts", "craft-libs-abc", "1234567", "crates", "craft-video"), {
    recursive: true,
  });

  writeFileSync(join(root, "src-tauri", "Cargo.lock"), "# lockfile v1\n", "utf8");
  writeFileSync(join(root, "src-tauri", "Cargo.toml"), '[package]\nname = "retakeforge"\n', "utf8");
  writeFileSync(join(root, "package.json"), JSON.stringify({ name: "retakeforge", license: "AGPL-3.0-or-later" }), "utf8");
  writeFileSync(
    join(root, "package-lock.json"),
    JSON.stringify({
      lockfileVersion: 3,
      packages: {
        "": { name: "retakeforge" },
        "node_modules/lucide-solid": { version: "1.0.0", license: "ISC" },
        "node_modules/no-license-pkg": { version: "0.2.0", license: "MIT" },
        "node_modules/dev-only": { version: "9.9.9", license: "MIT", dev: true },
      },
    }),
    "utf8",
  );
  writeFileSync(join(root, "src", "assets", "fonts", "inter-variable.woff2"), "dummy-woff2", "utf8");
  writeFileSync(join(root, "src", "assets", "fonts", "OFL.txt"), "Copyright 2016 The Inter Project Authors\nSIL OFL 1.1\n", "utf8");
  writeFileSync(join(root, "node_modules", "lucide-solid", "LICENSE"), "ISC License\nCopyright (c) 2026 Lucide\n", "utf8");
  writeFileSync(join(root, "node_modules", "lucide-solid", "package.json"), JSON.stringify({ name: "lucide-solid", license: "ISC" }), "utf8");
  writeFileSync(join(root, "node_modules", "no-license-pkg", "package.json"), JSON.stringify({ name: "no-license-pkg", license: "MIT" }), "utf8");
  writeFileSync(join(root, "fake-cargo", "crate-with-lic", "LICENSE-MIT"), "MIT License\nCopyright (c) Example Author\n", "utf8");
  writeFileSync(
    join(root, "fake-cargo", ".cargo", "git", "checkouts", "craft-libs-abc", "1234567", "NOTICE"),
    "craft-libs\nCopyright (c) 2026 ArtCraft Team\n",
    "utf8",
  );

  return root;
}

describe("Third-party notices generator and bundling contract", () => {
  test("committed THIRD_PARTY_NOTICES.txt matches current lockfile and asset fingerprints", () => {
    const freshness = checkNoticesFreshness(repoRoot);
    expect(freshness.ok, freshness.reason ?? "notices freshness check failed").toBe(true);

    const cliCheck = spawnSync(process.execPath, [generatorScript, "--check"], {
      cwd: repoRoot,
      encoding: "utf8",
    });
    expect(cliCheck.status, cliCheck.stderr).toBe(0);
  });

  // The notices are made from package-lock.json, but releases are installed with bun.
  test("both lockfiles name the same version of every package in the app", () => {
    const listed = spawnSync(process.execPath, ["bun.lockb"], { cwd: repoRoot, encoding: "utf8" });
    expect(listed.status, listed.stderr).toBe(0);
    const built = new Map<string, string[]>();
    for (const [, name, version] of listed.stdout.matchAll(/^"?((?:@[^/\s"]+\/)?[^@\s"]+)@.*:\n {2}version "([^"]+)"/gm)) {
      built.set(name, [...(built.get(name) ?? []), version]);
    }
    const { packages } = JSON.parse(readFileSync(join(repoRoot, "package-lock.json"), "utf8")) as {
      packages: Record<string, { version: string; dev?: boolean; devOptional?: boolean }>;
    };
    const shipped = Object.entries(packages).filter(([path, info]) => path && !info.dev && !info.devOptional);
    expect(shipped.length).toBeGreaterThan(3);
    for (const [path, info] of shipped) {
      const name = path.replace(/^.*node_modules\//, "");
      expect(built.get(name), `${name} in bun.lockb`).toEqual([info.version]);
    }
  });

  test("staleness check fails when Cargo.lock or package-lock.json changes", () => {
    const root = makeFixtureRepo();
    try {
      const mockCargoMetadata = JSON.stringify({
        packages: [
          {
            id: "root",
            name: "retakeforge",
            version: "0.1.0",
            license: "AGPL-3.0-or-later",
            manifest_path: join(root, "src-tauri", "Cargo.toml"),
          },
          {
            id: "crate-with-lic",
            name: "crate-with-lic",
            version: "1.0.0",
            license: "MIT",
            authors: ["Example Author"],
            repository: "https://example.invalid/crate-with-lic",
            manifest_path: join(root, "fake-cargo", "crate-with-lic", "Cargo.toml"),
          },
        ],
        resolve: {
          root: "root",
          nodes: [
            { id: "root", deps: [{ pkg: "crate-with-lic", dep_kinds: [{ kind: null }] }] },
            { id: "crate-with-lic", deps: [] },
          ],
        },
      });

      const data = collectNoticesData(root, {
        targets: ["x86_64-unknown-linux-gnu"],
        runCargo: () => mockCargoMetadata,
      });
      const rendered = renderThirdPartyNotices(data);
      writeFileSync(join(root, "THIRD_PARTY_NOTICES.txt"), rendered, "utf8");

      expect(checkNoticesFreshness(root).ok).toBe(true);
      expect(Object.keys(parseInputFingerprints(rendered))).toContain("src-tauri/Cargo.lock");

      writeFileSync(join(root, "src-tauri", "Cargo.lock"), "# lockfile v2 modified\n", "utf8");
      const staleCargo = checkNoticesFreshness(root);
      expect(staleCargo.ok).toBe(false);
      expect(staleCargo.reason).toContain("src-tauri/Cargo.lock");

      const cliCheck = spawnSync(
        process.execPath,
        [generatorScript, "--root", root, "--check"],
        { encoding: "utf8" },
      );
      expect(cliCheck.status).toBe(1);
      expect(cliCheck.stderr).toContain("src-tauri/Cargo.lock");

      writeFileSync(join(root, "src-tauri", "Cargo.lock"), "# lockfile v1\n", "utf8");
      writeFileSync(join(root, "package-lock.json"), JSON.stringify({ lockfileVersion: 3, packages: {} }), "utf8");
      const staleNpm = checkNoticesFreshness(root);
      expect(staleNpm.ok).toBe(false);
      expect(staleNpm.reason).toContain("package-lock.json");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("lists missing license files clearly without inventing text and inherits git workspace notices", () => {
    const root = makeFixtureRepo();
    try {
      const craftCrateDir = join(
        root,
        "fake-cargo",
        ".cargo",
        "git",
        "checkouts",
        "craft-libs-abc",
        "1234567",
        "crates",
        "craft-video",
      );
      const workspaceResolved = resolvePackageLicenseFiles(craftCrateDir);
      expect(workspaceResolved.inheritedFromWorkspace).toBe(true);
      expect(workspaceResolved.files.map((f) => f.endsWith("NOTICE"))).toEqual([true]);

      const mockCargoMetadata = JSON.stringify({
        packages: [
          {
            id: "root",
            name: "retakeforge",
            version: "0.1.0",
            license: "AGPL-3.0-or-later",
            manifest_path: join(root, "src-tauri", "Cargo.toml"),
          },
          {
            id: "crate-with-lic",
            name: "crate-with-lic",
            version: "1.0.0",
            license: "MIT",
            manifest_path: join(root, "fake-cargo", "crate-with-lic", "Cargo.toml"),
          },
          {
            id: "crate-no-lic",
            name: "crate-no-lic",
            version: "0.4.0",
            license: "BSD-3-Clause",
            authors: ["Upstream Author"],
            repository: "https://example.invalid/crate-no-lic",
            manifest_path: join(root, "fake-cargo", "crate-no-lic", "Cargo.toml"),
          },
          {
            id: "craft-video",
            name: "craft-video",
            version: "0.1.0",
            license: "MIT OR Apache-2.0",
            manifest_path: join(craftCrateDir, "Cargo.toml"),
          },
          {
            id: "dev-only-crate",
            name: "dev-only-crate",
            version: "9.0.0",
            license: "MIT",
            manifest_path: join(root, "fake-cargo", "crate-no-lic", "Cargo.toml"),
          },
        ],
        resolve: {
          root: "root",
          nodes: [
            {
              id: "root",
              deps: [
                { pkg: "crate-with-lic", dep_kinds: [{ kind: null }] },
                { pkg: "crate-no-lic", dep_kinds: [{ kind: null }] },
                { pkg: "craft-video", dep_kinds: [{ kind: null }] },
                { pkg: "dev-only-crate", dep_kinds: [{ kind: "dev" }] },
              ],
            },
            { id: "crate-with-lic", deps: [] },
            { id: "crate-no-lic", deps: [] },
            { id: "craft-video", deps: [] },
            { id: "dev-only-crate", deps: [] },
          ],
        },
      });

      const data = collectNoticesData(root, {
        targets: ["x86_64-unknown-linux-gnu"],
        runCargo: () => mockCargoMetadata,
      });

      expect(data.counts.total).toBe(6);
      expect(data.counts.covered).toBe(4);
      expect(data.counts.missingLicenseFiles).toBe(2);
      expect(data.missingLicenseFiles.map((m: { name: string }) => m.name).sort()).toEqual([
        "crate-no-lic",
        "no-license-pkg",
      ]);

      const rendered = renderThirdPartyNotices(data);
      expect(rendered).toContain("PACKAGES WITH DECLARED SPDX LICENSE BUT NO BUNDLED LICENSE FILE ON DISK");
      expect(rendered).toContain("crate-no-lic@0.4.0 | License: BSD-3-Clause");
      expect(rendered).toContain("no-license-pkg@0.2.0 | License: MIT");
      expect(rendered).toContain("craft-video@0.1.0 (MIT OR Apache-2.0) [NOTICE (workspace root)]");
      expect(rendered).toContain("LibraryIcons.tsx");
      expect(rendered).not.toContain("dev-only-crate");
      expect(rendered).not.toContain("dev-only@9.9.9");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("committed THIRD_PARTY_NOTICES.txt covers Inter OFL, Lucide + LibraryIcons, craft-libs, and MPL-2.0 crates", () => {
    const notices = readFileSync(join(repoRoot, "THIRD_PARTY_NOTICES.txt"), "utf8");
    expect(notices).toContain("Copyright 2016 The Inter Project Authors (https://github.com/rsms/inter)");
    expect(notices).toContain("SIL OPEN FONT LICENSE Version 1.1");
    expect(notices).toContain("lucide-solid@");
    expect(notices).toContain("src/components/library/LibraryIcons.tsx");
    expect(notices).toContain("Copyright (c) 2026 Lucide Icons and Contributors");
    expect(notices).toContain("craft-media@0.1.0");
    expect(notices).toContain("craft-video@0.1.0");
    expect(notices).toContain("craft-audio@0.1.0");
    expect(notices).toContain("Copyright (c) 2026 ArtCraft Team and the craft-libs contributors");
    expect(notices).toContain("jpeg-encoder@");
    expect(notices).toContain("MPL-2.0 SOURCE CODE AVAILABILITY");
    expect(notices).toContain("cssparser@");
    expect(notices).toContain("selectors@");
  });

  test("tauri.conf.json bundle license and resource paths resolve on disk", () => {
    const tauriDir = join(repoRoot, "src-tauri");
    const conf = JSON.parse(readFileSync(join(tauriDir, "tauri.conf.json"), "utf8"));

    expect(conf.bundle?.license).toBe("AGPL-3.0-or-later");
    // No license page: it is not required, and it would add a step to the macOS disk image build.
    expect(conf.bundle?.licenseFile).toBeUndefined();

    expect(Array.isArray(conf.bundle?.resources)).toBe(true);
    expect(conf.bundle.resources).toContain("../LICENSE");
    expect(conf.bundle.resources).toContain("../THIRD_PARTY_NOTICES.txt");
    expect(conf.bundle.resources).toContain("../src/assets/fonts/OFL.txt");

    for (const resource of conf.bundle.resources as string[]) {
      const globIdx = resource.indexOf("*");
      const basePath = globIdx === -1 ? resource : resource.slice(0, globIdx).replace(/\/+$/, "");
      const absPath = resolve(tauriDir, basePath);
      expect(existsSync(absPath), `bundle resource path does not exist: ${resource} -> ${absPath}`).toBe(true);
      if (globIdx !== -1) {
        expect(countFilesRecursive(absPath), `glob resource dir is empty: ${resource}`).toBeGreaterThan(0);
      } else {
        expect(statSync(absPath).isFile(), `direct resource is not a file: ${resource}`).toBe(true);
      }
    }
  });

  test("vendored native transcription Apache-2.0 texts exist without mutating pinned vendor closure", () => {
    const nativeDir = join(repoRoot, "src-tauri", "native", "transcription");
    const apacheText = readFileSync(join(nativeDir, "LICENSE-APACHE-2.0"), "utf8");
    const llvmText = readFileSync(join(nativeDir, "LICENSE-APACHE-2.0-WITH-LLVM-exception"), "utf8");
    expect(apacheText).toContain("Apache License");
    expect(apacheText).toContain("Version 2.0, January 2004");
    expect(llvmText).toContain("LLVM Exceptions to the Apache 2.0 License");

    const manifest = JSON.parse(readFileSync(join(nativeDir, "source-manifest.json"), "utf8"));
    const vendorFileCount = countFilesRecursive(join(nativeDir, "vendor"));
    expect(vendorFileCount).toBe(manifest.closure.fileCount);
  });

  test("project license identifiers agree on AGPL-3.0-or-later", () => {
    const cargoToml = readFileSync(join(repoRoot, "src-tauri", "Cargo.toml"), "utf8");
    const pkgJson = JSON.parse(readFileSync(join(repoRoot, "package.json"), "utf8"));
    const tauriConf = JSON.parse(readFileSync(join(repoRoot, "src-tauri", "tauri.conf.json"), "utf8"));
    const readme = readFileSync(join(repoRoot, "README.md"), "utf8");
    const transcriptUi = readFileSync(
      join(repoRoot, "src", "components", "transcript", "TakeTranscriptControls.tsx"),
      "utf8",
    );

    expect(cargoToml).toContain('license = "AGPL-3.0-or-later"');
    expect(pkgJson.license).toBe("AGPL-3.0-or-later");
    expect(tauriConf.bundle.license).toBe("AGPL-3.0-or-later");
    expect(readme).toContain("AGPL-3.0-or-later");
    expect(existsSync(join(repoRoot, "CLA.md"))).toBe(false);
    expect(transcriptUi).not.toContain("Bundled references: transcription/THIRD_PARTY_NOTICES.txt");
  });
});
