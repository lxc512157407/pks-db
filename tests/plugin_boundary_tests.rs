//! plugin/* 模块边界值与异常值深度加固测试（铁律 29 阶段 2 步骤 B + 铁律 25）
//!
//! 对标源文件：
//! - src/plugin/registry.rs — Plugin / PluginCategory / PluginRegistry / RegistryError / is_valid_plugin_name
//! - src/plugin/storage.rs — BitcaskEnginePlugin / PaxEnginePlugin / StorageEnginePlugin
//! - src/plugin/security.rs — SmCryptoPlugin / SecurityPlugin
//! - src/plugin/protocol.rs — DsqpProtocolPlugin / ProtocolPlugin
//! - src/plugin/index.rs — IndexPlugin（占位 trait）
//! - src/plugin/observability.rs — ObservabilityPlugin（占位 trait）
//! - src/plugin/optimizer.rs — QueryOptimizerPlugin（占位 trait）
//!
//! 聚焦铁律 25 插件命名规范运行期校验 + PluginRegistry 空状态/冲突/幂等边界。
//! is_valid_plugin_name 为私有函数，通过 PluginRegistry::register 间接验证。

use pks_db::plugin::protocol::ProtocolPlugin;
use pks_db::plugin::registry::RegistryError;
use pks_db::plugin::security::SecurityPlugin;
use pks_db::plugin::{
    BitcaskEnginePlugin, DsqpProtocolPlugin, PaxEnginePlugin, Plugin, PluginCategory,
    PluginRegistry, PluginRegistryExt, SmCryptoPlugin, StorageEnginePlugin, registry_defaults,
};
use pks_db::plugin::PluginExt;
use rstest::rstest;
use std::path::Path;
use std::sync::Arc;

// =========================================================================
// 测试辅助：可配置 Stub 插件
// =========================================================================

/// 可配置测试插件，用于注入指定 name/version/category 到 registry。
struct StubPlugin {
    name: String,
    version: (u32, u32, u32),
    category: PluginCategory,
}

impl Plugin for StubPlugin {
    fn name(&self) -> &str {
        &self.name
    }

    fn version(&self) -> (u32, u32, u32) {
        self.version
    }

    fn category(&self) -> PluginCategory {
        self.category
    }
}

/// 构造合法格式 Stub 插件（默认 index 类别、v1.0.0）。
fn stub_valid(name: &str) -> Arc<StubPlugin> {
    Arc::new(StubPlugin {
        name: name.to_string(),
        version: (1, 0, 0),
        category: PluginCategory::Index,
    })
}

/// 构造指定版本的合法 Stub 插件。
fn stub_with_version(name: &str, ver: (u32, u32, u32)) -> Arc<StubPlugin> {
    Arc::new(StubPlugin {
        name: name.to_string(),
        version: ver,
        category: PluginCategory::Index,
    })
}

/// 收集所有内置插件实例，用于参数化一致性问题测试。
fn all_builtin_plugins() -> Vec<Arc<dyn Plugin>> {
    vec![
        Arc::new(DsqpProtocolPlugin),
        Arc::new(BitcaskEnginePlugin),
        Arc::new(PaxEnginePlugin),
        Arc::new(SmCryptoPlugin),
    ]
}

// =========================================================================
// 铁律 25：内置插件 name() 格式校验（正则 category:vendor.name）
// =========================================================================

/// 每个内置插件的 name() 必须符合 "<category>:<vendor>.<name>" 三段式格式。
#[test]
fn builtin_plugin_names_match_rule_25_format() {
    // Arrange
    let valid_categories = [
        "protocol",
        "storage",
        "security",
        "observability",
        "optimizer",
        "index",
    ];
    let plugins = all_builtin_plugins();

    for p in &plugins {
        // Act
        let name = p.name();

        // Assert — 手动执行 is_valid_plugin_name 等价逻辑
        let (category, rest) = name
            .split_once(':')
            .unwrap_or_else(|| panic!("name '{}' 缺少冒号分隔符", name));
        assert!(
            valid_categories.contains(&category),
            "name '{}' 的 category '{}' 不在合法集合中",
            name,
            category
        );
        let (vendor, plugin_name) = rest
            .split_once('.')
            .unwrap_or_else(|| panic!("name '{}' 缺少点分隔 vendor.name", name));
        assert!(
            !vendor.is_empty()
                && vendor.chars().next().unwrap().is_ascii_lowercase()
                && vendor
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
            "name '{}' 的 vendor '{}' 不合法",
            name,
            vendor
        );
        assert!(
            !plugin_name.is_empty()
                && plugin_name.chars().next().unwrap().is_ascii_lowercase()
                && plugin_name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
            "name '{}' 的 plugin_name '{}' 不合法",
            name,
            plugin_name
        );
    }
}

/// 内置插件的 category() 返回值必须与 name() 的 category 前缀语义一致。
#[test]
fn builtin_plugin_category_matches_name_prefix() {
    // Arrange
    let plugins = all_builtin_plugins();

    for p in &plugins {
        // Act
        let name = p.name();
        let prefix = name.split(':').next().unwrap_or("");
        let actual_cat = p.category();

        // Assert
        let expected_cat = match prefix {
            "protocol" => PluginCategory::Protocol,
            "storage" => PluginCategory::Storage,
            "security" => PluginCategory::Security,
            "observability" => PluginCategory::Observability,
            "optimizer" => PluginCategory::Optimizer,
            "index" => PluginCategory::Index,
            other => panic!("未知 category 前缀 '{}'", other),
        };
        assert_eq!(
            actual_cat, expected_cat,
            "name='{}' 前缀 '{}' 对应 PluginCategory 应为 {:?}",
            name, prefix, expected_cat
        );
    }
}

/// 内置插件的 version() 不应为全零 (0,0,0)。
#[test]
fn builtin_plugin_version_is_nonzero() {
    // Arrange
    let plugins = all_builtin_plugins();

    for p in &plugins {
        // Act
        let v = p.version();

        // Assert
        assert_ne!(
            v,
            (0, 0, 0),
            "插件 '{}' 的 version 不应为 (0,0,0)",
            p.name()
        );
    }
}

/// 内置插件 name() 必须全局唯一（跨类别不冲突）。
#[test]
fn builtin_plugin_names_are_globally_unique() {
    // Arrange
    let plugins = all_builtin_plugins();

    // Act
    let names: Vec<&str> = plugins.iter().map(|p| p.name()).collect();

    // Assert
    let unique_count = names.iter().collect::<std::collections::HashSet<_>>().len();
    assert_eq!(
        unique_count,
        names.len(),
        "内置插件 name() 存在重复: {:?}",
        names
    );
}

// =========================================================================
// 铁律 25：is_valid_plugin_name 间接测试（通过 register）
// =========================================================================

/// 合法格式的插件名应被 register 接受。
#[rstest]
#[case::official_protocol("protocol:pks.dsqp")]
#[case::official_storage("storage:pks.bitcask")]
#[case::official_security("security:pks.sm_crypto")]
#[case::third_party_vendor("index:acme.faiss")]
#[case::name_with_digits("storage:pks.engine_v2")]
#[case::name_with_underscore("optimizer:vendor.cost_based_planner")]
#[case::single_char_segments("index:a.b")]
fn register_accepts_valid_name(#[case] name: &str) {
    // Arrange
    let registry = PluginRegistry::new();
    let plugin = stub_valid(name);

    // Act
    let result = registry.register(plugin);

    // Assert
    assert!(
        result.is_ok(),
        "合法名 '{}' 应被接受，实际错误: {:?}",
        name,
        result.err()
    );
    assert!(
        registry.contains(name),
        "注册后 contains('{}') 应为 true",
        name
    );
}

/// 缺少冒号分隔符的裸名应被 register 拒绝（InvalidName）。
#[rstest]
#[case::bare_name("bitcask")]
#[case::dot_only_no_colon("pks.bitcask")]
#[case::space_separated("storage pks bitcask")]
fn register_rejects_name_without_colon(#[case] name: &str) {
    // Arrange
    let registry = PluginRegistry::new();
    let plugin = stub_valid(name);

    // Act
    let result = registry.register(plugin);

    // Assert
    let err = result.expect_err("裸名应被拒绝");
    assert!(
        matches!(err, RegistryError::InvalidName(_)),
        "期望 InvalidName，实际 {:?}",
        err
    );
}

/// 非法 category 前缀应被拒绝。
#[rstest]
#[case::unknown_category("gpu:pks.cuda_engine")]
#[case::empty_category(":pks.bitcask")]
#[case::category_typo("protocl:pks.dsqp")]
fn register_rejects_invalid_category_prefix(#[case] name: &str) {
    // Arrange
    let registry = PluginRegistry::new();
    let plugin = stub_valid(name);

    // Act
    let result = registry.register(plugin);

    // Assert
    let err = result.expect_err("非法 category 应被拒绝");
    assert!(
        matches!(err, RegistryError::InvalidName(_)),
        "期望 InvalidName，实际 {:?}",
        err
    );
}

/// 缺少点分隔 vendor.name 的应被拒绝。
#[rstest]
#[case::no_dot("storage:pksbitcask")]
#[case::empty_after_colon("storage:")]
#[case::dot_at_start("storage:.bitcask")]
#[case::dot_at_end("storage:pks.")]
fn register_rejects_name_without_vendor_dot(#[case] name: &str) {
    // Arrange
    let registry = PluginRegistry::new();
    let plugin = stub_valid(name);

    // Act
    let result = registry.register(plugin);

    // Assert
    let err = result.expect_err("缺少 vendor.name 分隔应被拒绝");
    assert!(
        matches!(err, RegistryError::InvalidName(_)),
        "期望 InvalidName，实际 {:?}",
        err
    );
}

/// 含大写字母的 vendor/name 应被拒绝（必须全小写 snake_case）。
#[rstest]
#[case::uppercase_vendor("storage:Pks.bitcask")]
#[case::uppercase_name("storage:pks.BitCask")]
#[case::mixed_case_category("Storage:pks.bitcask")]
#[case::title_case("storage:pks.Bitcask")]
fn register_rejects_uppercase_in_name(#[case] name: &str) {
    // Arrange
    let registry = PluginRegistry::new();
    let plugin = stub_valid(name);

    // Act
    let result = registry.register(plugin);

    // Assert
    let err = result.expect_err("大写字母应被拒绝");
    assert!(
        matches!(err, RegistryError::InvalidName(_)),
        "期望 InvalidName，实际 {:?}",
        err
    );
}

/// vendor 或 name 首字符为数字应被拒绝。
#[rstest]
#[case::vendor_starts_digit("storage:1pks.bitcask")]
#[case::name_starts_digit("storage:pks.1bitcask")]
#[case::both_start_digit("index:9a.9b")]
fn register_rejects_digit_start(#[case] name: &str) {
    // Arrange
    let registry = PluginRegistry::new();
    let plugin = stub_valid(name);

    // Act
    let result = registry.register(plugin);

    // Assert
    let err = result.expect_err("首字符为数字应被拒绝");
    assert!(
        matches!(err, RegistryError::InvalidName(_)),
        "期望 InvalidName，实际 {:?}",
        err
    );
}

/// vendor/name 含非法字符（非小写字母/数字/下划线）应被拒绝。
#[rstest]
#[case::hyphen("storage:pks.bit-cask")]
#[case::dot_in_plugin("storage:pks.bit.cask")]
#[case::space("storage:p ks.bitcask")]
#[case::special_char("storage:pks@bitcask")]
#[case::unicode("storage:pks.数据")]
fn register_rejects_special_chars(#[case] name: &str) {
    // Arrange
    let registry = PluginRegistry::new();
    let plugin = stub_valid(name);

    // Act
    let result = registry.register(plugin);

    // Assert
    let err = result.expect_err("非法字符应被拒绝");
    assert!(
        matches!(err, RegistryError::InvalidName(_)),
        "期望 InvalidName，实际 {:?}",
        err
    );
}

/// 空字符串插件名应被拒绝。
#[test]
fn register_rejects_empty_name() {
    // Arrange
    let registry = PluginRegistry::new();
    let plugin = stub_valid("");

    // Act
    let result = registry.register(plugin);

    // Assert
    let err = result.expect_err("空名应被拒绝");
    assert!(
        matches!(err, RegistryError::InvalidName(ref n) if n.is_empty()),
        "期望 InvalidName(空串)，实际 {:?}",
        err
    );
}

// =========================================================================
// PluginRegistry 空状态边界
// =========================================================================

/// 空注册表的 list() 应返回空 Vec。
#[test]
fn empty_registry_list_returns_empty_vec() {
    // Arrange
    let registry = PluginRegistry::new();

    // Act
    let names = registry.list();

    // Assert
    assert!(names.is_empty(), "空注册表 list() 应返回空 Vec");
}

/// 空注册表的 count() 应返回 0。
#[test]
fn empty_registry_count_returns_zero() {
    // Arrange
    let registry = PluginRegistry::new();

    // Act
    let count = registry.count();

    // Assert
    assert_eq!(count, 0, "空注册表 count() 应为 0");
}

/// 空注册表的 contains() 对任意名称应返回 false。
#[test]
fn empty_registry_contains_returns_false() {
    // Arrange
    let registry = PluginRegistry::new();

    // Act
    let found = registry.contains("storage:pks.bitcask");

    // Assert
    assert!(!found, "空注册表 contains() 应返回 false");
}

/// 空注册表的 get_by_category() 应返回空 Vec。
#[test]
fn empty_registry_get_by_category_returns_empty() {
    // Arrange
    let registry = PluginRegistry::new();

    // Act
    let names = registry.get_by_category(PluginCategory::Storage);

    // Assert
    assert!(names.is_empty(), "空注册表 get_by_category() 应返回空 Vec");
}

/// 空注册表的 version() 对任意名称应返回 None。
#[test]
fn empty_registry_version_returns_none() {
    // Arrange
    let registry = PluginRegistry::new();

    // Act
    let ver = registry.version("storage:pks.bitcask");

    // Assert
    assert_eq!(ver, None, "空注册表 version() 应返回 None");
}

/// 空注册表的 category_of() 对任意名称应返回 None。
#[test]
fn empty_registry_category_of_returns_none() {
    // Arrange
    let registry = PluginRegistry::new();

    // Act
    let cat = registry.category_of("storage:pks.bitcask");

    // Assert
    assert_eq!(cat, None, "空注册表 category_of() 应返回 None");
}

// =========================================================================
// PluginRegistry 注册/冲突/幂等
// =========================================================================

/// 注册单个合法插件后，list/count/contains 应一致反映。
#[test]
fn register_single_plugin_reflected_in_queries() {
    // Arrange
    let registry = PluginRegistry::new();
    let name = "index:pks.single";

    // Act
    registry
        .register(stub_valid(name))
        .expect("合法插件注册应成功");

    // Assert
    assert_eq!(registry.count(), 1);
    assert!(registry.contains(name));
    assert_eq!(registry.list(), vec![name.to_string()]);
}

/// 同名同版本重复注册应为幂等成功（不报错、不重复计数）。
#[test]
fn register_idempotent_same_version_succeeds() {
    // Arrange
    let registry = PluginRegistry::new();
    let name = "index:pks.idempotent";
    registry
        .register(stub_with_version(name, (1, 2, 3)))
        .expect("首次注册应成功");

    // Act — 再次注册同名同版本
    let result = registry.register(stub_with_version(name, (1, 2, 3)));

    // Assert
    assert!(result.is_ok(), "同名同版本重复注册应为幂等成功");
    assert_eq!(registry.count(), 1, "幂等注册不应增加计数");
}

/// 同名不同版本注册应返回 NameConflict。
#[test]
fn register_conflict_different_version_returns_name_conflict() {
    // Arrange
    let registry = PluginRegistry::new();
    let name = "index:pks.conflict";
    registry
        .register(stub_with_version(name, (1, 0, 0)))
        .expect("首次注册应成功");

    // Act
    let result = registry.register(stub_with_version(name, (2, 0, 0)));

    // Assert
    let err = result.expect_err("同名不同版本应返回 NameConflict");
    match err {
        RegistryError::NameConflict(conflict_name, old, new) => {
            assert_eq!(conflict_name, name);
            assert_eq!(old, (1, 0, 0));
            assert_eq!(new, (2, 0, 0));
        }
        other => panic!("期望 NameConflict，实际 {:?}", other),
    }
    assert_eq!(registry.count(), 1, "冲突注册不应增加计数");
}

/// 不同 category 的同名（vendor.name 部分相同）插件应各自注册成功。
#[test]
fn register_different_category_same_vendor_name_both_succeed() {
    // Arrange
    let registry = PluginRegistry::new();
    let storage_plugin = Arc::new(StubPlugin {
        name: "storage:pks.shared".to_string(),
        version: (1, 0, 0),
        category: PluginCategory::Storage,
    });
    let security_plugin = Arc::new(StubPlugin {
        name: "security:pks.shared".to_string(),
        version: (1, 0, 0),
        category: PluginCategory::Security,
    });

    // Act
    let r1 = registry.register(storage_plugin);
    let r2 = registry.register(security_plugin);

    // Assert — 全名不同，不构成冲突
    assert!(r1.is_ok(), "storage:pks.shared 注册应成功");
    assert!(r2.is_ok(), "security:pks.shared 注册应成功");
    assert_eq!(registry.count(), 2);
    assert!(registry.contains("storage:pks.shared"));
    assert!(registry.contains("security:pks.shared"));
}

/// unregister 已注册插件应成功，之后 contains 返回 false。
#[test]
fn unregister_existing_plugin_succeeds() {
    // Arrange
    let registry = PluginRegistry::new();
    let name = "index:pks.removable";
    registry.register(stub_valid(name)).expect("注册应成功");

    // Act
    let result = registry.unregister(name);

    // Assert
    assert!(result.is_ok(), "注销已注册插件应成功");
    assert!(!registry.contains(name), "注销后 contains 应为 false");
    assert_eq!(registry.count(), 0);
}

/// unregister 不存在的插件应返回 NotFound。
#[test]
fn unregister_nonexistent_returns_not_found() {
    // Arrange
    let registry = PluginRegistry::new();

    // Act
    let result = registry.unregister("index:pks.ghost");

    // Assert
    let err = result.expect_err("注销不存在插件应返回 NotFound");
    match err {
        RegistryError::NotFound(n) => assert_eq!(n, "index:pks.ghost"),
        other => panic!("期望 NotFound，实际 {:?}", other),
    }
}

/// version() 应返回注册时的版本号。
#[test]
fn version_returns_registered_version() {
    // Arrange
    let registry = PluginRegistry::new();
    let name = "index:pks.versioned";
    registry
        .register(stub_with_version(name, (3, 7, 2)))
        .expect("注册应成功");

    // Act
    let ver = registry.version(name);

    // Assert
    assert_eq!(ver, Some((3, 7, 2)));
}

/// category_of() 应返回注册时的分类。
#[test]
fn category_of_returns_registered_category() {
    // Arrange
    let registry = PluginRegistry::new();
    let name = "security:pks.categorized";
    let plugin = Arc::new(StubPlugin {
        name: name.to_string(),
        version: (1, 0, 0),
        category: PluginCategory::Security,
    });
    registry.register(plugin).expect("注册应成功");

    // Act
    let cat = registry.category_of(name);

    // Assert
    assert_eq!(cat, Some(PluginCategory::Security));
}

/// get_by_category() 应正确过滤出指定分类的全部插件。
#[test]
fn get_by_category_filters_correctly() {
    // Arrange — 注册 2 个 Storage + 1 个 Index
    let registry = PluginRegistry::new();
    registry
        .register(Arc::new(StubPlugin {
            name: "storage:pks.alpha".to_string(),
            version: (1, 0, 0),
            category: PluginCategory::Storage,
        }))
        .expect("注册 alpha");
    registry
        .register(Arc::new(StubPlugin {
            name: "storage:pks.beta".to_string(),
            version: (1, 0, 0),
            category: PluginCategory::Storage,
        }))
        .expect("注册 beta");
    registry
        .register(stub_valid("index:pks.gamma"))
        .expect("注册 gamma");

    // Act
    let storage_names = registry.get_by_category(PluginCategory::Storage);
    let index_names = registry.get_by_category(PluginCategory::Index);
    let optimizer_names = registry.get_by_category(PluginCategory::Optimizer);

    // Assert
    assert_eq!(storage_names.len(), 2, "Storage 类应有 2 个插件");
    assert!(
        storage_names.contains(&"storage:pks.alpha".to_string()),
        "应包含 alpha"
    );
    assert!(
        storage_names.contains(&"storage:pks.beta".to_string()),
        "应包含 beta"
    );
    assert_eq!(index_names.len(), 1, "Index 类应有 1 个插件");
    assert!(optimizer_names.is_empty(), "Optimizer 类应为空");
}

// =========================================================================
// with_defaults() 核心插件预填充
// =========================================================================

/// with_defaults() 应注册全部核心插件（DSQP + Bitcask + PAX + SM Crypto）。
#[test]
fn with_defaults_registers_all_core_plugins() {
    // Arrange & Act
    let registry = registry_defaults();

    // Assert
    // 演进：RTreeIndexPlugin（spatial）加入核心插件集——4 → 5
    assert_eq!(registry.count(), 5, "with_defaults 应注册 5 个核心插件");
    assert!(
        registry.contains("protocol:pks.dsqp"),
        "应包含 DSQP 协议插件"
    );
    assert!(
        registry.contains("storage:pks.bitcask"),
        "应包含 Bitcask 存储插件"
    );
    assert!(registry.contains("storage:pks.pax"), "应包含 PAX 存储插件");
    assert!(
        registry.contains("security:pks.sm_crypto"),
        "应包含 SM Crypto 安全插件"
    );
}

/// with_defaults() 注册的插件 version() 应可查询。
#[test]
fn with_defaults_version_queryable() {
    // Arrange & Act
    let registry = registry_defaults();
    let dsqp_ver = registry.version("protocol:pks.dsqp");

    // Assert
    assert_eq!(dsqp_ver, Some((0, 5, 0)), "DSQP 版本应为 (0,5,0)");
}

// =========================================================================
// RegistryError Display / Error trait
// =========================================================================

/// NameConflict 的 Display 输出应包含插件名和版本信息（铁律 19）。
#[test]
fn registry_error_name_conflict_display_contains_name_and_versions() {
    // Arrange
    let err = RegistryError::NameConflict("storage:pks.x".into(), (1, 0, 0), (2, 0, 0));

    // Act
    let msg = format!("{}", err);

    // Assert — Display 面向用户，应包含关键信息
    assert!(msg.contains("storage:pks.x"), "应包含插件名");
    assert!(msg.contains("1.0.0"), "应包含旧版本");
    assert!(msg.contains("2.0.0"), "应包含新版本");
}

/// NotFound 的 Display 输出应包含插件名。
#[test]
fn registry_error_not_found_display_contains_name() {
    // Arrange
    let err = RegistryError::NotFound("storage:pks.ghost".into());

    // Act
    let msg = format!("{}", err);

    // Assert
    assert!(msg.contains("storage:pks.ghost"));
}

/// InvalidName 的 Display 输出应包含非法名称。
#[test]
fn registry_error_invalid_name_display_contains_name() {
    // Arrange
    let err = RegistryError::InvalidName("BAD_NAME".into());

    // Act
    let msg = format!("{}", err);

    // Assert
    assert!(msg.contains("BAD_NAME"));
}

/// RegistryError 实现 std::error::Error（source() 返回 None 为叶子错误）。
#[test]
fn registry_error_implements_std_error_trait() {
    // Arrange
    let err = RegistryError::NotFound("test".into());

    // Act & Assert — 编译期验证 trait bound
    fn assert_error<E: std::error::Error>(_e: &E) {}
    assert_error(&err);
    assert!(
        std::error::Error::source(&err).is_none(),
        "leaf error source should be None"
    );
}

// =========================================================================
// StorageEnginePlugin trait 行为
// =========================================================================

/// BitcaskEnginePlugin 的 engine_type() 应返回 "bitcask"。
#[test]
fn bitcask_engine_type_returns_bitcask() {
    // Arrange
    let plugin = BitcaskEnginePlugin;

    // Act
    let engine_type = StorageEnginePlugin::engine_type(&plugin);

    // Assert
    assert_eq!(engine_type, "bitcask");
}

/// PaxEnginePlugin 的 engine_type() 应返回 "pax"。
#[test]
fn pax_engine_type_returns_pax() {
    // Arrange
    let plugin = PaxEnginePlugin;

    // Act
    let engine_type = StorageEnginePlugin::engine_type(&plugin);

    // Assert
    assert_eq!(engine_type, "pax");
}

/// BitcaskEnginePlugin::as_storage_engine() 应返回 Some（可被发现）。
#[test]
fn bitcask_as_storage_engine_returns_some() {
    // Arrange
    let plugin = BitcaskEnginePlugin;

    // Act
    let se = plugin.as_storage_engine();

    // Assert
    assert!(se.is_some(), "Bitcask 应通过 as_storage_engine 被发现");
    assert_eq!(
        se.unwrap().engine_type(),
        "bitcask",
        "向下转型后的 engine_type 应为 bitcask"
    );
}

/// PaxEnginePlugin::as_storage_engine() 应返回 Some。
#[test]
fn pax_as_storage_engine_returns_some() {
    // Arrange
    let plugin = PaxEnginePlugin;

    // Act
    let se = plugin.as_storage_engine();

    // Assert
    assert!(se.is_some(), "PAX 应通过 as_storage_engine 被发现");
}

/// 非存储类插件的 as_storage_engine() 应返回 None（默认实现）。
#[test]
fn non_storage_plugin_as_storage_engine_returns_none() {
    // Arrange
    let plugin = DsqpProtocolPlugin;

    // Act
    let se = plugin.as_storage_engine();

    // Assert
    assert!(
        se.is_none(),
        "DSQP 协议插件不是存储引擎，as_storage_engine 应为 None"
    );
}

/// PAX 引擎在 P6.R16 后具备真实持久化后端（WAL + `.pax` 文件），
/// create_persistent_backend 对不存在/空目录路径应返回 Ok（空引擎，首次启动场景）。
#[test]
fn pax_persistent_backend_returns_error() {
    // Arrange — 使用临时目录，模拟首次启动（路径不存在或为空）
    let plugin = PaxEnginePlugin;
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("nonexistent.pax");

    // Act
    let result = StorageEnginePlugin::create_persistent_backend(&plugin, &path);

    // Assert — P6.R16 方案 B：真实持久化后端，空路径应成功返回（空引擎）
    assert!(
        result.is_ok(),
        "PAX 持久化后端对空路径应返回 Ok（首次启动空引擎），得到: {:?}",
        result.err()
    );
    let backend = result.unwrap();
    // 首次启动空引擎：list_tables 应为空
    assert!(
        backend.list_tables().unwrap_or_default().is_empty(),
        "首次启动空 PAX 后端不应有表"
    );
}

/// create_memory_backend_by 对未知引擎类型应返回 Err。
#[test]
fn create_memory_backend_by_unknown_engine_returns_error() {
    // Arrange
    let registry = registry_defaults();

    // Act
    let result = registry.create_memory_backend_by("nonexistent_engine");

    // Assert
    assert!(result.is_err(), "未知引擎类型应返回 Err");
}

/// create_persistent_backend_by 对未知引擎类型应返回 Err。
#[test]
fn create_persistent_backend_by_unknown_engine_returns_error() {
    // Arrange
    let registry = registry_defaults();

    // Act
    let result = registry.create_persistent_backend_by("ghost_engine", Path::new("/tmp/ghost"));

    // Assert
    assert!(result.is_err(), "未知引擎类型应返回 Err");
}

/// create_persistent_backend_by("pax", ...) 应返回 Ok（W4 已连接持久化 IO 层）。
#[test]
fn create_persistent_backend_by_pax_succeeds() {
    // Arrange
    let registry = registry_defaults();
    let tmp = tempfile::tempdir().expect("创建临时目录失败");

    // Act
    let result = registry.create_persistent_backend_by("pax", tmp.path());

    // Assert
    assert!(
        result.is_ok(),
        "PAX 引擎应支持持久化模式（W4 审计补救后），实际返回 Err: {:?}",
        result.err()
    );
}

// =========================================================================
// 子 trait 行为（ProtocolPlugin / SecurityPlugin）
// =========================================================================

/// DsqpProtocolPlugin 的 protocol_name() 应返回 "dsqp"。
#[test]
fn dsqp_protocol_name_returns_dsqp() {
    // Arrange
    let plugin = DsqpProtocolPlugin;

    // Act
    let proto = ProtocolPlugin::protocol_name(&plugin);

    // Assert
    assert_eq!(proto, "dsqp");
}

/// SmCryptoPlugin 的 provider_name() 应返回 "sm_crypto"。
#[test]
fn sm_crypto_provider_name_returns_sm_crypto() {
    // Arrange
    let plugin = SmCryptoPlugin;

    // Act
    let provider = SecurityPlugin::provider_name(&plugin);

    // Assert
    assert_eq!(provider, "sm_crypto");
}

// =========================================================================
// PluginCategory 枚举行为
// =========================================================================

/// PluginCategory 各变体应满足 PartialEq/Eq/Clone/Copy（derive trait 验证）。
#[test]
fn plugin_category_variants_support_equality_and_copy() {
    // Arrange & Act & Assert
    assert_eq!(PluginCategory::Storage, PluginCategory::Storage);
    assert_ne!(PluginCategory::Storage, PluginCategory::Protocol);
    // Copy 语义：赋值后两个变量相等
    let a = PluginCategory::Index;
    let b = a;
    assert_eq!(a, b, "PluginCategory 应为 Copy");
}

/// PluginCategory 全部 6 个变体应可构造且互不相等。
#[test]
fn plugin_category_all_six_variants_distinct() {
    // Arrange
    let all = [
        PluginCategory::Protocol,
        PluginCategory::Storage,
        PluginCategory::Security,
        PluginCategory::Observability,
        PluginCategory::Optimizer,
        PluginCategory::Index,
    ];

    // Act & Assert — 两两比较，确认全部互异
    for i in 0..all.len() {
        for j in (i + 1)..all.len() {
            assert_ne!(all[i], all[j], "变体 {} 和 {} 不应相等", i, j);
        }
    }
}
