<#
.SYNOPSIS
Compiles release binaries for Windows and assembles the portable /SentinelUSB/ layout.
#>
param(
    [string]$UsbRoot = ".\SentinelUSB"
)

$ErrorActionPreference = "Stop"

cargo build --release -p sentinel-cli -p sentinel-overlay

$dirs = @(
    $UsbRoot,
    (Join-Path $UsbRoot "models"),
    (Join-Path $UsbRoot "usb_vault"),
    (Join-Path $UsbRoot "avatar\capri")
)
foreach ($d in $dirs) {
    New-Item -ItemType Directory -Force -Path $d | Out-Null
}

Copy-Item ".\target\release\sentinel-cli.exe" (Join-Path $UsbRoot "sentinel_win.exe") -Force
Copy-Item ".\target\release\sentinel-overlay.exe" (Join-Path $UsbRoot "sentinel_overlay_win.exe") -Force
Copy-Item ".\deploy\windows\launch_sentinel.ps1" (Join-Path $UsbRoot "launch_sentinel.ps1") -Force

Write-Host "[sentinel-package] Assembled portable Windows USB layout at: $UsbRoot"
Write-Host "  - sentinel_win.exe"
Write-Host "  - sentinel_overlay_win.exe"
Write-Host "  - launch_sentinel.ps1"
Write-Host "  - models\        (place qwen2.5-3b-instruct-q4_k_m.gguf / ggml-base.en.bin here)"
Write-Host "  - avatar\capri\  (optional: place capri.model3.json + Live2D textures/vendor JS)"
Write-Host "  - usb_vault\     (stores vault_sync.bin.zst + portable WebView cache)"
