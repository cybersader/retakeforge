@echo off
REM Click-to-launch docs dev mode (Windows).
REM Double-click this file from the repo root to spin up the Astro Starlight
REM dev server with hot reload at http://localhost:4321/. Close the terminal
REM to stop. First run takes longer (Bun installs deps).
cd /d "%~dp0\docs-site"
bun install
bun run dev
pause
