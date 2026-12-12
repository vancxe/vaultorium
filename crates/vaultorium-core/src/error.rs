use std::fmt;

#[derive(Debug, Clone)]
pub struct CoreError {
    pub code: String,
    pub message: String,
}

impl CoreError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid_params", message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new("not_found", message)
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new("conflict", message)
    }

    pub fn read_only(message: impl Into<String>) -> Self {
        Self::new("read_only", message)
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new("unsupported", message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new("internal", message)
    }

    pub fn io(path: impl AsRef<std::path::Path>, error: std::io::Error) -> Self {
        Self::new("io", format!("{}: {}", path.as_ref().display(), error))
    }

    #[allow(dead_code)]
    pub fn model_missing(message: impl Into<String>) -> Self {
        Self::new("model_missing", message)
    }

    #[allow(dead_code)]
    pub fn stale_index(message: impl Into<String>) -> Self {
        Self::new("stale_index", message)
    }
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for CoreError {}

pub type Result<T> = std::result::Result<T, CoreError>;
