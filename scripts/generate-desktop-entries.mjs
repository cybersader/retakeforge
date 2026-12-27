#!/usr/bin/env node
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export const STUDIO_DESKTOP_ID = "com.retakeforge.app.desktop";
export const REPLAY_DESKTOP_ID = "com.retakeforge.replay.desktop";

export function sanitizeDesktopValue(value, label = "desktop field") {
  const text = String(value ?? "").trim();
  if (!text) {
    throw new Error(`Empty ${label} is not allowed.`);
  }
  if (/[\r\n\0]/.test(text)) {
    throw new Error(`Invalid control character in ${label}.`);
  }
  return text;
}

export function formatDesktopExecArg(arg) {
  const clean = sanitizeDesktopValue(arg, "Exec argument");
  if (/^[A-Za-z0-9_./:=+-]+$/.test(clean)) {
    return clean;
  }
  const escaped = clean.replace(/(["\\`$])/g, "\\$1");
  return `"${escaped}"`;
}

export function formatDesktopExec(execPath, args = []) {
  return [formatDesktopExecArg(execPath), ...args.map(formatDesktopExecArg)].join(" ");
}

export function renderStudioDesktopEntry({
  execPath,
  icon = "retakeforge",
  includeRebuildAction = false,
}) {
  const execLine = formatDesktopExec(execPath, ["--launcher", "studio"]);
  const iconValue = sanitizeDesktopValue(icon, "Icon");
  const lines = [
    "[Desktop Entry]",
    "Type=Application",
    "Version=1.5",
    "Name=RetakeForge",
    "GenericName=Creator Recording Studio",
    "Comment=OBS-connected creator recording and retake assembly",
    `Exec=${execLine}`,
    `Icon=${iconValue}`,
    "Terminal=false",
    "Categories=AudioVideo;Video;Recorder;",
    "StartupNotify=true",
    "StartupWMClass=RetakeForge",
  ];
  if (includeRebuildAction) {
    lines.push(
      "Actions=Rebuild;",
      "",
      "[Desktop Action Rebuild]",
      "Name=Rebuild RetakeForge",
      `Exec=${formatDesktopExec(execPath, ["--rebuild"])}`,
    );
  }
  return `${lines.join("\n")}\n`;
}

export function renderReplayDesktopEntry({
  execPath,
  icon = "retakeforge",
  includeRebuildAction = false,
}) {
  const execLine = formatDesktopExec(execPath, ["--launcher", "replay"]);
  const iconValue = sanitizeDesktopValue(icon, "Icon");
  const lines = [
    "[Desktop Entry]",
    "Type=Application",
    "Version=1.5",
    "Name=RetakeForge Replay",
    "GenericName=RF Replay",
    "Comment=Dedicated camera and TV delayed playback client",
    `Exec=${execLine}`,
    `Icon=${iconValue}`,
    "Terminal=false",
    "Categories=AudioVideo;Video;Player;",
    "StartupNotify=true",
    "StartupWMClass=com.retakeforge.replay",
  ];
  if (includeRebuildAction) {
    lines.push(
      "Actions=Rebuild;",
      "",
      "[Desktop Action Rebuild]",
      "Name=Rebuild RetakeForge",
      `Exec=${formatDesktopExec(execPath, ["--rebuild"])}`,
    );
  }
  return `${lines.join("\n")}\n`;
}

export function generateDesktopEntries({
  outDir,
  execPath,
  icon = "retakeforge",
  includeRebuildAction = false,
  dryRun = false,
}) {
  const studioContent = renderStudioDesktopEntry({ execPath, icon, includeRebuildAction });
  const replayContent = renderReplayDesktopEntry({ execPath, icon, includeRebuildAction });
  const entries = [
    { filename: STUDIO_DESKTOP_ID, name: "RetakeForge", content: studioContent },
    { filename: REPLAY_DESKTOP_ID, name: "RetakeForge Replay", content: replayContent },
  ];

  if (!dryRun) {
    const resolvedOut = resolve(outDir);
    mkdirSync(resolvedOut, { recursive: true });
    for (const entry of entries) {
      writeFileSync(join(resolvedOut, entry.filename), entry.content, { encoding: "utf8", mode: 0o644 });
    }
  }

  return entries;
}

function parseArgs(argv) {
  const flags = {
    out: null,
    exec: null,
    icon: null,
    dryRun: false,
    install: false,
    help: false,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--help" || arg === "-h") {
      flags.help = true;
    } else if (arg === "--dry-run") {
      flags.dryRun = true;
    } else if (arg === "--install") {
      flags.install = true;
    } else if (arg === "--out" && argv[i + 1]) {
      flags.out = argv[++i];
    } else if (arg === "--exec" && argv[i + 1]) {
      flags.exec = argv[++i];
    } else if (arg === "--icon" && argv[i + 1]) {
      flags.icon = argv[++i];
    } else {
      throw new Error(`Unknown or incomplete option: ${arg}`);
    }
  }
  return flags;
}

function runCli(argv) {
  const flags = parseArgs(argv);
  if (flags.help) {
    console.log(
      [
        "Usage: node scripts/generate-desktop-entries.mjs [--install | --out DIR] [--exec PATH] [--icon PATH] [--dry-run]",
        "Generates separate Linux .desktop launchers for RetakeForge and RetakeForge Replay.",
      ].join("\n"),
    );
    return;
  }

  const repoRoot = resolve(fileURLToPath(new URL("..", import.meta.url)));
  const defaultExec = join(repoRoot, "scripts", "launch-retakeforge.sh");
  const execPath = flags.exec ? resolve(flags.exec) : defaultExec;
  const repoIcon = join(repoRoot, "src-tauri", "icons", "128x128.png");
  const icon = flags.icon ?? (existsSync(repoIcon) ? repoIcon : "retakeforge");
  const includeRebuildAction = execPath === defaultExec;
  const outDir = flags.out
    ? resolve(flags.out)
    : flags.install
      ? join(process.env.XDG_DATA_HOME || join(homedir(), ".local", "share"), "applications")
      : join(repoRoot, ".workspace", "desktop-entries");

  const entries = generateDesktopEntries({
    outDir,
    execPath,
    icon,
    includeRebuildAction,
    dryRun: flags.dryRun,
  });

  if (flags.dryRun) {
    for (const entry of entries) {
      console.log(`# ${entry.filename}`);
      console.log(entry.content);
    }
    return;
  }

  for (const entry of entries) {
    console.log(`Wrote ${join(outDir, entry.filename)} (${entry.name})`);
  }
}

const isDirect = process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isDirect) {
  try {
    runCli(process.argv.slice(2));
  } catch (err) {
    console.error(`generate-desktop-entries: ${err.message}`);
    process.exitCode = 1;
  }
}
