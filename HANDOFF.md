# Sentinel Core — Engineering Handoff Log

## Current Status
- **Phase:** Phase 2 (Passive Habit-Learning Telemetry & Dual-Tier Security Auditor) — **Implemented & Verified Across `sentinel-proto`, `sentinel-memory`, `sentinel-observer`, `sentinel-security`, and `sentinel-cli --no-default-features`**
- **Target Triples:** `x86_64-pc-windows-msvc` (Windows 11) and `x86_64-unknown-linux-gnu` (Arch Linux)
- **Vault Schema Version:** `VAULT_SCHEMA_VERSION = 2` (backward-compatible reader for v1 snapshots)

## 1. Completed Files

### Workspace & Protobuf
- `Cargo.toml` — Added `crates/sentinel-observer` and `crates/sentinel-security` workspace members plus `goblin = "0.9"`, `sha2 = "0.10"`, `sysinfo = "0.34"`, `windows = "0.58"`.
- `crates/sentinel-proto/proto/vault_sync.proto` & `src/lib.rs` — Extended `VaultSnapshot` with `HabitScoreRecord` and `SecurityBaselineRecord`; bumped `VAULT_SCHEMA_VERSION = 2`.
- `ARCHITECTURE.md` & `HANDOFF.md` — Updated for Phase 2 architecture, schema, and tests.

### `crates/sentinel-memory`
- `src/models.rs`, `src/store.rs`, `src/sync.rs`, `src/lib.rs` — Added `habit_scores` and `security_baselines` SQLite tables, `query_top_habit_insights`, `update_best_hours_from_habits`, `upsert_security_baseline`, `list_security_baselines`, and bidirectional v2 reconciliation.
- `tests/usb_swap_sync.rs` — Added Phase 2 `habit_scores` + `security_baselines` Arch -> Windows sync verification.

### `crates/sentinel-observer`
- `Cargo.toml`, `src/error.rs`, `src/lib.rs`
- `src/sampler.rs` — Win32 foreground window & `GetLastInputInfo` idle sampler + Linux `hyprctl activewindow -j` sampler & parser with graceful fallback.
- `src/learner.rs` — Heuristic productivity classifier + online EMA habit scorer updating `behavior_telemetry`, `habit_scores`, and `task_ledger.learned_best_hour`.
- `src/collector.rs` — Background 30-second sampling thread (`ObserverHandle`) skipping idle > 180s and joining cleanly on shutdown.
- `tests/habit_learning.rs` — Hyprland JSON parsing, idle-skip + EMA + `learned_best_hour` propagation, and background collector lifecycle tests.

### `crates/sentinel-security`
- `Cargo.toml`, `src/error.rs`, `src/lib.rs`
- `src/entropy.rs` — Shannon entropy (`0..8`) and streaming SHA-256 hex digest.
- `src/provenance.rs` — Windows `WinVerifyTrust` Authenticode verifier (`WTD_STATEACTION_VERIFY` + `WTD_STATEACTION_CLOSE`), Linux `pacman -Qo` parser/verifier, and high-risk path flagging (`AppData\Local\Temp`, `Downloads`, `/tmp`, `/dev/shm`, `/var/tmp`).
- `src/static_triage.rs` — `goblin` PE/ELF header parser (section entropy & suspicious imports) and `RiskScorer` trait (`HeuristicRiskScorer` default, ready for `ort` ONNX drop-in).
- `src/auditor.rs` — Live process enumerator (`sysinfo`) with per-binary cache and `security_baselines` persistence.
- `tests/triage_and_provenance.rs` — Entropy bounds, suspicious path + `pacman -Qo` parsing, live test-binary PE/ELF triage, and live OS process audit tests.

### `crates/sentinel-cli`
- `Cargo.toml`, `src/signals.rs`, `src/tools.rs`, `src/main.rs` — Added `get_habit_insights(top_n)` and `audit_running_apps(only_unverified)` LLM tools, `/habits` and `/audit` REPL commands, and background `ObserverHandle` startup/teardown.
- `tests/tool_router.rs` — Updated to parse and execute all 5 Phase 1 + Phase 2 tools.

## 2. Passing / Blocked Test Results
- `cargo test --offline -p sentinel-proto -p sentinel-memory -p sentinel-observer -p sentinel-security`: **PASSED (9/9)**
  - `sentinel-memory` (`tests/usb_swap_sync.rs`): **2 passed, 0 failed**
  - `sentinel-observer` (`tests/habit_learning.rs`): **3 passed, 0 failed**
  - `sentinel-security` (`tests/triage_and_provenance.rs`): **4 passed, 0 failed**
- `cargo test --offline -p sentinel-cli --no-default-features`: **PASSED (2/2)**
  - `sentinel-cli` (`tests/tool_router.rs`): **2 passed, 0 failed**
- `cargo test --workspace --offline` (default `llm` feature / `llama-cpp-sys-2 v0.1.161`): **BLOCKED INSIDE SANDBOX** — CMake configuration succeeds with `LIBCLANG_PATH=C:\Program Files\LLVM\bin`, but `llama-cpp-sys-2`'s `MSBuild` C++ build fails inside the sandbox (`error C1902: Program database manager mismatch` / parallel `--parallel 20` node restriction).

## 3. Exact Next Tasks for Resuming Agent
1. In an unsandboxed Windows shell (with `LIBCLANG_PATH=C:\Program Files\LLVM\bin`) or Arch Linux shell, run:
   ```bash
   cargo test --workspace --offline
   ```
   to verify `sentinel-cli` with the default `llm` feature (`llama-cpp-2`).
2. Test `sentinel-cli --resume` on Arch Linux under Hyprland to confirm live `hyprctl activewindow -j` and `pacman -Qo` execution.
3. Optional Phase 3 prep: implement an `ort` (ONNX Runtime) `RiskScorer` in `crates/sentinel-security/src/static_triage.rs`.
