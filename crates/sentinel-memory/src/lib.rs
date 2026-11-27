//! Persistent dual-layer memory engine for Sentinel Core.
//!
//! Combines a host-local SQLite + `sqlite-vec` database with a portable,
//! Zstandard-compressed Protocol Buffers archive (`./usb_vault/vault_sync.bin.zst`)
//! and supports bidirectional `updated_at`-based reconciliation across Windows 11
//! and Arch Linux.

pub mod embedding;
pub mod error;
pub mod models;
pub mod paths;
pub mod store;
pub mod sync;

pub use embedding::{embed_text_384, validate_embedding};
pub use error::MemoryError;
pub use models::{
    format_utc_ms, now_utc_ms, parse_flexible_timestamp_ms, BehaviorTelemetry, EpisodicMemory,
    EpisodicSearchHit, HabitScore, SecurityBaseline, SyncReport, TaskRecord,
};
pub use paths::{
    current_os_tag, resolve_host_db_path, resolve_linux_db_path, resolve_portable_model_path,
    resolve_usb_vault_path, resolve_windows_db_path, usb_vault_path_from_base,
};
pub use store::{ensure_sqlite_vec_registered, MemoryStore};
pub use sync::{
    flush_store_to_vault, read_vault_snapshot, reconcile_with_vault, write_vault_snapshot,
    VAULT_ZSTD_LEVEL,
};
