# Sentinel Core — Architecture (Phase 1 & Phase 2)

Sentinel Core is a cross-platform, zero-installation portable AI workspace targeting **Windows 11 (`x86_64-pc-windows-msvc`)** and **Arch Linux (`x86_64-unknown-linux-gnu`)**. All compiled binaries and GGUF model weights reside on a portable exFAT USB drive (`/SentinelUSB/`), while host-local persistent SQLite state and portable USB sync archives reconcile bidirectionally.

## 1. Workspace & Module Boundaries

```text
sentinel-core/
├── Cargo.toml                         # Cargo workspace (resolver = 2)
├── ARCHITECTURE.md                    # System design, schema, build instructions
├── HANDOFF.md                         # Milestone log & next-step resumption state
└── crates/
    ├── sentinel-proto/                # Protobuf v2 schema + build.rs (prost + pure-Rust protox)
    │   ├── build.rs
    │   ├── proto/vault_sync.proto
    │   └── src/lib.rs
    ├── sentinel-memory/               # Cross-OS paths, SQLite + sqlite-vec, Zstd/Prost sync
    │   ├── src/
    │   │   ├── embedding.rs           # Deterministic 384-dim L2-normalized feature-hash embedder
    │   │   ├── error.rs               # MemoryError enum
    │   │   ├── lib.rs
    │   │   ├── models.rs              # Domain structs (incl. HabitScore, SecurityBaseline)
    │   │   ├── paths.rs               # Windows LocalAppData / Arch XDG + USB vault resolvers
    │   │   ├── store.rs               # MemoryStore (rusqlite + sqlite-vec vec0 + 5 tables)
    │   │   └── sync.rs                # Zstd + Prost v2 atomic vault read/write & --resume merge
    │   └── tests/
    │       └── usb_swap_sync.rs       # Windows <-> Arch Linux USB swap & v2 sync tests
    ├── sentinel-observer/             # Phase 2: Passive foreground/idle sampler & EMA learner
    │   ├── src/
    │   │   ├── collector.rs           # Background 30s sampling thread (skips when idle > 180s)
    │   │   ├── error.rs               # ObserverError enum
    │   │   ├── learner.rs             # Productivity classifier + online EMA habit scorer
    │   │   ├── lib.rs
    │   │   └── sampler.rs             # Win32 (GetForegroundWindow/GetLastInputInfo) & hyprctl -j
    │   └── tests/
    │       └── habit_learning.rs      # Hyprland JSON, idle-skip, EMA, & collector tests
    ├── sentinel-security/             # Phase 2: Dual-tier provenance & static PE/ELF auditor
    │   ├── src/
    │   │   ├── auditor.rs             # Process enumerator (sysinfo), cache, & baseline persistence
    │   │   ├── entropy.rs             # Shannon entropy (0..8) & SHA-256 identity
    │   │   ├── error.rs               # SecurityError enum
    │   │   ├── lib.rs
    │   │   ├── provenance.rs          # WinVerifyTrust (Win) / pacman -Qo (Arch) + path checks
    │   │   └── static_triage.rs       # goblin PE/ELF parser + RiskScorer hook (ONNX-ready)
    │   └── tests/
    │       └── triage_and_provenance.rs
    └── sentinel-cli/                  # Local LLM REPL, 5-tool JSON router, signal flush
        ├── src/
        │   ├── brain.rs               # Multi-hop conversational + tool execution loop
        │   ├── lib.rs
        │   ├── llm.rs                 # InferenceEngine trait + llama-cpp-2 mmap backend
        │   ├── main.rs                # Clap CLI (--resume, --no-observer, --memory-only, REPL)
        │   ├── signals.rs             # SIGINT / SIGTERM / Windows Console Ctrl flush guard
        │   └── tools.rs               # JSON tool parser & executor (5 Phase 1 + Phase 2 tools)
        └── tests/
            └── tool_router.rs         # Multi-hop tool-calling & security/habit integration tests
```

## 2. Zero-Temp Portable Constraints

- **No host `/tmp` or `%TEMP%` writes:**
  - `std::env::temp_dir()` is never used.
  - SQLite executes `PRAGMA temp_store = MEMORY;` on every connection so sort/join scratch space stays strictly in host RAM.
  - Atomic vault writes stage into `<usb_vault>/.vault_sync.bin.zst.tmp` on the USB volume itself before `std::fs::rename` replaces `vault_sync.bin.zst`.
  - GGUF weights load via `LlamaModelParams::default().with_use_mmap(true)` directly from `<exe_dir>/models/<model>.gguf` into volatile host RAM.

## 3. Dual-Layer Hybrid Memory & Schema (`VAULT_SCHEMA_VERSION = 2`)

### Host Store Path Resolution (`sentinel_memory::paths`)
- **Windows 11:** `%LOCALAPPDATA%\SentinelAI\memory.db` (fallback: `%USERPROFILE%\AppData\Local\SentinelAI\memory.db`).
- **Arch Linux:** `$XDG_DATA_HOME/sentinel_ai/memory.db` (fallback: `$HOME/.local/share/sentinel_ai/memory.db`).
- **Portable USB Archive:** `<exe_dir>/usb_vault/vault_sync.bin.zst`.

### SQLite + `sqlite-vec` Schema (`sentinel_memory::store`)
- `episodic_memory`: `id TEXT PRIMARY KEY`, `timestamp INTEGER`, `os_source TEXT`, `summary TEXT`, `embedding BLOB`, `updated_at INTEGER`
- `episodic_memory_vec` (`vec0` virtual table): `embedding float[384]`, keyed by `episodic_memory.rowid`.
- `task_ledger`: `id TEXT PRIMARY KEY`, `title TEXT`, `due_timestamp INTEGER`, `priority INTEGER`, `status TEXT`, `learned_best_hour INTEGER`, `updated_at INTEGER`
- `behavior_telemetry`: `id TEXT PRIMARY KEY`, `window_class TEXT`, `app_name TEXT`, `duration_sec INTEGER`, `productive_score REAL`, `recorded_at INTEGER`
- `habit_scores` *(Phase 2)*: `id TEXT PRIMARY KEY` (`"{hour:02}::{app}"`), `hour_of_day INTEGER`, `app_name TEXT`, `ema_productivity REAL`, `sample_count INTEGER`, `updated_at INTEGER`
- `security_baselines` *(Phase 2)*: `exe_sha256 TEXT PRIMARY KEY`, `app_name TEXT`, `exe_path TEXT`, `os_source TEXT`, `provenance_verified INTEGER`, `provenance_reason TEXT`, `risk_score REAL`, `max_section_entropy REAL`, `suspicious_import_count INTEGER`, `last_seen_at INTEGER`, `updated_at INTEGER`

### Bidirectional Reconciliation (`--resume`)
1. Reads `vault_sync.bin.zst` (Zstd decompress -> Prost decode `VaultSnapshot`, accepting schema v1 and v2).
2. Compares rows by primary key (`id` or `exe_sha256`) using `updated_at` UTC epoch milliseconds (`recorded_at` for `behavior_telemetry`).
3. Newer Vault rows are applied inside an atomic SQLite transaction (updating both `episodic_memory` and `episodic_memory_vec`).
4. Newer Host rows are merged into the outgoing v2 `VaultSnapshot` and atomically written back to `vault_sync.bin.zst`.

## 4. Passive Telemetry & Dual-Tier Security Subsystems (Phase 2)

- **Passive Observer (`sentinel-observer`):**
  - **Windows:** Uses `GetForegroundWindow`, `GetWindowThreadProcessId`, `QueryFullProcessImageNameW`, `GetWindowTextW`, `GetClassNameW`, and `GetLastInputInfo` + `GetTickCount`.
  - **Arch Linux:** Invokes `hyprctl activewindow -j` (with `/proc/<pid>/comm` resolution and graceful fallback outside Hyprland).
  - **Collector & Online EMA Learner:** Samples every 30s (`DEFAULT_SAMPLE_INTERVAL_SECS = 30`), skips when `idle_secs > 180`, logs `behavior_telemetry`, updates `habit_scores` EMA (`alpha = 0.25`), and updates `task_ledger.learned_best_hour`.
- **Security Auditor (`sentinel-security`):**
  - **Tier 1 (Provenance):** Enumerates active processes (`sysinfo`), verifies Authenticode (`WinVerifyTrust` + `WTD_STATEACTION_CLOSE`) on Windows and package ownership (`pacman -Qo`) on Arch Linux, and flags binaries running from `AppData\Local\Temp`, `Downloads`, `/tmp`, `/dev/shm`, or `/var/tmp`.
  - **Tier 2 (Static Triage + Scoring Hook):** Parses PE/ELF headers (`goblin`) for section Shannon entropy (`>= 7.2` high-entropy alert), suspicious imports/symbols, and SHA-256 identity. Exposes `RiskScorer` trait (`HeuristicRiskScorer` default) ready for drop-in `ort` (ONNX Runtime) model scoring.

## 5. In-RAM LLM & 5-Tool JSON Router (`sentinel-cli`)

- **Model Loading:** `llama-cpp-2` (`LlamaModelParams::with_use_mmap(true)`), targeting `qwen2.5-3b-instruct-q4_k_m.gguf` under `<exe_dir>/models/`.
- **Supported Tools:**
  1. `upsert_task(title, due_timestamp, priority)`
  2. `query_schedule(filter_status)`
  3. `search_episodic_memory(query_text, top_k)`
  4. `get_habit_insights(top_n)`
  5. `audit_running_apps(only_unverified)`
- **Graceful Signal Flush:** `ctrlc` (`termination` feature) intercepts `SIGINT`, `SIGTERM`, `SIGHUP`, and Windows console events, stops the observer thread, flushes reconciled state to `vault_sync.bin.zst`, drops SQLite & LLM handles, and exits cleanly.

## 6. Build & Verification Commands

### Prerequisites
- **Rust toolchain:** `rustup` + `cargo` (edition 2021, stable)
- **Windows 11 (`x86_64-pc-windows-msvc`):** Visual Studio Build Tools (C++ workload + CMake) and LLVM/Clang (`LIBCLANG_PATH` pointing to directory with `libclang.dll`) for `llama-cpp-2` / `llama-cpp-sys-2`.
- **Arch Linux (`x86_64-unknown-linux-gnu`):** `base-devel`, `cmake`, `clang` (`pacman -S base-devel cmake clang`).
- **Protobuf compiler:** Pure-Rust `protox` in `sentinel-proto/build.rs`.

### Commands
```bash
# Type-check & test entire workspace (requires LIBCLANG_PATH on Windows)
cargo check --workspace
cargo test --workspace

# Run memory, observer, security, and CLI router tests without compiling llama.cpp C++ bindings
cargo test -p sentinel-proto -p sentinel-memory -p sentinel-observer -p sentinel-security
cargo test -p sentinel-cli --no-default-features

# Build portable release binary for USB deployment (/SentinelUSB/)
cargo build --release -p sentinel-cli
```
