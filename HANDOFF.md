# Sentinel Core — Engineering Handoff Log

## Current Status
- **Phase:** Phase 1 (Persistent Memory + Local LLM CLI Brain) — **Verified & Passing for `sentinel-proto`, `sentinel-memory`, and `sentinel-cli --no-default-features`**
- **Target Triples:** `x86_64-pc-windows-msvc` (Windows 11) and `x86_64-unknown-linux-gnu` (Arch Linux)
- **Toolchain Notes in Current Windows Environment:**
  - `rustc 1.100.0`, `cargo 1.100.0`, `cmake 4.4.4`, and VS 2022 `cl.exe` (`14.44.35207`) are installed.
  - Switched `sentinel-proto` from `protoc-bin-vendored` (32-bit `protoc.exe` failed with Windows DLL relocation `os error 623`) to pure-Rust `protox = "0.7"`.
  - Full `llama-cpp-2` (`--features llm`) compilation requires `libclang.dll` (`LLVM` / VS "C++ Clang tools for Windows"), which is not yet installed on this host (`bindgen` fails with `Unable to find libclang`).
  - Updated `crates/sentinel-cli/src/llm.rs` against the exact cached `llama-cpp-2 v0.1.161` API (`LlamaVocab::tokenize`, `LlamaVocab::is_eog`, `LlamaVocab::token_to_piece`, and chunked `n_batch` prompt decoding).

## 1. Completed Files

### Workspace Root
- `Cargo.toml` — Workspace manifest (`sentinel-proto`, `sentinel-memory`, `sentinel-cli`) with pure-Rust `protox = "0.7"`.
- `.gitignore` — Excludes `/target/`, host `*.db*`, `/usb_vault/`, and `/models/*.gguf`.
- `ARCHITECTURE.md` — Module boundaries, zero-temp design, SQLite + `sqlite-vec` schema, sync protocol, and build commands.
- `HANDOFF.md` — This handoff log.

### `crates/sentinel-proto`
- `crates/sentinel-proto/Cargo.toml` — `prost`, `prost-build`, `protox`.
- `crates/sentinel-proto/proto/vault_sync.proto` — `VaultSnapshot`, `EpisodicMemoryRecord`, `TaskLedgerRecord`, `BehaviorTelemetryRecord`.
- `crates/sentinel-proto/build.rs` — Compiles `.proto` in pure Rust using `protox::compile` + `prost_build::compile_fds`.
- `crates/sentinel-proto/src/lib.rs` — Re-exports generated types, `VAULT_SCHEMA_VERSION`, `EMBEDDING_DIM = 384`.

### `crates/sentinel-memory`
- `crates/sentinel-memory/Cargo.toml` — `rusqlite` (`bundled`), `sqlite-vec`, `zerocopy`, `prost`, `zstd`, `uuid`, `chrono`, `thiserror`.
- `crates/sentinel-memory/src/error.rs` — `MemoryError` definitions.
- `crates/sentinel-memory/src/paths.rs` — Windows (`%LOCALAPPDATA%\SentinelAI\memory.db`), Arch Linux (`~/.local/share/sentinel_ai/memory.db`), `<exe_dir>/usb_vault/vault_sync.bin.zst`, and `<exe_dir>/models/` resolvers.
- `crates/sentinel-memory/src/embedding.rs` — Deterministic 384-dim L2-normalized feature-hashing embedder + dimension/finiteness validator.
- `crates/sentinel-memory/src/models.rs` — Domain records (`EpisodicMemory`, `EpisodicSearchHit`, `TaskRecord`, `BehaviorTelemetry`, `SyncReport`) and flexible timestamp parser.
- `crates/sentinel-memory/src/store.rs` — `MemoryStore` initializing `sqlite3_auto_extension(sqlite3_vec_init)`, `PRAGMA temp_store = MEMORY`, tables (`episodic_memory`, `episodic_memory_vec`, `task_ledger`, `behavior_telemetry`), CRUD, and KNN vector search.
- `crates/sentinel-memory/src/sync.rs` — Zstd + Prost serialization, atomic USB-local temp staging, and bidirectional row-level `updated_at` reconciliation (`reconcile_with_vault`, `flush_store_to_vault`).
- `crates/sentinel-memory/tests/usb_swap_sync.rs` — Cross-OS path tests and full Windows -> Arch -> Windows USB swap + conflict resolution integration test.

### `crates/sentinel-cli`
- `crates/sentinel-cli/Cargo.toml` — `clap`, `ctrlc` (`termination`), `llama-cpp-2` (default `llm` feature), `serde_json`, `sentinel-memory`.
- `crates/sentinel-cli/src/tools.rs` — System prompt, flexible JSON tool parser (`<tool_call>`, fenced JSON, raw JSON), and executor for `upsert_task`, `query_schedule`, `search_episodic_memory`.
- `crates/sentinel-cli/src/llm.rs` — `InferenceEngine` trait and `LlamaCppEngine` (`mmap`-enabled GGUF loading, `LlamaVocab` tokenization/detokenization, chunked `n_batch` prompt decode, ChatML fallback).
- `crates/sentinel-cli/src/brain.rs` — Multi-hop conversational & tool execution loop recording episodic summaries.
- `crates/sentinel-cli/src/signals.rs` — `ShutdownGuard` handling `SIGINT`/`SIGTERM`/Windows console close events to flush `vault_sync.bin.zst` cleanly.
- `crates/sentinel-cli/src/main.rs` — CLI entrypoint supporting `--resume`, `--model`, `--db-path`, `--vault-path`, `--prompt`, `--memory-only`, and interactive REPL commands (`/sync`, `/tasks`, `/memories`, `/tool`, `/exit`).
- `crates/sentinel-cli/tests/tool_router.rs` — Tool parser tests and multi-hop scripted engine integration test.

## 2. Passing / Failing Tests
- `cargo test --offline -p sentinel-memory`: **PASSED (2/2)**
  - `resolves_cross_os_host_and_usb_paths` — ok
  - `simulates_windows_to_arch_linux_usb_swap_and_conflict_resolution` — ok
- `cargo test --offline -p sentinel-cli --no-default-features`: **PASSED (2/2)**
  - `parses_tool_call_variants` — ok
  - `runs_multi_hop_tool_calling_loop_against_memory_store` — ok
- `sentinel-cli` binary smoke test (`--resume --memory-only` with `/tool upsert_task`, `/tasks pending`, `/exit`): **PASSED** (verified SQLite 3.49.1, `sqlite-vec` v0.1.9, and `usb_vault/vault_sync.bin.zst` persistence).
- `cargo check --workspace` (default `llm` feature / `llama-cpp-sys-2`): **BLOCKED ON HOST** (`Unable to find libclang: clang.dll / libclang.dll`; install LLVM or VS Clang component and set `LIBCLANG_PATH` if needed).

## 3. Exact Next Tasks for Resuming Agent
1. Install LLVM / `libclang.dll` on Windows (`winget install LLVM.LLVM` or VS Installer -> "C++ Clang tools for Windows") and ensure `LIBCLANG_PATH` points to its `bin` directory.
2. Run `cargo check --workspace` and `cargo test --workspace` to compile and verify `llama-cpp-2` bindings end-to-end.
3. Smoke-test `sentinel-cli --resume --model ./models/qwen2.5-3b-instruct-q4_k_m.gguf` with live GGUF weights and verify Ctrl+C / `SIGINT` flush to `usb_vault/vault_sync.bin.zst`.
