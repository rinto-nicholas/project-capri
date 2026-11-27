use thiserror::Error;

#[derive(Debug, Error)]
pub enum ObserverError {
    #[error("memory store error: {0}")]
    Memory(#[from] sentinel_memory::MemoryError),

    #[error("window sampler error: {0}")]
    Sampler(String),

    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),
}
