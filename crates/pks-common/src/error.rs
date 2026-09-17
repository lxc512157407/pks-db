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
    #[error("invalid DSQP operation: {0}")]
    InvalidOperation(String),

    #[error("DSQP validation failed: {0}")]
    ValidationError(String),

    /// 主键冲突（DSQP §四错误码表 DUPLICATE_KEY；此前混入 ValidationError
    /// 导致协议面 error_code 恒为 INVALID_REQUEST）
    #[error("duplicate primary key: {0}")]
    DuplicateKey(String),

    #[error("invalid filter format: {0}")]
    InvalidFilter(String),

    // 配置层
    /// 纯校验消息（无底层 source）
    #[error("config error: {0}")]
    ConfigError(String),

    /// 包装 toml 解析错误，保留 source 链（铁律 19）
    #[error("config parse error")]
    ConfigParse(#[from] toml::de::Error),

    /// 包装 toml 序列化错误，保留 source 链（铁律 19）
    #[error("config serialization error")]
    ConfigSerialize(#[from] toml::ser::Error),

    /// 包装 postcard 序列化/反序列化错误，保留 source 链（铁律 19）
    ///
    /// 用于操作层二进制持久化（saga 日志 / config 层级 / schema 元数据），
    /// 经 `pks_codec` 适配层统一入口触发。
    /// Display 输出"操作层序列化错误"（用户友好），
    /// Debug 输出完整 postcard::Error 链（开发者可追溯根因）。
    #[error("operation-layer serialization error")]
    Postcard(#[from] postcard::Error),

    // 元数据层
    #[error("table not found: {0}")]
    TableNotFound(String),

    #[error("field not found: {0}")]
    FieldNotFound(String),

    #[error("table definition error: {0}")]
    TableDefinitionError(String),

    #[error("type mismatch: field {field} expected {expected}, got {actual}")]
    TypeMismatch {
        field: String,
        expected: String,
        actual: String,
    },

    // 存储与引擎层
    #[error("storage engine error: {0}")]
    StorageError(String),

    #[error("database error: {0}")]
    DatabaseError(String),

    #[error("capacity exceeded: {0}")]
    CapacityExceeded(String),

    // DataFusion / Arrow 错误（仅在 datafusion-integration feature 下使用）
    /// 包装 datafusion::common::DataFusionError，保留 source 链（铁律 19）
    #[error("DataFusion error: {0}")]
    #[cfg(feature = "datafusion-integration")]
    DataFusion(#[from] datafusion::common::DataFusionError),

    /// 包装 Arrow 错误，保留 source 链（铁律 19）
    #[error("Arrow error: {0}")]
    #[cfg(feature = "datafusion-integration")]
    ArrowError(#[from] datafusion::arrow::error::ArrowError),

    /// 包装 reqwest 错误，保留 source 链（铁律 19）
    #[error("HTTP request failed: {0}")]
    #[cfg(feature = "datafusion-integration")]
    Reqwest(#[from] reqwest::Error),

    /// 包装 calamine 错误，保留 source 链（铁律 19）
    /// excel-import 独立门控：embedded 核心 SQL 不需要 Excel 导入
    #[error("file parse error: {0}")]
    #[cfg(feature = "excel-import")]
    Calamine(#[from] calamine::Error),

    // 事务层
    #[error("transaction error: {0}")]
    TransactionError(String),

    // 插件层（为 Plan 6 插件化预留）
    #[error("plugin error: {0}")]
    PluginError(String),

    // 安全层
    #[error("permission denied: {0}")]
    PermissionDenied(String),

    #[error("cryptographic error: {0}")]
    CryptoError(String),

    // 序列化与 IO 层
    /// 带 context 的 JSON 错误消息（手动构造，保留上下文）
    #[error("JSON serialization error: {0}")]
    JsonError(String),

    /// 包装 serde_json::Error，保留 source 链（铁律 19）
    #[error("JSON serialization error")]
    Json(#[from] serde_json::Error),

    /// 带 context 的 IO 错误消息（手动构造，保留上下文）
    #[error("IO error: {0}")]
    IoError(String),

    /// 包装 std::io::Error，保留 source 链（铁律 19）
    #[error("IO error")]
    Io(#[from] std::io::Error),

    /// 带操作上下文的 IO 错误：context 描述"做什么"，source 保留底层 io::Error 源链（铁律 19）
    /// Display 输出 context + source 链，便于排查（plan41 §11.12）
    #[error("{context}: {source}")]
    IoContext {
        context: String,
        #[source]
        source: std::io::Error,
    },

    // 内部错误
    #[error("internal error: {0}")]
    Internal(String),

    /// 功能未实现（用于 trait 默认实现）
    #[error("not implemented: {0}")]
    NotImplemented(String),

    /// 包装 bitcask 引擎错误，保留 source 链（铁律 19）。
    /// Plan34 破环#1：负载从具体 EngineError 改为 trait 对象——error 将迁 pks-common，
    /// 不可依赖 storage；From<EngineError> 转换移至 bitcask/engine/error.rs
    /// （orphan 规则允许：EngineError 为本地类型）。`?`/`.into()` 传播点零改动。
    #[error("Bitcask engine error: {0}")]
    BitcaskEngine(#[source] Box<dyn std::error::Error + Send + Sync + 'static>),
}

impl PksError {
    /// 稳定错误码（程序化判断契约；铁律：码一经发布不可复用/改义，消息文本可本地化）。
    ///
    /// 分类前缀：GENERAL / VALIDATION / CONFIG / CODEC / STORAGE / TXN / PLUGIN /
    /// AUTH / CRYPTO / IO / INTERNAL / QUERY / NET / DOC（设计见 docs/i18n-design.md）。
    /// 客户端与测试应断言 `code()` 而非消息文本——消息随语言/措辞变化，码不变。
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidOperation(_) => "PKS-GENERAL-0001",
            Self::ValidationError(_) => "PKS-VALIDATION-0001",
            Self::DuplicateKey(_) => "PKS-VALIDATION-0003",
            Self::InvalidFilter(_) => "PKS-VALIDATION-0002",
            Self::ConfigError(_) => "PKS-CONFIG-0001",
            Self::ConfigParse(_) => "PKS-CONFIG-0002",
            Self::ConfigSerialize(_) => "PKS-CONFIG-0003",
            Self::Postcard(_) => "PKS-CODEC-0001",
            Self::TableNotFound(_) => "PKS-STORAGE-0001",
            Self::FieldNotFound(_) => "PKS-STORAGE-0002",
            Self::TableDefinitionError(_) => "PKS-STORAGE-0003",
            Self::TypeMismatch { .. } => "PKS-STORAGE-0004",
            Self::StorageError(_) => "PKS-STORAGE-0005",
            Self::DatabaseError(_) => "PKS-STORAGE-0006",
            Self::CapacityExceeded(_) => "PKS-STORAGE-0007",
            #[cfg(feature = "datafusion-integration")]
            Self::DataFusion(_) => "PKS-QUERY-0001",
            #[cfg(feature = "datafusion-integration")]
            Self::ArrowError(_) => "PKS-QUERY-0002",
            #[cfg(feature = "datafusion-integration")]
            Self::Reqwest(_) => "PKS-NET-0001",
            #[cfg(feature = "excel-import")]
            Self::Calamine(_) => "PKS-DOC-0001",
            Self::TransactionError(_) => "PKS-TXN-0001",
            Self::PluginError(_) => "PKS-PLUGIN-0001",
            Self::PermissionDenied(_) => "PKS-AUTH-0001",
            Self::CryptoError(_) => "PKS-CRYPTO-0001",
            Self::JsonError(_) => "PKS-CODEC-0002",
            Self::Json(_) => "PKS-CODEC-0003",
            Self::IoError(_) => "PKS-IO-0001",
            Self::Io(_) => "PKS-IO-0002",
            Self::IoContext { .. } => "PKS-IO-0003",
            Self::Internal(_) => "PKS-INTERNAL-0001",
            Self::NotImplemented(_) => "PKS-INTERNAL-0002",
            Self::BitcaskEngine(_) => "PKS-STORAGE-0008",
        }
    }

    /// 错误是否瞬态（重试可能成功）——幂等缓存错误分类缓存依据。
    ///
    /// 瞬态（不缓存错误响应，清 sentinel 允许重试重新执行）：
    /// IO / 容量超限 / 事务冲突 / 网络 / 存储引擎抖动 / Internal（垃圾桶
    /// 无法定性，保守按瞬态）。
    ///
    /// 确定性（缓存错误响应，同 key 重试直接返回同样错误、免重执行）：
    /// 请求校验 / 表字段不存在 / 类型不匹配 / 权限拒绝 / 配置错误 /
    /// NotImplemented / 序列化格式错误——重试一万次结果相同。
    ///
    /// 未知默认瞬态：错不缓存的最坏代价是重复执行（幂等语义本就允许），
    /// 错误缓存的最坏代价是瞬态故障被钉死成"永久错误"——宁可前者。
    pub fn is_transient(&self) -> bool {
        if matches!(
            self,
            Self::IoError(_)
                | Self::Io(_)
                | Self::IoContext { .. }
                | Self::CapacityExceeded(_)
                | Self::TransactionError(_)
                | Self::StorageError(_)
                | Self::DatabaseError(_)
                | Self::Internal(_)
                | Self::BitcaskEngine(_)
                | Self::PluginError(_)
                | Self::JsonError(_)
                | Self::Json(_)
                | Self::Postcard(_)
                | Self::CryptoError(_)
        ) {
            return true;
        }
        // matches! 宏内不能放 #[cfg] 属性（宏规则不期望 `#`），feature 门控
        // 变体拆到独立 if 里。
        #[cfg(feature = "datafusion-integration")]
        if matches!(
            self,
            Self::DataFusion(_) | Self::ArrowError(_) | Self::Reqwest(_)
        ) {
            return true;
        }
        #[cfg(feature = "excel-import")]
        if matches!(self, Self::Calamine(_)) {
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 锁定默认 feature 下全部变体的错误码唯一性与格式。
    /// （datafusion-integration 门控变体的码在 i18n S4 CI 门禁中全覆盖。）
    /// DuplicateKey 错误码契约（此前唯一性矩阵漏列该变体）：
    /// 码 = PKS-VALIDATION-0003，与 ValidationError(0001)/InvalidFilter(0002) 不同码。
    #[test]
    fn duplicate_key_has_distinct_code() {
        assert_eq!(PksError::DuplicateKey("k".into()).code(), "PKS-VALIDATION-0003");
        assert_ne!(
            PksError::DuplicateKey("k".into()).code(),
            PksError::ValidationError("k".into()).code()
        );
        assert_ne!(
            PksError::DuplicateKey("k".into()).code(),
            PksError::InvalidFilter("k".into()).code()
        );
    }

    /// is_transient 瞬态矩阵（true 侧）：IO/容量/事务/存储/引擎/Internal/
    /// 序列化/加密/插件——重试可能成功，幂等缓存不得缓存其错误响应。
    #[test]
    fn is_transient_true_variants() {
        let transient: Vec<PksError> = vec![
            PksError::IoError("disk".into()),
            PksError::Io(std::io::Error::other("x")),
            PksError::IoContext { context: "ctx".into(), source: std::io::Error::other("y") },
            PksError::CapacityExceeded("full".into()),
            PksError::TransactionError("conflict".into()),
            PksError::StorageError("jitter".into()),
            PksError::DatabaseError("db".into()),
            PksError::Internal("misc".into()),
            PksError::BitcaskEngine(Box::new(std::io::Error::other("engine"))),
            PksError::PluginError("plugin".into()),
            PksError::JsonError("bad json".into()),
            PksError::Json(serde_json::from_str::<i32>("\"x\"").unwrap_err()),
            PksError::Postcard(postcard::from_bytes::<u32>(&[]).unwrap_err()),
            PksError::CryptoError("mac".into()),
        ];
        for e in &transient {
            assert!(e.is_transient(), "{:?} 应为瞬态", e);
        }
    }

    /// is_transient 确定性矩阵（false 侧）：请求校验/缺表缺字段/类型不匹配/
    /// 权限/配置/NotImplemented——重试一万次结果相同，幂等缓存可缓存错误响应。
    #[test]
    fn is_transient_false_variants() {
        let deterministic: Vec<PksError> = vec![
            PksError::InvalidOperation("op".into()),
            PksError::ValidationError("bad".into()),
            PksError::DuplicateKey("dup".into()),
            PksError::InvalidFilter("filter".into()),
            PksError::ConfigError("cfg".into()),
            PksError::ConfigParse(toml::from_str::<toml::Table>("a = =").unwrap_err()),
            PksError::ConfigSerialize(toml::to_string(&toml::Value::Float(f64::NAN)).unwrap_err()),
            PksError::TableNotFound("t".into()),
            PksError::FieldNotFound("f".into()),
            PksError::TableDefinitionError("def".into()),
            PksError::TypeMismatch { field: "f".into(), expected: "i64".into(), actual: "str".into() },
            PksError::PermissionDenied("denied".into()),
            PksError::NotImplemented("todo".into()),
        ];
        for e in &deterministic {
            assert!(!e.is_transient(), "{:?} 应为确定性（可缓存错误）", e);
        }
    }

    /// 铁律 19：包装型变体保留 source 链（Io/IoContext/BitcaskEngine）。
    #[test]
    fn wrapped_variants_preserve_source_chain() {
        use std::error::Error as _;

        let io = PksError::Io(std::io::Error::other("root"));
        assert!(io.source().is_some(), "Io 保留 source");

        let ctx = PksError::IoContext {
            context: "write wal".into(),
            source: std::io::Error::other("root"),
        };
        assert!(ctx.source().is_some(), "IoContext 保留 source");
        assert!(
            ctx.to_string().contains("write wal"),
            "IoContext Display 含 context: {ctx}"
        );

        let eng = PksError::BitcaskEngine(Box::new(std::io::Error::other("engine root")));
        assert!(eng.source().is_some(), "BitcaskEngine 保留 source");

        // 纯 String 叶子变体无 source（叶子错误语义）
        let leaf = PksError::StorageError("leaf".into());
        assert!(leaf.source().is_none(), "String 叶子变体无 source");
    }

    #[test]
    fn error_codes_are_unique_and_prefixed() {
        let io_err = std::io::Error::new(std::io::ErrorKind::Other, "test");
        let mut codes = vec![
            PksError::InvalidOperation(String::new()).code(),
            PksError::ValidationError(String::new()).code(),
            PksError::InvalidFilter(String::new()).code(),
            PksError::ConfigError(String::new()).code(),
            PksError::ConfigParse(toml::from_str::<toml::Table>("a = =").unwrap_err()).code(),
            PksError::ConfigSerialize(toml::to_string(&toml::Value::Float(f64::NAN)).unwrap_err()).code(),
            PksError::Postcard(postcard::from_bytes::<u32>(&[]).unwrap_err()).code(),
            PksError::TableNotFound(String::new()).code(),
            PksError::FieldNotFound(String::new()).code(),
            PksError::TableDefinitionError(String::new()).code(),
            PksError::TypeMismatch {
                field: String::new(),
                expected: String::new(),
                actual: String::new(),
            }
            .code(),
            PksError::StorageError(String::new()).code(),
            PksError::DatabaseError(String::new()).code(),
            PksError::CapacityExceeded(String::new()).code(),
            PksError::TransactionError(String::new()).code(),
            PksError::PluginError(String::new()).code(),
            PksError::PermissionDenied(String::new()).code(),
            PksError::CryptoError(String::new()).code(),
            PksError::JsonError(String::new()).code(),
            PksError::Json(serde_json::from_str::<i32>("\"x\"").unwrap_err()).code(),
            PksError::IoError(String::new()).code(),
            PksError::Io(io_err).code(),
            PksError::IoContext {
                context: String::new(),
                source: std::io::Error::new(std::io::ErrorKind::Other, "ctx"),
            }
            .code(),
            PksError::Internal(String::new()).code(),
            PksError::NotImplemented(String::new()).code(),
            PksError::BitcaskEngine(Box::new(std::io::Error::other(
                "test engine error",
            )))
            .code(),
        ];
        let total = codes.len();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), total, "错误码存在重复: {codes:?}");
        assert!(
            codes.iter().all(|c| c.starts_with("PKS-") && c.len() >= 9),
            "错误码格式非法: {codes:?}"
        );
    }
}

pub type PksResult<T> = Result<T, PksError>;
