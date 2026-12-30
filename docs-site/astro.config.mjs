// @ts-check
import { fileURLToPath } from 'node:url';
import { defineConfig } from 'astro/config';
import sitemap from '@astrojs/sitemap';
import starlight from '@astrojs/starlight';
import { ion } from 'starlight-ion-theme';
import rehypeRelativeMarkdownLinks from 'astro-rehype-relative-markdown-links';

const LEGACY_REDIRECT_SUFFIXES = [
  '/getting-started/setup-planner/',
  '/guides/hardware-routes/',
  '/guides/physical-remotes/',
];

// Both `base` and `site` are env-driven so the same source tree builds for
// local dev (root, no env) and subpath deployments (`/docs/`).
// Set SITE_URL=https://retakeforge.com for production builds.
// PUBLIC_REPO defaults to enabled in the public repository (set PUBLIC_REPO=0 to hide GitHub links).
const RAW_SITE_BASE = process.env.SITE_BASE || '/';
const SITE_BASE = RAW_SITE_BASE.endsWith('/') ? RAW_SITE_BASE : `${RAW_SITE_BASE}/`;
const SITE_URL = process.env.SITE_URL || 'http://localhost:4321';
const PUBLIC_REPO = process.env.PUBLIC_REPO !== '0';
const INCLUDE_INTERNAL_DOCS = process.env.INCLUDE_INTERNAL_DOCS === '1';

const sidebar = [
  {
    label: 'RetakeForge Replay',
    items: [
      { label: 'Overview', slug: 'replay' },
      { label: 'Setup Planner', slug: 'replay/setup' },
      { label: 'What can I reuse?', slug: 'replay/reuse' },
      { label: 'Hardware Routes', slug: 'replay/hardware' },
      { label: 'Physical Remotes', slug: 'replay/remotes' },
    ],
  },
  {
    label: 'Getting Started',
    items: [
      { label: 'Alpha & Pilot Testing', slug: 'early-access' },
      { label: 'Installation', slug: 'getting-started/installation' },
      { label: 'OBS Setup', slug: 'getting-started/obs-setup' },
      { label: 'First Recording', slug: 'getting-started/first-recording' },
    ],
  },
  { label: 'Roadmap', slug: 'roadmap' },
  {
    label: 'User Guide',
    items: [
      { label: 'Common Workflows', slug: 'guides/workflows-overview' },
      { label: 'Segments & Takes', slug: 'guides/segments-and-takes' },
      { label: 'Keyboard Shortcuts', slug: 'guides/keyboard-shortcuts' },
      { label: 'Export Workflow', slug: 'guides/export-workflow' },
      { label: 'The Forge Layout', slug: 'guides/the-forge-layout' },
      { label: 'Phone Streaming', slug: 'guides/phone-streaming' },
    ],
  },
  {
    label: 'Architecture',
    items: [
      { label: 'Overview', slug: 'architecture/overview' },
      { label: 'GOP Buffer', slug: 'architecture/gop-buffer' },
      { label: 'Module System', slug: 'architecture/module-system' },
      { label: 'Export Modes', slug: 'architecture/export-modes' },
      { label: 'Video Rendering', slug: 'architecture/video-rendering' },
      { label: 'Maintenance Surface', slug: 'development/maintenance-surface' },
    ],
  },
  {
    label: 'Reference',
    items: [
      { label: 'CLI Commands', slug: 'reference/cli' },
      { label: 'Hotkeys', slug: 'reference/hotkeys' },
      { label: 'OBS Settings', slug: 'reference/obs-settings' },
      { label: 'Terminology', slug: 'reference/terminology' },
      { label: 'Docs Architecture', slug: 'meta/docs-architecture' },
    ],
  },
];

if (INCLUDE_INTERNAL_DOCS) {
  sidebar.push({
    label: 'Development',
    items: [
      { label: 'Developer Setup', slug: 'development/setup' },
      { label: 'Testing', slug: 'development/testing' },
      { label: 'DX Scripts', slug: 'development/scripts' },
      { label: 'Contributing', slug: 'meta/contributing' },
    ],
  });
}

export default defineConfig({
  base: SITE_BASE,
  site: SITE_URL,
  markdown: {
    rehypePlugins: [[rehypeRelativeMarkdownLinks, {
      collectionBase: false, base: SITE_BASE, trailingSlash: 'always',
    }]],
  },
  vite: {
    resolve: {
      alias: {
        '@astrojs/internal-helpers/remote': fileURLToPath(import.meta.resolve('@astrojs/internal-helpers/remote')),
      },
    },
    preview: {
      allowedHosts: 'all',
    },
    server: {
      allowedHosts: 'all',
    },
  },
  integrations: [
    starlight({
      title: 'RetakeForge',
      tagline: 'An open-source DVR platform where you edit as you record and curate as you capture.',
      ...(PUBLIC_REPO
        ? {
            social: [
              { icon: 'github', label: 'GitHub', href: 'https://github.com/cybersader/retakeforge' },
            ],
            editLink: {
              baseUrl: 'https://github.com/cybersader/retakeforge/edit/main/docs-site/',
            },
          }
        : {}),
      plugins: [ion()],
      customCss: [
        './src/styles/custom.css',
        './src/styles/homepage.css',
        './src/styles/roadmap.css',
      ],
      sidebar,
    }),
    sitemap({
      filter: (page) => !LEGACY_REDIRECT_SUFFIXES.some((suffix) => page.endsWith(suffix)),
    }),
  ],
});
