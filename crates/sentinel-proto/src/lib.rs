//! Protobuf definitions for Sentinel Core portable USB vault synchronization.

pub mod vault {
    pub mod v1 {
        include!(concat!(env!("OUT_DIR"), "/sentinel.vault.v1.rs"));
    }
}

pub use prost::Message;
pub use vault::v1::{
    BehaviorTelemetryRecord, EpisodicMemoryRecord, HabitScoreRecord, SecurityBaselineRecord,
    TaskLedgerRecord, VaultSnapshot,
};

/// Current binary vault snapshot schema version (Phase 2).
pub const VAULT_SCHEMA_VERSION: u32 = 2;

/// Expected vector dimensionality for `episodic_memory` embeddings.
pub const EMBEDDING_DIM: usize = 384;
