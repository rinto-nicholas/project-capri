# Sentinel Core — Engineering Handoff Log

## Current Status
- **Phase:** Project Capri Upgrade (Phase 3 Voice/USB/Deploy + Tier-1 Fast Intent Router + `sentinel-overlay` Live2D Desktop Overlay) — **Implemented & Verified**
- **Target Triples:** `x86_64-pc-windows-msvc` (Windows 11) and `x86_64-unknown-linux-gnu` (Arch Linux)
- **Vault Schema Version:** `VAULT_SCHEMA_VERSION = 2` (backward-compatible v1 reader)

## 1. Completed Files

### Workspace & Dependencies
- `Cargo.toml` — Added `crates/sentinel-voice` and `crates/sentinel-overlay` members, `cpal = "0.15"`, `whisper-rs = "0.13"`, `winit = "0.30"`, `wry = "0.58"`, `dpi = "0.1"`, `rand = "0.8"`, and `windows` features (`Win32_Devices_DeviceAndDriverInstallation`, `Win32_Graphics_Gdi`, `Win32_System_LibraryLoader`, `Win32_UI_WindowsAndMessaging`).

### `crates/sentinel-voice` (Phase 3)
- `Cargo.toml`, `src/lib.rs`, `src/error.rs`, `src/audio_buffer.rs`, `src/vad.rs`, `src/stt.rs`, `src/tts.rs`
- `tests/voice_pipeline.rs` — 24 tests verifying volatile RAM `AudioRingBuffer`, `resample_mono`, `frame_rms`, `EnergyVad`, `UnavailableSttEngine`, and `OsTtsEngine` without disk temp files.

### `crates/sentinel-cli` (Phase 3 + Tier-1 Router + IPC)
- `src/fast_router.rs` — Deterministic pre-LLM `FastIntentRouter` (Tier 1A: `audit`, `list tasks`, `habits`, `move left/top/right`, `roam`/`stay`; Tier 1B: `remind me to ...` / `add task ...`; Tier 2 fallthrough) + `ChatRequest` / `ChatResponse` / `OverlayCommand`.
- `src/ipc.rs` — Loopback TCP NDJSON server (`127.0.0.1:47821`, `--ipc-port`, `--no-ipc`) sharing `SharedBrainContext` & broadcasting CLI-triggered `OverlayCommand`s.
- `src/brain.rs`, `src/llm.rs`, `src/main.rs` — Unified `run_routed_turn`, `InferenceEngine: Send`, `--voice` / `/voice` toggle, `--ipc-port`.
- `src/signals.rs` — Added Windows `HWND_MESSAGE` `WM_DEVICECHANGE` (`DBT_DEVICEQUERYREMOVE` / `DBT_DEVICEREMOVECOMPLETE`) volume watcher matching exe drive letter.
- `tests/tool_router.rs` — 6 tests covering 5-tool JSON parsing, multi-hop LLM loop, Tier-1A/1B/2 routing, loopback NDJSON IPC round-trip, Win32 drive mask filtering, and `deploy/` template checks.

### `crates/sentinel-overlay` (New Crate)
- `Cargo.toml`, `src/lib.rs`, `src/roaming.rs`, `src/hit_test.rs`, `src/ipc_client.rs`, `src/ui.rs`, `src/overlay.html`, `src/main.rs`
- Features: full-screen transparent `winit` + `wry` overlay, dynamic `WS_EX_TRANSPARENT` click-through toggling over Capri & open chat card, 3-anchor roaming (`Left (0.06, 0.45)`, `Top (0.48, 0.08)`, `Right (0.91, 0.48)`), 60s interval + 2.5s eased float, portable `sentinel://` asset loader (`./avatar/capri/capri.model3.json` with Cyberpunk SVG fallback), anchored yellow/dark chat card (`Audit Apps`, `Tasks`, `Roam: ON/OFF`, `Habits`).
- `tests/overlay_logic.rs` — 7 tests covering anchor coords, 60s/2.5s roaming + chat/stay pause, cubic easing, non-clipping popover geometry, click-through transitions, and `sentinel://` traversal guard.

### `deploy/`
- `deploy/windows/SentinelUSBTask.xml`, `deploy/windows/register_usb_trigger.ps1`
- `deploy/arch/99-sentinel-usb.rules`, `deploy/arch/sentinel-usb@.service`, `deploy/arch/eject-sentinel.sh`
- `deploy/package_usb.ps1`, `deploy/package_usb.sh`

## 2. Verified Test Results
- `cargo test --offline -p sentinel-proto -p sentinel-memory -p sentinel-observer -p sentinel-security -p sentinel-voice -p sentinel-overlay`: **PASSED (40/40)**
  - `sentinel-memory` (`usb_swap_sync`): **2 passed, 0 failed**
  - `sentinel-observer` (`habit_learning`): **3 passed, 0 failed**
  - `sentinel-overlay` (`overlay_logic`): **7 passed, 0 failed**
  - `sentinel-security` (`triage_and_provenance`): **4 passed, 0 failed**
  - `sentinel-voice` (`voice_pipeline`): **24 passed, 0 failed**
- `cargo test --offline -p sentinel-cli --no-default-features`: **PASSED (6/6)** (`tool_router`)
- Note: Full `cargo test --workspace --offline` (compiling `llama-cpp-sys-2` C++ MSBuild `--parallel 20`) was previously blocked by Antigravity sandbox `error C1902` and must be verified in a normal host shell.

## 3. Exact Next Tasks for Resuming Agent / Host Testing
1. In an unsandboxed Windows shell with `LIBCLANG_PATH=C:\Program Files\LLVM\bin` (or on Arch Linux), run:
   ```powershell
   cargo test --workspace --offline
   .\deploy\package_usb.ps1 -UsbRoot E:\SentinelUSB
   ```
2. Test live overlay + backend locally:
   - Terminal 1: `cargo run -p sentinel-cli --no-default-features -- --memory-only`
   - Terminal 2: `cargo run -p sentinel-overlay`
   - Verify Capri appears bottom/mid-left, empty desktop passes clicks through, clicking Capri opens the Cyberpunk chat popover, and `Audit Apps` / `move right` / `remind me to Test` execute instantaneously.
3. Optional: Drop Cubism 4/5 `capri.model3.json` + local `pixi.min.js` / `pixi-live2d-display.min.js` into `/SentinelUSB/avatar/capri/`.
