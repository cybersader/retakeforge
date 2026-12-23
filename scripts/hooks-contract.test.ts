import { expect, test } from "bun:test";
import { spawnSync, type SpawnSyncReturns } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const repo = join(import.meta.dir, "..");

// No inherited Git config, index or worktree: the installer must only touch the fixture.
type Git = (...args: string[]) => void;
type Bash = (script: string, input?: string, cwd?: string) => SpawnSyncReturns<string>;

function withRepo(run: (root: string, git: Git, bash: Bash) => void) {
  const root = mkdtempSync(join(tmpdir(), "retakeforge hooks-"));
  const env = { PATH: process.env.PATH, HOME: root, GIT_CONFIG_NOSYSTEM: "1" };
  const git = (...args: string[]) => {
    const res = spawnSync("git", args, { cwd: root, env, encoding: "utf8" });
    if (res.status !== 0) throw new Error(res.stderr);
  };
  const bash = (script: string, input = "", cwd = root) =>
    spawnSync("bash", [script], { cwd, env, input, encoding: "utf8" });
  try {
    git("init", "--quiet", "--template=");
    run(root, git, bash);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

test("install from a linked worktree writes executable shared hooks that run in that checkout", () => {
  withRepo((root, git, bash) => {
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "--allow-empty", "-m", "fixture");
    const linked = join(root, "linked checkout");
    git("worktree", "add", "--detach", linked, "HEAD");
    expect(statSync(join(linked, ".git")).isFile()).toBe(true);
    const install = join(repo, "scripts/install-hooks.sh");
    expect(bash(install, "", linked).status).toBe(0);
    expect(bash(install, "", linked).status).toBe(0); // Reinstall our own unmarked templates.
    const hooks = join(root, ".git", "hooks");
    for (const name of ["pre-commit", "commit-msg"]) {
      expect(statSync(join(hooks, name)).mode & 0o111).not.toBe(0);
    }
    mkdirSync(join(linked, ".claude/hooks"), { recursive: true });
    writeFileSync(join(linked, ".claude/hooks/pre-commit-secrets.sh"), "exit 17\n");
    expect(bash(join(hooks, "pre-commit"), "", linked).status).toBe(17);
  });
});

test("linked installer preflights both shared hooks before changing either", () => {
  withRepo((root, git, bash) => {
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "--allow-empty", "-m", "fixture");
    const linked = join(root, "linked checkout");
    git("worktree", "add", "--detach", linked, "HEAD");
    const install = () => bash(join(repo, "scripts/install-hooks.sh"), "", linked);
    const hooks = join(root, ".git/hooks");
    mkdirSync(hooks, { recursive: true });
    const pre = join(hooks, "pre-commit");
    const msg = join(hooks, "commit-msg");
    const customMsg = "#!/bin/sh\nexit 23\n";
    writeFileSync(msg, customMsg);
    expect(install().status).toBe(1);
    expect(existsSync(pre)).toBe(false); // The later collision must block the first write.
    expect(readFileSync(msg, "utf8")).toBe(customMsg);

    const customPre = "#!/bin/sh\nbash .claude/hooks/pre-commit-secrets.sh\nexit 19\n";
    writeFileSync(pre, customPre);
    const result = install();
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("pre-commit");
    expect(readFileSync(pre, "utf8")).toBe(customPre);
    expect(readFileSync(msg, "utf8")).toBe(customMsg);
  });
});

test("installer refuses a global core.hooksPath without touching either hook directory", () => {
  withRepo((root, git, bash) => {
    const shared = join(root, "shared hooks");
    mkdirSync(shared);
    const hooks = ["pre-commit", "commit-msg"];
    for (const name of hooks) writeFileSync(join(shared, name), `original ${name}\n`);
    git("config", "--global", "core.hooksPath", shared);

    const result = bash(join(repo, "scripts/install-hooks.sh"));
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("core.hooksPath");
    for (const name of hooks) {
      expect(readFileSync(join(shared, name), "utf8")).toBe(`original ${name}\n`);
    }
    expect(existsSync(join(root, ".git/hooks"))).toBe(false);
  });
});

test("installer reports a failed write instead of claiming success", () => {
  withRepo((root, _git, bash) => {
    mkdirSync(join(root, ".git/hooks/pre-commit"), { recursive: true });
    const result = bash(join(repo, "scripts/install-hooks.sh"));
    expect(result.status).not.toBe(0);
    expect(result.stdout).not.toContain("Git hooks installed");
  });
});

for (const lockfile of ["bun.lock", "bun.lockb", "package-lock.json"]) {
  test(`${lockfile} alone requires a staged changelog`, () => {
    withRepo((root, git, bash) => {
      const check = () => bash(join(repo, ".claude/hooks/pre-commit-changelog.sh"));
      writeFileSync(join(root, lockfile), "fixture");
      git("add", lockfile);
      expect(check().status).toBe(2);
      writeFileSync(join(root, "CHANGELOG.md"), "fixture");
      git("add", "CHANGELOG.md");
      expect(check().status).toBe(0);
    });
  });
}
