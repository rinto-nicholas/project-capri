<#
.SYNOPSIS
Registers a Windows Scheduled Task (Event ID 20001) to auto-resume Sentinel Core
from the portable USB drive matching -SerialNumber without host installation.
#>
param(
    [Parameter(Mandatory = $true)]
    [string]$SerialNumber,

    [string]$TaskName = "SentinelCoreUSBAutoResume",

    [switch]$LaunchNow,

    [switch]$StartOverlay
)

$ErrorActionPreference = "Stop"

$LaunchHelper = @'
param([string]$SerialNumber, [switch]$StartOverlay)
$disk = Get-Disk | Where-Object { $_.SerialNumber -eq $SerialNumber } | Select-Object -First 1
if (-not $disk) { exit 0 }
$part = Get-Partition -DiskNumber $disk.Number | Where-Object { $_.DriveLetter } | Select-Object -First 1
if (-not $part) { exit 0 }
$usbRoot = "$($part.DriveLetter):\SentinelUSB"
$launcher = Join-Path $usbRoot "launch_sentinel.ps1"
if (Test-Path $launcher) {
    $launchArgs = @("-NoProfile", "-WindowStyle", "Hidden", "-ExecutionPolicy", "Bypass", "-File", $launcher, "-UsbRoot", $usbRoot)
    Start-Process -FilePath "powershell.exe" -ArgumentList $launchArgs -WorkingDirectory $usbRoot -WindowStyle Hidden
    exit 0
}
$cli = Join-Path $usbRoot "sentinel_win.exe"
if (Test-Path $cli) {
    Start-Process -FilePath $cli -ArgumentList "--resume", "--ipc-port", "47821" -WorkingDirectory $usbRoot -WindowStyle Hidden
}
if ($StartOverlay) {
    $overlay = Join-Path $usbRoot "sentinel_overlay_win.exe"
    if (Test-Path $overlay) {
        Start-Sleep -Milliseconds 500
        Start-Process -FilePath $overlay -ArgumentList "--ipc-port", "47821" -WorkingDirectory $usbRoot -WindowStyle Hidden
    }
}
'@

if ($LaunchNow) {
    $sb = [scriptblock]::Create($LaunchHelper)
    & $sb -SerialNumber $SerialNumber -StartOverlay:$StartOverlay
    exit 0
}

$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$templateXml = Join-Path $scriptDir "SentinelUSBTask.xml"
if (-not (Test-Path $templateXml)) {
    throw "Missing template: $templateXml"
}

$launcherPath = $PSCommandPath
$rawXml = Get-Content -Path $templateXml -Raw
$renderedXml = $rawXml.Replace("{{SERIAL_NUMBER}}", $SerialNumber).Replace("{{LAUNCHER_PATH}}", $launcherPath)

Register-ScheduledTask -TaskName $TaskName -Xml $renderedXml -Force | Out-Null
Write-Host "[sentinel-deploy] Registered Scheduled Task '$TaskName' for USB serial '$SerialNumber'."
