//! 插件系统通用类型
//!
//! 包含插件分类、错误类型、名称校验等公共定义。

/// 插件分类枚举
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PluginCategory {
    /// 协议插件（DSQP 等）
    Protocol,
    /// 存储引擎插件（Bitcask、PAX 等）
    Storage,
    /// 安全插件（国密、TLS 等）
    Security,
    /// 可观测性插件（metrics、tracing 等）
    Observability,
    /// 查询优化器插件
    Optimizer,
    /// 索引插件（HNSW、DiskANN、BM25 等）
    Index,
    /// Embedding 插件（向量化服务）
    Embedding,
}

/// 插件注册中心错误
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistryError {
    /// 同名插件已注册（名称，已有版本，新版本）
    NameConflict(String, (u32, u32, u32), (u32, u32, u32)),
    /// 插件未找到
    NotFound(String),
    /// 无效的插件名称
    InvalidName(String),
    /// 锁中毒（内部 RwLock 被 panic 污染）
    LockPoisoned(String),
}

impl std::fmt::Display for RegistryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NameConflict(name, old, new) => write!(
                f,
                "plugin name conflict: '{}' (existing v{}.{}.{}, trying to register v{}.{}.{})",
                name, old.0, old.1, old.2, new.0, new.1, new.2
            ),
            Self::NotFound(name) => write!(f, "plugin not found: '{}'", name),
            Self::InvalidName(name) => write!(f, "invalid plugin name: '{}'", name),
            Self::LockPoisoned(ctx) => write!(f, "plugin registry lock poisoned: {}", ctx),
        }
    }
}

// 铁律 19：错误链必须显式实现 source()，禁止空 impl {}
impl std::error::Error for RegistryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        // 叶子错误：RegistryError 所有变体均为注册表自身产生，无内层错误
        None
    }
}

/// 铁律 25 插件名格式校验
///
/// 格式：`<category>:<vendor>.<name>`
/// category ∈ {protocol, storage, security, observability, optimizer, index}
/// vendor/name ∈ [a-z][a-z0-9_]*
pub fn is_valid_plugin_name(name: &str) -> bool {
    // 找到冒号分隔 category
    let Some((category, rest)) = name.split_once(':') else {
        return false;
    };
    const VALID_CATEGORIES: &[&str] = &[
        "protocol",
        "storage",
        "security",
        "observability",
        "optimizer",
        "index",
        "embedding",
    ];
    if !VALID_CATEGORIES.contains(&category) {
        return false;
    }
    // 找到点分隔 vendor 和 name
    let Some((vendor, plugin_name)) = rest.split_once('.') else {
        return false;
    };
    is_lower_snake_case(vendor) && is_lower_snake_case(plugin_name)
}

/// 检查是否为小写 snake_case（首字母小写字母，后续小写字母+数字+下划线）
fn is_lower_snake_case(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}
