//! Plugin 模块边界异常值测试
//!
//! 测试目标：发现 Plugin 模块的边界值和异常处理漏洞
//! 覆盖范围：
//!   - 插件注册/注销
//!   - 插件类别查询
//!   - 错误处理
//!   - 边界值
//!
//! 铁律 16/17：集成测试放 tests/，AAA + 精确断言

use pks_db::plugin::{PluginCategory, PluginRegistry, RegistryError, is_valid_plugin_name};
use rstest::rstest;

#[cfg(test)]
mod plugin_name_validation_tests {
    use super::*;

    /// 测试：有效插件名称
    #[rstest]
    #[case("storage:pks.bitcask")]
    #[case("protocol:pks.dsqp")]
    #[case("security:pks.sm_crypto")]
    #[case("index:pks.hnsw")]
    fn test_valid_plugin_names(#[case] name: &str) {
        assert!(is_valid_plugin_name(name), "有效插件名应通过验证: {}", name);
    }

    /// 测试：无效插件名称
    #[rstest]
    #[case("")]
    #[case("invalid")]
    #[case("storage:pks")]
    #[case("storage::pks.bitcask")]
    #[case("unknown:pks.bitcask")]
    fn test_invalid_plugin_names(#[case] name: &str) {
        assert!(!is_valid_plugin_name(name), "无效插件名应被拒绝: {}", name);
    }

    /// 测试：超长插件名称
    #[test]
    fn test_very_long_plugin_name() {
        let long_name = "a".repeat(10000);
        // 超长名称应该被正确处理
        let _ = is_valid_plugin_name(&long_name);
    }

    /// 测试：Unicode 插件名称
    #[test]
    fn test_unicode_plugin_names() {
        let unicode_names = vec![
            "插件",
            "plugin_🚀",
            "テスト",
        ];

        for name in unicode_names {
            // Unicode 名称应该被正确处理
            let _ = is_valid_plugin_name(name);
        }
    }
}

#[cfg(test)]
mod plugin_category_tests {
    use super::*;

    /// 测试：插件类别枚举
    #[test]
    fn test_plugin_categories() {
        let categories = vec![
            PluginCategory::Storage,
            PluginCategory::Protocol,
            PluginCategory::Security,
            PluginCategory::Index,
            PluginCategory::Optimizer,
            PluginCategory::Observability,
        ];

        // 所有类别应该可正常创建
        assert_eq!(categories.len(), 6);
    }

    /// 测试：类别比较
    #[test]
    fn test_category_comparison() {
        assert_eq!(PluginCategory::Storage, PluginCategory::Storage);
        assert_ne!(PluginCategory::Storage, PluginCategory::Protocol);
    }
}

#[cfg(test)]
mod plugin_registry_tests {
    use super::*;

    /// 测试：创建空注册表
    #[test]
    fn test_create_empty_registry() {
        let registry = PluginRegistry::new();

        assert_eq!(registry.count(), 0, "空注册表应无插件");
        assert!(registry.list().is_empty(), "空注册表列表应为空");
    }

    /// 测试：创建带默认插件的注册表
    #[test]
    fn test_create_registry_with_defaults() {
        let registry = PluginRegistry::with_defaults();

        // 默认注册表应有插件
        assert!(registry.count() > 0, "默认注册表应有插件");
    }

    /// 测试：查询不存在的插件
    #[test]
    fn test_query_nonexistent_plugin() {
        let registry = PluginRegistry::new();

        assert!(!registry.contains("nonexistent"), "不存在的插件应返回 false");
        assert!(registry.version("nonexistent").is_none(), "不存在的插件应无版本");
        assert!(registry.category_of("nonexistent").is_none(), "不存在的插件应无类别");
    }

    /// 测试：列出空注册表
    #[test]
    fn test_list_empty_registry() {
        let registry = PluginRegistry::new();

        let list = registry.list();
        assert!(list.is_empty(), "空注册表列表应为空");
    }

    /// 测试：按类别查询空注册表
    #[test]
    fn test_get_by_category_empty_registry() {
        let registry = PluginRegistry::new();

        let plugins = registry.get_by_category(PluginCategory::Storage);
        assert!(plugins.is_empty(), "空注册表按类别查询应返回空");
    }

    /// 测试：注销不存在的插件
    #[test]
    fn test_unregister_nonexistent_plugin() {
        let registry = PluginRegistry::new();

        let result = registry.unregister("nonexistent");
        assert!(result.is_err(), "注销不存在的插件应返回错误");
    }

    /// 测试：默认注册表包含的插件
    #[test]
    fn test_default_registry_plugins() {
        let registry = PluginRegistry::with_defaults();

        // 默认注册表应包含存储插件
        let storage_plugins = registry.get_by_category(PluginCategory::Storage);
        assert!(!storage_plugins.is_empty(), "默认注册表应有存储插件");
    }

    /// 测试：插件计数
    #[test]
    fn test_plugin_count() {
        let registry = PluginRegistry::with_defaults();

        let count = registry.count();
        let list = registry.list();

        assert_eq!(count, list.len(), "计数应与列表长度一致");
    }

    /// 测试：插件包含检查
    #[test]
    fn test_plugin_contains() {
        let registry = PluginRegistry::with_defaults();

        let list = registry.list();
        for name in &list {
            assert!(registry.contains(name), "列表中的插件应被包含检查返回 true");
        }
    }
}

#[cfg(test)]
mod plugin_registry_error_tests {
    use super::*;

    /// 测试：RegistryError 枚举
    #[test]
    fn test_registry_error_variants() {
        let errors = vec![
            RegistryError::NotFound("test".to_string()),
            RegistryError::InvalidName("test".to_string()),
            RegistryError::LockPoisoned("test".to_string()),
        ];

        // 所有错误变体应可正常创建
        assert_eq!(errors.len(), 3);
    }

    /// 测试：错误消息
    #[test]
    fn test_error_display() {
        let error = RegistryError::NotFound("test".to_string());
        let message = format!("{}", error);
        assert!(!message.is_empty(), "错误消息不应为空");
    }
}
