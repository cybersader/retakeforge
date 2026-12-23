import { describe, expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmdirSync, unlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const cli = join(import.meta.dir, "alignment-excerpt.mjs");
const reference = join(import.meta.dir, "../knowledge-base/03-reference");
const canon = readFileSync(join(reference, "first-principles.md"), "utf8");
const run = (script: string, ...args: string[]) =>
  spawnSync(process.execPath, [script, ...args], { encoding: "utf8" });
const rows = (text: string) => text.split(/\r?\n/).filter((line) => /^\| P\d\d \|/.test(line));

function selectedIds(...args: string[]) {
  const { status, stdout, stderr } = run(cli, ...args);
  expect(stderr).toBe("");
  expect(status).toBe(0);
  return rows(stdout).map((line) => line.split("|")[1].trim());
}

// Exercise the same script-relative lookup as a real checkout, never edit the live canon.
function fixture(files: Record<string, string>, ...args: string[]) {
  const root = mkdtempSync(join(tmpdir(), "alignment-excerpt-"));
  const scripts = join(root, "scripts");
  const kb = join(root, "knowledge-base");
  const docs = join(kb, "03-reference");
  const script = join(scripts, "alignment-excerpt.mjs");
  mkdirSync(scripts);
  mkdirSync(docs, { recursive: true });
  copyFileSync(cli, script);
  try {
    for (const [name, contents] of Object.entries(files)) writeFileSync(join(docs, name), contents);
    return run(script, ...args);
  } finally {
    for (const name of Object.keys(files)) unlinkSync(join(docs, name));
    unlinkSync(script);
    for (const dir of [docs, kb, scripts, root]) rmdirSync(dir);
  }
}

describe("alignment excerpt", () => {
  test("reads the revision from the source, preserves rows and emits the complete brief", () => {
    const source = canon.replace(/^revision: .+$/m, "revision: 2030-01-02.12").replace(/\r?\n/g, "\r\n");
    const { status, stdout } = fixture({ "first-principles.md": source }, "--max", "10");
    expect(status).toBe(0);
    expect(stdout).toStartWith("## Alignment Block\n\nRevision: 2030-01-02.12");
    expect(rows(stdout)).toHaveLength(10);
    expect(rows(stdout)).toEqual(rows(canon));
    expect(stdout).toContain("terminology.md");
    expect(stdout).toContain("anti-patterns.md");
    expect(stdout.trim()).toEndWith("Flag conflicting requirements before building; return how the result satisfies these rules.");
  });

  test("rejects missing revision instead of inventing one", () => {
    const result = fixture({ "first-principles.md": rows(canon).join("\n") });
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("Missing revision");
  });

  test("defaults to the first four and caps after filtering", () => {
    expect(selectedIds()).toEqual(["P01", "P02", "P03", "P04"]);
    expect(selectedIds("--scope", "architecture", "--max", "2")).toEqual(["P01", "P02"]);
  });

  for (const [scope, ids] of Object.entries({
    ux: ["P03", "P04", "P05"], architecture: ["P01", "P02", "P06", "P07"],
    storage: ["P02", "P06", "P07"], network: ["P08"], security: ["P09"], workflow: ["P10"],
  })) {
    test(`selects ${scope} rules`, () => expect(selectedIds("--scope", scope)).toEqual(ids));
  }

  test("IDs retain requested order, deduplicate and intersect with scope", () => {
    expect(selectedIds("--ids", "P04,P01,P04,P03")).toEqual(["P04", "P01", "P03"]);
    expect(selectedIds("--ids", "P01,P03,P04", "--scope", "ux")).toEqual(["P03", "P04"]);
  });

  test("unknown IDs fail even past the cap, with no partial block", () => {
    const result = run(cli, "--ids", "P01,P99", "--max", "1");
    expect(result.status).toBe(1);
    expect(result.stdout).toBe("");
    expect(result.stderr).toContain("Unknown principle ID: P99");
  });

  for (const args of [["--max", "0"], ["--max", "1.5"], ["--scope", "x"], ["--ids", "P01", "--scope", "ux"]]) {
    test(`rejects ${args.join(" ")}`, () => {
      const result = run(cli, ...args);
      expect(result.status).toBe(1);
      expect(result.stdout).toBe("");
    });
  }
});

describe("--check-budgets", () => {
  const limits = { "first-principles.md": 100, "terminology.md": 100, "anti-patterns.md": 80 };
  for (const over of ["", ...Object.keys(limits)]) {
    test(over ? `fails on ${over} alone` : "accepts exact limits without a phantom trailing line", () => {
      const files: Record<string, string> = {};
      for (const [name, limit] of Object.entries(limits)) {
        files[name] = "line\r\n".repeat(limit) + (name === over ? "unterminated" : "");
      }
      const result = fixture(files, "--check-budgets");
      expect(result.status).toBe(over ? 1 : 0);
      for (const [name, limit] of Object.entries(limits)) {
        expect(result.stdout).toContain(`${name}: ${limit + Number(name === over)} lines (limit ${limit})`);
      }
    });
  }
});
