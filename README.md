# Project Capri (`sentinel-core`)

> **Status:** Active Development — v0.1 Prototype  
> A lightweight, portable, offline-first AI desktop companion designed to run directly from a USB drive with zero host-disk temporary caches.

![Rust](https://img.shields.io/badge/Rust-Workspace-000000?logo=rust&logoColor=white)
![Platform](https://img.shields.io/badge/Platform-Windows%2011%20%7C%20Arch%20Linux-10F560?labelColor=0B0A10)
![Inference](https://img.shields.io/badge/LLM-Local%20GGUF%20(llama.cpp)-FF165D?labelColor=0B0A10)
![License](https://img.shields.io/badge/License-MIT-9B1FE8?labelColor=0B0A10)

## Overview

**Capri** is a cyber-themed desktop companion and local system utility built in **Rust**. Unlike cloud-dependent assistants or heavy Electron/Live2D overlays, Capri boots directly from a portable USB drive (`SentinalUSB`), keeps runtime state in volatile host RAM, and pairs a low-overhead **6-pose PNG sprite engine** with a deterministic **Tier-1 Fast Intent Router** and a local LLM fallback.

### Key Highlights
- **Portable USB-First Architecture:** Runs from a single USB directory with no writes to host `%TEMP%` or `/tmp`. Auto-launches on USB insertion via Windows Task Scheduler (and `udev`/`systemd` scripts for Arch Linux).
- **Tier-1 Fast Intent Router (<10 ms):** Intercepts instant commands (`audit apps`, `list tasks`, `habits`, overlay movement) before invoking the local LLM, eliminating unnecessary inference latency.
- **Local Security & Habit Triage:** Scans active processes via native OS APIs (e.g., auditing unsigned/unverified binaries) and tracks schedules and habits in an embedded SQLite/Protobuf vault.
- **Zero-GPU-Overhead Sprite Engine:** Uses a 6-pose transparent PNG state machine (`idle`, `roaming`, `listening`, `thinking`, `speaking`, `alert`) rendered inside a custom `winit` + `wry` overlay with CSS crossfades and micro-glitch transitions.
- **Loopback IPC Architecture:** `sentinel-cli` (brain) and `sentinel-overlay` (UI) communicate strictly in memory over newline-delimited JSON on `127.0.0.1:47821`.

## Architecture

```text
SentinalUSB/
├── sentinel_win.exe            # Brain: Tier-1 router, LLM engine, security auditor, IPC server
├── sentinel_overlay_win.exe    # UI: Frameless transparent winit + wry overlay
├── avatar/capri/               # 6-pose transparent PNG sprites
├── models/                     # Local GGUF & Whisper weights (gitignored)
└── usb_vault/                  # Local memory & cache (gitignored)
