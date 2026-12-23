#!/usr/bin/env bash
# Compiles release binaries on Arch Linux and assembles /SentinelUSB/ portable layout.
set -euo pipefail

USB_ROOT="${1:-./SentinelUSB}"

cargo build --release -p sentinel-cli -p sentinel-overlay

mkdir -p "${USB_ROOT}/models" "${USB_ROOT}/usb_vault" "${USB_ROOT}/avatar/capri"

cp ./target/release/sentinel-cli "${USB_ROOT}/sentinel_arch"
cp ./target/release/sentinel-overlay "${USB_ROOT}/sentinel_overlay_arch"
chmod +x "${USB_ROOT}/sentinel_arch" "${USB_ROOT}/sentinel_overlay_arch"

echo "[sentinel-package] Assembled portable Arch Linux USB layout at: ${USB_ROOT}"
echo "  - sentinel_arch"
echo "  - sentinel_overlay_arch"
echo "  - models/        (place qwen2.5-3b-instruct-q4_k_m.gguf / ggml-base.en.bin here)"
echo "  - avatar/capri/  (optional: place capri.model3.json + Live2D textures/vendor JS)"
echo "  - usb_vault/     (stores vault_sync.bin.zst + portable WebView cache)"
