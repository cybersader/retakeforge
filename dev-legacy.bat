@echo off
REM ===================================================================
REM  RetakeForge development launchers:
REM    dev.bat         -> Default RetakeForge desktop app (Forge UI, live backend)
REM    dev-legacy.bat  -> Legacy UI launcher (this file)
REM    dev-docs.bat    -> Documentation website (Astro Starlight)
REM ===================================================================
echo(
echo  ================================================================
echo   RetakeForge - Legacy Development Launcher
echo   Starts the desktop app via bun start. Use dev.bat for the default Forge UI.
echo  ================================================================
echo(
cd /d "%~dp0"
REM Free RTMP port 1935 from any stale RetakeForge instance before launching.
REM /T kills the whole tree (incl. WebView2 children); plain /F orphans children that can keep
REM the port bound after the parent dies.
taskkill /F /T /IM retakeforge.exe >nul 2>&1
REM Frontend HMR remains active. Restart this command after Rust or Tauri config changes.
bun start
pause
