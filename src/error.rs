/// PKS-DB 分层错误类型
///
/// 错误按层级分类：协议/配置/存储/引擎/事务/插件/安全/IO/序列化/内部。
/// 所有内部错误最终统一为 PksError，供上层以 PksResult<T> 处理。
///
/// 铁律 19（错误链 Display/Debug 分离）：
/// - 带 `#[from]` 的变体自动实现 `source()`，保留完整错误链
/// - Display 输出用户友好消息（不含内部路径）
/// - Debug 输出完整结构（含 source 因果链）
///
/// B64 设计决策（铁律 19 审查结论）：
/// - `StorageError(String)` 等 String 变体是叶子错误——当前实现中底层错误
///   通过 `format!("{}", e)` 拍平为字符串，source 链已丢失。
///   未来应将常见底层错误（DataFusionError/ArrowError/IoError）升级为 `#[from]` 变体。
/// - `Io(#[from] std::io::Error)` 等 `#[from]` 变体保留完整 source 链
/// - 若需保留底层 error 对象的 source 链，应使用 `#[from]` 变体而非 String 变体
use thiserror::Error;

#[derive(Error, Debug)]
pub enum PksError {
    // 协议与请求层
    #[error("无效的 DSQP 操作: {0}")]
    InvalidOperation(String),

    #[error("DSQP 校验失败: {0}")]
    ValidationError(String),

    #[error("过滤器格式错误: {0}")]
    InvalidFilter(String),

    // 配置层
    /// 纯校验消息（无底层 source）
    #[error("配置错误: {0}")]
    ConfigError(String),

    /// 包装 toml 解析错误，保留 source 链（铁律 19）
    #[error("配置解析错误")]
    ConfigParse(#[from] toml::de::Error),

    /// 包装 toml 序列化错误，保留 source 链（铁律 19）
    #[error("配置序列化错误")]
    ConfigSerialize(#[from] toml::ser::Error),

    /// 包装 postcard 序列化/反序列化错误，保留 source 链（铁律 19）
    ///
    /// 用于操作层二进制持久化（saga 日志 / config 层级 / schema 元数据），
    /// 经 `pks_codec` 适配层统一入口触发。
    /// Display 输出"操作层序列化错误"（用户友好），
    /// Debug 输出完整 postcard::Error 链（开发者可追溯根因）。
    #[error("操作层序列化错误")]
    Postcard(#[from] postcard::Error),

    // 元数据层
    #[error("表不存在: {0}")]
    TableNotFound(String),

    #[error("字段不存在: {0}")]
    FieldNotFound(String),

    #[error("表定义错误: {0}")]
    TableDefinitionError(String),

    #[error("类型不匹配: 字段 {field} 期望 {expected}, 得到 {actual}")]
    TypeMismatch {
        field: String,
        expected: String,
        actual: String,
    },

    // 存储与引擎层
    #[error("存储引擎错误: {0}")]
    StorageError(String),

    #[error("数据库错误: {0}")]
    DatabaseError(String),

    #[error("容量超限: {0}")]
    CapacityExceeded(String),

    // DataFusion / Arrow 错误（仅在 datafusion-integration feature 下使用）
    /// 包装 datafusion::common::DataFusionError，保留 source 链（铁律 19）
    #[error("DataFusion 错误: {0}")]
    #[cfg(feature = "datafusion-integration")]
    DataFusion(#[from] datafusion::common::DataFusionError),

    /// 包装 Arrow 错误，保留 source 链（铁律 19）
    #[error("Arrow 错误: {0}")]
    #[cfg(feature = "datafusion-integration")]
    ArrowError(#[from] datafusion::arrow::error::ArrowError),

    /// 包装 reqwest 错误，保留 source 链（铁律 19）
    #[error("HTTP 请求失败: {0}")]
    #[cfg(feature = "datafusion-integration")]
    Reqwest(#[from] reqwest::Error),

    /// 包装 calamine 错误，保留 source 链（铁律 19）
    #[error("文件解析错误: {0}")]
    #[cfg(feature = "datafusion-integration")]
    Calamine(#[from] calamine::Error),

    // 事务层
    #[error("事务错误: {0}")]
    TransactionError(String),

    // 插件层（为 Plan 6 插件化预留）
    #[error("插件错误: {0}")]
    PluginError(String),

    // 安全层
    #[error("权限不足: {0}")]
    PermissionDenied(String),

    #[error("密码学错误: {0}")]
    CryptoError(String),

    // 序列化与 IO 层
    /// 带 context 的 JSON 错误消息（手动构造，保留上下文）
    #[error("JSON 序列化错误: {0}")]
    JsonError(String),

    /// 包装 serde_json::Error，保留 source 链（铁律 19）
    #[error("JSON 序列化错误")]
    Json(#[from] serde_json::Error),

    /// 带 context 的 IO 错误消息（手动构造，保留上下文）
    #[error("IO 错误: {0}")]
    IoError(String),

    /// 包装 std::io::Error，保留 source 链（铁律 19）
    #[error("IO 错误")]
    Io(#[from] std::io::Error),

    /// 带操作上下文的 IO 错误：context 描述"做什么"，source 保留底层 io::Error 源链（铁律 19）
    #[error("{context}")]
    IoContext {
        context: String,
        #[source]
        source: std::io::Error,
    },

    // 内部错误
    #[error("内部错误: {0}")]
    Internal(String),

    /// 功能未实现（用于 trait 默认实现）
    #[error("功能未实现: {0}")]
    NotImplemented(String),

    /// 包装 bitcask 引擎错误，保留 source 链（铁律 19）
    #[error("Bitcask 引擎错误: {0}")]
    BitcaskEngine(#[from] crate::storage::bitcask::EngineError),
}

pub type PksResult<T> = Result<T, PksError>;
