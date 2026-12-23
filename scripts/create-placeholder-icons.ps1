# Create placeholder icons for development
# These are minimal valid image files

# Get project root (parent of scripts/)
$projectRoot = Split-Path -Parent $PSScriptRoot
$iconDir = Join-Path $projectRoot "src-tauri\icons"

Write-Host "Creating icons in: $iconDir" -ForegroundColor Gray

# Create icons directory if it doesn't exist
if (!(Test-Path $iconDir)) {
    New-Item -ItemType Directory -Path $iconDir -Force | Out-Null
}

# Minimal 1x1 pixel PNG (base64 encoded)
# This is a valid PNG file - just a single gray pixel
$pngBase64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="
$pngBytes = [Convert]::FromBase64String($pngBase64)

# Create PNG files
$png32 = Join-Path $iconDir "32x32.png"
$png128 = Join-Path $iconDir "128x128.png"
$png128x2 = Join-Path $iconDir "128x128@2x.png"

[System.IO.File]::WriteAllBytes($png32, $pngBytes)
[System.IO.File]::WriteAllBytes($png128, $pngBytes)
[System.IO.File]::WriteAllBytes($png128x2, $pngBytes)

Write-Host "Created placeholder PNG icons" -ForegroundColor Green

# Minimal ICO file (16x16 single pixel)
# This is a valid .ico header + minimal bitmap
$icoBase64 = "AAABAAEAEBAAAAEAIABoBAAAFgAAACgAAAAQAAAAIAAAAAEAIAAAAAAAAAQAABILAAASCwAAAAAAAAAAAAD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A////AP///wD///8A//8AAP//AAD//wAA//8AAP//AAD//wAA//8AAP//AAD//wAA//8AAP//AAD//wAA//8AAP//AAD//wAA//8AAA=="
$icoBytes = [Convert]::FromBase64String($icoBase64)
$icoPath = Join-Path $iconDir "icon.ico"
[System.IO.File]::WriteAllBytes($icoPath, $icoBytes)

Write-Host "Created placeholder ICO icon" -ForegroundColor Green

# Create empty ICNS (macOS) - just needs to exist for Windows build
$icnsHeader = [byte[]](0x69, 0x63, 0x6e, 0x73, 0x00, 0x00, 0x00, 0x08)  # "icns" + size 8
$icnsPath = Join-Path $iconDir "icon.icns"
[System.IO.File]::WriteAllBytes($icnsPath, $icnsHeader)

Write-Host "Created placeholder ICNS icon" -ForegroundColor Green

Write-Host ""
Write-Host "Placeholder icons created in $iconDir" -ForegroundColor Cyan
Write-Host "Replace these with real icons later using: npx tauri icon <source-image.png>" -ForegroundColor Gray
