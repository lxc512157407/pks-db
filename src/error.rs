/// PKS-DB 错误类型
use thiserror::Error;

#[derive(Error, Debug)]
pub enum PksError {
    #[error("无效的 DSQP 操作: {0}")]
    InvalidOperation(String),

    #[error("表不存在: {0}")]
    TableNotFound(String),

    #[error("字段不存在: {0}")]
    FieldNotFound(String),

    #[error("过滤器格式错误: {0}")]
    InvalidFilter(String),

    #[error("DSQP 校验失败: {0}")]
    ValidationError(String),

    #[error("存储引擎错误: {0}")]
    StorageError(String),

    #[error("数据库错误: {0}")]
    DatabaseError(String),

    #[error("事务错误: {0}")]
    TransactionError(String),

    #[error("表定义错误: {0}")]
    TableDefinitionError(String),

    #[error("JSON 序列化错误: {0}")]
    JsonError(String),

    #[error("IO 错误: {0}")]
    IoError(String),

    #[error("类型不匹配: 字段 {field} 期望 {expected}, 得到 {actual}")]
    TypeMismatch {
        field: String,
        expected: String,
        actual: String,
    },

    #[error("容量超限: {0}")]
    CapacityExceeded(String),

    #[error("权限不足: {0}")]
    PermissionDenied(String),
}

impl From<redb::StorageError> for PksError {
    fn from(e: redb::StorageError) -> Self { PksError::StorageError(e.to_string()) }
}
impl From<redb::DatabaseError> for PksError {
    fn from(e: redb::DatabaseError) -> Self { PksError::DatabaseError(e.to_string()) }
}
impl From<redb::CommitError> for PksError {
    fn from(e: redb::CommitError) -> Self { PksError::TransactionError(e.to_string()) }
}
impl From<redb::TableError> for PksError {
    fn from(e: redb::TableError) -> Self { PksError::TableDefinitionError(e.to_string()) }
}
impl From<redb::TransactionError> for PksError {
    fn from(e: redb::TransactionError) -> Self { PksError::TransactionError(e.to_string()) }
}
impl From<serde_json::Error> for PksError {
    fn from(e: serde_json::Error) -> Self { PksError::JsonError(e.to_string()) }
}
impl From<std::io::Error> for PksError {
    fn from(e: std::io::Error) -> Self { PksError::IoError(e.to_string()) }
}

pub type PksResult<T> = Result<T, PksError>;
