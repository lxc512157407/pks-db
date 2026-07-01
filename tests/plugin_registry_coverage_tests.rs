//! plugin/registry.rs 覆盖率测试（补充集成测试）
//!
//! 覆盖现有 #[cfg(test)] 未测的 public API：
//! register 冲突/幂等/非法名 / unregister / 生命周期计数

use pks_db::plugin::{Plugin, PluginCategory, PluginRegistry};
use pks_db::plugin::registry::RegistryError;
use std::sync::Arc;

/// 测试用插件实现
struct TestPlugin {
    name: &'static str,
    version: (u32, u32, u32),
    category: PluginCategory,
}

impl Plugin for TestPlugin {
    fn name(&self) -> &str {
        self.name
    }
    fn version(&self) -> (u32, u32, u32) {
        self.version
    }
    fn category(&self) -> PluginCategory {
        self.category
    }
}

fn make_plugin(name: &'static str, ver: (u32, u32, u32)) -> Arc<dyn Plugin> {
    Arc::new(TestPlugin {
        name,
        version: ver,
        category: PluginCategory::Index,
    })
}

// ═══════════════════════════════════════════════════════════════════
// 新建注册中心
// ═══════════════════════════════════════════════════════════════════

/// 新注册中心 count=0，list 为空
#[test]
fn new_registry_is_empty() {
    let reg = PluginRegistry::new();
    assert_eq!(reg.count(), 0);
    assert!(reg.list().is_empty());
    assert!(!reg.contains("any"));
}

/// Default 等同于 new
#[test]
fn default_registry_is_empty() {
    let reg = PluginRegistry::default();
    assert_eq!(reg.count(), 0);
}

// ═══════════════════════════════════════════════════════════════════
// register
// ═══════════════════════════════════════════════════════════════════

/// 注册后 count=1，contains=true，list 包含名称
#[test]
fn register_increments_count_and_updates_contains() {
    let reg = PluginRegistry::new();
    reg.register(make_plugin("index:pks.test1", (1, 0, 0)))
        .expect("注册应成功");
    assert_eq!(reg.count(), 1);
    assert!(reg.contains("index:pks.test1"));
    assert_eq!(reg.list(), vec!["index:pks.test1".to_string()]);
}

/// 同名同版本 → 幂等成功（不报错、不重复计数）
#[test]
fn register_same_name_same_version_is_idempotent() {
    let reg = PluginRegistry::new();
    reg.register(make_plugin("index:pks.dup", (1, 0, 0)))
        .expect("首次注册应成功");
    assert_eq!(reg.count(), 1);

    let result = reg.register(make_plugin("index:pks.dup", (1, 0, 0)));
    assert!(result.is_ok(), "同名同版本应幂等成功");
    assert_eq!(reg.count(), 1, "幂等注册不应重复计数");
}

/// 同名异版本 → 返回 NameConflict 错误
#[test]
fn register_same_name_different_version_returns_conflict() {
    let reg = PluginRegistry::new();
    reg.register(make_plugin("index:pks.conflict", (1, 0, 0)))
        .expect("首次注册应成功");

    let result = reg.register(make_plugin("index:pks.conflict", (2, 0, 0)));
    assert!(result.is_err(), "同名异版本应返回错误");
}

/// 空名称 → 返回错误
#[test]
fn register_empty_name_returns_error() {
    let reg = PluginRegistry::new();
    struct EmptyPlugin;
    impl Plugin for EmptyPlugin {
        fn name(&self) -> &str {
            ""
        }
        fn version(&self) -> (u32, u32, u32) {
            (1, 0, 0)
        }
        fn category(&self) -> PluginCategory {
            PluginCategory::Storage
        }
    }
    let result = reg.register(Arc::new(EmptyPlugin));
    assert!(result.is_err(), "空名称应返回错误");
}

/// 不满足铁律 25 格式的名称注册应返回 InvalidName，且不污染注册表。
#[test]
fn register_invalid_format_name_returns_invalid_name() {
    let reg = PluginRegistry::new();
    struct BadNamePlugin;
    impl Plugin for BadNamePlugin {
        fn name(&self) -> &str {
            "bad-name"
        }
        fn version(&self) -> (u32, u32, u32) {
            (1, 0, 0)
        }
        fn category(&self) -> PluginCategory {
            PluginCategory::Index
        }
    }

    let result = reg.register(Arc::new(BadNamePlugin));

    match result {
        Err(RegistryError::InvalidName(name)) => {
            assert_eq!(name, "bad-name", "错误应回显非法插件名");
        }
        other => panic!("期望 InvalidName 错误，实际: {other:?}"),
    }
    assert_eq!(reg.count(), 0, "非法插件名不应写入 registry");
}

// ═══════════════════════════════════════════════════════════════════
// unregister
// ═══════════════════════════════════════════════════════════════════

/// 注销已注册插件 → count 减 1
#[test]
fn unregister_removes_plugin() {
    let reg = PluginRegistry::new();
    reg.register(make_plugin("index:pks.rm", (1, 0, 0)))
        .unwrap();
    assert_eq!(reg.count(), 1);

    reg.unregister("index:pks.rm").expect("注销应成功");
    assert_eq!(reg.count(), 0);
    assert!(!reg.contains("index:pks.rm"));
}

/// 注销不存在的插件 → 返回错误
#[test]
fn unregister_not_found_returns_error() {
    let reg = PluginRegistry::new();
    let result = reg.unregister("index:pks.ghost");
    assert!(result.is_err(), "注销不存在插件应返回错误");
}

/// 注销后可以重新注册同名插件
#[test]
fn unregister_then_reregister_same_name_works() {
    let reg = PluginRegistry::new();
    reg.register(make_plugin("index:pks.recycle", (1, 0, 0)))
        .unwrap();
    reg.unregister("index:pks.recycle").unwrap();
    // 重新注册应成功
    let result = reg.register(make_plugin("index:pks.recycle", (2, 0, 0)));
    assert!(result.is_ok());
    assert_eq!(reg.count(), 1);
}

// ═══════════════════════════════════════════════════════════════════
// version / category_of
// ═══════════════════════════════════════════════════════════════════

/// version 返回已注册插件的版本
#[test]
fn version_returns_registered_version() {
    let reg = PluginRegistry::new();
    reg.register(make_plugin("index:pks.ver", (3, 2, 1)))
        .unwrap();
    assert_eq!(reg.version("index:pks.ver"), Some((3, 2, 1)));
    assert_eq!(reg.version("index:pks.nonexist"), None);
}

/// category_of 返回已注册分类
#[test]
fn category_of_returns_category() {
    let reg = PluginRegistry::new();
    let plugin = make_plugin("index:pks.cat", (1, 0, 0));
    reg.register(plugin).unwrap();
    assert_eq!(
        reg.category_of("index:pks.cat"),
        Some(PluginCategory::Index)
    );
    assert_eq!(reg.category_of("no.such.plugin"), None);
}

// ═══════════════════════════════════════════════════════════════════
// get_by_category
// ═══════════════════════════════════════════════════════════════════

/// get_by_category 按分类过滤
#[test]
fn get_by_category_filters_by_category() {
    let reg = PluginRegistry::new();

    struct StoragePlugin {
        name: &'static str,
    }
    impl Plugin for StoragePlugin {
        fn name(&self) -> &str {
            self.name
        }
        fn version(&self) -> (u32, u32, u32) {
            (1, 0, 0)
        }
        fn category(&self) -> PluginCategory {
            PluginCategory::Storage
        }
    }

    reg.register(Arc::new(StoragePlugin {
        name: "storage:pks.s1",
    }))
    .unwrap();
    reg.register(Arc::new(StoragePlugin {
        name: "storage:pks.s2",
    }))
    .unwrap();
    reg.register(make_plugin("index:pks.i1", (1, 0, 0)))
        .unwrap();

    let storage = reg.get_by_category(PluginCategory::Storage);
    assert_eq!(storage.len(), 2);
    assert!(storage.contains(&"storage:pks.s1".to_string()));

    let index = reg.get_by_category(PluginCategory::Index);
    assert_eq!(index.len(), 1);
}

/// get_by_category 空注册中心返回空列表
#[test]
fn get_by_category_empty_registry() {
    let reg = PluginRegistry::new();
    assert!(reg.get_by_category(PluginCategory::Protocol).is_empty());
}
