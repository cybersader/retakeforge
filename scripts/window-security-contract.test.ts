import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = fileURLToPath(new URL("..", import.meta.url));

function read(relPath: string): string {
  return readFileSync(join(repoRoot, relPath), "utf8");
}

function parseCsp(policy: string): Map<string, string[]> {
  const directives = new Map<string, string[]>();
  for (const rawPart of policy.split(";")) {
    const part = rawPart.trim();
    if (!part) continue;
    const tokens = part.split(/\s+/);
    const name = tokens[0]!.toLowerCase();
    expect(directives.has(name), `duplicate CSP directive: ${name}`).toBe(false);
    directives.set(name, tokens.slice(1));
  }
  return directives;
}

const UNSAFE_SCRIPT_SOURCES = [
  "'unsafe-inline'",
  "'unsafe-eval'",
  "'wasm-unsafe-eval'",
  "*",
  "data:",
  "blob:",
  "http:",
  "https:",
];

describe("Tauri window security contract", () => {
  test("the page may close its own window after it asked about unsaved changes", () => {
    expect(JSON.parse(read("src-tauri/capabilities/default.json")).permissions).toContain("core:window:allow-destroy");
  });

  test("production CSP is non-null, forbids unsafe script sources, and allows local media and IPC", () => {
    const tauriConf = JSON.parse(read("src-tauri/tauri.conf.json"));
    const csp = tauriConf?.app?.security?.csp;
    expect(typeof csp, "app.security.csp must be a non-null CSP string").toBe("string");
    expect(csp.trim().length).toBeGreaterThan(0);

    const directives = parseCsp(csp);
    expect(directives.get("default-src")).toEqual(["'self'"]);

    const scriptSrc = directives.get("script-src") ?? [];
    expect(scriptSrc).toEqual(["'self'"]);
    for (const forbidden of UNSAFE_SCRIPT_SOURCES) {
      expect(scriptSrc, `script-src must not contain ${forbidden}`).not.toContain(forbidden);
      expect(directives.get("default-src") ?? [], `default-src must not contain ${forbidden}`).not.toContain(forbidden);
    }

    const styleSrc = directives.get("style-src") ?? [];
    expect(styleSrc).toContain("'self'");
    expect(styleSrc).toContain("'unsafe-inline'");

    const imgSrc = directives.get("img-src") ?? [];
    expect(imgSrc).toEqual(expect.arrayContaining(["'self'", "data:", "blob:", "rfcache:", "http://rfcache.localhost"]));

    const mediaSrc = directives.get("media-src") ?? [];
    expect(mediaSrc).toEqual(expect.arrayContaining(["'self'", "blob:", "rfcache:", "http://rfcache.localhost"]));

    const connectSrc = directives.get("connect-src") ?? [];
    expect(connectSrc).toEqual(
      expect.arrayContaining(["'self'", "ipc:", "http://ipc.localhost", "blob:", "rfcache:", "http://rfcache.localhost"]),
    );
    expect(connectSrc).not.toContain("http://localhost:5173");
    expect(connectSrc).not.toContain("ws://localhost:5173");

    expect(directives.get("font-src")).toEqual(["'self'"]);
    expect(directives.get("object-src")).toEqual(["'none'"]);
    expect(directives.get("frame-src")).toEqual(["'none'"]);
    expect(directives.get("frame-ancestors")).toEqual(["'none'"]);
    expect(directives.get("worker-src")).toEqual(["'none'"]);
    expect(directives.get("base-uri")).toEqual(["'self'"]);
    expect(directives.get("form-action")).toEqual(["'self'"]);
  });

  test("devCsp supports local Vite HMR without enabling unsafe script execution", () => {
    const tauriConf = JSON.parse(read("src-tauri/tauri.conf.json"));
    const devCsp = tauriConf?.app?.security?.devCsp;
    expect(typeof devCsp, "app.security.devCsp must be configured for bun start").toBe("string");

    const directives = parseCsp(devCsp);
    const scriptSrc = directives.get("script-src") ?? [];
    expect(scriptSrc).toContain("'self'");
    expect(scriptSrc).toContain("http://localhost:5173");
    for (const forbidden of UNSAFE_SCRIPT_SOURCES) {
      expect(scriptSrc, `devCsp script-src must not contain ${forbidden}`).not.toContain(forbidden);
    }
    const connectSrc = directives.get("connect-src") ?? [];
    expect(connectSrc).toEqual(expect.arrayContaining(["http://localhost:5173", "ws://localhost:5173", "ipc:", "http://ipc.localhost"]));
  });

  test("withGlobalTauri is disabled and unused shell open permission is removed", () => {
    const tauriConf = JSON.parse(read("src-tauri/tauri.conf.json"));
    expect(tauriConf?.app?.withGlobalTauri).toBe(false);

    const capability = JSON.parse(read("src-tauri/capabilities/default.json"));
    const permissions: unknown[] = capability?.permissions ?? [];
    expect(permissions).not.toContain("shell:allow-open");
    for (const permission of permissions) {
      const id = typeof permission === "string" ? permission : (permission as { identifier?: string })?.identifier;
      expect(id?.startsWith("shell:") ?? false, `unexpected shell permission: ${String(id)}`).toBe(false);
    }

    const mainProdSrc = read("src-tauri/src/main.rs").split("#[cfg(test)]")[0] ?? "";
    expect(mainProdSrc).not.toContain("tauri_plugin_shell::init");
  });

  test("obs_launch does not accept a path argument from the frontend window", () => {
    const obsControlRs = read("src-tauri/src/obs_control.rs");
    expect(obsControlRs).toMatch(/pub async fn obs_launch\(\s*state:\s*tauri::State<'_,\s*crate::AppState>\s*\)/);

    const useObsControlTs = read("src/lib/useObsControl.ts");
    expect(useObsControlTs).toContain('invoke<string>("obs_launch")');
    expect(useObsControlTs).not.toContain("rf-obs-path");
  });

  test("debug-only IPC commands are gated behind debug_assertions", () => {
    const mainRs = read("src-tauri/src/main.rs");
    expect(mainRs).toMatch(/#\[cfg\(debug_assertions\)\]\s+commands::debug_dump_fmp4,/);
    expect(mainRs).toMatch(/#\[cfg\(debug_assertions\)\]\s+project_commands::project_seed_demo,/);

    const commandsRs = read("src-tauri/src/commands.rs");
    expect(commandsRs).toMatch(/#\[cfg\(debug_assertions\)\]\s+#\[tauri::command\]\s+pub async fn debug_dump_fmp4/);
  });
});
