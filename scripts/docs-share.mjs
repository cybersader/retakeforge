#!/usr/bin/env node
/**
 * Docs preview and sharing script (requires Bun).
 * Interactive menu for previewing and sharing the docs site.
 *
 *   bun run docs                   - interactive menu
 *   bun run docs:share:cloudflare  - share via cloudflare tunnel
 */

import { execSync, spawn } from 'child_process';
import { existsSync } from 'fs';
import { resolve, join } from 'path';
import { createInterface } from 'readline';

const PORT = 4321;
const docsDir = resolve('docs-site');
let mode = process.argv[2] || 'interactive';

function log(msg) { console.log(`  ${msg}`); }
function sleep(ms) { return new Promise(r => setTimeout(r, ms)); }

function run(cmd, opts = {}) {
  try { return execSync(cmd, { stdio: 'pipe', timeout: 30000, ...opts }).toString().trim(); }
  catch { return ''; }
}

function hasCmd(name) { return !!run(`${process.platform === 'win32' ? 'where' : 'which'} ${name}`); }

async function prompt() {
  const rl = createInterface({ input: process.stdin, output: process.stdout });
  const ts = hasCmd('tailscale') || hasCmd('tailscale.exe');
  console.log('\n━━━ RetakeForge Docs ━━━\n');
  console.log('  1) Preview locally          http://localhost:4321');
  console.log('  2) Dev server (hot reload)');
  console.log(`  3) Share via Tailscale      ${ts ? 'tailnet only' : '(not installed)'}`);
  console.log('  4) Share via Cloudflare     public URL');
  console.log('  5) Build only\n');
  return new Promise(res => {
    rl.question('  Choose [1-5]: ', a => {
      rl.close();
      res({ '1': 'local', '2': 'dev', '3': 'tailscale', '4': 'cloudflare', '5': 'build' }[a.trim()] || 'local');
    });
  });
}

async function main() {
  if (!existsSync(docsDir)) { console.error('  docs-site/ not found. Run from project root.'); process.exit(1); }
  if (!hasCmd('bun') && !hasCmd('bun.exe')) { console.error('  bun not found. Install: https://bun.sh'); process.exit(1); }
  if (!existsSync(join(docsDir, 'node_modules'))) {
    log('Installing dependencies...'); execSync('bun install', { cwd: docsDir, stdio: 'inherit' });
  }

  if (mode === 'interactive') mode = await prompt();
  console.log(`\n  Mode: ${mode}\n`);

  // Dev server (no build needed)
  if (mode === 'dev') {
    const c = spawn('bun', ['x', 'astro', 'dev', '--host', '0.0.0.0', '--port', String(PORT)], { cwd: docsDir, stdio: 'inherit' });
    process.on('SIGINT', () => { c.kill(); process.exit(0); });
    c.on('close', () => process.exit(0));
    return;
  }

  // Build
  log('Building...');
  execSync('bun x astro build', { cwd: docsDir, stdio: 'inherit' });
  if (mode === 'build') { log('Done. Output: docs-site/dist/'); process.exit(0); }

  // Preview
  log('Starting preview...');
  const astro = spawn('bun', ['x', 'astro', 'preview', '--host', '0.0.0.0', '--port', String(PORT)], { cwd: docsDir, stdio: 'pipe' });
  astro.stdout.on('data', d => { const l = d.toString().trim(); if (l) log(l); });
  astro.stderr.on('data', d => { const l = d.toString().trim(); if (l && !l.includes('DEP0')) log(l); });
  astro.on('error', e => { log(`Failed: ${e.message}`); process.exit(1); });
  await sleep(3000);

  // Tailscale
  if (mode === 'tailscale') {
    const ts = hasCmd('tailscale') ? 'tailscale' : hasCmd('tailscale.exe') ? 'tailscale.exe' : null;
    if (!ts) { log('Tailscale not found. Showing local URL only.'); }
    else {
      run(`${ts} serve off`);
      spawn(ts, ['serve', String(PORT)], { stdio: 'ignore' });
      await sleep(2000);
      const url = run(`${ts} serve status`).match(/(https:\/\/[^\s]+)/)?.[1];
      const ip = run(`${ts} ip -4`);
      console.log('\n  ✅ Docs site is live!\n');
      if (url) log(`🔗 ${url}`);
      if (ip) log(`Direct: http://${ip}:${PORT} (tailnet only)`);
      if (!url && !ip) log(`🔗 http://localhost:${PORT}`);
    }
  } else if (mode === 'cloudflare') {
    log('Starting Cloudflare Tunnel...');
    spawn('bun', ['x', 'cloudflared', 'tunnel', '--url', `http://localhost:${PORT}`], { stdio: 'inherit' });
  } else {
    console.log('\n  ✅ Docs site is live!\n');
    log(`🔗 http://localhost:${PORT}`);
  }

  console.log('\n  Press Ctrl+C to stop.\n');
  process.on('SIGINT', () => {
    astro.kill();
    if (mode === 'tailscale') run(`${hasCmd('tailscale') ? 'tailscale' : 'tailscale.exe'} serve off`);
    process.exit(0);
  });
  await new Promise(() => {});
}

main().catch(e => { console.error(`  Error: ${e.message}`); process.exit(1); });
