use serde_json::Value;

#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    #[error("storage error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid YAML: {0}")]
    Yaml(#[from] serde_yaml::Error),
    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
}

pub type Result<T, E = MemoryError> = std::result::Result<T, E>;

/// Stable, machine-readable error for MCP and CLI consumers.
impl MemoryError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Db(_) | Self::Io(_) => "internal",
            Self::Yaml(_) | Self::Json(_) | Self::Invalid(_) => "invalid_params",
            Self::NotFound(_) => "not_found",
            Self::Conflict(_) => "conflict",
        }
    }

    pub fn to_value(&self) -> Value {
        serde_json::json!({ "code": self.code(), "message": self.to_string() })
    }
}
