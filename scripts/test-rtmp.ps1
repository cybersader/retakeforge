# Test RTMP connection and capture logs
# Run with: .\scripts\test-rtmp.ps1

Write-Host "`n=== RetakeForge - RTMP Test ===" -ForegroundColor Cyan
Write-Host ""

# Create logs directory
$logDir = "logs"
if (!(Test-Path $logDir)) {
    New-Item -ItemType Directory -Path $logDir | Out-Null
}

$timestamp = Get-Date -Format "yyyy-MM-dd_HH-mm-ss"
$logFile = "$logDir\test-$timestamp.log"

Write-Host "Log file: $logFile" -ForegroundColor Gray
Write-Host ""

# Check if port 1935 is already in use
$portCheck = Get-NetTCPConnection -LocalPort 1935 -ErrorAction SilentlyContinue
if ($portCheck) {
    Write-Host "[!!] Port 1935 is already in use!" -ForegroundColor Red
    Write-Host "     Another instance might be running." -ForegroundColor Yellow
    Write-Host ""
}

Write-Host "Starting app with verbose logging..." -ForegroundColor Cyan
Write-Host "Press Ctrl+C to stop`n" -ForegroundColor Gray

# Set Rust log level for more output
$env:RUST_LOG = "debug,retakeforge=trace"

# Run and tee to log file
try {
    npm start 2>&1 | Tee-Object -FilePath $logFile
} finally {
    Write-Host "`n`nLogs saved to: $logFile" -ForegroundColor Green
}
