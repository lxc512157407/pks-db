//! PluginRegistry proptest 不变量测试（铁律 29 阶段 2 / 顶级测试门槛）
//!
//! 行覆盖 100% 只证明「每行被执行过」，不能证明「任意输入下行为正确」。
//! 本文件用 proptest 验证 PluginRegistry 作为并发注册表的核心不变量在**任意合法输入**
//! 下恒成立 —— 这类数据结构的不变量正是手写用例容易漏、而 property-based 能抓到的。
//!
//! 不变量清单：
//! 1. register 成功 ⟹ contains 成立 / count 恰好 +1 / list 含该名
//! 2. 同名同版本重复 register 幂等：count 不变
//! 3. 同名异版本 register 被拒（NameConflict）：原版本与 count 保持
//! 4. 任意注册序列下 list().len() == count() == 去重后注册数
//! 5. unregister 成功 ⟹ !contains / count 恰好 -1 / version 为 None
//! 6. is_valid_plugin_name：构造的合法名恒通过；任意输入不 panic 且确定性

use proptest::prelude::*;
use pks_db::plugin::registry::{Plugin, PluginCategory, PluginRegistry};
use pks_db::plugin::is_valid_plugin_name;
use std::collections::HashSet;
use std::sync::Arc;

/// 测试桩插件：名称为动态 String（proptest 生成），实现最小 Plugin。
struct PropPlugin {
    name: String,
    version: (u32, u32, u32),
}

impl Plugin for PropPlugin {
    fn name(&self) -> &str {
        self.name.as_str()
    }
    fn version(&self) -> (u32, u32, u32) {
        self.version
    }
    fn category(&self) -> PluginCategory {
        PluginCategory::Index
    }
}

/// 生成铁律 25 合法插件名 `<category>:<vendor>.<name>` 的策略。
fn valid_name_strategy() -> impl Strategy<Value = String> {
    (
        prop::sample::select(vec![
            "protocol",
            "storage",
            "security",
            "observability",
            "optimizer",
            "index",
            "embedding",
        ]),
        "[a-z][a-z0-9_]{0,7}",
        "[a-z][a-z0-9_]{0,7}",
    )
        .prop_map(|(cat, vendor, name)| format!("{cat}:{vendor}.{name}"))
}

// === 不变量 1：register 建立contains 且 count 恰好 +1 ===

#[test]
fn prop_register_establishs_contains_and_increments_count() {
    proptest!(|(name in valid_name_strategy())| {
        // Arrange
        let reg = PluginRegistry::new();
        let before = reg.count();

        // Act
        let result = reg.register(Arc::new(PropPlugin { name: name.clone(), version: (1, 0, 0) }));

        // Assert — 成功注册后四个观测口径一致
        prop_assert!(result.is_ok(), "合法名注册应成功");
        prop_assert!(reg.contains(&name), "注册后 contains 应为真");
        prop_assert_eq!(reg.count(), before + 1, "count 应恰好 +1");
        prop_assert!(reg.list().iter().any(|n| n == &name), "list 应包含该名");
    });
}

// === 不变量 2：同名同版本重复注册幂等 ===

#[test]
fn prop_register_same_name_same_version_is_idempotent() {
    proptest!(|(name in valid_name_strategy())| {
        // Arrange
        let reg = PluginRegistry::new();
        reg.register(Arc::new(PropPlugin { name: name.clone(), version: (1, 0, 0) }))
            .expect("首次注册应成功");
        let after_first = reg.count();

        // Act — 同名同版本再注册一次
        let result = reg.register(Arc::new(PropPlugin { name: name.clone(), version: (1, 0, 0) }));

        // Assert — 幂等：仍 Ok、count 不变、依旧 contains
        prop_assert!(result.is_ok(), "同名同版本应幂等成功");
        prop_assert_eq!(reg.count(), after_first, "幂等注册不应改变 count");
        prop_assert!(reg.contains(&name));
    });
}

// === 不变量 3：同名异版本被拒，原版本与 count 保持 ===

#[test]
fn prop_register_same_name_different_version_is_rejected() {
    // v2 第三段 1..5 恒 ≠ (1,0,0) 的 0，保证异版本触发冲突
    proptest!(|(name in valid_name_strategy(), v2 in (0u32..5, 0u32..5, 1u32..5))| {
        // Arrange
        let reg = PluginRegistry::new();
        reg.register(Arc::new(PropPlugin { name: name.clone(), version: (1, 0, 0) }))
            .expect("首次注册应成功");

        // Act — 同名异版本
        let result = reg.register(Arc::new(PropPlugin { name: name.clone(), version: v2 }));

        // Assert — 被拒、原版本保留、count 仍为 1
        prop_assert!(result.is_err(), "同名异版本应被拒绝");
        prop_assert_eq!(reg.version(&name), Some((1, 0, 0)), "原版本应保留");
        prop_assert_eq!(reg.count(), 1, "count 不应变化");
    });
}

// === 不变量 4：任意注册序列下 list().len() == count() == 去重注册数 ===

#[test]
fn prop_list_length_always_equals_count() {
    proptest!(|(names in prop::collection::vec(valid_name_strategy(), 1..15))| {
        // Arrange
        let reg = PluginRegistry::new();
        let mut seen: HashSet<String> = HashSet::new();

        // Act — 顺序注册（含重复名走幂等）
        for name in &names {
            reg.register(Arc::new(PropPlugin { name: name.clone(), version: (1, 0, 0) }))
                .expect("合法名注册应成功");
            seen.insert(name.clone());
        }

        // Assert — 三口径一致：count、list 长度、去重后的不同名数量
        prop_assert_eq!(reg.count(), seen.len());
        prop_assert_eq!(reg.list().len(), seen.len());
        prop_assert_eq!(reg.list().len(), reg.count());
    });
}

// === 不变量 5：unregister 移除插件并使 count -1 ===

#[test]
fn prop_unregister_removes_plugin_and_decrements_count() {
    proptest!(|(name in valid_name_strategy())| {
        // Arrange
        let reg = PluginRegistry::new();
        reg.register(Arc::new(PropPlugin { name: name.clone(), version: (1, 0, 0) }))
            .expect("注册应成功");

        // Act
        let result = reg.unregister(&name);

        // Assert — 注销成功后所有观测口径一致反映「已不存在」
        prop_assert!(result.is_ok());
        prop_assert!(!reg.contains(&name));
        prop_assert_eq!(reg.count(), 0);
        prop_assert_eq!(reg.version(&name), None);
        prop_assert_eq!(reg.category_of(&name), None);
    });
}

// === 不变量 6：is_valid_plugin_name 构造合法名恒通过、任意输入不 panic 且确定性 ===

#[test]
fn prop_is_valid_plugin_name_constructed_valid_and_deterministic() {
    proptest!(
        |(
            cat in prop::sample::select(vec![
                "protocol", "storage", "security", "observability", "optimizer", "index", "embedding"
            ]),
            vendor in "[a-z][a-z0-9_]{0,7}",
            name in "[a-z][a-z0-9_]{0,7}",
            junk in "[^\0]{0,15}"
        )| {
            // Arrange — 构造的合法名
            let valid = format!("{cat}:{vendor}.{name}");

            // Act & Assert — 合法名恒通过
            prop_assert!(is_valid_plugin_name(&valid), "构造的合法名应通过校验: {valid}");

            // 任意 junk 不 panic 且两次结果一致（确定性）
            let a = is_valid_plugin_name(&junk);
            let b = is_valid_plugin_name(&junk);
            prop_assert_eq!(a, b, "同一输入两次校验应一致");
        }
    );
}
