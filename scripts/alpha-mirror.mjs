#!/usr/bin/env node
/**
 * RetakeForge zero-dependency offline alpha/beta venue mirror.
 *
 * Packs, verifies, and serves signed static release artifacts, channel manifests,
 * and SHA256SUMS.txt over local LAN or Tailscale when venue Wi-Fi is weak or offline.
 *
 * Trust model (P07, P09):
 *   - Untrusted relay: never signs, never reads TAURI_SIGNING_* or GITHUB_TOKEN.
 *   - Fail-closed: verifies SHA256SUMS.txt and manifest signatures before serving.
 *   - Allowlist only: never resolves arbitrary URL paths against the filesystem.
 *   - Loopback default (127.0.0.1:8092); explicit --tailscale or --lan required to expose.
 */
import { execSync } from "node:child_process";
import {
  copyFileSync,
  createReadStream,
  existsSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  statSync,
  writeFileSync,
} from "node:fs";
import http from "node:http";
import { networkInterfaces } from "node:os";
import { extname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import {
  assertSafeFilename,
  buildChannelManifest,
  CHANNELS,
  collectReleaseInventory,
  generateChecksums,
  parseReleaseTag,
  REQUIRED_PLATFORMS,
  verifyChecksums,
} from "./release-assets.mjs";

const DEFAULT_HOST = "127.0.0.1";
const DEFAULT_PORT = 8092;

const MIME_BY_EXT = {
  ".json": "application/json; charset=utf-8",
  ".txt": "text/plain; charset=utf-8",
  ".sig": "text/plain; charset=utf-8",
  ".html": "text/html; charset=utf-8",
  ".exe": "application/vnd.microsoft.portable-executable",
  ".msi": "application/x-msi",
  ".deb": "application/vnd.debian.binary-package",
  ".rpm": "application/x-rpm",
  ".dmg": "application/x-apple-diskimage",
  ".gz": "application/gzip",
  ".zip": "application/zip",
  ".appimage": "application/octet-stream",
};

export function contentTypeFor(filename) {
  const lower = filename.toLowerCase();
  if (lower.endsWith(".appimage")) return MIME_BY_EXT[".appimage"];
  return MIME_BY_EXT[extname(lower)] ?? "application/octet-stream";
}

export function cacheControlFor(filename) {
  if (
    filename === "SHA256SUMS.txt" ||
    filename === "index.html" ||
    /^latest-(alpha|beta|stable)\.json$/.test(filename)
  ) {
    return "no-store";
  }
  return "public, max-age=31536000, immutable";
}

export function parseMirrorArgs(argv) {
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
  const command = positionals[0] ?? "";
  if (flags.port !== undefined) {
    const port = Number(flags.port);
    if (!Number.isInteger(port) || port < 0 || port > 65535) {
      throw new Error(`Invalid port: "${flags.port}". Expected an integer between 0 and 65535.`);
    }
    flags.port = port;
  }
  if (flags.channel !== undefined && !CHANNELS.includes(flags.channel)) {
    throw new Error(`Invalid channel "${flags.channel}". Expected one of: ${CHANNELS.join(", ")}.`);
  }
  return { command, positionals: positionals.slice(1), flags };
}

export function formatHostForUrl(host) {
  if (host.includes(":") && !host.startsWith("[")) {
    return `[${host}]`;
  }
  return host;
}

export function isTailscaleIp(address) {
  const parts = String(address).split(".").map(Number);
  return parts.length === 4 && parts[0] === 100 && parts[1] >= 64 && parts[1] <= 127;
}

export function isPrivateLanIp(address) {
  const parts = String(address).split(".").map(Number);
  if (parts.length !== 4 || parts.some(n => !Number.isInteger(n) || n < 0 || n > 255)) return false;
  if (parts[0] === 10) return true;
  if (parts[0] === 172 && parts[1] >= 16 && parts[1] <= 31) return true;
  if (parts[0] === 192 && parts[1] === 168) return true;
  return false;
}

export function defaultTailscaleProbe() {
  try {
    const raw = execSync("tailscale status --json", { stdio: "pipe", timeout: 3000 }).toString("utf8");
    const parsed = JSON.parse(raw);
    const dnsName = parsed?.Self?.DNSName ? String(parsed.Self.DNSName).replace(/\.$/, "") : "";
    const ips = Array.isArray(parsed?.Self?.TailscaleIPs) ? parsed.Self.TailscaleIPs : [];
    const ipv4 = ips.find(ip => isTailscaleIp(ip)) ?? "";
    return { dnsName, ipv4 };
  } catch {
    return { dnsName: "", ipv4: "" };
  }
}

export function selectAddresses({
  host,
  port = DEFAULT_PORT,
  lan = false,
  tailscale = false,
  interfaces = networkInterfaces(),
  tailscaleProbe = defaultTailscaleProbe,
} = {}) {
  if (lan && tailscale) {
    throw new Error("Choose either --lan or --tailscale, not both.");
  }
  if (host && (lan || tailscale)) {
    throw new Error("Do not combine explicit --host with --lan or --tailscale.");
  }

  const allAddrs = [];
  for (const [ifaceName, entries] of Object.entries(interfaces ?? {})) {
    for (const entry of entries ?? []) {
      if (!entry || entry.internal) continue;
      if (entry.family === "IPv4" || entry.family === 4) {
        allAddrs.push({ ifaceName, address: entry.address });
      }
    }
  }

  if (tailscale) {
    const ts = tailscaleProbe();
    const ifaceTs = allAddrs.find(item => isTailscaleIp(item.address))?.address ?? "";
    const bindHost = ts.ipv4 || ifaceTs;
    if (!bindHost) {
      throw new Error("Tailscale interface not found or Tailscale is offline.");
    }
    const displayHost = ts.dnsName || bindHost;
    return {
      mode: "tailscale",
      bindHost,
      port,
      urls: [`http://${formatHostForUrl(displayHost)}:${port}`],
      httpsHint: ts.dnsName
        ? `tailscale serve --bg --set-path=/rf-alpha http://127.0.0.1:${port}  ->  https://${ts.dnsName}/rf-alpha`
        : null,
    };
  }

  if (lan) {
    const lanAddrs = allAddrs.filter(item => isPrivateLanIp(item.address));
    if (lanAddrs.length === 0) {
      throw new Error("No private LAN IPv4 interface found. Pass --host explicitly if needed.");
    }
    if (lanAddrs.length > 1) {
      const list = lanAddrs.map(a => `${a.ifaceName}=${a.address}`).join(", ");
      throw new Error(`Multiple private LAN interfaces found (${list}). Pass --host <ip> to pick one explicitly.`);
    }
    const bindHost = lanAddrs[0].address;
    return {
      mode: "lan",
      bindHost,
      port,
      urls: [`http://${formatHostForUrl(bindHost)}:${port}`],
      httpsHint: null,
    };
  }

  const bindHost = host || DEFAULT_HOST;
  return {
    mode: bindHost === "127.0.0.1" || bindHost === "::1" ? "loopback" : "custom",
    bindHost,
    port,
    urls: [`http://${formatHostForUrl(bindHost)}:${port}`],
    httpsHint: null,
  };
}

function escapeHtml(text) {
  return String(text)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

export function renderIndexHtml({ tag, channel, manifestFilename, files, checksums }) {
  const rows = files
    .filter(name => name !== "index.html")
    .map(name => {
      const hash = checksums.get(name) ?? "";
      const shortHash = hash ? `${hash.slice(0, 12)}...${hash.slice(-8)}` : "";
      return `      <tr><td><a href="./${encodeURIComponent(name)}">${escapeHtml(name)}</a></td><td><code>${escapeHtml(shortHash)}</code></td></tr>`;
    })
    .join("\n");

  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>RetakeForge ${escapeHtml(tag)} (${escapeHtml(channel)} mirror)</title>
<style>
  body { margin: 0; padding: 24px; background: #0b0b10; color: #ececf3; font: 14px/1.5 ui-sans-serif, system-ui, sans-serif; }
  main { max-width: 780px; margin: 0 auto; }
  h1 { margin: 0 0 6px; font-size: 20px; }
  p { margin: 0 0 16px; color: #a0a0b5; }
  table { width: 100%; border-collapse: collapse; background: #13131d; border: 1px solid #28283a; }
  th, td { text-align: left; padding: 9px 12px; border-bottom: 1px solid #222232; }
  a { color: #fb923c; text-decoration: none; font-weight: 600; }
  a:hover { text-decoration: underline; }
  code { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 12px; }
  .note { margin-top: 16px; padding: 10px 12px; background: #171724; border: 1px solid #2a2a3e; color: #c4c4d6; font-size: 12.5px; }
</style>
</head>
<body>
<main>
  <h1>RetakeForge ${escapeHtml(tag)} (${escapeHtml(channel)} venue mirror)</h1>
  <p>Static offline mirror for RetakeForge and RetakeForge Replay. Verify SHA-256 before installing over plain LAN HTTP.</p>
  <table>
    <thead><tr><th>File</th><th>SHA-256 (abbreviated)</th></tr></thead>
    <tbody>
${rows}
    </tbody>
  </table>
  <div class="note">
    Manifest: <code>${escapeHtml(manifestFilename)}</code>. Full checksums: <a href="./SHA256SUMS.txt">SHA256SUMS.txt</a>.
    Verify on Linux/macOS: <code>sha256sum -c SHA256SUMS.txt</code>.
  </div>
</main>
</body>
</html>
`;
}

export async function packMirror({
  fromDir,
  outDir,
  tag,
  channel,
  baseUrl,
  notes,
  pubDate,
  force = false,
  requiredPlatforms = REQUIRED_PLATFORMS,
}) {
  const parsed = parseReleaseTag(tag);
  if (channel && channel !== parsed.channel) {
    throw new Error(`Channel mismatch: --channel ${channel} does not match tag ${parsed.tag} (${parsed.channel}).`);
  }

  const resolvedFrom = resolve(fromDir);
  const resolvedOut = resolve(outDir);

  if (existsSync(resolvedOut)) {
    const st = lstatSync(resolvedOut);
    if (st.isSymbolicLink() || !st.isDirectory()) {
      throw new Error(`Refusing non-directory mirror output path: ${resolvedOut}`);
    }
    const existing = readdirSync(resolvedOut);
    if (existing.length > 0 && !force) {
      throw new Error(`Mirror output directory is not empty: ${resolvedOut}. Pass --force to overwrite.`);
    }
  } else {
    mkdirSync(resolvedOut, { recursive: true });
  }

  const sourceSumsPath = join(resolvedFrom, "SHA256SUMS.txt");
  if (existsSync(sourceSumsPath)) {
    const sourceSums = readFileSync(sourceSumsPath, "utf8");
    await verifyChecksums(resolvedFrom, sourceSums);
  }

  const { platforms, publishFiles } = collectReleaseInventory(resolvedFrom, {
    requiredPlatforms,
    requireSignatures: true,
  });

  const copiedNames = [];
  for (const [name, srcPath] of publishFiles.entries()) {
    copyFileSync(srcPath, join(resolvedOut, name));
    copiedNames.push(name);
  }

  const manifest = buildChannelManifest({
    tag: parsed.tag,
    notes,
    pubDate,
    baseUrl,
    platforms,
  });
  const manifestFilename = parsed.manifestFilename;
  writeFileSync(join(resolvedOut, manifestFilename), `${JSON.stringify(manifest, null, 2)}\n`, "utf8");
  copiedNames.push(manifestFilename);

  const prelimSumsText = await generateChecksums(resolvedOut, copiedNames);
  const prelimChecksums = await verifyChecksums(resolvedOut, prelimSumsText);
  const indexHtml = renderIndexHtml({
    tag: parsed.tag,
    channel: parsed.channel,
    manifestFilename,
    files: [...copiedNames].sort(),
    checksums: prelimChecksums,
  });
  writeFileSync(join(resolvedOut, "index.html"), indexHtml, "utf8");
  copiedNames.push("index.html");

  const finalSumsText = await generateChecksums(resolvedOut, copiedNames);
  writeFileSync(join(resolvedOut, "SHA256SUMS.txt"), finalSumsText, "utf8");

  return {
    tag: parsed.tag,
    channel: parsed.channel,
    manifestFilename,
    outDir: resolvedOut,
    files: [...copiedNames.sort(), "SHA256SUMS.txt"],
    manifest,
  };
}

export async function verifyMirror(rootDir, { channel } = {}) {
  const resolvedRoot = resolve(rootDir);
  if (!existsSync(resolvedRoot)) {
    throw new Error(`Mirror directory does not exist: ${resolvedRoot}`);
  }
  const rootStat = lstatSync(resolvedRoot);
  if (rootStat.isSymbolicLink() || !rootStat.isDirectory()) {
    throw new Error(`Mirror root must be a real directory: ${resolvedRoot}`);
  }

  const sumsPath = join(resolvedRoot, "SHA256SUMS.txt");
  if (!existsSync(sumsPath) || lstatSync(sumsPath).isSymbolicLink()) {
    throw new Error("Missing or unsafe SHA256SUMS.txt in mirror root.");
  }
  const sumsText = readFileSync(sumsPath, "utf8");
  const verifiedFiles = await verifyChecksums(resolvedRoot, sumsText);

  const manifestCandidates = [...verifiedFiles.keys()].filter(name =>
    /^latest-(alpha|beta|stable)\.json$/.test(name),
  );
  if (manifestCandidates.length === 0) {
    throw new Error("No verified latest-<channel>.json manifest found in mirror root.");
  }
  const manifestFilename = channel ? `latest-${channel}.json` : manifestCandidates[0];
  if (!verifiedFiles.has(manifestFilename)) {
    throw new Error(`Expected verified channel manifest not found: ${manifestFilename}`);
  }

  const manifest = JSON.parse(readFileSync(join(resolvedRoot, manifestFilename), "utf8"));
  const parsed = parseReleaseTag(`v${manifest.version}`);
  if (manifestFilename !== parsed.manifestFilename) {
    throw new Error(
      `Manifest filename ${manifestFilename} disagrees with version ${manifest.version} (${parsed.manifestFilename}).`,
    );
  }
  if (!manifest.platforms || typeof manifest.platforms !== "object" || Object.keys(manifest.platforms).length === 0) {
    throw new Error("Channel manifest has no platforms.");
  }

  for (const [platform, entry] of Object.entries(manifest.platforms)) {
    if (!entry?.signature || typeof entry.signature !== "string" || !entry.signature.trim()) {
      throw new Error(`Empty signature in manifest for platform ${platform}.`);
    }
    if (!entry?.url || typeof entry.url !== "string") {
      throw new Error(`Missing URL in manifest for platform ${platform}.`);
    }
    let urlFilename;
    try {
      const u = new URL(entry.url);
      urlFilename = decodeURIComponent(u.pathname.split("/").pop() ?? "");
    } catch {
      throw new Error(`Invalid URL in manifest for platform ${platform}: ${entry.url}`);
    }
    assertSafeFilename(urlFilename);
    if (!verifiedFiles.has(urlFilename)) {
      throw new Error(`Manifest platform ${platform} references unverified file: ${urlFilename}`);
    }
  }

  const allowlist = new Map();
  for (const name of verifiedFiles.keys()) {
    allowlist.set(`/${name}`, {
      filename: name,
      path: join(resolvedRoot, name),
      sha256: verifiedFiles.get(name),
    });
  }
  allowlist.set("/SHA256SUMS.txt", {
    filename: "SHA256SUMS.txt",
    path: sumsPath,
    sha256: null,
  });
  if (verifiedFiles.has("index.html")) {
    allowlist.set("/", allowlist.get("/index.html"));
  }

  return {
    rootDir: resolvedRoot,
    tag: parsed.tag,
    channel: parsed.channel,
    manifestFilename,
    manifest,
    verifiedFiles,
    allowlist,
  };
}

export function resolveAllowlistedAsset(rawUrl, allowlist) {
  if (typeof rawUrl !== "string" || !rawUrl.startsWith("/")) {
    return null;
  }
  const qIndex = rawUrl.indexOf("?");
  const rawPath = qIndex === -1 ? rawUrl : rawUrl.slice(0, qIndex);
  if (rawPath.includes("\\") || /%2f|%5c|%00/i.test(rawPath)) {
    return null;
  }
  let decoded;
  try {
    decoded = decodeURIComponent(rawPath);
  } catch {
    return null;
  }
  if (decoded.includes("..") || decoded.includes("\\") || decoded.includes("\0")) {
    return null;
  }
  if (decoded === "/") {
    return allowlist.get("/") ?? null;
  }
  const trimmed = decoded.slice(1);
  if (trimmed.includes("/") || trimmed.startsWith(".")) {
    return null;
  }
  return allowlist.get(`/${trimmed}`) ?? null;
}

export function parseByteRange(rangeHeader, totalSize) {
  if (!rangeHeader) return { kind: "none" };
  const value = String(rangeHeader).trim();
  if (!value.startsWith("bytes=")) {
    return { kind: "invalid" };
  }
  const spec = value.slice("bytes=".length).trim();
  if (!spec || spec.includes(",")) {
    return { kind: "invalid" };
  }
  const match = /^(\d*)-(\d*)$/.exec(spec);
  if (!match) return { kind: "invalid" };
  const [, startStr, endStr] = match;
  if (!startStr && !endStr) return { kind: "invalid" };

  if (totalSize === 0) {
    return { kind: "unsatisfiable" };
  }

  let start;
  let end;
  if (!startStr) {
    const suffixLength = Number(endStr);
    if (!Number.isSafeInteger(suffixLength) || suffixLength <= 0) {
      return { kind: "unsatisfiable" };
    }
    start = Math.max(0, totalSize - suffixLength);
    end = totalSize - 1;
  } else {
    start = Number(startStr);
    end = endStr ? Number(endStr) : totalSize - 1;
    if (!Number.isSafeInteger(start) || !Number.isSafeInteger(end)) {
      return { kind: "invalid" };
    }
    if (start >= totalSize || start > end) {
      return { kind: "unsatisfiable" };
    }
    end = Math.min(end, totalSize - 1);
  }
  return { kind: "partial", start, end, length: end - start + 1 };
}

export function createMirrorHandler({ allowlist, corsOrigin = null }) {
  return (req, res) => {
    const method = (req.method || "GET").toUpperCase();
    const baseHeaders = {
      "X-Content-Type-Options": "nosniff",
      "Accept-Ranges": "bytes",
    };
    if (corsOrigin) {
      baseHeaders["Access-Control-Allow-Origin"] = corsOrigin;
      baseHeaders["Access-Control-Allow-Methods"] = "GET, HEAD, OPTIONS";
      baseHeaders.Vary = "Origin";
    }

    if (method === "OPTIONS" && corsOrigin) {
      res.writeHead(204, baseHeaders);
      res.end();
      return;
    }

    if (method !== "GET" && method !== "HEAD") {
      res.writeHead(405, { ...baseHeaders, Allow: corsOrigin ? "GET, HEAD, OPTIONS" : "GET, HEAD" });
      res.end("Method Not Allowed\n");
      return;
    }

    const asset = resolveAllowlistedAsset(req.url || "", allowlist);
    if (!asset) {
      res.writeHead(404, { ...baseHeaders, "Content-Type": "text/plain; charset=utf-8" });
      res.end("Not Found\n");
      return;
    }

    let st;
    try {
      st = lstatSync(asset.path);
      if (st.isSymbolicLink() || !st.isFile()) {
        res.writeHead(404, { ...baseHeaders, "Content-Type": "text/plain; charset=utf-8" });
        res.end("Not Found\n");
        return;
      }
      st = statSync(asset.path);
    } catch {
      res.writeHead(404, { ...baseHeaders, "Content-Type": "text/plain; charset=utf-8" });
      res.end("Not Found\n");
      return;
    }

    const headers = {
      ...baseHeaders,
      "Content-Type": contentTypeFor(asset.filename),
      "Cache-Control": cacheControlFor(asset.filename),
    };
    if (asset.sha256) {
      headers.ETag = `"${asset.sha256}"`;
    }

    const range = parseByteRange(req.headers.range, st.size);
    if (range.kind === "unsatisfiable" || range.kind === "invalid") {
      res.writeHead(416, {
        ...headers,
        "Content-Range": `bytes */${st.size}`,
      });
      res.end();
      return;
    }

    if (range.kind === "partial") {
      res.writeHead(206, {
        ...headers,
        "Content-Range": `bytes ${range.start}-${range.end}/${st.size}`,
        "Content-Length": String(range.length),
      });
      if (method === "HEAD") {
        res.end();
        return;
      }
      createReadStream(asset.path, { start: range.start, end: range.end }).pipe(res);
      return;
    }

    res.writeHead(200, {
      ...headers,
      "Content-Length": String(st.size),
    });
    if (method === "HEAD") {
      res.end();
      return;
    }
    createReadStream(asset.path).pipe(res);
  };
}

export async function startMirrorServer({
  rootDir,
  host,
  port = DEFAULT_PORT,
  lan = false,
  tailscale = false,
  channel,
  corsOrigin = null,
  interfaces,
  tailscaleProbe,
}) {
  const verified = await verifyMirror(rootDir, { channel });
  const addr = selectAddresses({ host, port, lan, tailscale, interfaces, tailscaleProbe });
  const handler = createMirrorHandler({ allowlist: verified.allowlist, corsOrigin });
  const server = http.createServer(handler);

  await new Promise((resolveListen, rejectListen) => {
    const onError = err => {
      server.off("listening", onListening);
      rejectListen(err);
    };
    const onListening = () => {
      server.off("error", onError);
      resolveListen();
    };
    server.once("error", onError);
    server.once("listening", onListening);
    server.listen(addr.port, addr.bindHost);
  });

  const bound = server.address();
  const actualPort = typeof bound === "object" && bound ? bound.port : addr.port;
  const urls = addr.urls.map(u => u.replace(`:${addr.port}`, `:${actualPort}`));

  return {
    server,
    verified,
    mode: addr.mode,
    bindHost: addr.bindHost,
    port: actualPort,
    urls,
    httpsHint: addr.httpsHint,
    close: () =>
      new Promise((resolveClose, rejectClose) => {
        server.close(err => (err ? rejectClose(err) : resolveClose()));
      }),
  };
}

async function runCli(argv) {
  const { command, flags } = parseMirrorArgs(argv);

  if (command === "pack") {
    if (!flags.from || !flags.out || !flags.tag || !flags["base-url"]) {
      throw new Error("Usage: alpha-mirror.mjs pack --from <dir> --out <dir> --tag <v...> --base-url <url>");
    }
    const requiredPlatforms = flags.platforms
      ? String(flags.platforms).split(",").map(s => s.trim()).filter(Boolean)
      : REQUIRED_PLATFORMS;
    const packed = await packMirror({
      fromDir: flags.from,
      outDir: flags.out,
      tag: flags.tag,
      channel: flags.channel,
      baseUrl: flags["base-url"],
      notes: flags.notes,
      pubDate: flags["pub-date"],
      force: flags.force === true,
      requiredPlatforms,
    });
    console.log(
      JSON.stringify(
        {
          ok: true,
          tag: packed.tag,
          channel: packed.channel,
          manifest: packed.manifestFilename,
          outDir: packed.outDir,
          files: packed.files,
        },
        null,
        2,
      ),
    );
    return;
  }

  if (command === "verify") {
    if (!flags.root) {
      throw new Error("Usage: alpha-mirror.mjs verify --root <dir> [--channel alpha|beta|stable]");
    }
    const verified = await verifyMirror(flags.root, { channel: flags.channel });
    console.log(
      JSON.stringify(
        {
          ok: true,
          tag: verified.tag,
          channel: verified.channel,
          manifest: verified.manifestFilename,
          verifiedFileCount: verified.verifiedFiles.size,
        },
        null,
        2,
      ),
    );
    return;
  }

  if (command === "serve") {
    if (!flags.root) {
      throw new Error(
        "Usage: alpha-mirror.mjs serve --root <dir> [--host 127.0.0.1] [--port 8092] [--lan | --tailscale]",
      );
    }
    const started = await startMirrorServer({
      rootDir: flags.root,
      host: flags.host,
      port: flags.port ?? DEFAULT_PORT,
      lan: flags.lan === true,
      tailscale: flags.tailscale === true,
      channel: flags.channel,
      corsOrigin: typeof flags["cors-origin"] === "string" ? flags["cors-origin"] : null,
    });

    console.log(`\nRetakeForge venue mirror (${started.verified.tag}, ${started.verified.channel} channel)`);
    console.log(`Bind:     ${started.bindHost}:${started.port} (${started.mode})`);
    for (const url of started.urls) {
      console.log(`Download: ${url}/`);
      console.log(`Manifest: ${url}/${started.verified.manifestFilename}`);
      console.log(`SHA-256:  ${url}/SHA256SUMS.txt`);
    }
    if (started.httpsHint) {
      console.log(`HTTPS updater feed: ${started.httpsHint}`);
    } else if (started.mode === "lan") {
      console.log("Note: Plain LAN HTTP is for manual installer downloads. Verify SHA-256 before installing.");
    }
    console.log("Press Ctrl+C to stop.\n");

    const shutdown = () => {
      started.close().finally(() => process.exit(0));
    };
    process.once("SIGINT", shutdown);
    process.once("SIGTERM", shutdown);
    return;
  }

  throw new Error(`Unknown command "${command}". Supported: pack, verify, serve.`);
}

const isDirect = process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isDirect) {
  runCli(process.argv.slice(2)).catch(err => {
    console.error(`alpha-mirror: ${err.message}`);
    process.exitCode = 1;
  });
}
