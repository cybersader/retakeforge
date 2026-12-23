// Bun browser harness. The suite owns the server and browser; each scenario owns
// one incognito context, including any reloads needed to exercise persistence.
import { accessSync, constants, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { delimiter, join, resolve, sep } from "node:path";
import puppeteer from "puppeteer-core";

function executable(path) {
  try {
    accessSync(path, constants.X_OK);
    return statSync(path).isFile();
  } catch { return false; }
}

export function sanitizeName(name) {
  return String(name || "unknown").replace(/[^a-zA-Z0-9._-]+/g, "_").slice(0, 64) || "unknown";
}

async function closeWithTimeout(label, closeFn, timeoutMs = 5000) {
  if (!closeFn) return true;
  let timer;
  try {
    await Promise.race([
      Promise.resolve().then(closeFn),
      new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error(`${label} exceeded ${timeoutMs} ms`)), timeoutMs);
      }),
    ]);
    return true;
  } catch (error) {
    console.error(`[browser] ${label} cleanup issue:`, error?.message ?? error);
    return false;
  } finally {
    clearTimeout(timer);
  }
}

export function findChrome() {
  const system = ["google-chrome-stable", "google-chrome", "chromium", "chromium-browser", "chrome", "chrome.exe"];
  const paths = (process.env.PATH ?? "").split(delimiter).filter(Boolean);
  for (const name of [process.env.CHROME, process.env.PUPPETEER_EXECUTABLE_PATH, ...system]) {
    if (!name) continue;
    const candidates = /[\\/]/.test(name) ? [resolve(name)] : paths.map(dir => join(dir, name));
    const found = candidates.find(executable);
    if (found) return found;
  }
  const installed = [
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    ...[process.env.PROGRAMFILES, process.env["PROGRAMFILES(X86)"], process.env.LOCALAPPDATA]
      .filter(Boolean).map(dir => join(dir, "Google/Chrome/Application/chrome.exe")),
  ].find(executable);
  if (installed) return installed;

  const cacheRoot = process.platform === "darwin" ? join(homedir(), "Library/Caches")
    : process.env.LOCALAPPDATA || process.env.XDG_CACHE_HOME || join(homedir(), ".cache");
  const cache = process.env.PLAYWRIGHT_BROWSERS_PATH || join(cacheRoot, "ms-playwright");
  if (statSync(cache, { throwIfNoEntry: false })?.isDirectory()) {
    const builds = readdirSync(cache).filter(name => /^chromium-\d+$/.test(name))
      .sort((a, b) => b.localeCompare(a, "en", { numeric: true }));
    for (const build of builds) {
      const found = ["chrome-linux64/chrome", "chrome-linux/chrome", "chrome-win64/chrome.exe", "chrome-win/chrome.exe",
        "chrome-mac/Chromium.app/Contents/MacOS/Chromium", "chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
        "chrome-mac-x64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"]
        .map(file => join(cache, build, file)).find(executable);
      if (found) return found;
    }
  }
  throw new Error("No Chromium executable found. Set CHROME or PUPPETEER_EXECUTABLE_PATH, or install Playwright Chromium.");
}

export async function withBrowser(run, args = []) {
  const executablePath = findChrome();
  // Chromium's singleton Unix socket also uses TMPDIR independently of the
  // profile. Keep both short even when the caller's artifact directory is deep.
  const root = process.platform === "linux" ? "/tmp" : tmpdir();
  const userDataDir = mkdtempSync(join(root, "rf-ch-"));
  const stop = new AbortController();
  const interrupt = () => stop.abort(new Error("Browser run interrupted"));
  const signals = ["SIGINT", "SIGTERM", "SIGHUP"];
  for (const signal of signals) process.once(signal, interrupt);
  let browser;
  try {
    browser = await puppeteer.launch({
      executablePath, userDataDir, headless: true, args: ["--no-sandbox", ...args],
      env: { ...process.env, TMPDIR: root }, signal: stop.signal,
      handleSIGINT: false, handleSIGTERM: false, handleSIGHUP: false,
    });
    stop.signal.throwIfAborted();
    return await run(browser, stop.signal);
  } finally {
    try {
      if (browser) {
        const closed = await closeWithTimeout("browser.close", () => browser.close(), 5000);
        if (!closed) {
          try { browser.process()?.kill("SIGKILL"); } catch { /* process already exited */ }
        }
      }
    } finally {
      for (const signal of signals) process.off(signal, interrupt);
      if (process.platform === "linux") {
        const mounts = readFileSync("/proc/self/mountinfo", "utf8").split("\n").map(line => line.split(" ")[4]);
        if (mounts.some(path => path === userDataDir || path?.startsWith(userDataDir + sep))) {
          throw new Error(`Refusing to remove a mounted Chrome profile: ${userDataDir}`);
        }
      }
      rmSync(userDataDir, { recursive: true, force: true, maxRetries: 3 });
    }
  }
}

export async function withBase(run) {
  if (process.env.BASE) return run(process.env.BASE.replace(/\/+$/, ""));
  const dist = resolve(import.meta.dir, "../../dist");
  if (!statSync(join(dist, "index.html"), { throwIfNoEntry: false })?.isFile()) {
    throw new Error("Missing dist/index.html. Run `bunx --no-install vite build` first or set BASE to a running app URL.");
  }
  const root = realpathSync(dist);
  const server = Bun.serve({
    hostname: "127.0.0.1", port: 0, development: false,
    fetch(request) {
      try {
        const path = decodeURIComponent(new URL(request.url).pathname);
        const file = realpathSync(join(root, path === "/" ? "index.html" : path));
        if (file.startsWith(root + sep) && statSync(file).isFile()) return new Response(Bun.file(file));
      } catch { /* missing file or malformed URL */ }
      return new Response("Not found", { status: 404 });
    },
  });
  try { return await run(`http://127.0.0.1:${server.port}`); }
  finally { await server.stop(true); }
}

export function failureReport(error) {
  const details = error?.details && typeof error.details === "object" ? error.details : undefined;
  return {
    PASS: false,
    error: String(error),
    stack: error?.stack,
    ...(details ? { oracleDetails: details } : {}),
  };
}

export async function captureFailureArtifacts(page, outDir, meta = {}) {
  if (!outDir) return null;
  mkdirSync(outDir, { recursive: true });
  const diag = page?.__rfDiagnostics;
  const record = {
    capturedAt: new Date().toISOString(),
    scenario: meta.scenario ?? diag?.scenarioName ?? "unknown",
    section: meta.section ?? "_scenario",
    result: meta.result ?? null,
    consoleErrors: (diag?.consoleErrors ?? []).slice(-50),
    pageErrors: (diag?.pageErrors ?? []).slice(-20),
    screenshot: null,
    dom: null,
  };

  let timer;
  const budget = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error("Failure artifact capture exceeded 5000 ms")), 5000);
  });

  try {
    if (page && !page.isClosed()) {
      const screenshotPath = join(outDir, "screenshot.png");
      await Promise.race([
        Promise.allSettled([
          page.screenshot({ path: screenshotPath }).then(() => {
            record.screenshot = "screenshot.png";
          }),
          page.evaluate(() => {
            const active = document.activeElement;
            const visibleNodes = [];
            const all = document.querySelectorAll("main, header, section, dialog, button, [role], [data-rf-name], .lb-badge, .lb-dock, .rf-save-receipt");
            for (const el of all) {
              if (visibleNodes.length >= 120) break;
              const r = el.getBoundingClientRect();
              if (r.width <= 0 || r.height <= 0) continue;
              visibleNodes.push({
                tag: el.tagName.toLowerCase(),
                role: el.getAttribute("role") || undefined,
                ariaLabel: el.getAttribute("aria-label") || undefined,
                className: typeof el.className === "string" ? el.className.trim().slice(0, 80) : undefined,
                inert: el.hasAttribute("inert") || undefined,
                text: (el.textContent ?? "").replace(/\s+/g, " ").trim().slice(0, 60) || undefined,
                rect: {
                  x: Math.round(r.left),
                  y: Math.round(r.top),
                  w: Math.round(r.width),
                  h: Math.round(r.height),
                },
              });
            }
            const parsedUrl = new URL(location.href);
            return {
              route: `${parsedUrl.pathname}${parsedUrl.search}`,
              viewport: {
                width: window.innerWidth,
                height: window.innerHeight,
                dpr: window.devicePixelRatio || 1,
                overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
              },
              theme: document.documentElement.getAttribute("data-theme"),
              style: document.documentElement.getAttribute("data-style"),
              activeElement: active
                ? {
                    tag: active.tagName.toLowerCase(),
                    ariaLabel: active.getAttribute("aria-label"),
                    text: (active.textContent ?? "").trim().slice(0, 60),
                    inInert: Boolean(active.closest("[inert]")),
                  }
                : null,
              nodeCount: visibleNodes.length,
              visibleNodes,
            };
          }).then(dom => {
            record.dom = dom;
          }),
        ]),
        budget,
      ]);
    }
  } catch (error) {
    record.captureWarning = error?.message ?? String(error);
  } finally {
    clearTimeout(timer);
  }

  try {
    writeFileSync(join(outDir, "diagnostics.json"), JSON.stringify(record, null, 2) + "\n");
  } catch (error) {
    console.error("Failed to write diagnostics.json:", error?.message ?? error);
  }
  return outDir;
}

export function createSectionRunner(page, scenarioName) {
  const results = {};
  const timings = {};
  const diag = page?.__rfDiagnostics;

  async function run(name, fn) {
    const start = performance.now();
    try {
      results[name] = await fn();
    } catch (error) {
      results[name] = failureReport(error);
    }
    const secs = Number(((performance.now() - start) / 1000).toFixed(3));
    timings[name] = secs;
    if (results[name] && typeof results[name] === "object") {
      results[name].secs = secs;
    }
    if (!results[name]?.PASS && diag?.artifactDir) {
      const sectionDir = join(diag.artifactDir, sanitizeName(scenarioName || diag.scenarioName), sanitizeName(name));
      await captureFailureArtifacts(page, sectionDir, {
        scenario: scenarioName || diag.scenarioName,
        section: name,
        result: results[name],
      });
      diag.artifacts.push({ section: name, dir: sectionDir });
    }
  }

  return { results, timings, run };
}

async function saveFailure(run, result, page) {
  if (!run.onFailure) return;
  // A stalled renderer must not let a diagnostic screenshot hang teardown.
  let timer;
  try {
    await Promise.race([
      run.onFailure(result, page),
      new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error("Failure diagnostics exceeded 5000 ms")), 5000);
      }),
    ]);
  } catch (error) {
    console.error(`Could not save ${run.name} diagnostics:`, error);
  } finally { clearTimeout(timer); }
}

export async function runScenario(browser, run, base, timeoutOrOptions = 180_000) {
  const opts = typeof timeoutOrOptions === "number"
    ? { timeout: timeoutOrOptions }
    : (timeoutOrOptions ?? {});
  const timeout = opts.timeout ?? 180_000;
  const scenarioName = opts.scenarioName ?? run.name ?? "scenario";
  const artifactDir = opts.artifactDir ?? null;

  let context, page, timer, timedOut = false, result;
  const consoleErrors = [];
  const pageErrors = [];
  const artifacts = [];
  const deadline = new Promise((_, reject) => {
    timer = setTimeout(() => {
      timedOut = true;
      reject(new Error(`${scenarioName} exceeded ${timeout} ms`));
    }, timeout);
  });

  async function execute() {
    const created = await browser.createBrowserContext();
    // A late context belongs only to this cleanup, not to the outer finally.
    if (timedOut) {
      await closeWithTimeout(`${scenarioName} late context.close`, () => created.close(), 3000);
      return;
    }
    context = created;
    page = await context.newPage();
    page.setDefaultTimeout(10_000);
    await page.setViewport({ width: 1280, height: 860 });
    page.__rfDiagnostics = {
      scenarioName,
      artifactDir,
      consoleErrors,
      pageErrors,
      artifacts,
    };
    const failure = new Promise((_, reject) => {
      page.once("pageerror", err => {
        pageErrors.push(String(err).slice(0, 1024));
        reject(err);
      });
      page.once("error", err => {
        pageErrors.push(String(err).slice(0, 1024));
        reject(err);
      });
    });
    page.on("console", message => {
      if (message.type() === "error") {
        consoleErrors.push(message.text().slice(0, 1024));
      }
    });
    return Promise.race([run(page, base), failure]);
  }

  try {
    result = await Promise.race([execute(), deadline]);
    if (result && typeof result === "object" && artifacts.length > 0) {
      result.artifacts = artifacts;
    }
    return result;
  } catch (error) {
    result = failureReport(error);
    if (timedOut) result.timedOut = true;
    throw error;
  } finally {
    clearTimeout(timer);
    try {
      if (!result?.PASS) {
        for (const message of consoleErrors) console.error(`[${scenarioName}]`, message);
        if (artifactDir && artifacts.length === 0) {
          const outDir = join(artifactDir, sanitizeName(scenarioName), "_scenario");
          await captureFailureArtifacts(page, outDir, {
            scenario: scenarioName,
            section: "_scenario",
            result,
          });
          artifacts.push({ section: "_scenario", dir: outDir });
        }
        await saveFailure(run, result, page);
      }
    } finally {
      await closeWithTimeout(`${scenarioName} context.close`, () => context?.close(), 5000);
    }
  }
}

export async function standalone(run, args = []) {
  const base = (process.env.BASE || "http://localhost:5173").replace(/\/+$/, "");
  let result, started = false;
  try {
    result = await withBrowser(browser => {
      started = true;
      return runScenario(browser, run, base);
    }, args);
  } catch (error) {
    result = failureReport(error);
    if (!started) await saveFailure(run, result);
  }
  console.log(JSON.stringify(result, null, 2));
  if (!result.PASS) process.exitCode = 1;
}

export async function navigate(page, url) {
  const response = await page.goto(url, { waitUntil: "domcontentloaded", timeout: 120_000 });
  if (!response?.ok()) throw new Error(`Navigation to ${url} failed: HTTP ${response?.status() ?? "no response"}`);
}

// Return the first matching snapshot, not a later read of a transient state.
export async function waitFor(page, predicate, timeout = 10_000, ...args) {
  const match = await page.waitForFunction(predicate, { timeout }, ...args);
  try { return await match.jsonValue(); }
  finally { await match.dispose(); }
}

export async function clickText(page, pattern, selector = "button,a", field = "textContent") {
  const button = await page.waitForFunction((source, flags, selector, field) => {
    const rx = new RegExp(source, flags);
    return [...document.querySelectorAll(selector)].find(el => !el.disabled && rx.test(el[field].trim()));
  }, {}, pattern.source, pattern.flags, selector, field);
  try { await button.evaluate(el => el.click()); }
  finally { await button.dispose(); }
}

export async function openPicker(page, base) {
  await navigate(page, `${base}/?ui=forge&data=sim`);
  await waitFor(page, () => [...document.querySelectorAll("button,a")].some(el => /new project/i.test(el.textContent)), 120_000);
}

export async function openProject(page, base) {
  await openPicker(page, base);
  await clickText(page, /new project/i);
  await clickText(page, /open\s*→|^open$/i);
  await page.waitForSelector('[data-rf-name="Start recording"]', { timeout: 60_000 });
}
