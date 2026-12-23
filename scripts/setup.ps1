# RetakeForge - Windows Setup Script
# Run with: .\scripts\setup.ps1

$ErrorActionPreference = "Stop"

Write-Host "`n=== RetakeForge Setup ===" -ForegroundColor Cyan
Write-Host ""

# Check for Rust
$rustInstalled = Get-Command rustc -ErrorAction SilentlyContinue
if ($rustInstalled) {
    $rustVersion = rustc --version
    Write-Host "[OK] Rust installed: $rustVersion" -ForegroundColor Green
} else {
    Write-Host "[!!] Rust not found" -ForegroundColor Red
    Write-Host ""
    Write-Host "Installing Rust via winget..." -ForegroundColor Yellow

    $wingetInstalled = Get-Command winget -ErrorAction SilentlyContinue
    if ($wingetInstalled) {
        Write-Host "Running: winget install Rustlang.Rustup" -ForegroundColor Gray
        winget install Rustlang.Rustup --silent --accept-package-agreements --accept-source-agreements

        Write-Host ""
        Write-Host "Rust installed! Please restart your terminal and run this script again." -ForegroundColor Yellow
        Write-Host ""
        exit 0
    } else {
        Write-Host "winget not available. Please install Rust manually:" -ForegroundColor Yellow
        Write-Host "  -> https://rustup.rs/" -ForegroundColor Cyan
        Write-Host ""
        exit 1
    }
}

# Check for Node.js
$nodeInstalled = Get-Command node -ErrorAction SilentlyContinue
if ($nodeInstalled) {
    $nodeVersion = node --version
    Write-Host "[OK] Node.js installed: $nodeVersion" -ForegroundColor Green
} else {
    Write-Host "[!!] Node.js not found" -ForegroundColor Red
    Write-Host ""
    Write-Host "Installing Node.js via winget..." -ForegroundColor Yellow

    $wingetInstalled = Get-Command winget -ErrorAction SilentlyContinue
    if ($wingetInstalled) {
        winget install OpenJS.NodeJS.LTS --silent --accept-package-agreements --accept-source-agreements

        Write-Host ""
        Write-Host "Node.js installed! Please restart your terminal and run this script again." -ForegroundColor Yellow
        Write-Host ""
        exit 0
    } else {
        Write-Host "winget not available. Please install Node.js manually:" -ForegroundColor Yellow
        Write-Host "  -> https://nodejs.org/" -ForegroundColor Cyan
        Write-Host ""
        exit 1
    }
}

# Check for bun or npm
$bunInstalled = Get-Command bun -ErrorAction SilentlyContinue
$npmInstalled = Get-Command npm -ErrorAction SilentlyContinue

if ($bunInstalled) {
    $bunVersion = bun --version
    Write-Host "[OK] bun installed: $bunVersion" -ForegroundColor Green
    $pkgManager = "bun"
} elseif ($npmInstalled) {
    $npmVersion = npm --version
    Write-Host "[OK] npm installed: $npmVersion (bun recommended for speed: https://bun.sh/)" -ForegroundColor Yellow
    $pkgManager = "npm"
} else {
    Write-Host "[!!] Neither bun nor npm found. Install bun (https://bun.sh/) or Node.js (https://nodejs.org/)" -ForegroundColor Red
    exit 1
}

Write-Host ""
Write-Host "All prerequisites installed!" -ForegroundColor Green
Write-Host ""

# Create placeholder icons if they don't exist
$iconFile = "src-tauri/icons/icon.ico"
if (!(Test-Path $iconFile)) {
    Write-Host "Creating placeholder icons..." -ForegroundColor Cyan
    & "$PSScriptRoot/create-placeholder-icons.ps1"
}

# Install dependencies
Write-Host "Installing dependencies with $pkgManager..." -ForegroundColor Cyan
& $pkgManager install

if ($LASTEXITCODE -eq 0) {
    Write-Host ""
    Write-Host "=== Setup Complete ===" -ForegroundColor Green
    Write-Host ""
    Write-Host "To run the app:" -ForegroundColor Cyan
    Write-Host "  bun start" -ForegroundColor White
    Write-Host ""
    Write-Host "First run will take 3-5 minutes (compiling Rust)." -ForegroundColor Gray
    Write-Host ""
} else {
    Write-Host "$pkgManager install failed" -ForegroundColor Red
    exit 1
}
