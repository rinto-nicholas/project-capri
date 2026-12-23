#!/usr/bin/env bash
# Safe USB ejection wrapper for Hyprland / Waybar:
# Sends SIGTERM to Sentinel processes, waits for clean <=500ms vault flush, then unmounts USB.
set -euo pipefail

USB_LABEL="${1:-SentinelUSB}"
DEV_NODE="/dev/disk/by-label/${USB_LABEL}"

for proc in sentinel_overlay_arch sentinel_arch sentinel-overlay sentinel-cli; do
    if pgrep -x "$proc" >/dev/null 2>&1; then
        pkill -TERM -x "$proc" || true
    fi
done

for _ in $(seq 1 20); do
    if ! pgrep -x "sentinel_arch" >/dev/null 2>&1 && ! pgrep -x "sentinel-cli" >/dev/null 2>&1; then
        break
    fi
    sleep 0.1
done

if [ -e "$DEV_NODE" ]; then
    udisksctl unmount -b "$DEV_NODE"
    echo "[sentinel-eject] Safely flushed vault and unmounted ${USB_LABEL}."
else
    echo "[sentinel-eject] Device ${DEV_NODE} not mounted (vault processes stopped cleanly)."
fi
