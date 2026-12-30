import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const distDir = path.join(root, 'dist');
const rawBase = process.env.SITE_BASE || '/';
const siteBase = rawBase.endsWith('/') ? rawBase : `${rawBase}/`;
const publicRepo = process.env.PUBLIC_REPO !== '0';
const includeInternal = process.env.INCLUDE_INTERNAL_DOCS === '1';

const requiredRoutes = [
  'index.html',
  'replay/index.html',
  'replay/setup/index.html',
  'replay/reuse/index.html',
  'replay/hardware/index.html',
  'replay/remotes/index.html',
  'early-access/index.html',
  'getting-started/setup-planner/index.html',
  'guides/hardware-routes/index.html',
  'guides/physical-remotes/index.html',
];

const forbiddenPublicPrefixes = [
  'development/scripts/',
  'development/setup/',
  'development/testing/',
  'meta/contributing/',
];

function walk(dir, rel = '') {
  const out = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const nextRel = rel ? `${rel}/${entry.name}` : entry.name;
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) out.push(...walk(full, nextRel));
    else if (entry.isFile()) out.push({ rel: nextRel, full });
  }
  return out;
}

function stripNonProse(html) {
  return html
    .replace(/<script\b[^>]*>[\s\S]*?<\/script>/gi, ' ')
    .replace(/<style\b[^>]*>[\s\S]*?<\/style>/gi, ' ')
    .replace(/<pre\b[^>]*>[\s\S]*?<\/pre>/gi, ' ')
    .replace(/<code\b[^>]*>[\s\S]*?<\/code>/gi, ' ')
    .replace(/<[^>]+>/g, ' ');
}

function resolveDistTarget(href) {
  const clean = href.split('#')[0].split('?')[0];
  if (!clean) return true;
  if (!clean.startsWith(siteBase)) return false;
  const rel = clean.slice(siteBase.length).replace(/^\/+/, '');
  if (!rel) return fs.existsSync(path.join(distDir, 'index.html'));
  const direct = path.join(distDir, rel);
  if (fs.existsSync(direct) && fs.statSync(direct).isFile()) return true;
  const asIndex = path.join(distDir, rel.replace(/\/+$/, ''), 'index.html');
  return fs.existsSync(asIndex);
}

if (!fs.existsSync(distDir)) {
  console.error(`public-gate: missing build output at ${distDir}`);
  process.exit(1);
}

const files = walk(distDir);
const htmlFiles = files.filter(f => f.rel.endsWith('.html'));
const failures = [];

for (const req of requiredRoutes) {
  if (!fs.existsSync(path.join(distDir, req))) {
    failures.push(`Missing required route: ${req}`);
  }
}

if (!includeInternal) {
  for (const file of files) {
    for (const prefix of forbiddenPublicPrefixes) {
      if (file.rel.startsWith(prefix)) {
        failures.push(`Excluded internal route leaked into dist/: ${file.rel}`);
      }
    }
  }
}

let checkedLinks = 0;

for (const { rel, full } of htmlFiles) {
  const html = fs.readFileSync(full, 'utf8');
  const isInternalRoute = forbiddenPublicPrefixes.some(prefix => rel.startsWith(prefix));

  if (!publicRepo && !isInternalRoute && /github\.com\/cybersader\/retakeforge/i.test(html)) {
    failures.push(`GitHub repo URL found while PUBLIC_REPO=0: ${rel}`);
  }

  if (!isInternalRoute && (/\/home\/[a-z0-9._-]+\//i.test(html) || /\b[a-z0-9-]+\.ts\.net\b/i.test(html))) {
    failures.push(`Local home path or tailnet hostname leaked: ${rel}`);
  }

  if (!isInternalRoute) {
    const prose = stripNonProse(html);
    const wikiMatch = prose.match(/\[\[[^\]\n]{2,120}\]\]/);
    if (wikiMatch) {
      failures.push(`Unresolved Obsidian wikilink in prose (${wikiMatch[0]}): ${rel}`);
    }
  }

  for (const m of html.matchAll(/\bhref="([^"]+)"/g)) {
    const href = m[1];
    if (
      href.startsWith('http://') ||
      href.startsWith('https://') ||
      href.startsWith('mailto:') ||
      href.startsWith('tel:') ||
      href.startsWith('#') ||
      href.startsWith('javascript:')
    ) {
      continue;
    }
    if (/\.mdx?(?:$|[#?])/i.test(href)) {
      failures.push(`Unrewritten markdown href (${href}): ${rel}`);
      continue;
    }
    if (href.startsWith('/')) {
      checkedLinks += 1;
      if (!resolveDistTarget(href)) {
        failures.push(`Broken internal href (${href}) for SITE_BASE=${siteBase}: ${rel}`);
      }
    }
  }
}

if (failures.length > 0) {
  console.error(`public-gate FAILED (${failures.length} issue(s)):`);
  for (const item of failures) console.error(`  - ${item}`);
  process.exit(1);
}

console.log(
  `public-gate PASSED: ${htmlFiles.length} HTML pages, ${checkedLinks} internal links verified (SITE_BASE=${siteBase}, PUBLIC_REPO=${publicRepo ? '1' : '0'}, INCLUDE_INTERNAL_DOCS=${includeInternal ? '1' : '0'})`,
);
