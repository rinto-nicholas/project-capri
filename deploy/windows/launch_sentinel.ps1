<#
.SYNOPSIS
Launches both Sentinel Core (sentinel_win.exe --resume) and the Capri desktop overlay
(sentinel_overlay_win.exe) together from the portable USB directory.
#>
param(
    [string]$UsbRoot = "",
    [int]$IpcPort = 47821,
    [switch]$MemoryOnly,
    [switch]$NoObserver,
    [switch]$NoRoam
)

$ErrorActionPreference = "Stop"

if ([string]::IsNullOrWhiteSpace($UsbRoot)) {
    $UsbRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
}

$cliPath = Join-Path $UsbRoot "sentinel_win.exe"
$overlayPath = Join-Path $UsbRoot "sentinel_overlay_win.exe"

if (-not (Test-Path $cliPath)) {
    throw "sentinel_win.exe not found in $UsbRoot"
}

$cliArgs = @("--resume", "--ipc-port", "$IpcPort")
if ($MemoryOnly) {
    $cliArgs += "--memory-only"
}
if ($NoObserver) {
    $cliArgs += "--no-observer"
}

Start-Process -FilePath $cliPath -ArgumentList $cliArgs -WorkingDirectory $UsbRoot -WindowStyle Hidden

# Give sentinel-cli a brief head start to bind 127.0.0.1:<IpcPort>
Start-Sleep -Milliseconds 600

if (Test-Path $overlayPath) {
    $overlayArgs = @("--ipc-port", "$IpcPort")
    if ($NoRoam) {
        $overlayArgs += "--no-roam"
    }
    Start-Process -FilePath $overlayPath -ArgumentList $overlayArgs -WorkingDirectory $UsbRoot -WindowStyle Hidden
} else {
    Write-Warning "sentinel_overlay_win.exe not found in $UsbRoot (started sentinel_win.exe only)."
}
