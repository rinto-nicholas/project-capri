# Sentinel Core — Architecture (Project Capri: Phase 1–3 + Overlay & Fast Router)

Sentinel Core is a cross-platform, zero-installation portable AI workspace targeting **Windows 11 (`x86_64-pc-windows-msvc`)** and **Arch Linux (`x86_64-unknown-linux-gnu`)**. All compiled binaries, Live2D avatar assets (`./avatar/capri/`), and GGUF/Whisper weights (`./models/`) reside on a portable exFAT USB drive (`/SentinelUSB/`), while host-local persistent SQLite state and portable USB sync archives reconcile bidirectionally.

## 1. Workspace & Module Boundaries

```text
sentinel-core/
├── Cargo.toml                         # Cargo workspace (resolver = 2, 7 crates)
├── ARCHITECTURE.md                    # System design, schema, IPC, and build instructions
├── HANDOFF.md                         # Milestone log & next-step resumption state
├── deploy/                            # Dual-OS USB auto-resume & /SentinelUSB/ packaging
│   ├── package_usb.ps1                # Builds release binaries & creates /SentinelUSB/ (Windows)
│   ├── package_usb.sh                 # Builds release binaries & creates /SentinelUSB/ (Arch)
│   ├── windows/
│   │   ├── SentinelUSBTask.xml        # Scheduled Task XML (EventID 20001 + {{SERIAL_NUMBER}})
│   │   └── register_usb_trigger.ps1   # Registers Windows USB auto-resume trigger silently
│   └── arch/
│       ├── 99-sentinel-usb.rules      # udev rule matching ATTRS{serial}=="{{SERIAL}}"
│       ├── sentinel-usb@.service      # systemd user service launching sentinel_arch + overlay
│       └── eject-sentinel.sh          # Sends SIGTERM, waits for <=500ms flush, runs udisksctl
└── crates/
    ├── sentinel-proto/                # Protobuf v2 schema + build.rs (prost + pure-Rust protox)
    ├── sentinel-memory/               # Cross-OS paths, SQLite + sqlite-vec, Zstd/Prost v2 sync
    ├── sentinel-observer/             # Passive 30s foreground/idle sampler & EMA habit learner
    ├── sentinel-security/             # Dual-tier provenance (WinVerifyTrust/pacman) + PE/ELF triage
    ├── sentinel-voice/                # In-RAM audio ring buffer, VAD, Whisper STT & stdin OS TTS
    ├── sentinel-overlay/              # Transparent Live2D + Cyberpunk desktop overlay (winit + wry)
    │   └── src/
    │       ├── roaming.rs             # 3-anchor (Left/Top/Right) 60s roam & 2.5s easing + popover layout
    │       ├── hit_test.rs            # Dynamic click-through cursor tracking (WS_EX_TRANSPARENT)
    │       ├── ipc_client.rs          # Loopback NDJSON client & subscriber (127.0.0.1:47821)
    │       ├── ui.rs                  # Portable sentinel:// custom protocol + WebContext cache
    │       ├── overlay.html           # Embedded Cyberpunk UI + Live2D/SVG Capri canvas + quick bar
    │       └── main.rs                # winit + wry AlwaysOnTop overlay runner
    └── sentinel-cli/                  # Tier-1 Fast Router, Loopback IPC, Local LLM Brain, USB Watcher
        └── src/
            ├── fast_router.rs         # Tier-1A/1B zero-LLM pre-router & IPC message structs
            ├── ipc.rs                 # Loopback TCP NDJSON server (127.0.0.1:47821)
            ├── brain.rs               # Unified Tier-1 -> Tier-2 multi-hop tool loop
            ├── llm.rs                 # InferenceEngine: Send + llama-cpp-2 mmap backend
            ├── signals.rs             # SIGINT/SIGTERM + Win32 WM_DEVICECHANGE USB removal watcher
            ├── tools.rs               # 5 JSON tools (tasks, schedule, memory, habits, audit)
            └── main.rs                # Clap CLI (--resume, --voice, --ipc-port, --memory-only)
```

## 2. Zero-Temp Portable Constraints

- **No host `/tmp` or `%TEMP%` writes:**
  - `std::env::temp_dir()` is never called across any crate.
  - SQLite executes `PRAGMA temp_store = MEMORY;` on every connection.
  - Atomic vault writes stage into `<usb_vault>/.vault_sync.bin.zst.tmp` on the USB volume before `std::fs::rename` replaces `vault_sync.bin.zst`.
  - GGUF weights load via `LlamaModelParams::default().with_use_mmap(true)` directly from `<exe_dir>/models/`.
  - `sentinel-voice` captures and resamples PCM audio strictly in `AudioRingBuffer` in volatile RAM, and pipes TTS via stdin (`System.Speech` on Windows, `espeak-ng --stdin` on Arch) without `.wav` temp files.
  - `sentinel-overlay` configures `wry::WebContext::new(Some(<exe_dir>/usb_vault/.webview_cache))` so WebView2 keeps browser storage off host `%TEMP%`, and serves `./avatar/capri/` assets through the custom `sentinel://` protocol strictly from RAM.

## 3. Dual-Layer Hybrid Memory & Schema (`VAULT_SCHEMA_VERSION = 2`)

- **Windows 11 DB:** `%LOCALAPPDATA%\SentinelAI\memory.db`
- **Arch Linux DB:** `$XDG_DATA_HOME/sentinel_ai/memory.db` (fallback `$HOME/.local/share/sentinel_ai/memory.db`)
- **Portable USB Archive:** `<exe_dir>/usb_vault/vault_sync.bin.zst` (Zstd + Prost v2, accepting v1 & v2 on read).
- **Tables:** `episodic_memory`, `episodic_memory_vec` (`vec0` float[384]), `task_ledger`, `behavior_telemetry`, `habit_scores`, `security_baselines`.

## 4. Tier-1 Fast Intent Router & Loopback IPC (`127.0.0.1:47821`)

All prompts from CLI stdin and `sentinel-overlay` pass through `FastIntentRouter` before waking `InferenceEngine`:
- **Tier 1A (Zero-LLM Instant Actions):**
  - Security audit (`"audit"`, `"scan apps"`, `"check virus"`, `"suspicious apps"`) -> `audit_running_apps(only_unverified: true)`
  - Schedule query (`"list tasks"`, `"my schedule"`, `"pending tasks"`, `"what's due"`) -> `query_schedule("pending")`
  - Habit insights (`"habits"`, `"productivity"`, `"best hour"`) -> `get_habit_insights(5)`
  - Overlay movement (`"move left"`, `"go to top"`, `"move right"`, `"roam"`, `"stay"`) -> emits `OverlayCommand`
- **Tier 1B (Direct Task Fast-Path):** Matches `"remind me to <title>"` or `"add task <title>"` -> upserts straight into `MemoryStore`.
- **Tier 2 (LLM Fallback):** Conversational / complex queries route through `Brain` (`LlamaCppEngine` multi-hop JSON tool loop).
- **Loopback IPC:** `sentinel-cli` listens on `127.0.0.1:47821` (`--ipc-port`, disabled via `--no-ipc`), speaking NDJSON (`ChatRequest { text, subscribe }`, `ChatResponse { reply, emotion, active_anchor, alert_badge, overlay_command, tier }`, `OverlayCommand`).

## 5. Transparent Live2D Desktop Overlay (`sentinel-overlay`)

- **Window & Hit-Testing:** Full-screen transparent, frameless, `AlwaysOnTop` `winit` + `wry` window starting click-through (`window.set_cursor_hittest(false)` + Win32 `WS_EX_TRANSPARENT | WS_EX_LAYERED` across top-level & WebView2 child HWNDs). Polls global cursor coordinates and enables hit-testing **only** over Capri's avatar box or open chat popover.
- **3-Anchor Roaming State Machine:**
  - `Anchor::Left` = `(0.06, 0.45)` -> chat popover opens to the **right**
  - `Anchor::Top` = `(0.48, 0.08)` -> chat popover opens **below**
  - `Anchor::Right` = `(0.91, 0.48)` -> chat popover opens to the **left**
  - Every 60s when `roaming == true && !chat_open`, selects a different random anchor and eases position over 2.5s (`ease_in_out_cubic`) in `Floating` state.
- **Assets & Fallback:** Loads `./avatar/capri/capri.model3.json` via `sentinel://localhost/avatar/capri/capri.model3.json` when Pixi Live2D scripts (`./avatar/capri/vendor/`) are present, with an automatic animated Cyberpunk SVG companion fallback out-of-the-box.

## 6. Safe USB Pre-Removal & Dual-OS Deployment

- **Windows:** `sentinel-cli` spawns a hidden `HWND_MESSAGE` thread listening for `WM_DEVICECHANGE` (`DBT_DEVICEQUERYREMOVE` / `DBT_DEVICEREMOVECOMPLETE`) matching its executable drive letter, flushing `vault_sync.bin.zst` before unmount.
- **Arch Linux:** `SIGINT` / `SIGTERM` handler flushes `vault_sync.bin.zst` atomically (<500 ms), paired with `deploy/arch/eject-sentinel.sh`.

## 7. Build & Verification Commands

```powershell
# Run core, voice, and overlay tests (with MSVC env vars / cargo test)
cargo test --offline -p sentinel-proto -p sentinel-memory -p sentinel-observer -p sentinel-security -p sentinel-voice -p sentinel-overlay
cargo test --offline -p sentinel-cli --no-default-features

# Full workspace with local llama.cpp GGUF inference (requires LIBCLANG_PATH on Windows host shell)
cargo test --workspace --offline

# Package portable release binaries into /SentinelUSB/
.\deploy\package_usb.ps1   # Windows -> sentinel_win.exe + sentinel_overlay_win.exe
./deploy/package_usb.sh    # Arch    -> sentinel_arch + sentinel_overlay_arch
```
