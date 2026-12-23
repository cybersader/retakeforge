@echo off
REM ===================================================================
REM  e2e-forge-video.bat  -  objective video-propagation check
REM
REM  Builds the E2E binary with the NEW (forge) UI on the live backend,
REM  then runs the viewport color-propagation test: it drives an OBS
REM  color_source_v3 to red/green/blue/yellow and asserts the canvas
REM  center pixel matches at each timed checkpoint. This is how we verify
REM  OBS -> RTMP -> ring buffer -> fMP4 -> MSE canvas actually propagates
REM  with live timing on a desktop session.
REM
REM  PREREQS:
REM    - OBS open, WebSocket server ON (Tools -> WebSocket Server Settings,
REM      port 4455). If you set a password, set OBS_WS_PASSWORD here.
REM    - A scene selected in OBS (the test adds its own color source).
REM    - tauri-driver + Edge WebDriver installed (see CLAUDE.md).
REM
REM  OUTPUT: e2e/screenshots/stress-checkpoints.json (PASS/FAIL + pixels +
REM          timing) and stress-*.png frames.
REM ===================================================================
cd /d "%~dp0"
set "VITE_UI=forge"
set "VITE_DATA=live"
REM set "OBS_WS_PASSWORD=your-password-here"

echo(
echo  [1/3] Building frontend (forge UI, live backend)...
call bun run build || goto :err

echo(
echo  [2/3] Building Tauri E2E binary (custom-protocol, embeds the UI)...
cd src-tauri
cargo build --features custom-protocol || goto :err
cd /d "%~dp0"

echo(
echo  [3/3] Running the viewport color-propagation test...
echo        (make sure OBS WebSocket is ON, port 4455)
call bun run e2e -- --spec e2e/specs/viewport-stress.ts

echo(
echo  Done. Results: e2e\screenshots\stress-checkpoints.json
goto :eof

:err
echo(
echo  BUILD FAILED - see the error above.
exit /b 1
