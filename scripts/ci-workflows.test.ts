import { describe, expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = fileURLToPath(new URL("..", import.meta.url));
const workflowsDir = join(repoRoot, ".github", "workflows");
const actionsDir = join(repoRoot, ".github", "actions");

const ALLOWED_HOSTED_RUNNERS = new Set([
  "ubuntu-latest",
  "ubuntu-22.04",
  "ubuntu-24.04",
  "windows-latest",
  "windows-2022",
  "windows-2025",
  "macos-latest",
  "macos-14",
  "macos-15",
]);

const SIGNING_SECRET_NAMES = [
  "TAURI_SIGNING_PRIVATE_KEY",
  "TAURI_SIGNING_PRIVATE_KEY_PASSWORD",
] as const;

type YamlRecord = Record<string, unknown>;

interface WorkflowStep {
  name?: string;
  uses?: string;
  if?: string;
  run?: string;
  env?: Record<string, unknown>;
  with?: Record<string, unknown>;
}

interface WorkflowJob {
  name?: string;
  "runs-on"?: unknown;
  "timeout-minutes"?: unknown;
  permissions?: unknown;
  environment?: unknown;
  needs?: unknown;
  if?: unknown;
  "continue-on-error"?: unknown;
  strategy?: {
    matrix?: {
      include?: Array<Record<string, unknown>>;
      os?: unknown[];
    };
  };
  steps?: WorkflowStep[];
}

interface ParsedWorkflow {
  name?: string;
  on?: unknown;
  permissions?: unknown;
  concurrency?: unknown;
  jobs?: Record<string, WorkflowJob>;
}

interface ParsedAction {
  name?: string;
  inputs?: Record<string, unknown>;
  runs?: {
    using?: string;
    steps?: WorkflowStep[];
  };
}

function parseYaml(text: string): unknown {
  const bunGlobal = globalThis as unknown as {
    Bun?: { YAML?: { parse(input: string): unknown } };
  };
  if (!bunGlobal.Bun?.YAML?.parse) {
    throw new Error("Bun.YAML.parse is required to validate workflow YAML files.");
  }
  return bunGlobal.Bun.YAML.parse(text);
}

function readWorkflow(name: string): string {
  return readFileSync(join(workflowsDir, name), "utf8");
}

function listActionFiles(): Array<{ label: string; path: string }> {
  if (!existsSync(actionsDir)) return [];
  const entries: Array<{ label: string; path: string }> = [];
  for (const dir of readdirSync(actionsDir).sort()) {
    for (const filename of ["action.yml", "action.yaml"]) {
      const full = join(actionsDir, dir, filename);
      if (existsSync(full)) {
        entries.push({ label: `.github/actions/${dir}/${filename}`, path: full });
      }
    }
  }
  return entries;
}

function extractTriggerNames(onField: unknown): string[] {
  if (typeof onField === "string") return [onField];
  if (Array.isArray(onField)) return onField.map(String);
  if (onField && typeof onField === "object") {
    return Object.keys(onField as YamlRecord);
  }
  return [];
}

function extractWorkflowPaths(parsed: ParsedWorkflow, trigger: "push" | "pull_request"): string[] {
  const onField = parsed.on as Record<string, { paths?: unknown }> | undefined;
  const paths = onField?.[trigger]?.paths;
  if (!Array.isArray(paths)) return [];
  return paths.map(String);
}

function workflowGlobToRegExp(pattern: string): RegExp {
  let out = "^";
  for (let i = 0; i < pattern.length; ) {
    const ch = pattern[i];
    if (ch === "*" && pattern[i + 1] === "*") {
      if (pattern[i + 2] === "/") {
        out += "(?:.*/)?";
        i += 3;
      } else {
        out += ".*";
        i += 2;
      }
    } else if (ch === "*") {
      out += "[^/]*";
      i += 1;
    } else if (ch === "?") {
      out += "[^/]";
      i += 1;
    } else {
      out += ch.replace(/[.+^${}()|[\]\\]/g, "\\$&");
      i += 1;
    }
  }
  out += "$";
  return new RegExp(out);
}

function matchesWorkflowPaths(relPath: string, patterns: string[]): boolean {
  const normalized = relPath.replace(/\\/g, "/").replace(/^\.\//, "");
  return patterns.some(p => workflowGlobToRegExp(p).test(normalized));
}

const DIRECTORY_TREE_INPUTS = new Set([
  ".claude/hooks",
  ".github/actions",
  ".github/workflows",
  "scripts/appimage",
  "src-tauri/native/transcription",
  "src-tauri/resources/kwin/retakeforge-monitor-follow",
  "src-tauri/resources/launchers",
]);

function expandRepoTarget(absPath: string): string[] {
  if (!existsSync(absPath)) return [];
  const rel = relative(repoRoot, absPath).replace(/\\/g, "/");
  if (!rel || rel.startsWith("..") || rel.startsWith("src/") || rel === "src") return [];
  const st = statSync(absPath);
  if (st.isFile()) return [rel];
  if (!st.isDirectory()) return [];
  if (!DIRECTORY_TREE_INPUTS.has(rel)) return [];
  const found: string[] = [];
  const walk = (dir: string) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const child = join(dir, entry.name);
      if (entry.isFile()) {
        found.push(relative(repoRoot, child).replace(/\\/g, "/"));
      } else if (entry.isDirectory()) {
        walk(child);
      }
    }
  };
  walk(absPath);
  return found;
}

function collectNonSrcPathsReadByScriptTests(): Array<{ testFile: string; path: string }> {
  const results = new Map<string, Set<string>>();
  const record = (testFile: string, candidateAbs: string) => {
    for (const rel of expandRepoTarget(candidateAbs)) {
      if (/^scripts\/[^/]+\.test\.ts$/.test(rel)) continue;
      if (!results.has(rel)) results.set(rel, new Set());
      results.get(rel)!.add(testFile);
    }
  };

  const scriptsDir = join(repoRoot, "scripts");
  const testFiles = readdirSync(scriptsDir).filter(f => f.endsWith(".test.ts")).sort();

  for (const testFile of testFiles) {
    const full = join(scriptsDir, testFile);
    const text = readFileSync(full, "utf8");

    // Track local base-directory variables derived from repoRoot, repo, or import.meta.dir.
    const dirVars = new Map<string, string>([
      ["repoRoot", repoRoot],
      ["repo", repoRoot],
      ["import.meta.dir", scriptsDir],
    ]);
    for (const m of text.matchAll(
      /\bconst\s+([A-Za-z_]\w*)\s*=\s*(?:join|resolve)\(\s*(repoRoot|repo|import\.meta\.dir)\s*,([^)\n]+)\)/g,
    )) {
      const base = dirVars.get(m[2]);
      const args = [...m[3].matchAll(/["']([^"'$]+)["']/g)].map(a => a[1]);
      if (base && args.length > 0 && args.length === m[3].split(",").length) {
        dirVars.set(m[1], resolve(base, ...args));
      }
    }

    // Static relative imports outside src/ (for example ./generate-third-party-notices.mjs).
    for (const m of text.matchAll(/\bfrom\s+["'](\.\.?\/[^"']+)["']/g)) {
      const spec = m[1];
      for (const ext of ["", ".ts", ".mjs", ".js"]) {
        const candidate = resolve(scriptsDir, spec + ext);
        if (existsSync(candidate)) {
          record(testFile, candidate);
          break;
        }
      }
    }

    // new URL("../..." or "./...", import.meta.url)
    for (const m of text.matchAll(/new URL\(\s*["'](\.\.?\/[^"'$]+)["']\s*,\s*import\.meta\.url\s*\)/g)) {
      record(testFile, resolve(scriptsDir, m[1]));
    }

    // join/resolve(<trackedDirVar>, "seg1", "seg2", ...)
    for (const m of text.matchAll(/\b(?:join|resolve)\(\s*([A-Za-z_][\w.]*)\s*,([^)\n]+)\)/g)) {
      const base = dirVars.get(m[1]);
      if (!base) continue;
      const args = [...m[2].matchAll(/["']([^"'$]+)["']/g)].map(a => a[1]);
      if (args.length > 0 && args.length === m[2].split(",").length) {
        record(testFile, resolve(base, ...args));
      }
    }

    // Local read("...") helpers rooted at repoRoot or src-tauri/
    for (const m of text.matchAll(/\bread\(\s*["']([^"'$]+)["']\s*\)/g)) {
      const p = m[1];
      if (p.startsWith("../") || p.startsWith("./")) {
        record(testFile, resolve(scriptsDir, p));
      } else if (existsSync(resolve(repoRoot, p))) {
        record(testFile, resolve(repoRoot, p));
      } else if (existsSync(resolve(repoRoot, "src-tauri", p))) {
        record(testFile, resolve(repoRoot, "src-tauri", p));
      }
    }
  }

  // third-party-notices.test.ts verifies every bundle.resources target declared in src-tauri/tauri.conf.json.
  const tauriConf = JSON.parse(readFileSync(join(repoRoot, "src-tauri", "tauri.conf.json"), "utf8")) as {
    bundle?: { resources?: string[] };
  };
  for (const res of tauriConf.bundle?.resources ?? []) {
    const base = res.replace(/\/\*\*.*$/, "").replace(/\/\*$/, "");
    record("third-party-notices.test.ts", resolve(repoRoot, "src-tauri", base));
  }

  return [...results.entries()]
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([path, files]) => ({ testFile: [...files].sort().join(", "), path }));
}

function collectHostedRunnerValues(job: WorkflowJob): string[] {
  const runsOn = job["runs-on"];
  if (typeof runsOn === "string") {
    if (runsOn.trim() === "${{ matrix.os }}") {
      const matrix = job.strategy?.matrix;
      const resolved: string[] = [];
      if (Array.isArray(matrix?.os)) {
        for (const item of matrix.os) resolved.push(String(item));
      }
      if (Array.isArray(matrix?.include)) {
        for (const row of matrix.include) {
          if (row && typeof row.os === "string") resolved.push(row.os);
        }
      }
      return resolved;
    }
    return [runsOn];
  }
  if (Array.isArray(runsOn)) {
    return runsOn.map(String);
  }
  return [String(runsOn ?? "")];
}

function stepMentionsSigningSecret(step: WorkflowStep): boolean {
  const serialized = JSON.stringify({
    env: step.env ?? null,
    with: step.with ?? null,
    run: step.run ?? null,
  });
  return SIGNING_SECRET_NAMES.some(name => serialized.includes(name));
}

function isBooleanSigningPresenceCheck(step: WorkflowStep): boolean {
  const env = step.env;
  if (!env || typeof env !== "object") return false;
  const entries = Object.entries(env);
  if (entries.length !== 1) return false;
  const [key, value] = entries[0];
  if (key !== "HAS_SIGNING_KEY") return false;
  if (typeof value !== "string") return false;
  if (value.trim() !== "${{ secrets.TAURI_SIGNING_PRIVATE_KEY != '' }}") return false;
  if (step.with && JSON.stringify(step.with).includes("TAURI_SIGNING_PRIVATE_KEY")) return false;
  if (typeof step.run === "string" && step.run.includes("secrets.TAURI_SIGNING_PRIVATE_KEY")) {
    return false;
  }
  return true;
}

export function validateWorkflowSecurity(
  label: string,
  rawYaml: string,
  options: { allowedSigningStep?: { jobId: string; stepName: string } } = {},
): string[] {
  const errors: string[] = [];

  if (/[\u00b7\u2022\u2219\u2014]/.test(rawYaml)) {
    errors.push(`${label}: contains forbidden middle dot or em dash`);
  }

  let parsed: ParsedWorkflow;
  try {
    parsed = parseYaml(rawYaml) as ParsedWorkflow;
  } catch (err) {
    return [`${label}: invalid YAML (${err instanceof Error ? err.message : String(err)})`];
  }

  if (!parsed || typeof parsed !== "object") {
    return [`${label}: YAML root must be a mapping`];
  }

  const triggers = extractTriggerNames(parsed.on);
  for (const forbidden of ["pull_request_target", "workflow_run", "issue_comment"]) {
    if (triggers.includes(forbidden)) {
      errors.push(`${label}: forbidden trigger "${forbidden}"`);
    }
  }

  if (parsed.permissions === undefined || parsed.permissions === null || typeof parsed.permissions !== "object") {
    errors.push(`${label}: missing top-level permissions block`);
  } else {
    const perms = parsed.permissions as Record<string, unknown>;
    for (const [scope, level] of Object.entries(perms)) {
      if (level !== "read" && level !== "none") {
        errors.push(`${label}: top-level permission ${scope} must be read or none (got ${String(level)})`);
      }
    }
  }

  if (!parsed.concurrency || typeof parsed.concurrency !== "object") {
    errors.push(`${label}: missing top-level concurrency block`);
  }

  // Raw external uses lines must pin to a full 40-char SHA and carry a version comment.
  const usesLines = rawYaml.match(/^\s*-?\s*uses:\s*.*$/gm) ?? [];
  for (const line of usesLines) {
    const match = /uses:\s*([^\s#]+)(.*)$/.exec(line);
    if (!match) continue;
    const ref = match[1].replace(/^['"]|['"]$/g, "");
    const tail = match[2] ?? "";
    if (ref.startsWith("./")) continue;
    if (!/@[0-9a-f]{40}$/.test(ref)) {
      errors.push(`${label}: unpinned action "${ref}" (must use a 40-char commit SHA)`);
    }
    if (!/#\s*\S+/.test(tail)) {
      errors.push(`${label}: pinned action "${ref}" is missing a trailing version comment`);
    }
  }

  if (/\bvars\.RUNS_ON(?:_LIGHT)?\b/.test(rawYaml)) {
    errors.push(`${label}: must not reference vars.RUNS_ON or vars.RUNS_ON_LIGHT`);
  }
  if (/\bself-hosted\b/i.test(rawYaml)) {
    errors.push(`${label}: must not reference self-hosted runners`);
  }

  const jobs = parsed.jobs;
  if (!jobs || typeof jobs !== "object" || Object.keys(jobs).length === 0) {
    errors.push(`${label}: missing jobs mapping`);
    return errors;
  }

  for (const [jobId, job] of Object.entries(jobs)) {
    const runners = collectHostedRunnerValues(job);
    if (runners.length === 0) {
      errors.push(`${label}: job "${jobId}" has no resolved runs-on values`);
    }
    for (const runner of runners) {
      if (!ALLOWED_HOSTED_RUNNERS.has(runner)) {
        errors.push(`${label}: job "${jobId}" uses disallowed runs-on "${runner}"`);
      }
    }

    if (typeof job["timeout-minutes"] !== "number" || job["timeout-minutes"] <= 0) {
      errors.push(`${label}: job "${jobId}" must set a positive timeout-minutes`);
    }

    const steps = Array.isArray(job.steps) ? job.steps : [];
    for (const step of steps) {
      if (typeof step.uses === "string" && step.uses.startsWith("actions/checkout@")) {
        if (step.with?.["persist-credentials"] !== false) {
          errors.push(`${label}: job "${jobId}" checkout step must set persist-credentials: false`);
        }
      }

      if (stepMentionsSigningSecret(step)) {
        const isAllowedSigningStep =
          options.allowedSigningStep !== undefined &&
          jobId === options.allowedSigningStep.jobId &&
          step.name === options.allowedSigningStep.stepName;

        if (!isAllowedSigningStep && !isBooleanSigningPresenceCheck(step)) {
          errors.push(
            `${label}: job "${jobId}" step "${step.name ?? "(unnamed)"}" must not access signing secrets outside the signing step`,
          );
        }
      }
    }
  }

  return errors;
}

export function validateCompositeActionSecurity(label: string, rawYaml: string): string[] {
  const errors: string[] = [];

  if (/[\u00b7\u2022\u2219\u2014]/.test(rawYaml)) {
    errors.push(`${label}: contains forbidden middle dot or em dash`);
  }

  let parsed: ParsedAction;
  try {
    parsed = parseYaml(rawYaml) as ParsedAction;
  } catch (err) {
    return [`${label}: invalid YAML (${err instanceof Error ? err.message : String(err)})`];
  }

  const usesLines = rawYaml.match(/^\s*-?\s*uses:\s*.*$/gm) ?? [];
  for (const line of usesLines) {
    const match = /uses:\s*([^\s#]+)(.*)$/.exec(line);
    if (!match) continue;
    const ref = match[1].replace(/^['"]|['"]$/g, "");
    const tail = match[2] ?? "";
    if (ref.startsWith("./")) continue;
    if (!/@[0-9a-f]{40}$/.test(ref)) {
      errors.push(`${label}: unpinned action "${ref}" (must use a 40-char commit SHA)`);
    }
    if (!/#\s*\S+/.test(tail)) {
      errors.push(`${label}: pinned action "${ref}" is missing a trailing version comment`);
    }
  }

  for (const secretName of SIGNING_SECRET_NAMES) {
    if (rawYaml.includes(secretName)) {
      errors.push(`${label}: must not reference ${secretName}`);
    }
  }
  if (/signing-private-key/i.test(rawYaml)) {
    errors.push(`${label}: must not accept signing private key inputs`);
  }

  const steps = parsed.runs?.steps ?? [];
  for (const step of steps) {
    if (typeof step.uses === "string" && step.uses.startsWith("actions/checkout@")) {
      if (step.with?.["persist-credentials"] !== false) {
        errors.push(`${label}: checkout step must set persist-credentials: false`);
      }
    }
  }

  return errors;
}

describe("CI/CD workflow contract ratchets (public-repo hardened)", () => {
  const workflowFiles = readdirSync(workflowsDir)
    .filter(f => f.endsWith(".yml") || f.endsWith(".yaml"))
    .sort();
  const actionFiles = listActionFiles();

  test("all workflow and composite action YAML files parse cleanly and satisfy public-repo security invariants", () => {
    expect(workflowFiles.length).toBeGreaterThan(0);
    expect(actionFiles.length).toBeGreaterThan(0);

    for (const file of workflowFiles) {
      const content = readWorkflow(file);
      const allowedSigningStep =
        file === "release.yml"
          ? { jobId: "publish", stepName: "Sign updater payloads" }
          : undefined;

      const errors = validateWorkflowSecurity(file, content, { allowedSigningStep });
      expect(errors, `${file} failed workflow security checks:\n${errors.join("\n")}`).toEqual([]);
      expect(content, `${file} must not pin bun-version: latest`).not.toMatch(/bun-version:\s*latest\b/);
    }

    for (const action of actionFiles) {
      const content = readFileSync(action.path, "utf8");
      const errors = validateCompositeActionSecurity(action.label, content);
      expect(errors, `${action.label} failed composite action security checks:\n${errors.join("\n")}`).toEqual([]);
    }

    const rustWorkflow = readWorkflow("rust-check.yml");
    const rustJobs = (parseYaml(rustWorkflow) as ParsedWorkflow).jobs ?? {};
    for (const [id, job] of Object.entries(rustJobs)) {
      if (job["runs-on"] === "macos-latest") {
        expect((job as { if?: string }).if, `${id} must stay gated behind macos-gate so macos-latest never runs on routine pushes`)
          .toBe("needs.macos-gate.outputs.run_macos == 'true'");
        expect((job as { needs?: string | string[] }).needs, `${id} must depend on macos-gate`)
          .toBe("macos-gate");
      }
    }
    expect(rustJobs["macos-gate"]?.["runs-on"]).toBe("ubuntu-latest");
    expect(rustWorkflow).toContain('if [ "$EVENT" = "workflow_dispatch" ]; then');
    expect(rustWorkflow).toContain('if [ "$EVENT" = "pull_request" ] && [ -n "$PR_NUMBER" ]; then');
    expect(rustWorkflow).toContain("src-tauri/src/delay/save_store/");
    expect(rustWorkflow).toContain("src-tauri/src/delay/save_system_tests\\.rs$");
    expect(rustWorkflow).toContain("src-tauri/src/clip_library\\.rs$");
    for (const file of ["sim-test.yml", "dev-startup-contract.yml", "docs-check.yml", "asr-check.yml", "libav-check.yml"]) {
      expect(readWorkflow(file), `${file} must not run macos-latest on routine pushes`).not.toContain("macos-latest");
    }
  });

  test("security validator rejects unpinned actions, self-hosted runners, pull_request_target, missing permissions, and misplaced signing secrets", () => {
    const validBase = `
name: sample
on:
  pull_request:
permissions:
  contents: read
concurrency:
  group: sample-\${{ github.ref }}
  cancel-in-progress: true
jobs:
  check:
    runs-on: ubuntu-latest
    timeout-minutes: 10
    steps:
      - name: Checkout
        uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262 # v4.4.0
        with:
          persist-credentials: false
`;
    expect(validateWorkflowSecurity("valid.yml", validBase)).toEqual([]);

    const unpinned = validBase.replace(
      "actions/checkout@11d5960a326750d5838078e36cf38b85af677262 # v4.4.0",
      "actions/checkout@v4",
    );
    expect(validateWorkflowSecurity("unpinned.yml", unpinned).some(e => e.includes("unpinned action"))).toBe(true);

    const selfHosted = validBase.replace("runs-on: ubuntu-latest", 'runs-on: ["self-hosted", "linux"]');
    expect(validateWorkflowSecurity("self-hosted.yml", selfHosted).some(e => e.includes("self-hosted"))).toBe(true);

    const runsOnVar = validBase.replace("runs-on: ubuntu-latest", "runs-on: ${{ vars.RUNS_ON }}");
    expect(validateWorkflowSecurity("vars-runs-on.yml", runsOnVar).some(e => e.includes("vars.RUNS_ON"))).toBe(true);

    const prTarget = validBase.replace("pull_request:", "pull_request_target:");
    expect(validateWorkflowSecurity("pr-target.yml", prTarget).some(e => e.includes("pull_request_target"))).toBe(true);

    const noPerms = validBase.replace("permissions:\n  contents: read\n", "");
    expect(validateWorkflowSecurity("no-perms.yml", noPerms).some(e => e.includes("missing top-level permissions"))).toBe(true);

    const leakedSecretInBuild = `${validBase}      - name: Build
        env:
          TAURI_SIGNING_PRIVATE_KEY: \${{ secrets.TAURI_SIGNING_PRIVATE_KEY }}
        run: echo build
`;
    expect(
      validateWorkflowSecurity("leaked.yml", leakedSecretInBuild, {
        allowedSigningStep: { jobId: "publish", stepName: "Sign updater payloads" },
      }).some(e => e.includes("outside the signing step")),
    ).toBe(true);

    const leakedAction = `
name: bad-action
runs:
  using: composite
  steps:
    - name: Build
      shell: bash
      env:
        TAURI_SIGNING_PRIVATE_KEY: \${{ inputs.key }}
      run: echo build
`;
    expect(
      validateCompositeActionSecurity("bad-action.yml", leakedAction).some(e =>
        e.includes("TAURI_SIGNING_PRIVATE_KEY"),
      ),
    ).toBe(true);
  });

  test("sim-test.yml stays single-job lean on hosted ubuntu-latest, runs verify:fast before Chromium, and executes full verify:ui", () => {
    const sim = readWorkflow("sim-test.yml");
    const parsed = parseYaml(sim) as ParsedWorkflow;
    expect(Object.keys(parsed.jobs ?? {})).toEqual(["sim"]);
    expect(parsed.jobs?.sim?.["runs-on"]).toBe("ubuntu-latest");

    const fastIdx = sim.indexOf("bun run verify:fast");
    const pwIdx = sim.indexOf("playwright@");
    const uiIdx = sim.indexOf("bun run verify:ui");
    expect(fastIdx).toBeGreaterThan(-1);
    expect(pwIdx).toBeGreaterThan(fastIdx);
    expect(uiIdx).toBeGreaterThan(pwIdx);
    expect(sim).toContain("bun scripts/audio-mse-test.mjs");
    expect(sim).not.toContain("vite preview");
  });

  test("sim-test.yml and docs-check.yml trigger paths cover every ui-regression scenario and non-src test input", () => {
    const simParsed = parseYaml(readWorkflow("sim-test.yml")) as ParsedWorkflow;
    const simPushPaths = extractWorkflowPaths(simParsed, "push");
    const simPrPaths = extractWorkflowPaths(simParsed, "pull_request");
    expect(simPushPaths.length).toBeGreaterThan(0);
    expect(simPrPaths).toEqual(simPushPaths);

    const uiRegSrc = readFileSync(join(repoRoot, "scripts", "ui-regression.mjs"), "utf8");
    const scenarioFiles = [
      ...new Set(
        [...uiRegSrc.matchAll(/\bfrom\s+["'](\.\/[^"']+\.mjs)["']/g)].map(m =>
          relative(repoRoot, resolve(repoRoot, "scripts", m[1])).replace(/\\/g, "/"),
        ),
      ),
      "scripts/diving-forge-smoke.mjs",
      "scripts/audio-mse-test.mjs",
    ].sort();
    expect(scenarioFiles.length).toBeGreaterThan(20);

    const missingScenarios = scenarioFiles.filter(f => !matchesWorkflowPaths(f, simPushPaths));
    expect(
      missingScenarios,
      `sim-test.yml paths do not cover ui-regression / browser scenarios:\n${missingScenarios.join("\n")}`,
    ).toEqual([]);

    const nonSrcInputs = collectNonSrcPathsReadByScriptTests();
    expect(nonSrcInputs.length).toBeGreaterThan(15);
    const missingInputs = nonSrcInputs
      .filter(({ path }) => !matchesWorkflowPaths(path, simPushPaths))
      .map(({ testFile, path }) => `${path} (read by ${testFile})`);
    expect(
      missingInputs,
      `sim-test.yml paths do not cover files outside src/ read by scripts/*.test.ts:\n${missingInputs.join("\n")}`,
    ).toEqual([]);

    const docsParsed = parseYaml(readWorkflow("docs-check.yml")) as ParsedWorkflow;
    const docsPushPaths = extractWorkflowPaths(docsParsed, "push");
    const docsPrPaths = extractWorkflowPaths(docsParsed, "pull_request");
    expect(docsPushPaths.length).toBeGreaterThan(0);
    expect(docsPrPaths).toEqual(docsPushPaths);

    const docsTestPath = join(repoRoot, "docs-site", "scripts", "physical-remotes.test.mjs");
    const docsTestSrc = readFileSync(docsTestPath, "utf8");
    const docsExternalImports: string[] = [];
    for (const m of docsTestSrc.matchAll(/\bfrom\s+["'](\.\.?\/[^"']+)["']/g)) {
      for (const ext of ["", ".ts", ".mjs", ".js"]) {
        const candidate = resolve(dirname(docsTestPath), m[1] + ext);
        if (existsSync(candidate)) {
          const rel = relative(repoRoot, candidate).replace(/\\/g, "/");
          if (!rel.startsWith("docs-site/")) docsExternalImports.push(rel);
          break;
        }
      }
    }
    expect(docsExternalImports.length).toBeGreaterThan(0);
    const missingDocsPaths = docsExternalImports.filter(f => !matchesWorkflowPaths(f, docsPushPaths));
    expect(
      missingDocsPaths,
      `docs-check.yml paths do not cover files outside docs-site/ imported by docs tests:\n${missingDocsPaths.join("\n")}`,
    ).toEqual([]);
  });

  test("rust-check.yml runs on hardcoded GitHub-hosted runners and keeps external fixture, FFmpeg, air-gap, and Windows checks", () => {
    const rust = readWorkflow("rust-check.yml");
    const parsed = parseYaml(rust) as ParsedWorkflow;
    expect(Object.keys(parsed.jobs ?? {})).toEqual(["check", "windows-check", "macos-gate", "macos-check"]);
    expect(parsed.jobs?.check?.["runs-on"]).toBe("ubuntu-latest");
    expect(parsed.jobs?.["windows-check"]?.["runs-on"]).toBe("windows-latest");
    expect(parsed.jobs?.["macos-gate"]?.["runs-on"]).toBe("ubuntu-latest");
    expect(parsed.jobs?.["macos-check"]?.["runs-on"]).toBe("macos-latest");
    expect(rust.match(/cargo test --locked --bin retakeforge -- .* save_ clip_library/g)).toHaveLength(2);

    expect(rust).toContain("scripts/fixtures/**");
    expect(rust).toContain("scripts/with-media-libav.sh");
    expect(rust).toContain("node scripts/check-prerequisites.js");
    expect(rust).toContain("bash scripts/test-cargo-guarded.sh");
    expect(rust).toContain("target/debug/retakeforge-cli self-test");
    expect(rust).toContain("target/debug/retakeforge-cli integration-test");
    expect(rust).toContain("TMPDIR: ${{ runner.temp }}");
    expect(rust).toContain("ffmpeg -version");
    expect(rust).toContain("ffprobe -version");

    const devContract = parseYaml(readWorkflow("dev-startup-contract.yml")) as ParsedWorkflow;
    expect(devContract.jobs?.contract?.["runs-on"]).toBe("ubuntu-latest");

    const asr = parseYaml(readWorkflow("asr-check.yml")) as ParsedWorkflow;
    expect(extractWorkflowPaths(asr, "pull_request").length).toBeGreaterThan(0);
    expect(asr.jobs?.asr?.["runs-on"]).toBe("ubuntu-24.04");

    const libavRaw = readWorkflow("libav-check.yml");
    const libav = parseYaml(libavRaw) as ParsedWorkflow;
    expect(extractWorkflowPaths(libav, "pull_request").length).toBeGreaterThan(0);
    expect(libav.jobs?.libav?.["runs-on"]).toBe("ubuntu-24.04");
    expect(libavRaw).toMatch(/FEDORA_IMAGE="[^"]+@sha256:[0-9a-f]{64}"/);
  });

  test("the build stages the macOS update under its versioned release name", () => {
    const action = parseYaml(readFileSync(join(actionsDir, "build-release-target", "action.yml"), "utf8")) as ParsedAction;
    const run = action.runs?.steps?.find(step => step.name === "Stage and verify platform artifacts")?.run;
    const dir = mkdtempSync(join(tmpdir(), "retakeforge-stage-"));
    try {
      const bundle = join(dir, "src-tauri/target/release/bundle/macos");
      mkdirSync(bundle, { recursive: true });
      writeFileSync(join(dir, "src-tauri/tauri.conf.json"), JSON.stringify({ version: "1.2.3-alpha.4" }));
      writeFileSync(join(bundle, "RetakeForge.app.tar.gz"), "payload");
      writeFileSync(join(bundle, "RetakeForge_1.2.3-alpha.4_aarch64.dmg"), "dmg");
      const result = spawnSync("bash", ["-c", run ?? "exit 1"], {
        cwd: dir,
        encoding: "utf8",
        env: { ...process.env, IS_RELEASE: "true", TARGET: "darwin-aarch64" },
      });
      expect(result.stderr).toBe("");
      expect(readdirSync(join(dir, "stage-out")).sort()).toEqual([
        "RetakeForge_1.2.3-alpha.4_aarch64.app.tar.gz",
        "RetakeForge_1.2.3-alpha.4_aarch64.dmg",
      ]);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("the build stages the .rpm under the common release name and refuses two packages with one name", () => {
    const action = parseYaml(readFileSync(join(actionsDir, "build-release-target", "action.yml"), "utf8")) as ParsedAction;
    const run = action.runs?.steps?.find(step => step.name === "Stage and verify platform artifacts")?.run;
    const dir = mkdtempSync(join(tmpdir(), "retakeforge-stage-"));
    try {
      const bundle = join(dir, "src-tauri/target/release/bundle");
      for (const kind of ["appimage", "deb", "rpm"]) mkdirSync(join(bundle, kind), { recursive: true });
      writeFileSync(join(dir, "src-tauri/tauri.conf.json"), JSON.stringify({ version: "1.2.3-alpha.4" }));
      writeFileSync(join(bundle, "appimage/RetakeForge_1.2.3-alpha.4_amd64.AppImage"), "appimage");
      writeFileSync(join(bundle, "deb/RetakeForge_1.2.3-alpha.4_amd64.deb"), "deb");
      // Tauri leaves its own tools here. They must never be signed or published as ours.
      mkdirSync(join(bundle, "appimage/tools"));
      writeFileSync(join(bundle, "appimage/tools/linuxdeploy-07333c6-x86_64.AppImage"), "tool");
      writeFileSync(join(bundle, "rpm/RetakeForge-1.2.3-0.alpha.4.x86_64.rpm"), "rpm");
      const stage = () => spawnSync("bash", ["-c", run ?? "exit 1"], {
        cwd: dir,
        encoding: "utf8",
        env: { ...process.env, IS_RELEASE: "true", TARGET: "linux-x86_64" },
      });
      expect(stage().stderr).toBe("");
      expect(readdirSync(join(dir, "stage-out")).sort()).toEqual([
        "RetakeForge_1.2.3-alpha.4_amd64.AppImage",
        "RetakeForge_1.2.3-alpha.4_amd64.deb",
        "RetakeForge_1.2.3-alpha.4_x86_64.rpm",
      ]);
      rmSync(join(dir, "stage-out"), { recursive: true });
      writeFileSync(join(bundle, "rpm/RetakeForge-1.2.3-0.alpha.3.x86_64.rpm"), "older rpm");
      expect(stage().status).not.toBe(0);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("nothing is signed until the finished Linux packages have shown delayed video and passed the camera check", () => {
    const jobs = (parseYaml(readWorkflow("release.yml")) as ParsedWorkflow).jobs ?? {};
    const playback = jobs.playback;
    expect(playback?.needs).toEqual(["validate", "build", "dry-run"]);
    expect(playback?.environment).toBeUndefined();
    expect(playback?.permissions).toBeUndefined();
    expect(JSON.stringify(playback)).not.toContain("TAURI_SIGNING");
    expect(playback?.if).toContain("needs.build.result == 'success' || needs.dry-run.result == 'success'");

    const rows = playback?.strategy?.matrix?.include ?? [];
    expect(rows.filter(row => row.required === true).map(row => `${row.package} on ${row.system}`)).toEqual([
      "rpm on fedora",
      "deb on ubuntu",
      "AppImage on fedora",
      "AppImage on ubuntu",
    ]);
    expect(rows.every(row => row.required === true)).toBe(true);
    expect(playback?.["continue-on-error"]).toBe("${{ !matrix.required }}");

    const camera = jobs.camera;
    expect(camera?.needs).toEqual(["validate", "build", "dry-run"]);
    expect(camera?.environment).toBeUndefined();
    expect(camera?.permissions).toBeUndefined();
    expect(JSON.stringify(camera)).not.toContain("TAURI_SIGNING");
    expect(camera?.if).toContain("needs.build.result == 'success' || needs.dry-run.result == 'success'");

    const cameraRows = camera?.strategy?.matrix?.include ?? [];
    expect(cameraRows.filter(row => row.required === true).map(row => `${row.package} on ${row.system}`)).toEqual([
      "rpm on fedora",
      "deb on ubuntu",
    ]);
    expect(cameraRows.every(row => row.required === true)).toBe(true);
    expect(camera?.["continue-on-error"]).toBe("${{ !matrix.required }}");

    expect(jobs.publish?.needs).toEqual(["validate", "build", "playback", "camera"]);
    for (const condition of [
      "needs.validate.outputs.is_tag == 'true'",
      "needs.build.result == 'success'",
      "needs.playback.result == 'success'",
      "needs.camera.result == 'success'",
    ]) {
      expect(jobs.publish?.if).toContain(condition);
    }
    expect(String(jobs.publish?.if)).not.toContain("||");

    // Images are pinned by digest, so the check runs on the same systems every time.
    const script = readFileSync(join(repoRoot, "scripts", "linux-playback-check.sh"), "utf8");
    expect(script.match(/_IMAGE="[^"]+@sha256:[0-9a-f]{64}"/g)?.length).toBe(2);
    // The first start has to work. Quiet restarts would hide a start that fails for real users.
    expect(script).toMatch(/^MAX_STARTS=1$/m);

    const cameraScript = readFileSync(join(repoRoot, "scripts", "linux-camera-check.sh"), "utf8");
    expect(cameraScript).toContain("linux-playback-check.sh");
  });

  test("release.yml isolates signing secrets to the signing step, disables caches on release builds, keeps environment bindings, and states required release disclosures", () => {
    const rel = readWorkflow("release.yml");
    const parsedRel = parseYaml(rel) as ParsedWorkflow;
    const buildActionPath = join(actionsDir, "build-release-target", "action.yml");
    const buildAction = readFileSync(buildActionPath, "utf8");
    const parsedAction = parseYaml(buildAction) as ParsedAction;

    // Build action compiles with --no-sign and never touches signing keys or caches on release builds.
    expect(buildAction).toContain("scripts/tauri-release-build.mjs --ci --no-sign");
    expect(buildAction).not.toContain("TAURI_SIGNING_PRIVATE_KEY");
    expect(buildAction).not.toContain("signing-private-key");

    const actionSteps = parsedAction.runs?.steps ?? [];
    const cacheSteps = actionSteps.filter(
      s => typeof s.uses === "string" && (s.uses.startsWith("actions/cache@") || s.uses.startsWith("Swatinem/rust-cache@")),
    );
    expect(cacheSteps.length, "build-release-target should gate both Bun and Cargo caches").toBe(2);
    for (const step of cacheSteps) {
      expect(step.if, `cache step "${step.name}" must be disabled on tagged release builds`).toBe(
        "inputs.release-build != 'true'",
      );
    }

    // Release workflow structure, environment bindings, and least-privilege write scope.
    expect(rel).not.toContain("tauri-apps/tauri-action");
    expect(rel).toContain("./.github/actions/build-release-target");
    expect(rel).toContain('bundles: "nsis"');
    expect(rel).toContain("--draft");
    expect(rel).toContain("--draft=false");
    expect(rel).toContain("if: needs.validate.outputs.is_tag == 'true'");
    expect(rel).toContain("if: needs.validate.outputs.is_tag == 'false'");

    const jobs = parsedRel.jobs ?? {};
    expect(jobs["signing-gate"]?.environment).toBe("release");
    // Build jobs never read the key, so they must not wait for release approval.
    expect(jobs.build?.environment).toBeUndefined();
    expect(jobs.publish?.environment).toBe("release");
    expect(jobs.validate?.environment).toBeUndefined();
    expect(jobs["dry-run"]?.environment).toBeUndefined();

    const writePermissions = rel.match(/contents:\s*write/g) ?? [];
    expect(writePermissions.length, "only the serialized publish job may hold contents: write").toBe(1);
    expect((jobs.publish?.permissions as YamlRecord | undefined)?.contents).toBe("write");

    // Signing happens exclusively in publish's dedicated step, without build tools or shared caches.
    const publishSteps = jobs.publish?.steps ?? [];
    expect(
      publishSteps.some(s => typeof s.uses === "string" && (s.uses.startsWith("actions/cache@") || s.uses.startsWith("Swatinem/rust-cache@"))),
      "publish must never restore shared caches",
    ).toBe(false);

    const signStepIndex = publishSteps.findIndex(s => s.name === "Sign updater payloads");
    const installStepIndex = publishSteps.findIndex(s => s.name === "Install Tauri CLI for signing");
    const downloadStepIndex = publishSteps.findIndex(s => s.name === "Download all platform artifacts");
    const assembleStepIndex = publishSteps.findIndex(s => s.name === "Assemble signed channel manifest and SHA256SUMS.txt");
    expect(installStepIndex).toBeGreaterThan(-1);
    expect(downloadStepIndex).toBeGreaterThan(installStepIndex);
    expect(signStepIndex).toBeGreaterThan(downloadStepIndex);
    expect(assembleStepIndex).toBeGreaterThan(signStepIndex);

    const signStep = publishSteps[signStepIndex];
    expect(signStep?.env?.TAURI_SIGNING_PRIVATE_KEY).toBe("${{ secrets.TAURI_SIGNING_PRIVATE_KEY }}");
    expect(signStep?.env?.TAURI_SIGNING_PRIVATE_KEY_PASSWORD).toBe("${{ secrets.TAURI_SIGNING_PRIVATE_KEY_PASSWORD }}");
    expect(signStep?.run).toContain('"signer", "sign"');
    expect(signStep?.run).toContain("/\\.rpm$/");
    expect(signStep?.run).not.toMatch(/\bcargo\b|\bvite\b|\bbun install\b|tauri-release-build/);

    // Release notes disclosures must match the actual build matrix and Cargo features.
    const matrixTargets = (jobs.build?.strategy?.matrix?.include ?? []).map(row => row.target);
    expect(matrixTargets).toEqual(["linux-x86_64", "windows-x86_64", "darwin-aarch64"]);

    const publishStep = publishSteps.find(s => s.name === "Publish immutable versioned GitHub Release");
    const publishRun = publishStep?.run ?? "";
    expect(publishRun).toContain("not signed by Microsoft or Apple");
    expect(publishRun).toContain("Apple Silicon");
    expect(publishRun).toContain("BUNDLED_SOFTWARE.txt");
    expect(publishRun).not.toContain("cannot play video");
    expect(publishRun).toContain("Direct computer-to-computer transfer");
    expect(publishRun).toContain("physical Windows and Mac hardware is untested");
    expect(publishRun).toContain("https://github.com/${GITHUB_REPOSITORY}/tree/${TAG}");
  });

  test("SBOM and opt-in feature ratchets keep remote-share-iroh opt-in, CI-verified, and updater pubkey compile-time pinned", () => {
    const cargoTomlPath = join(repoRoot, "src-tauri", "Cargo.toml");
    const cargoLockPath = join(repoRoot, "src-tauri", "Cargo.lock");
    const tauriConfPath = join(repoRoot, "src-tauri", "tauri.conf.json");

    expect(existsSync(cargoLockPath), "src-tauri/Cargo.lock must exist for --locked builds").toBe(true);

    const cargoToml = readFileSync(cargoTomlPath, "utf8");
    const featuresIdx = cargoToml.indexOf("[features]");
    expect(featuresIdx, "src-tauri/Cargo.toml must declare [features]").toBeGreaterThan(-1);
    const featuresSection = cargoToml.slice(featuresIdx);
    const defaultLine = featuresSection.match(/^default\s*=\s*\[([^\]]*)\]/m)?.[1] ?? "";
    expect(defaultLine.length, "default feature list must be present").toBeGreaterThan(0);
    expect(defaultLine, "remote-share-iroh must stay strictly opt-in (never in default features)").not.toContain(
      "remote-share-iroh",
    );
    expect(featuresSection, "remote-share-iroh feature must be explicitly declared").toMatch(
      /^remote-share-iroh\s*=\s*\[/m,
    );

    const rust = readWorkflow("rust-check.yml");
    expect(rust, "rust-check.yml must compile opt-in remote-share-iroh").toContain(
      "cargo check --locked --features remote-share-iroh --all-targets",
    );
    expect(rust, "rust-check.yml must test opt-in remote-share-iroh").toMatch(
      /cargo test --locked --features remote-share-iroh\b.*remote_share::/,
    );

    const tauriConf = JSON.parse(readFileSync(tauriConfPath, "utf8")) as {
      plugins?: { updater?: { pubkey?: string } };
    };
    const pubkey = tauriConf?.plugins?.updater?.pubkey;
    expect(typeof pubkey, "plugins.updater.pubkey must be a compile-time string in tauri.conf.json").toBe("string");
    expect(pubkey!.trim().length, "plugins.updater.pubkey must be non-empty").toBeGreaterThan(20);
  });
});
