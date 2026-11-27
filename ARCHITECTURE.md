# Sentinel Core — Architecture (Phase 1)

Sentinel Core is a cross-platform, zero-installation portable AI workspace targeting **Windows 11 (`x86_64-pc-windows-msvc`)** and **Arch Linux (`x86_64-unknown-linux-gnu`)**. All compiled binaries and GGUF model weights reside on a portable exFAT USB drive (`/SentinelUSB/`), while host-local persistent SQLite state and portable USB sync archives reconcile bidirectionally.

## 1. Workspace & Module Boundaries

```text
sentinel-core/
├── Cargo.toml                         # Cargo workspace (resolver = 2)
├── ARCHITECTURE.md                    # System design, schema, build instructions
├── HANDOFF.md                         # Milestone log & next-step resumption state
└── crates/
    ├── sentinel-proto/                # Protobuf schema + build.rs (prost + pure-Rust protox)
    │   ├── build.rs
    │   ├── proto/vault_sync.proto
    │   └── src/lib.rs
    ├── sentinel-memory/               # Cross-OS paths, SQLite + sqlite-vec, Zstd/Prost sync
    │   ├── src/
    │   │   ├── embedding.rs           # Deterministic 384-dim L2-normalized feature-hash embedder
    │   │   ├── error.rs               # MemoryError enum
    │   │   ├── lib.rs
    │   │   ├── models.rs              # Domain structs & UTC ms timestamp helpers
    │   │   ├── paths.rs               # Windows LocalAppData / Arch XDG + USB vault resolvers
    │   │   ├── store.rs               # MemoryStore (rusqlite + sqlite-vec vec0)
    │   │   └── sync.rs                # Zstd + Prost atomic vault read/write & --resume merge
    │   └── tests/
    │       └── usb_swap_sync.rs       # Windows <-> Arch Linux USB swap & conflict tests
    └── sentinel-cli/                  # Local LLM REPL, JSON tool router, signal flush
        ├── src/
        │   ├── brain.rs               # Multi-hop conversational + tool execution loop
        │   ├── lib.rs
        │   ├── llm.rs                 # InferenceEngine trait + llama-cpp-2 mmap backend
        │   ├── main.rs                # Clap CLI (--resume, --model, --memory-only, REPL)
        │   ├── signals.rs             # SIGINT / SIGTERM / Windows Console Ctrl flush guard
        │   └── tools.rs               # JSON tool parser & executor (3 Phase 1 tools)
        └── tests/
            └── tool_router.rs         # Multi-hop tool-calling integration tests
```

## 2. Zero-Temp Portable Constraints

- **No host `/tmp` or `%TEMP%` writes:**
  - `std::env::temp_dir()` is never used.
  - SQLite executes `PRAGMA temp_store = MEMORY;` on every connection so sort/join scratch space stays strictly in host RAM.
  - Atomic vault writes stage into `<usb_vault>/.vault_sync.bin.zst.tmp` on the USB volume itself before `std::fs::rename` replaces `vault_sync.bin.zst`.
  - GGUF weights load via `LlamaModelParams::default().with_use_mmap(true)` directly from `<exe_dir>/models/<model>.gguf` into volatile host RAM.

## 3. Dual-Layer Hybrid Memory & Schema

### Host Store Path Resolution (`sentinel_memory::paths`)
- **Windows 11:** `%LOCALAPPDATA%\SentinelAI\memory.db` (fallback: `%USERPROFILE%\AppData\Local\SentinelAI\memory.db`).
- **Arch Linux:** `$XDG_DATA_HOME/sentinel_ai/memory.db` (fallback: `$HOME/.local/share/sentinel_ai/memory.db`).
- **Portable USB Archive:** `<exe_dir>/usb_vault/vault_sync.bin.zst`.

### SQLite + `sqlite-vec` Schema (`sentinel_memory::store`)
- `episodic_memory`:
  - `id TEXT PRIMARY KEY` (UUID v4 — prevents cross-OS primary key collisions)
  - `timestamp INTEGER NOT NULL` (UTC epoch ms)
  - `os_source TEXT NOT NULL` (`"windows"` | `"linux"`)
  - `summary TEXT NOT NULL`
  - `embedding BLOB NOT NULL` (384 x little-endian `f32` = 1536 bytes)
  - `updated_at INTEGER NOT NULL` (UTC epoch ms)
- `episodic_memory_vec` (`vec0` virtual table):
  - `embedding float[384]`, keyed by `episodic_memory.rowid`.
- `task_ledger`:
  - `id TEXT PRIMARY KEY` (UUID v4)
  - `title TEXT NOT NULL`
  - `due_timestamp INTEGER` (nullable UTC epoch ms)
  - `priority INTEGER NOT NULL DEFAULT 2` (`1..=4`)
  - `status TEXT NOT NULL DEFAULT 'pending'`
  - `learned_best_hour INTEGER` (nullable `0..=23`)
  - `updated_at INTEGER NOT NULL` (UTC epoch ms)
- `behavior_telemetry`:
  - `id TEXT PRIMARY KEY` (UUID v4)
  - `window_class TEXT NOT NULL`
  - `app_name TEXT NOT NULL`
  - `duration_sec INTEGER NOT NULL`
  - `productive_score REAL NOT NULL`
  - `recorded_at INTEGER NOT NULL` (UTC epoch ms)

### Bidirectional Reconciliation (`--resume`)
1. Reads `vault_sync.bin.zst` (Zstd decompress -> Prost decode `VaultSnapshot`).
2. Compares rows by `id` using `updated_at` UTC epoch milliseconds (`recorded_at` for `behavior_telemetry`).
3. Newer Vault rows are applied inside an atomic SQLite transaction (updating both `episodic_memory` and `episodic_memory_vec`).
4. Newer Host rows are merged into the outgoing `VaultSnapshot` and atomically written back to `vault_sync.bin.zst`.

## 4. In-RAM LLM & JSON Tool Router (`sentinel-cli`)

- **Model Loading:** `llama-cpp-2` (`LlamaModelParams::with_use_mmap(true)`), targeting `qwen2.5-3b-instruct-q4_k_m.gguf` under `<exe_dir>/models/`.
- **Supported Tools:**
  1. `upsert_task(title, due_timestamp, priority)`
  2. `query_schedule(filter_status)`
  3. `search_episodic_memory(query_text, top_k)`
- **Graceful Signal Flush:** `ctrlc` (with `termination` feature) intercepts `SIGINT`, `SIGTERM`, `SIGHUP`, and Windows `CTRL_C_EVENT` / `CTRL_CLOSE_EVENT` / `CTRL_SHUTDOWN_EVENT`, flushes reconciled state to `vault_sync.bin.zst`, drops SQLite & LLM handles, and exits cleanly.

## 5. Build & Verification Commands

### Prerequisites
- **Rust toolchain:** `rustup` + `cargo` (edition 2021, stable)
- **Windows 11 (`x86_64-pc-windows-msvc`):** Visual Studio Build Tools (C++ workload + CMake) and LLVM/Clang (`libclang.dll` on `PATH` or `LIBCLANG_PATH`) for `llama-cpp-2` / `llama-cpp-sys-2` (`bindgen`).
- **Arch Linux (`x86_64-unknown-linux-gnu`):** `base-devel`, `cmake`, `clang` (`pacman -S base-devel cmake clang`).
- **Protobuf compiler:** Compiled in pure Rust via `protox` in `sentinel-proto/build.rs` (zero external `protoc` binary required, avoiding Windows 32-bit DLL relocation errors).

### Commands
```bash
# Type-check entire workspace (including llama-cpp-2 bindings)
cargo check --workspace

# Run all unit and cross-OS integration tests
cargo test --workspace

# Run memory-only / tool-router checks without compiling llama.cpp C++ bindings
cargo test -p sentinel-memory
cargo test -p sentinel-cli --no-default-features

# Build portable release binary for USB deployment (/SentinelUSB/)
cargo build --release -p sentinel-cli
```

### USB Deployment Layout (`/SentinelUSB/`)
```text
/SentinelUSB/
├── sentinel-cli.exe                   # Windows 11 binary
├── sentinel-cli                       # Arch Linux ELF binary
├── models/
│   └── qwen2.5-3b-instruct-q4_k_m.gguf
└── usb_vault/
    └── vault_sync.bin.zst             # Created/updated automatically
```
