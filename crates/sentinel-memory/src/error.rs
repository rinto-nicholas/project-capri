use thiserror::Error;

#[derive(Debug, Error)]
pub enum MemoryError {
    #[error("unable to resolve OS-native path: {0}")]
    PathResolution(String),

    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Protobuf decode error: {0}")]
    ProtoDecode(#[from] prost::DecodeError),

    #[error("invalid embedding dimensionality: expected {expected}, got {actual}")]
    InvalidEmbeddingDimension { expected: usize, actual: usize },

    #[error("invalid embedding value at index {index}: non-finite float")]
    NonFiniteEmbedding { index: usize },

    #[error("invalid vault snapshot: {0}")]
    InvalidSnapshot(String),
}
