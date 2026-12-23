/**
 * WebdriverIO configuration for RetakeForge E2E testing
 *
 * Uses tauri-driver to connect to the Tauri app's webview.
 * On Windows, tauri-driver delegates to msedgedriver (Edge WebView2).
 *
 * Usage:
 *   bun run e2e           # Run all E2E tests
 *   bun run e2e:headed    # Run with visible app window
 *
 * Prerequisites:
 *   - cargo install tauri-driver --locked
 *   - Edge WebDriver matching your Edge version (in e2e/driver/)
 *   - Built Tauri binary: bun run build:rust
 */

import { spawn, ChildProcess } from 'child_process';
import * as path from 'path';
import * as os from 'os';
import * as fs from 'fs';
import { fileURLToPath } from 'url';

// Load e2e/.env if it exists (for OBS_WS_PASSWORD etc.)
const envFile = path.join(path.dirname(fileURLToPath(import.meta.url)), '.env');
if (fs.existsSync(envFile)) {
  const lines = fs.readFileSync(envFile, 'utf-8').split('\n');
  for (const line of lines) {
    const match = line.match(/^([^#=]+)=(.*)$/);
    if (match) {
      process.env[match[1].trim()] = match[2].trim();
    }
  }
  console.log(`[E2E] Loaded env from ${envFile}`);
}

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);

const PROJECT_ROOT = path.resolve(__dirname, '..');
const TAURI_BINARY = path.join(
  PROJECT_ROOT,
  'src-tauri',
  'target',
  'debug',
  'retakeforge.exe'
);
const EDGE_DRIVER = path.join(__dirname, 'driver', 'msedgedriver.exe');

// tauri-driver process — managed by lifecycle hooks
let tauriDriver: ChildProcess | undefined;

export const config: WebdriverIO.Config = {
  // WebDriver connection (tauri-driver listens on port 4444)
  hostname: '127.0.0.1',
  port: 4444,

  specs: [path.join(__dirname, 'specs', '**', '*.ts')],

  maxInstances: 1,

  capabilities: [
    {
      // @ts-ignore — tauri:options is a custom capability
      'tauri:options': {
        application: TAURI_BINARY,
        // Use a different RTMP port to avoid conflicts with a running dev instance
        args: [],
      },
    },
  ],

  logLevel: 'warn',
  waitforTimeout: 10000,
  connectionRetryTimeout: 30000,
  connectionRetryCount: 3,

  framework: 'mocha',
  mochaOpts: {
    ui: 'bdd',
    timeout: 60000,
  },

  reporters: ['spec'],

  /**
   * Start tauri-driver before the test session begins.
   * tauri-driver proxies WebDriver requests to msedgedriver,
   * which in turn controls the Tauri app's WebView2 instance.
   */
  onPrepare: function () {
    // Find tauri-driver binary
    const homeDir = os.homedir();
    const tauriDriverPath =
      os.platform() === 'win32'
        ? path.join(homeDir, '.cargo', 'bin', 'tauri-driver.exe')
        : 'tauri-driver';

    console.log(`Starting tauri-driver from: ${tauriDriverPath}`);
    console.log(`Edge driver: ${EDGE_DRIVER}`);
    console.log(`App binary: ${TAURI_BINARY}`);

    tauriDriver = spawn(tauriDriverPath, ['--port', '4444'], {
      stdio: ['ignore', 'pipe', 'pipe'],
      env: {
        ...process.env,
        // Tell tauri-driver where to find msedgedriver
        PATH: `${path.dirname(EDGE_DRIVER)}${path.delimiter}${process.env.PATH}`,
        // Use default port 1935 — dev instance should not be running during E2E
        RETAKEFORGE_RTMP_PORT: '1935',
      },
    });

    tauriDriver.stdout?.on('data', (data) => {
      const msg = data.toString().trim();
      if (msg) console.log(`[tauri-driver] ${msg}`);
    });

    tauriDriver.stderr?.on('data', (data) => {
      const msg = data.toString().trim();
      if (msg) console.error(`[tauri-driver:err] ${msg}`);
    });

    // Give tauri-driver time to start
    return new Promise<void>((resolve) => setTimeout(resolve, 2000));
  },

  /**
   * Stop tauri-driver after all tests complete.
   */
  onComplete: function () {
    if (tauriDriver) {
      console.log('Stopping tauri-driver...');
      tauriDriver.kill();
      tauriDriver = undefined;
    }
  },
};
