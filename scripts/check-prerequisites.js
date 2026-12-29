#!/usr/bin/env node
/**
 * Check whether RetakeForge's development prerequisites are installed.
 * Run with: node scripts/check-prerequisites.js
 */

import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import os from 'node:os';

const COLORS = {
  reset: '\x1b[0m',
  red: '\x1b[31m',
  green: '\x1b[32m',
  yellow: '\x1b[33m',
  blue: '\x1b[34m',
  bold: '\x1b[1m',
};

function log(color, symbol, message) {
  console.log(`${color}${symbol}${COLORS.reset} ${message}`);
}

function success(message) { log(COLORS.green, '✓', message); }
function error(message) { log(COLORS.red, '✗', message); }
function warn(message) { log(COLORS.yellow, '!', message); }
function info(message) { log(COLORS.blue, '→', message); }

function run(command, args = []) {
  try {
    const isWindowsCmd = process.platform === 'win32' && command === 'npm';
    const file = isWindowsCmd ? (process.env.ComSpec || 'cmd.exe') : command;
    const fileArgs = isWindowsCmd ? ['/d', '/s', '/c', command, ...args] : args;
    return execFileSync(file, fileArgs, {
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
    }).trim();
  } catch {
    return null;
  }
}

function firstLine(value) {
  return value?.split(/\r?\n/, 1)[0] ?? null;
}

function commandVersion(command, args = ['--version']) {
  return firstLine(run(command, args));
}

function getPlatform() {
  const platform = os.platform();
  if (platform === 'win32') return 'windows';
  if (platform === 'darwin') return 'macos';
  return 'linux';
}

function getLinuxDistro() {
  try {
    const values = Object.fromEntries(
      readFileSync('/etc/os-release', 'utf8')
        .split(/\r?\n/)
        .filter((line) => line.includes('='))
        .map((line) => {
          const separator = line.indexOf('=');
          const key = line.slice(0, separator);
          const value = line.slice(separator + 1).replace(/^['"]|['"]$/g, '');
          return [key, value];
        }),
    );
    return {
      id: values.ID ?? 'unknown',
      idLike: (values.ID_LIKE ?? '').split(/\s+/).filter(Boolean),
      version: values.VERSION_ID ?? null,
    };
  } catch {
    return { id: 'unknown', idLike: [], version: null };
  }
}

function checkPkgConfig(moduleName) {
  return run('pkg-config', ['--modversion', moduleName]);
}

function findObs(platform) {
  if (platform === 'windows') {
    const locations = [
      'C:\\Program Files\\obs-studio\\bin\\64bit\\obs64.exe',
      'C:\\Program Files (x86)\\obs-studio\\bin\\64bit\\obs64.exe',
    ];
    return locations.some((location) => existsSync(location))
      ? { source: 'native', version: null }
      : null;
  }

  if (platform === 'macos') {
    return existsSync('/Applications/OBS.app')
      ? { source: 'application', version: null }
      : null;
  }

  const nativeVersion = commandVersion('obs');
  if (nativeVersion) {
    return { source: 'native', version: nativeVersion };
  }

  const flatpakInfo = run('flatpak', ['info', 'com.obsproject.Studio']);
  if (!flatpakInfo) return null;

  const version = flatpakInfo.match(/^\s*Version:\s*(.+)$/m)?.[1]?.trim() ?? null;
  return { source: 'Flatpak', version };
}

const platform = getPlatform();
const linuxDistro = platform === 'linux' ? getLinuxDistro() : null;
const missing = [];
let allGood = true;

console.log(`\n${COLORS.bold}RetakeForge - Prerequisites Check${COLORS.reset}\n`);
console.log(`Platform: ${platform}${linuxDistro ? ` (${linuxDistro.id}${linuxDistro.version ? ` ${linuxDistro.version}` : ''})` : ''}\n`);

const bunVersion = commandVersion('bun');
const nodeVersion = commandVersion('node');
const npmVersion = commandVersion('npm');

if (bunVersion) {
  success(`Bun: ${bunVersion}`);
} else {
  error('Bun: Not found (required for unit tests, UI suites, and docs-site)');
  missing.push('bun');
  allGood = false;
}

if (nodeVersion) {
  success(`Node.js: ${nodeVersion}`);
} else {
  error('Node.js 22+: Not found (required for Tauri build hooks and repository scripts)');
  missing.push('node');
  allGood = false;
}

if (npmVersion) {
  success(`npm: ${npmVersion}`);
} else {
  error('npm: Not found (required for Tauri build hooks)');
  if (!missing.includes('node')) missing.push('node');
  allGood = false;
}

const rustVersion = commandVersion('rustc');
if (rustVersion) {
  success(`Rust: ${rustVersion}`);
} else {
  error('Rust: Not found');
  missing.push('rust');
  allGood = false;
}

const cargoVersion = commandVersion('cargo');
if (cargoVersion) {
  success(`Cargo: ${cargoVersion}`);
} else {
  error('Cargo: Not found');
  missing.push('cargo');
  allGood = false;
}

const ffmpegVersion = commandVersion('ffmpeg', ['-version']);
if (ffmpegVersion) {
  success(`FFmpeg: ${ffmpegVersion}`);
} else {
  error('FFmpeg: Not found (required for export)');
  missing.push('ffmpeg');
  allGood = false;
}

if (platform === 'linux') {
  const pkgConfigVersion = commandVersion('pkg-config');
  if (!pkgConfigVersion) {
    error('pkg-config: Not found');
    missing.push('linux-libraries');
    allGood = false;
  } else {
    const requiredModules = [
      ['webkit2gtk-4.1', 'WebKitGTK 4.1'],
      ['gtk+-3.0', 'GTK 3'],
      ['openssl', 'OpenSSL'],
      ['ayatana-appindicator3-0.1', 'Ayatana AppIndicator'],
      ['librsvg-2.0', 'librsvg'],
    ];
    const missingModules = [];

    for (const [moduleName, label] of requiredModules) {
      const version = checkPkgConfig(moduleName);
      if (version) success(`${label}: ${version}`);
      else missingModules.push(label);
    }

    const compiler = commandVersion('cc');
    const make = commandVersion('make');
    if (compiler) success(`C compiler: ${compiler}`);
    else missingModules.push('C compiler');
    if (make) success(`Make: ${make}`);
    else missingModules.push('Make');

    if (missingModules.length > 0) {
      error(`Linux build dependencies missing: ${missingModules.join(', ')}`);
      missing.push('linux-libraries');
      allGood = false;
    }
  }
}

console.log('');
const obs = findObs(platform);
if (obs) {
  success(`OBS Studio: Found (${obs.source}${obs.version ? ` ${obs.version}` : ''})`);
} else {
  warn('OBS Studio: Not found (optional for development, required for recording)');
}

console.log(`\n${'─'.repeat(50)}\n`);

if (allGood) {
  console.log(`${COLORS.green}${COLORS.bold}All development prerequisites installed!${COLORS.reset}\n`);
  console.log('Next steps:');
  info(bunVersion ? 'bun install' : 'npm install');
  info(bunVersion ? 'bun start' : 'npm start');
} else {
  console.log(`${COLORS.red}${COLORS.bold}Missing prerequisites:${COLORS.reset}\n`);

  if (missing.includes('rust') || missing.includes('cargo')) {
    console.log(`${COLORS.bold}Install Rust 1.94+ (stable):${COLORS.reset}`);
    if (platform === 'windows') {
      info('Download and run: https://rustup.rs/');
      info('Or run in PowerShell: winget install Rustlang.Rustup\n');
    } else {
      info('curl --proto "=https" --tlsv1.2 -sSf https://sh.rustup.rs | sh');
      warn('Restart your terminal after installing Rust.\n');
    }
  }

  if (missing.includes('bun')) {
    console.log(`${COLORS.bold}Install Bun:${COLORS.reset}`);
    if (platform === 'windows') {
      info('winget install Oven-sh.Bun\n');
    } else if (platform === 'macos') {
      info('brew install bun\n');
    } else {
      info('curl -fsSL https://bun.sh/install | bash\n');
    }
  }

  if (missing.includes('node')) {
    console.log(`${COLORS.bold}Install Node.js 22+ (with npm):${COLORS.reset}`);
    if (platform === 'windows') {
      info('winget install OpenJS.NodeJS.LTS\n');
    } else if (platform === 'macos') {
      info('brew install node\n');
    } else {
      info('Install Node.js 22+ and npm from https://nodejs.org/ or your distribution\n');
    }
  }

  if (missing.includes('ffmpeg')) {
    console.log(`${COLORS.bold}Install FFmpeg:${COLORS.reset}`);
    if (platform === 'windows') info('winget install ffmpeg\n');
    else if (platform === 'macos') info('brew install ffmpeg\n');
    else if (linuxDistro?.id === 'fedora') info('sudo dnf install ffmpeg\n');
    else info('sudo apt install ffmpeg\n');
  }

  if (missing.includes('linux-libraries')) {
    console.log(`${COLORS.bold}Install Linux build dependencies (including patchelf for AppImage builds):${COLORS.reset}`);
    if (linuxDistro?.id === 'fedora' || linuxDistro?.idLike.includes('fedora')) {
      info('sudo dnf install webkit2gtk4.1-devel gtk3-devel openssl-devel libayatana-appindicator-gtk3-devel librsvg2-devel patchelf gcc gcc-c++ make pkgconf-pkg-config\n');
    } else {
      info('sudo apt install libwebkit2gtk-4.1-dev build-essential libssl-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev patchelf pkg-config\n');
    }
  }

  console.log('After installing missing tools, run this check again:');
  info('bun run prereqs\n');
}

process.exit(allGood ? 0 : 1);
