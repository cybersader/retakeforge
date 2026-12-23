# Tail the latest log file in real-time
# Run with: .\scripts\tail-logs.ps1

# Logs are written to project root logs/ folder
$logDir = Join-Path $PSScriptRoot "..\logs"

Write-Host ""
Write-Host "=== RETAKEFORGE LOG VIEWER ===" -ForegroundColor Cyan
Write-Host ""

# Check if logs directory exists
if (!(Test-Path $logDir)) {
    Write-Host "Logs directory doesn't exist yet." -ForegroundColor Yellow
    Write-Host ""
    Write-Host "Start the app first in another terminal:" -ForegroundColor White
    Write-Host "  npm start" -ForegroundColor Green
    Write-Host ""
    Write-Host "Waiting for app to start..." -ForegroundColor Gray

    # Create the directory so we're ready
    New-Item -ItemType Directory -Path $logDir -Force | Out-Null

    while (!(Get-ChildItem "$logDir\retakeforge.log*" -ErrorAction SilentlyContinue)) {
        Start-Sleep -Seconds 1
    }
    Write-Host "App started! Tailing logs..." -ForegroundColor Green
}

# Find the most recent log file
$latestLog = Get-ChildItem "$logDir\retakeforge.log*" -ErrorAction SilentlyContinue |
    Sort-Object LastWriteTime -Descending |
    Select-Object -First 1

if ($latestLog) {
    Write-Host "Tailing: $($latestLog.Name)" -ForegroundColor Green
    Write-Host ("=" * 50) -ForegroundColor Gray
    Get-Content $latestLog.FullName -Wait -Tail 50
} else {
    Write-Host "No log files found. Start the app first:" -ForegroundColor Yellow
    Write-Host "  npm start" -ForegroundColor Cyan

    # Wait for log file to appear
    Write-Host "`nWaiting for log file to appear..." -ForegroundColor Gray
    while ($true) {
        $latestLog = Get-ChildItem "$logDir\retakeforge.log*" -ErrorAction SilentlyContinue |
            Sort-Object LastWriteTime -Descending |
            Select-Object -First 1

        if ($latestLog) {
            Write-Host "`nFound: $($latestLog.Name)" -ForegroundColor Green
            Write-Host ("=" * 50) -ForegroundColor Gray
            Get-Content $latestLog.FullName -Wait -Tail 50
            break
        }
        Start-Sleep -Seconds 1
    }
}
