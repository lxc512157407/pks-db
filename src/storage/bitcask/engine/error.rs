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
    NamespaceIdExhausted,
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
            Self::NamespaceIdExhausted => write!(f, "namespace id exhausted"),
            Self::KeyNotFound => write!(f, "key not found"),
        }
    }
}

impl Error for EngineError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for EngineError {
    fn from(e: io::Error) -> Self {
        EngineError::Io(e)
    }
}

/// 支持从 PksError 转换，使 engine 模块中调用 format::encode_* 的 `?` 操作符可用
impl From<crate::error::PksError> for EngineError {
    fn from(e: crate::error::PksError) -> Self {
        match e {
            crate::error::PksError::StorageError(msg) => EngineError::Corrupted {
                offset: 0,
                reason: msg,
            },
            other => EngineError::Corrupted {
                offset: 0,
                reason: format!("{:?}", other),
            },
        }
    }
}

pub type EngineResult<T> = Result<T, EngineError>;
