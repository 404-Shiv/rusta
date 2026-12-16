use thiserror::Error;

/// Errors returned by RUSTA during dataset loading, profiling, and reporting.
#[derive(Debug, Error)]
pub enum RustaError {
    #[error("File not found: {0}")]
    FileNotFound(String),

    #[error("Path is not a regular file: {0}")]
    NotAFile(String),

    #[error("CSV dataset is empty: {0}")]
    EmptyFile(String),

    #[error("CSV dataset has no data rows: {0}")]
    NoDataRows(String),

    #[error("CSV dataset has no columns: {0}")]
    NoColumns(String),

    #[error("Invalid delimiter '{0}': delimiter must be a single ASCII byte")]
    InvalidDelimiter(String),

    #[error("Failed to read CSV file '{path}': {source}")]
    CsvReadError {
        path: String,
        #[source]
        source: csv::Error,
    },

    #[error("I/O error for '{path}': {source}")]
    IoError {
        path: String,
        #[source]
        source: std::io::Error,
    },

    #[error("Serialization error: {0}")]
    SerializationError(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, RustaError>;
