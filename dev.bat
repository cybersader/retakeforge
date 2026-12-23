@echo off
REM ===================================================================
REM  RetakeForge development launchers:
REM    dev.bat         -> Default RetakeForge desktop app (Forge UI, live backend)
REM    dev-legacy.bat  -> Legacy UI prototype launcher
REM    dev-docs.bat    -> Documentation website (Astro Starlight)
REM ===================================================================
echo(
echo  ================================================================
echo   RetakeForge (Forge UI, live backend)
echo   Modes: Capture-Edit / Cull / Review / Export-Prep (Ctrl+1 to Ctrl+4)
echo.
echo   Stream OBS to rtmp://localhost:1935/live for Creator Mode capture.
echo  ================================================================
echo(
cd /d "%~dp0"
REM Kill any stale RetakeForge instance still holding RTMP port 1935 so a fresh window can bind cleanly.
REM /T kills the whole process TREE: a plain /F kills only the parent and ORPHANS its WebView2
REM children, and an orphaned child can keep port 1935 bound after the parent is gone. /T avoids
REM that. Harmless if none are running. (The in-app single-instance guard covers double-clicks.)
taskkill /F /T /IM retakeforge.exe >nul 2>&1
set "VITE_UI=forge"
set "VITE_DATA=live"
REM Frontend HMR remains active. Restart this command after Rust or Tauri config changes.
bun start
pause
