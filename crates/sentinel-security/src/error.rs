use thiserror::Error;

#[derive(Debug, Error)]
pub enum SecurityError {
    #[error("memory store error: {0}")]
    Memory(#[from] sentinel_memory::MemoryError),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("binary parse error: {0}")]
    BinaryParse(#[from] goblin::error::Error),
}
