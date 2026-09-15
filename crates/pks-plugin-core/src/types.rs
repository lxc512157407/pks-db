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

#[cfg(test)]
mod tests {
    use super::*;

    /// is_lower_snake_case 边界测试
    #[test]
    fn test_is_lower_snake_case_valid() {
        // 合法：小写字母开头，后续小写+数字+下划线
        assert!(is_lower_snake_case("abc"));
        assert!(is_lower_snake_case("abc123"));
        assert!(is_lower_snake_case("abc_123"));
        assert!(is_lower_snake_case("a"));
        assert!(is_lower_snake_case("a1b2c3"));
    }

    #[test]
    fn test_is_lower_snake_case_invalid() {
        // 非法：首字母大写/数字/空/其他字符
        assert!(!is_lower_snake_case("Abc"));
        assert!(!is_lower_snake_case("123abc"));
        assert!(!is_lower_snake_case(""));
        assert!(!is_lower_snake_case("abc-def"));
        assert!(!is_lower_snake_case("abc.Def"));
    }

    /// is_valid_plugin_name 完整矩阵（registry 测试只覆盖部分）
    #[test]
    fn test_is_valid_plugin_name_exhaustive() {
        // 合法名称
        assert!(is_valid_plugin_name("protocol:pks.dsqp"));
        assert!(is_valid_plugin_name("storage:pks.bitcask"));
        assert!(is_valid_plugin_name("security:pks.sm_crypto"));
        assert!(is_valid_plugin_name("observability:pks.metrics"));
        assert!(is_valid_plugin_name("optimizer:pks.cost"));
        assert!(is_valid_plugin_name("index:pks.rtree"));
        assert!(is_valid_plugin_name("embedding:vendor.plugin_2"));
        // 数字开头vendor（is_lower_snake_case 要求首字符为小写字母）
        assert!(!is_valid_plugin_name("index:0pks.alpha"));

        // 非法名称
        assert!(!is_valid_plugin_name("")); // 空
        assert!(!is_valid_plugin_name("protocol")); // 缺vendor.name
        assert!(!is_valid_plugin_name("protocol:")); // 缺vendor.name
        assert!(!is_valid_plugin_name("protocol:pks")); // 缺name
        assert!(!is_valid_plugin_name("protocol:pks.")); // name空
        assert!(!is_valid_plugin_name("protocol:."));
        assert!(!is_valid_plugin_name("unknown:pks.alpha")); // 未知category
        assert!(!is_valid_plugin_name("PROTOCOL:pks.alpha")); // category大写
        assert!(!is_valid_plugin_name("protocol:Pks.alpha")); // vendor大写
        assert!(!is_valid_plugin_name("protocol:pks.Alpha")); // name大写
        assert!(!is_valid_plugin_name("protocol:pks.alpha ")); // 尾部空格
        assert!(!is_valid_plugin_name(" protocol:pks.alpha")); // 头部空格
    }

    /// RegistryError Display 格式化
    #[test]
    fn test_registry_error_display() {
        let err = RegistryError::NotFound("test_plugin".to_string());
        assert!(err.to_string().contains("test_plugin"));
        assert!(err.to_string().contains("not found"));

        let err = RegistryError::InvalidName("bad name".to_string());
        assert!(err.to_string().contains("bad name"));
        assert!(err.to_string().contains("invalid"));

        let err = RegistryError::LockPoisoned("write lock".to_string());
        assert!(err.to_string().contains("poisoned"));

        let err = RegistryError::NameConflict(
            "plugin:x.y".to_string(),
            (1, 2, 3),
            (2, 0, 0),
        );
        let s = err.to_string();
        assert!(s.contains("plugin:x.y"));
        assert!(s.contains("v1.2.3"));
        assert!(s.contains("v2.0.0"));
    }

    /// PluginCategory 变体完整性
    #[test]
    fn test_plugin_category_variants() {
        // 确认所有分类都可访问
        let _ = PluginCategory::Protocol;
        let _ = PluginCategory::Storage;
        let _ = PluginCategory::Security;
        let _ = PluginCategory::Observability;
        let _ = PluginCategory::Optimizer;
        let _ = PluginCategory::Index;
        let _ = PluginCategory::Embedding;

        // 确认可比较
        assert_eq!(PluginCategory::Protocol, PluginCategory::Protocol);
        assert_ne!(PluginCategory::Protocol, PluginCategory::Storage);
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
