import { readFileSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const checkInstalledCli = process.argv.includes("--check-installed-cli");
const failures = [];
let passed = 0;

function read(path) {
  return readFileSync(join(root, path), "utf8");
}

function readJson(path) {
  return JSON.parse(read(path));
}

function check(name, path, condition, message) {
  if (condition) {
    passed += 1;
    console.log(`PASS ${name}`);
    return;
  }
  failures.push(`${path}: ${message}`);
  console.error(`FAIL ${name}: ${path}: ${message}`);
}

const packageJson = readJson("package.json");
const scripts = packageJson.scripts ?? {};

check("Vite remains the frontend dev server", "package.json", scripts.dev === "vite", 'scripts.dev must equal "vite"');
check(
  "bun start disables the Tauri Rust watcher",
  "package.json",
  scripts.start === "tauri dev --no-watch",
  'scripts.start must equal "tauri dev --no-watch"',
);
check(
  "tauri:dev disables the Tauri Rust watcher",
  "package.json",
  scripts["tauri:dev"] === "tauri dev --no-watch",
  'scripts["tauri:dev"] must equal "tauri dev --no-watch"',
);
check("generic Tauri pass-through is absent", "package.json", !("tauri" in scripts), 'remove the generic "tauri" script');

for (const [name, command] of Object.entries(scripts)) {
  const invokesDev = /\btauri\s+dev\b/.test(command);
  const disablesWatch = /\btauri\s+dev\s+--no-watch\b/.test(command);
  check(
    `package script ${name} cannot enable the stock Rust watcher`,
    "package.json",
    !invokesDev || disablesWatch,
    `scripts.${name} contains watcher-enabled Tauri dev command: ${command}`,
  );
}

check(
  "Tauri CLI manifest version is pinned",
  "package.json",
  packageJson.devDependencies?.["@tauri-apps/cli"] === "2.11.4",
  '@tauri-apps/cli must be pinned exactly to "2.11.4"',
);

const packageLock = readJson("package-lock.json");
const lockPackages = packageLock.packages ?? {};
check(
  "npm lock root pins the Tauri CLI",
  "package-lock.json",
  lockPackages[""]?.devDependencies?.["@tauri-apps/cli"] === "2.11.4",
  "root devDependency must pin @tauri-apps/cli to 2.11.4",
);
check(
  "npm lock resolves the Tauri CLI",
  "package-lock.json",
  lockPackages["node_modules/@tauri-apps/cli"]?.version === "2.11.4",
  "main @tauri-apps/cli entry must resolve to 2.11.4",
);

const nativeCliEntries = Object.entries(lockPackages).filter(([path]) =>
  path.startsWith("node_modules/@tauri-apps/cli-"),
);
check(
  "npm lock includes native Tauri CLI packages",
  "package-lock.json",
  nativeCliEntries.length > 0,
  "no native @tauri-apps/cli-* entries were found",
);
for (const [path, entry] of nativeCliEntries) {
  check(
    `npm lock pins ${path.replace("node_modules/", "")}`,
    "package-lock.json",
    entry.version === "2.11.4",
    `${path} resolves to ${entry.version ?? "<missing>"}, expected 2.11.4`,
  );
}

const tauriConfig = readJson("src-tauri/tauri.conf.json");
check(
  "Tauri delegates frontend startup to Vite",
  "src-tauri/tauri.conf.json",
  tauriConfig.build?.beforeDevCommand === "npm run dev",
  'build.beforeDevCommand must equal "npm run dev"',
);
check(
  "Tauri uses the fixed Vite dev URL",
  "src-tauri/tauri.conf.json",
  tauriConfig.build?.devUrl === "http://localhost:5173",
  'build.devUrl must equal "http://localhost:5173"',
);
check(
  "Tauri has no custom Cargo runner",
  "src-tauri/tauri.conf.json",
  !("runner" in (tauriConfig.build ?? {})),
  "build.runner must remain unset; a runner wrapper does not provide process-tree cleanup",
);

const viteConfig = read("vite.config.ts");
check(
  "Vite ignores Rust sources",
  "vite.config.ts",
  /ignored\s*:\s*\[\s*["']\*\*\/src-tauri\/\*\*["']\s*\]/.test(viteConfig),
  'server.watch.ignored must retain "**/src-tauri/**"',
);

const launcherContracts = [
  ["justfile", /dev:\s*\n\s*bun start/],
  ["dev.sh", /\bbun start\b/],
  ["dev.command", /\bbun start\b/],
  ["dev.bat", /\bbun start\b/i],
  ["dev-legacy.bat", /\bbun start\b/i],
  ["scripts/test-rtmp.ps1", /\bnpm start\b/i],
  ["scripts/tail-logs.ps1", /\bnpm start\b/i],
];

for (const [path, delegatesSafely] of launcherContracts) {
  const text = read(path);
  check(
    `${path} delegates to the canonical startup command`,
    path,
    delegatesSafely.test(text),
    "launcher must delegate through bun start or npm start",
  );
  check(
    `${path} does not embed watcher-enabled Tauri dev`,
    path,
    !/\btauri\s+dev\b(?!\s+--no-watch)/.test(text),
    "launcher embeds a watcher-enabled Tauri dev command",
  );
}

const canonicalDocs = [
  "README.md",
  "CLAUDE.md",
  "docs-site/src/content/docs/development/setup.md",
  "docs-site/src/content/docs/development/scripts.md",
  ".claude/skills/tauri-rust-dev/SKILL.md",
];
const misleadingClaims = [
  "Full run with hot reload",
  "Dev mode with hot reload",
  "Tauri + Vite hot reload",
];

for (const path of canonicalDocs) {
  const text = read(path);
  check(
    `${path} documents frontend HMR`,
    path,
    /frontend HMR/i.test(text),
    'canonical development docs must name "frontend HMR"',
  );
  check(
    `${path} documents manual backend restart`,
    path,
    /manual(?:ly)? restart/i.test(text),
    "canonical development docs must explain the manual Rust/Tauri restart",
  );
  for (const claim of misleadingClaims) {
    check(
      `${path} rejects misleading full-stack hot-reload wording`,
      path,
      !text.includes(claim),
      `remove misleading phrase: ${claim}`,
    );
  }
}

if (checkInstalledCli) {
  const installedPath = "node_modules/@tauri-apps/cli/package.json";
  const installed = readJson(installedPath);
  check(
    "installed Tauri CLI matches the pinned contract",
    installedPath,
    installed.version === "2.11.4",
    `installed version is ${installed.version ?? "<missing>"}, expected 2.11.4`,
  );
}

if (failures.length > 0) {
  console.error(`\n${failures.length} startup-contract check(s) failed:`);
  for (const failure of failures) console.error(`- ${failure}`);
  process.exit(1);
}

console.log(`\nStartup contract passed (${passed} checks) from ${relative(process.cwd(), root) || "."}.`);
