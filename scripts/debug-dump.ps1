# Dump debug info for troubleshooting
# Run with: .\scripts\debug-dump.ps1
# Share the output file when asking for help

$ErrorActionPreference = "SilentlyContinue"

$timestamp = Get-Date -Format "yyyy-MM-dd_HH-mm-ss"
$outputFile = "debug-dump-$timestamp.txt"

function Section($title) {
    "`n" + "=" * 50 + "`n$title`n" + "=" * 50
}

$output = @"
RETAKEFORGE DEBUG DUMP
Generated: $(Get-Date)
$(Section "SYSTEM INFO")
OS: $([System.Environment]::OSVersion.VersionString)
PowerShell: $($PSVersionTable.PSVersion)

$(Section "TOOL VERSIONS")
Node: $(node --version 2>&1)
npm: $(npm --version 2>&1)
Rust: $(rustc --version 2>&1)
Cargo: $(cargo --version 2>&1)

$(Section "NETWORK - PORT 1935")
$(Get-NetTCPConnection -LocalPort 1935 2>&1 | Format-Table -AutoSize | Out-String)

$(Section "NETWORK - PORT 4455 (OBS WebSocket)")
$(Get-NetTCPConnection -LocalPort 4455 2>&1 | Format-Table -AutoSize | Out-String)

$(Section "OBS PROCESSES")
$(Get-Process -Name "*obs*" 2>&1 | Format-Table Name, Id, CPU, WorkingSet -AutoSize | Out-String)

$(Section "CARGO.TOML DEPENDENCIES")
$(Get-Content "src-tauri/Cargo.toml" 2>&1 | Select-String -Pattern "^\w.*=|^\[" | Out-String)

$(Section "RECENT LOG FILES")
$(Get-ChildItem "logs/*.log*" -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending | Select-Object -First 5 | Format-Table Name, LastWriteTime, Length -AutoSize | Out-String)

$(Section "LAST 50 LINES OF MOST RECENT LOG")
$(Get-ChildItem "logs/*.log*" -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending | Select-Object -First 1 | ForEach-Object { Get-Content $_.FullName -Tail 50 } | Out-String)

$(Section "GIT STATUS")
$(git status --short 2>&1)

$(Section "GIT BRANCH")
$(git branch --show-current 2>&1)
"@

$output | Out-File -FilePath $outputFile -Encoding UTF8

Write-Host "Debug dump saved to: $outputFile" -ForegroundColor Green
Write-Host ""
Write-Host "Share this file when reporting issues." -ForegroundColor Cyan

# Also copy to clipboard if possible
try {
    $output | Set-Clipboard
    Write-Host "Also copied to clipboard!" -ForegroundColor Green
} catch {
    # Clipboard not available
}
