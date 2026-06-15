use std::error::Error;
use std::fmt;
use std::io;

#[derive(Debug)]
pub enum EngineError {
    Io(io::Error),
    Corrupted { offset: u64, reason: String },
    InvalidConfig(String),
    NamespaceNotFound(String),
    NamespaceExists(String),
    KeyNotFound,
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "IO: {}", e),
            Self::Corrupted { offset, reason } => {
                write!(f, "corrupted at offset {}: {}", offset, reason)
            }
            Self::InvalidConfig(s) => write!(f, "invalid config: {}", s),
            Self::NamespaceNotFound(s) => write!(f, "namespace not found: {}", s),
            Self::NamespaceExists(s) => write!(f, "namespace already exists: {}", s),
            Self::KeyNotFound => write!(f, "key not found"),
        }
    }
}

impl Error for EngineError {}

impl From<io::Error> for EngineError {
    fn from(e: io::Error) -> Self {
        EngineError::Io(e)
    }
}

pub type EngineResult<T> = Result<T, EngineError>;
