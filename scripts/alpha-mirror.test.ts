import { describe, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import http from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  packMirror,
  parseByteRange,
  parseMirrorArgs,
  resolveAllowlistedAsset,
  selectAddresses,
  startMirrorServer,
  verifyMirror,
} from "./alpha-mirror.mjs";
import { generateChecksums } from "./release-assets.mjs";

function withTempDir(run: (dir: string) => Promise<void> | void) {
  const dir = mkdtempSync(join(tmpdir(), "rf-alpha-mirror-"));
  return Promise.resolve()
    .then(() => run(dir))
    .finally(() => rmSync(dir, { recursive: true, force: true }));
}

function seedSignedArtifacts(dir: string, version = "0.2.0-alpha.1") {
  const payloads: Record<string, string> = {
    [`RetakeForge_${version}_amd64.AppImage`]: "0123456789abcdefghijklmnopqrstuvwxyz",
    [`RetakeForge_${version}_amd64.AppImage.sig`]: "linux-minisign-signature-data\n",
    [`RetakeForge_${version}_amd64.deb`]: "deb-installer-bytes",
    [`RetakeForge_${version}_x64-setup.exe`]: "windows-nsis-installer-bytes",
    [`RetakeForge_${version}_x64-setup.exe.sig`]: "windows-minisign-signature-data\n",
    "RetakeForge.app.tar.gz": "macos-tarball-bytes",
    "RetakeForge.app.tar.gz.sig": "macos-minisign-signature-data\n",
  };
  for (const [name, content] of Object.entries(payloads)) {
    writeFileSync(join(dir, name), content, "utf8");
  }
  return payloads;
}

function rawHttpRequest(port: number, path: string, headers: Record<string, string> = {}, method = "GET") {
  return new Promise<{ status: number; headers: http.IncomingHttpHeaders; body: string }>((resolveReq, rejectReq) => {
    const req = http.request({ host: "127.0.0.1", port, path, method, headers }, res => {
      const chunks: Buffer[] = [];
      res.on("data", chunk => chunks.push(Buffer.from(chunk)));
      res.on("end", () => {
        resolveReq({
          status: res.statusCode ?? 0,
          headers: res.headers,
          body: Buffer.concat(chunks).toString("utf8"),
        });
      });
    });
    req.on("error", rejectReq);
    req.end();
  });
}

describe("alpha-mirror CLI argument and address selection", () => {
  test("validates ports and channel names", () => {
    expect(parseMirrorArgs(["serve", "--root", "./m", "--port", "8092", "--channel", "alpha"]).flags).toMatchObject({
      root: "./m",
      port: 8092,
      channel: "alpha",
    });
    expect(() => parseMirrorArgs(["serve", "--port", "70000"])).toThrow(/Invalid port/);
    expect(() => parseMirrorArgs(["serve", "--channel", "nightly"])).toThrow(/Invalid channel/);
  });

  test("defaults to loopback, selects Tailscale cleanly, and rejects ambiguous LAN", () => {
    const loop = selectAddresses({ interfaces: {} });
    expect(loop.bindHost).toBe("127.0.0.1");
    expect(loop.mode).toBe("loopback");

    const ts = selectAddresses({
      tailscale: true,
      port: 8092,
      interfaces: {},
      tailscaleProbe: () => ({ dnsName: "coach-box.tailnet.ts.net", ipv4: "100.88.12.34" }),
    });
    expect(ts.bindHost).toBe("100.88.12.34");
    expect(ts.urls).toEqual(["http://coach-box.tailnet.ts.net:8092"]);
    expect(ts.httpsHint).toContain("https://coach-box.tailnet.ts.net/rf-alpha");

    expect(() =>
      selectAddresses({
        tailscale: true,
        interfaces: {},
        tailscaleProbe: () => ({ dnsName: "", ipv4: "" }),
      }),
    ).toThrow(/Tailscale/);

    const singleLan = selectAddresses({
      lan: true,
      interfaces: {
        wlan0: [{ address: "192.168.1.42", family: "IPv4", internal: false }],
      },
    });
    expect(singleLan.bindHost).toBe("192.168.1.42");
    expect(singleLan.mode).toBe("lan");

    expect(() =>
      selectAddresses({
        lan: true,
        interfaces: {
          wlan0: [{ address: "192.168.1.42", family: "IPv4", internal: false }],
          eth0: [{ address: "10.0.0.5", family: "IPv4", internal: false }],
        },
      }),
    ).toThrow(/Multiple private LAN interfaces/);

    const ipv6 = selectAddresses({ host: "::1", port: 8092, interfaces: {} });
    expect(ipv6.urls).toEqual(["http://[::1]:8092"]);
  });

  test("parses HTTP byte ranges per RFC 9110", () => {
    expect(parseByteRange("bytes=0-9", 36)).toEqual({ kind: "partial", start: 0, end: 9, length: 10 });
    expect(parseByteRange("bytes=10-", 36)).toEqual({ kind: "partial", start: 10, end: 35, length: 26 });
    expect(parseByteRange("bytes=-6", 36)).toEqual({ kind: "partial", start: 30, end: 35, length: 6 });
    expect(parseByteRange("bytes=100-200", 36)).toEqual({ kind: "unsatisfiable" });
    expect(parseByteRange("bytes=0-1,2-3", 36)).toEqual({ kind: "invalid" });
    expect(parseByteRange("items=0-5", 36)).toEqual({ kind: "invalid" });
  });
});

describe("alpha-mirror pack, verify, and fail-closed tamper detection", () => {
  test("packs signed release, rewrites URLs without changing payload bytes, and verifies cleanly", async () => {
    await withTempDir(async root => {
      const src = join(root, "src");
      const out = join(root, "mirror");
      mkdirSync(src);
      const payloads = seedSignedArtifacts(src, "0.2.0-alpha.1");
      const srcSums = await generateChecksums(src, Object.keys(payloads));
      writeFileSync(join(src, "SHA256SUMS.txt"), srcSums, "utf8");

      const packed = await packMirror({
        fromDir: src,
        outDir: out,
        tag: "v0.2.0-alpha.1",
        channel: "alpha",
        baseUrl: "https://coach-box.tailnet.ts.net/rf-alpha",
        pubDate: "2026-12-20T18:30:00Z",
      });

      expect(packed.manifest.platforms["linux-x86_64"].url).toBe(
        "https://coach-box.tailnet.ts.net/rf-alpha/RetakeForge_0.2.0-alpha.1_amd64.AppImage",
      );
      expect(packed.manifest.platforms["linux-x86_64"].signature).toBe("linux-minisign-signature-data");
      expect(readFileSync(join(out, "RetakeForge_0.2.0-alpha.1_amd64.AppImage"), "utf8")).toBe(
        payloads["RetakeForge_0.2.0-alpha.1_amd64.AppImage"],
      );

      const indexHtml = readFileSync(join(out, "index.html"), "utf8");
      expect(indexHtml).not.toMatch(/[\u00b7\u2022\u2219\u2014]/);

      const verified = await verifyMirror(out, { channel: "alpha" });
      expect(verified.tag).toBe("v0.2.0-alpha.1");
      expect(verified.allowlist.has("/latest-alpha.json")).toBe(true);
      expect(verified.allowlist.has("/SHA256SUMS.txt")).toBe(true);

      await expect(
        packMirror({
          fromDir: src,
          outDir: out,
          tag: "v0.2.0-alpha.1",
          baseUrl: "https://coach-box.tailnet.ts.net/rf-alpha",
        }),
      ).rejects.toThrow(/not empty/);
    });
  });

  test("refuses tampered artifact or wrong channel during verify and serve", async () => {
    await withTempDir(async root => {
      const src = join(root, "src");
      const out = join(root, "mirror");
      mkdirSync(src);
      seedSignedArtifacts(src, "0.2.0-alpha.1");

      await expect(
        packMirror({
          fromDir: src,
          outDir: out,
          tag: "v0.2.0-alpha.1",
          channel: "stable",
          baseUrl: "http://127.0.0.1:8092",
        }),
      ).rejects.toThrow(/Channel mismatch/);

      await packMirror({
        fromDir: src,
        outDir: out,
        tag: "v0.2.0-alpha.1",
        baseUrl: "http://127.0.0.1:8092",
      });

      writeFileSync(join(out, "RetakeForge_0.2.0-alpha.1_amd64.AppImage"), "corrupted", "utf8");
      await expect(verifyMirror(out)).rejects.toThrow(/SHA-256 mismatch/);
      await expect(startMirrorServer({ rootDir: out, port: 0 })).rejects.toThrow(/SHA-256 mismatch/);
    });
  });
});

describe("alpha-mirror HTTP server hardening and byte ranges", () => {
  test("serves verified allowlist, byte ranges, HEAD, CORS, and rejects traversal/dotfiles/symlinks/405", async () => {
    await withTempDir(async root => {
      const src = join(root, "src");
      const out = join(root, "mirror");
      mkdirSync(src);
      seedSignedArtifacts(src, "0.2.0-alpha.1");

      await packMirror({
        fromDir: src,
        outDir: out,
        tag: "v0.2.0-alpha.1",
        baseUrl: "https://coach-box.tailnet.ts.net/rf-alpha",
        pubDate: "2026-12-20T18:30:00Z",
      });

      writeFileSync(join(out, ".env"), "SECRET=do-not-serve", "utf8");
      writeFileSync(join(out, "unlisted.txt"), "not-in-allowlist", "utf8");
      symlinkSync("/etc/hostname", join(out, "linked.txt"));

      const started = await startMirrorServer({
        rootDir: out,
        host: "127.0.0.1",
        port: 0,
        corsOrigin: "https://coach-box.tailnet.ts.net",
      });

      try {
        const indexRes = await rawHttpRequest(started.port, "/");
        expect(indexRes.status).toBe(200);
        expect(indexRes.headers["content-type"]).toContain("text/html");
        expect(indexRes.headers["cache-control"]).toBe("no-store");

        const manifestRes = await rawHttpRequest(started.port, "/latest-alpha.json", {
          Host: "evil.example.invalid:9999",
        });
        expect(manifestRes.status).toBe(200);
        expect(manifestRes.headers["content-type"]).toContain("application/json");
        expect(manifestRes.headers["cache-control"]).toBe("no-store");
        expect(manifestRes.headers["access-control-allow-origin"]).toBe("https://coach-box.tailnet.ts.net");
        const parsedManifest = JSON.parse(manifestRes.body);
        expect(parsedManifest.platforms["linux-x86_64"].url).toContain("coach-box.tailnet.ts.net");
        expect(manifestRes.body).not.toContain("evil.example.invalid");

        const headRes = await rawHttpRequest(
          started.port,
          "/RetakeForge_0.2.0-alpha.1_amd64.AppImage",
          {},
          "HEAD",
        );
        expect(headRes.status).toBe(200);
        expect(headRes.headers["content-length"]).toBe("36");
        expect(headRes.headers["cache-control"]).toContain("immutable");
        expect(headRes.body).toBe("");

        const rangeClosed = await rawHttpRequest(started.port, "/RetakeForge_0.2.0-alpha.1_amd64.AppImage", {
          Range: "bytes=0-9",
        });
        expect(rangeClosed.status).toBe(206);
        expect(rangeClosed.headers["content-range"]).toBe("bytes 0-9/36");
        expect(rangeClosed.body).toBe("0123456789");

        const rangeSuffix = await rawHttpRequest(started.port, "/RetakeForge_0.2.0-alpha.1_amd64.AppImage", {
          Range: "bytes=-6",
        });
        expect(rangeSuffix.status).toBe(206);
        expect(rangeSuffix.body).toBe("uvwxyz");

        const rangeUnsat = await rawHttpRequest(started.port, "/RetakeForge_0.2.0-alpha.1_amd64.AppImage", {
          Range: "bytes=500-600",
        });
        expect(rangeUnsat.status).toBe(416);
        expect(rangeUnsat.headers["content-range"]).toBe("bytes */36");

        const postRes = await rawHttpRequest(started.port, "/latest-alpha.json", {}, "POST");
        expect(postRes.status).toBe(405);

        const optionsRes = await rawHttpRequest(started.port, "/latest-alpha.json", {}, "OPTIONS");
        expect(optionsRes.status).toBe(204);

        for (const badPath of [
          "/../package.json",
          "/%2e%2e/package.json",
          "/..%2fpackage.json",
          "/..%5cpackage.json",
          "/%ZZ",
          "/.env",
          "/unlisted.txt",
          "/linked.txt",
          "/sub/RetakeForge_0.2.0-alpha.1_amd64.AppImage",
        ]) {
          const res = await rawHttpRequest(started.port, badPath);
          expect(res.status, `expected 404 for ${badPath}`).toBe(404);
        }

        expect(resolveAllowlistedAsset("/%2e%2e%2fsecret", started.verified.allowlist)).toBeNull();
      } finally {
        await started.close();
      }
    });
  });
});
