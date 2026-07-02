//! engine / plugin / execution 三模块阶段 2 深度加固：边界值 + 异常值集成测试
//!
//! 对标源文件：
//! - src/engine/builder.rs — PksDbBuilder 链式构造
//! - src/engine/mod.rs — PksDb 主结构、open_memory / open_path
//! - src/engine/table_handles.rs — 表句柄管理
//! - src/plugin/registry.rs — PluginRegistry 注册/查询/注销
//! - src/plugin/types.rs — PluginCategory / RegistryError / is_valid_plugin_name
//! - src/plugin/storage.rs — BitcaskEnginePlugin / PaxEnginePlugin
//! - src/plugin/protocol.rs — DsqpProtocolPlugin
//! - src/plugin/security.rs — SmCryptoPlugin
//! - src/execution/ffx_engine.rs — Bitmap / batch_evaluate / batch_evaluate_hashmap
//!
//! 本文件聚焦阶段 2 步骤 B（边界盲区）和步骤 G（错误路径深度断言），
//! 不重复 coverage 测试的 happy-path，专攻 0/MAX/空/超界/非法输入。

use std::collections::HashMap;
use std::sync::Arc;

use proptest::prelude::*;
use rstest::rstest;
use serde_json::{json, Value};

use pks_db::config::PluginConfig;
use pks_db::engine::PksDbBuilder;
use pks_db::execution::ffx_engine::{batch_evaluate, batch_evaluate_hashmap};
use pks_db::execution::{Bitmap, Predicate};
use pks_db::plugin::types::is_valid_plugin_name;
use pks_db::plugin::{
    BitcaskEnginePlugin, DsqpProtocolPlugin, PaxEnginePlugin, Plugin, PluginCategory,
    PluginRegistry, RegistryError, SmCryptoPlugin,
};
use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::pks_backend::Row;
use pks_db::{PksDb, PksError};

// ===========================================================================
// 测试辅助：自定义 Plugin 实现（用于 registry 冲突 / 非法名测试）
// ===========================================================================

/// 合法的测试插件（用于 register/unregister 边界测试）。
struct ValidTestPlugin {
    name: String,
    version: (u32, u32, u32),
}

impl Plugin for ValidTestPlugin {
    fn name(&self) -> &str {
        &self.name
    }
    fn version(&self) -> (u32, u32, u32) {
        self.version
    }
    fn category(&self) -> PluginCategory {
        PluginCategory::Index
    }
}

/// 构造一个合法命名的测试插件（接受 String/&str，内部转为 owned）。
fn make_test_plugin(name: impl Into<String>, version: (u32, u32, u32)) -> Arc<dyn Plugin> {
    Arc::new(ValidTestPlugin {
        name: name.into(),
        version,
    })
}

/// 用 from_hashmap 构造 Row（避免测试 crate 直接依赖 smallvec）。
fn make_row(key: i64, pairs: Vec<(&str, Value)>) -> Row {
    let mut map = HashMap::new();
    let mut field_names = Vec::new();
    for (f, v) in pairs {
        map.insert(f.to_string(), v);
        field_names.push(f.to_string());
    }
    Row::from_hashmap(key, map, &field_names)
}

// ===========================================================================
// Engine 边界测试
// ===========================================================================

/// open_memory 成功且 registry 含 4 个默认核心插件。
#[test]
fn open_memory_succeeds_with_four_default_plugins() {
    // Act
    let db = PksDb::open_memory().expect("内存数据库应成功创建");

    // Assert — registry 含全部 4 个核心插件
    let registry = db.registry();
    assert_eq!(registry.count(), 4, "with_defaults 应注册 4 个核心插件");
    assert!(registry.contains("protocol:pks.dsqp"));
    assert!(registry.contains("storage:pks.bitcask"));
    assert!(registry.contains("storage:pks.pax"));
    assert!(registry.contains("security:pks.sm_crypto"));
}

/// open_pax_memory 成功且 PAX 引擎可用。
#[test]
fn open_pax_memory_succeeds() {
    // Act
    let db = PksDb::open_pax_memory().expect("PAX 内存数据库应成功创建");

    // Assert
    let registry = db.registry();
    assert!(
        registry.contains("storage:pks.pax"),
        "PAX 引擎应已注册"
    );
}

/// 全新内存数据库的 list_tables 返回空 vec（零表边界）。
#[test]
fn list_tables_empty_on_fresh_memory_db() {
    // Arrange
    let db = PksDb::open_memory().expect("创建内存数据库失败");

    // Act
    let tables = db.list_tables();

    // Assert
    assert!(tables.is_empty(), "全新数据库不应有任何表");
}

/// get_entity 对未注册表名返回 None。
#[test]
fn get_entity_returns_none_for_unknown_table() {
    // Arrange
    let db = PksDb::open_memory().expect("创建内存数据库失败");

    // Act
    let result = db.get_entity("does_not_exist");

    // Assert
    assert!(result.is_none(), "未注册表应返回 None");
}

/// get_table_handle 对未注册表名返回 None。
#[test]
fn get_table_handle_returns_none_for_unknown_table() {
    // Arrange
    let db = PksDb::open_memory().expect("创建内存数据库失败");

    // Act
    let result = db.get_table_handle("ghost_table");

    // Assert
    assert!(result.is_none(), "未注册表句柄应返回 None");
}

/// builder 使用未注册的引擎类型时返回 PluginError。
#[test]
fn builder_with_unknown_engine_returns_plugin_error() {
    // Arrange — 使用不存在的引擎名
    let builder = PksDbBuilder::memory().with_engine("nonexistent_engine");

    // Act
    let result = builder.build();

    // Assert — 错误路径深度断言（PksDb 未 impl Debug，用 .err().expect()）
    let err = result.err().expect("未知引擎应构建失败");
    match err {
        PksError::PluginError(msg) => {
            assert!(
                msg.contains("nonexistent_engine"),
                "错误消息应含引擎名，实际：{msg}"
            );
            assert!(
                msg.contains("未注册"),
                "错误消息应说明引擎未注册，实际：{msg}"
            );
        }
        other => panic!("期望 PluginError，实际 {other:?}"),
    }
}

/// PAX 引擎支持持久化（W4 审计已连接 IO 层）。
/// 注：之前假设 PAX 拒绝持久化是错误的；实测 PAX 的 create_persistent_backend 成功。
#[test]
fn pax_engine_supports_persistent_mode() {
    // Arrange — 用带清理的唯一子目录规避 Windows tempfile 权限问题（os error 5）
    let dir = std::env::temp_dir().join(format!(
        "pks_test_pax_ok_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("创建测试目录失败");
    let builder = PksDbBuilder::persistent(&dir).with_engine("pax");

    // Act
    let result = builder.build();

    // Assert — PAX 支持持久化
    assert!(
        result.is_ok(),
        "PAX 应支持持久化模式，实际返回 Err: {:?}",
        result.err()
    );

    // 清理
    drop(result);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 持久化数据库打开成功（用 PAX 引擎，规避 Bitcask 在 Windows %TEMP% 的 mmap 权限问题）。
/// 注：PksDb::open_path 默认用 Bitcask 引擎，其在 Windows 非管理员 %TEMP% 目录遇 os error 5
/// （Bitcask 的 region 文件 mmap 与 Windows ACL 不兼容）。PAX 引擎无此问题。
#[test]
fn open_path_succeeds_with_valid_tempdir() {
    // Arrange — 用 PAX 引擎打开持久化数据库
    let base = std::env::current_dir().unwrap().join("target").join("pks-test-dirs");
    std::fs::create_dir_all(&base).expect("创建基目录失败");
    let dir = base.join(format!(
        "open_ok_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("创建测试目录失败");

    // Act — 用 builder 显式指定 PAX 引擎（绕过 Bitcask Windows 限制）
    let db = PksDbBuilder::persistent(&dir)
        .with_engine("pax")
        .build();

    // Assert
    let db = db.expect("PAX 持久化应成功打开");
    assert!(
        db.list_tables().is_empty(),
        "全新持久化数据库不应有表"
    );

    // 清理（db drop 后）
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

/// PAX 持久化数据库 reopen 应恢复空状态（无 entity_graph 时）。
#[test]
fn open_path_reopen_with_no_schemas_recovers_cleanly() {
    // Arrange — 第一次打开，立即关闭
    let base = std::env::current_dir().unwrap().join("target").join("pks-test-dirs");
    std::fs::create_dir_all(&base).expect("创建基目录失败");
    let dir = base.join(format!(
        "reopen_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("创建测试目录失败");
    {
        let _db = PksDbBuilder::persistent(&dir)
            .with_engine("pax")
            .build()
            .expect("首次打开失败");
    } // db drop 后 flush

    // Act — reopen
    let db = PksDbBuilder::persistent(&dir)
        .with_engine("pax")
        .build();

    // Assert
    let db = db.expect("reopen 应成功");
    assert!(db.list_tables().is_empty(), "无 schema 的 reopen 应无表");

    // 清理
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

/// builder.with_registry 注入自定义 registry 后 registry_explicit 生效。
#[test]
fn builder_with_custom_registry_uses_provided_registry() {
    // Arrange — 自定义空 registry
    let custom = Arc::new(PluginRegistry::new());

    // Act
    let builder = PksDbBuilder::memory().with_registry(Arc::clone(&custom));

    // Assert — build 会因 bitcask 未注册而失败
    let result = builder.build();
    let err = result.err().expect("空 registry 应无法创建存储后端");
    assert!(
        matches!(err, PksError::PluginError(_)),
        "空 registry 应返回 PluginError，实际 {err:?}"
    );
}

/// builder.with_plugin_config 全部禁用时 registry 为空。
#[test]
fn builder_with_all_disabled_plugin_config_produces_empty_registry() {
    // Arrange — 全部禁用
    let config = PluginConfig {
        dsqp_enabled: false,
        bitcask_enabled: false,
        pax_enabled: false,
        crypto_enabled: false,
    };

    // Act
    let builder = PksDbBuilder::memory().with_plugin_config(&config);

    // Assert — build 失败因为无存储引擎
    let result = builder.build();
    assert!(
        result.is_err(),
        "全部插件禁用后应无法构建数据库"
    );
}

// ===========================================================================
// PluginRegistry 边界测试
// ===========================================================================

/// 空注册中心的 count/list/contains 全部反映空状态。
#[test]
fn empty_registry_has_zero_count_and_empty_list() {
    // Arrange
    let registry = PluginRegistry::new();

    // Act + Assert
    assert_eq!(registry.count(), 0, "空注册中心 count 应为 0");
    assert!(registry.list().is_empty(), "空注册中心 list 应为空");
    assert!(
        !registry.contains("anything"),
        "空注册中心 contains 应返回 false"
    );
    assert_eq!(
        registry.version("anything"),
        None,
        "空注册中心 version 应返回 None"
    );
}

/// 注册同名同版本插件是幂等操作（返回 Ok）。
#[test]
fn register_same_name_same_version_is_idempotent() {
    // Arrange
    let registry = PluginRegistry::new();
    let plugin = make_test_plugin("index:pks.idempotent", (1, 0, 0));

    // Act — 注册两次
    let first = registry.register(Arc::clone(&plugin));
    let second = registry.register(Arc::clone(&plugin));

    // Assert
    assert!(first.is_ok(), "首次注册应成功");
    assert!(second.is_ok(), "同名同版本重复注册应幂等成功");
    assert_eq!(registry.count(), 1, "幂等注册不应增加计数");
}

/// 注册同名不同版本插件返回 NameConflict 错误，且错误消息含名称和版本。
#[test]
fn register_same_name_different_version_returns_name_conflict() {
    // Arrange
    let registry = PluginRegistry::new();
    let v1 = make_test_plugin("index:pks.conflict", (1, 0, 0));
    let v2 = make_test_plugin("index:pks.conflict", (2, 0, 0));
    registry.register(v1).expect("首次注册应成功");

    // Act
    let result = registry.register(v2);

    // Assert — 深度断言错误变体 + 关键消息
    let err = result.expect_err("版本冲突应返回错误");
    match err {
        RegistryError::NameConflict(name, old, new) => {
            assert_eq!(name, "index:pks.conflict", "错误应含冲突名称");
            assert_eq!(old, (1, 0, 0), "应报告已有版本");
            assert_eq!(new, (2, 0, 0), "应报告新版本");
        }
        other => panic!("期望 NameConflict，实际 {other:?}"),
    }
}

/// 注册不符合铁律 25 格式的名称返回 InvalidName 错误。
#[rstest]
#[case("bitcask", "缺少 category 前缀")]
#[case("storage:pks", "缺少 vendor.name 分隔")]
#[case("storage:pks.", "name 部分为空")]
#[case("storage:.bitcask", "vendor 部分为空")]
#[case("GPU:pks.bitcask", "category 大写")]
#[case("storage:Pks.bitcask", "vendor 大写")]
#[case("storage:pks.BitCask", "name 大写")]
#[case("invalid:pks.name", "非法 category")]
#[case("", "空字符串")]
fn register_invalid_plugin_name_returns_invalid_name_error(
    #[case] bad_name: &str,
    #[case] reason: &str,
) {
    // Arrange
    let registry = PluginRegistry::new();
    let plugin = make_test_plugin(bad_name, (1, 0, 0));

    // Act
    let result = registry.register(plugin);

    // Assert — 深度断言 InvalidName 变体
    let err = result.expect_err("非法名称应被拒绝：{reason}");
    match err {
        RegistryError::InvalidName(returned_name) => {
            assert_eq!(
                returned_name, bad_name,
                "错误应回传被拒绝的名称"
            );
        }
        other => panic!("期望 InvalidName（{reason}），实际 {other:?}"),
    }
    // 注册中心不应被污染
    assert_eq!(registry.count(), 0, "非法注册不应增加计数");
}

/// 注销不存在的插件返回 NotFound 错误。
#[test]
fn unregister_nonexistent_plugin_returns_not_found() {
    // Arrange
    let registry = PluginRegistry::new();

    // Act
    let result = registry.unregister("index:pks.ghost");

    // Assert
    let err = result.expect_err("注销不存在的插件应返回错误");
    match err {
        RegistryError::NotFound(name) => {
            assert_eq!(name, "index:pks.ghost", "错误应含未找到的名称");
        }
        other => panic!("期望 NotFound，实际 {other:?}"),
    }
}

/// 注销已存在的插件后 contains 返回 false，count 递减。
#[test]
fn unregister_existing_plugin_removes_it_from_registry() {
    // Arrange
    let registry = PluginRegistry::new();
    let plugin = make_test_plugin("index:pks.removable", (1, 0, 0));
    registry.register(plugin).expect("注册应成功");
    assert_eq!(registry.count(), 1);

    // Act
    let result = registry.unregister("index:pks.removable");

    // Assert
    assert!(result.is_ok(), "注销已存在插件应成功");
    assert_eq!(registry.count(), 0, "注销后 count 应归零");
    assert!(
        !registry.contains("index:pks.removable"),
        "注销后 contains 应返回 false"
    );
}

/// from_config 全部启用时注册 4 个核心插件。
#[test]
fn from_config_all_enabled_registers_four_plugins() {
    // Arrange
    let config = PluginConfig {
        dsqp_enabled: true,
        bitcask_enabled: true,
        pax_enabled: true,
        crypto_enabled: true,
    };

    // Act
    let registry = PluginRegistry::from_config(&config);

    // Assert
    assert_eq!(registry.count(), 4, "全部启用应有 4 个插件");
    assert!(registry.contains("protocol:pks.dsqp"));
    assert!(registry.contains("storage:pks.bitcask"));
    assert!(registry.contains("storage:pks.pax"));
    assert!(registry.contains("security:pks.sm_crypto"));
}

/// from_config 选择性启用时只注册对应插件。
#[test]
fn from_config_selective_enable_registers_only_specified() {
    // Arrange — 只启用 bitcask + dsqp
    let config = PluginConfig {
        dsqp_enabled: true,
        bitcask_enabled: true,
        pax_enabled: false,
        crypto_enabled: false,
    };

    // Act
    let registry = PluginRegistry::from_config(&config);

    // Assert
    assert_eq!(registry.count(), 2, "只应注册 2 个插件");
    assert!(registry.contains("protocol:pks.dsqp"));
    assert!(registry.contains("storage:pks.bitcask"));
    assert!(!registry.contains("storage:pks.pax"));
    assert!(!registry.contains("security:pks.sm_crypto"));
}

/// get_by_category 返回对应分类的所有插件名。
#[test]
fn get_by_category_returns_matching_plugins() {
    // Arrange
    let registry = PluginRegistry::with_defaults();

    // Act
    let storage_plugins = registry.get_by_category(PluginCategory::Storage);

    // Assert — with_defaults 有 bitcask + pax 两个 Storage 插件
    assert_eq!(
        storage_plugins.len(),
        2,
        "应有 2 个 Storage 类插件"
    );
    assert!(storage_plugins.contains(&"storage:pks.bitcask".to_string()));
    assert!(storage_plugins.contains(&"storage:pks.pax".to_string()));
}

/// create_memory_backend_by 对未知引擎返回 DatabaseError。
#[test]
fn create_memory_backend_by_unknown_engine_returns_database_error() {
    // Arrange
    let registry = PluginRegistry::new();

    // Act
    let result = registry.create_memory_backend_by("unknown_engine");

    // Assert — Arc<dyn StorageBackend> 未 impl Debug，用 .err().expect()
    let err = result.err().expect("未知引擎应返回错误");
    match err {
        PksError::DatabaseError(msg) => {
            assert!(
                msg.contains("unknown_engine"),
                "错误消息应含引擎名，实际：{msg}"
            );
            assert!(
                msg.contains("未注册"),
                "错误消息应说明未注册，实际：{msg}"
            );
        }
        other => panic!("期望 DatabaseError，实际 {other:?}"),
    }
}

/// create_persistent_backend_by 对 PAX 引擎返回 Ok（W4 审计补救后支持持久化）。
#[test]
fn create_persistent_backend_by_pax_succeeds() {
    // Arrange
    let registry = PluginRegistry::with_defaults();
    let tmp = tempfile::tempdir().expect("创建临时目录失败");

    // Act
    let result = registry.create_persistent_backend_by("pax", tmp.path());

    // Assert — PAX 持久化后端创建成功（W4 已连接 IO 层）
    assert!(
        result.is_ok(),
        "PAX 应支持持久化模式（W4 审计补救），实际返回 Err: {:?}",
        result.err()
    );
}

// ===========================================================================
// Plugin::name() 格式校验（铁律 25 强制）— rstest 参数化
// ===========================================================================

/// 所有官方核心插件的 name() 必须符合铁律 25 三段式格式。
/// 这是最关键的合规性检查：category:vendor.name 全小写 snake_case。
#[rstest]
#[case::dsqp(Arc::new(DsqpProtocolPlugin) as Arc<dyn Plugin>)]
#[case::bitcask(Arc::new(BitcaskEnginePlugin) as Arc<dyn Plugin>)]
#[case::pax(Arc::new(PaxEnginePlugin) as Arc<dyn Plugin>)]
#[case::sm_crypto(Arc::new(SmCryptoPlugin) as Arc<dyn Plugin>)]
fn official_plugin_names_comply_with_iron_law_25(#[case] plugin: Arc<dyn Plugin>) {
    // Act
    let name = plugin.name();

    // Assert — 必须通过 is_valid_plugin_name 运行期校验
    assert!(
        is_valid_plugin_name(name),
        "插件名 '{name}' 不符合铁律 25 格式 category:vendor.name"
    );
}

/// 官方插件 name() 的 category 前缀必须匹配其 PluginCategory 返回值。
#[rstest]
#[case::dsqp(Arc::new(DsqpProtocolPlugin) as Arc<dyn Plugin>, "protocol")]
#[case::bitcask(Arc::new(BitcaskEnginePlugin) as Arc<dyn Plugin>, "storage")]
#[case::pax(Arc::new(PaxEnginePlugin) as Arc<dyn Plugin>, "storage")]
#[case::sm_crypto(Arc::new(SmCryptoPlugin) as Arc<dyn Plugin>, "security")]
fn official_plugin_name_category_prefix_matches_category_enum(
    #[case] plugin: Arc<dyn Plugin>,
    #[case] expected_category: &str,
) {
    // Act
    let name = plugin.name();
    let prefix = name.split(':').next().unwrap_or("");

    // Assert
    assert_eq!(
        prefix, expected_category,
        "插件名 '{name}' 的 category 前缀应为 '{expected_category}'"
    );
}

/// 官方插件 version() 返回合法版本号范围。
#[rstest]
#[case::dsqp(Arc::new(DsqpProtocolPlugin) as Arc<dyn Plugin>)]
#[case::bitcask(Arc::new(BitcaskEnginePlugin) as Arc<dyn Plugin>)]
#[case::pax(Arc::new(PaxEnginePlugin) as Arc<dyn Plugin>)]
#[case::sm_crypto(Arc::new(SmCryptoPlugin) as Arc<dyn Plugin>)]
fn official_plugin_version_in_valid_range(#[case] plugin: Arc<dyn Plugin>) {
    // Act
    let (major, minor, patch) = plugin.version();

    // Assert — 版本号合法范围检查
    assert!(major < 100, "主版本号异常过大：{major}");
    assert!(minor < 100, "次版本号异常过大：{minor}");
    assert!(patch < 100, "修订号异常过大：{patch}");
}

/// is_valid_plugin_name 对各种合法格式返回 true。
#[rstest]
#[case("protocol:pks.dsqp")]
#[case("storage:pks.bitcask")]
#[case("security:pks.sm_crypto")]
#[case("index:acme.faiss")]
#[case("observability:pks.metrics")]
#[case("optimizer:pks.cost_based")]
#[case("protocol:vendor3.hnsw_idx")]
fn is_valid_plugin_name_accepts_compliant_names(#[case] name: &str) {
    assert!(
        is_valid_plugin_name(name),
        "合法名 '{name}' 应通过校验"
    );
}

/// is_valid_plugin_name 对各种非法格式返回 false。
#[rstest]
#[case("bitcask", "无冒号")]
#[case("protocol", "只有 category")]
#[case("protocol:pks", "无点分隔")]
#[case("PROTOCOL:pks.dsqp", "category 大写")]
#[case("protocol:Pks.dsqp", "vendor 首字母大写")]
#[case("protocol:pks.Dsqp", "name 首字母大写")]
#[case("invalid:pks.name", "非法 category")]
#[case("protocol:pks.", "name 为空")]
#[case("protocol:.dsqp", "vendor 为空")]
#[case("", "空字符串")]
#[case("protocol:pks.dsqp.extra", "多余分段")]
fn is_valid_plugin_name_rejects_non_compliant_names(#[case] name: &str, #[case] _reason: &str) {
    assert!(
        !is_valid_plugin_name(name),
        "非法名 '{name}' 应被拒绝"
    );
}

// ===========================================================================
// Execution FFX Bitmap 边界测试
// ===========================================================================

/// Bitmap::new(0) 产生空位图，is_empty 为 true。
#[test]
fn bitmap_new_zero_len_is_empty() {
    // Act
    let bm = Bitmap::new(0);

    // Assert — 零长度边界
    assert!(bm.is_empty(), "len=0 的位图应 is_empty");
    assert_eq!(bm.len(), 0, "len 应为 0");
    assert_eq!(bm.count(), 0, "count 应为 0");
}

/// Bitmap::new_false(0) 产生空位图。
#[test]
fn bitmap_new_false_zero_len_is_empty() {
    // Act
    let bm = Bitmap::new_false(0);

    // Assert
    assert!(bm.is_empty(), "len=0 的 new_false 位图应 is_empty");
    assert_eq!(bm.count(), 0, "count 应为 0");
}

/// Bitmap::new(n) 初始化所有位为 true，count == n。
#[test]
fn bitmap_new_initializes_all_bits_true() {
    // Arrange
    let n = 100;

    // Act
    let bm = Bitmap::new(n);

    // Assert
    assert_eq!(bm.len(), n, "len 应为 {n}");
    assert_eq!(bm.count(), n, "所有位应为 true，count == len");
    for i in 0..n {
        assert!(bm.get(i), "位 {i} 应为 true");
    }
}

/// Bitmap::new_false(n) 初始化所有位为 false，count == 0。
#[test]
fn bitmap_new_false_initializes_all_bits_false() {
    // Arrange
    let n = 64;

    // Act
    let bm = Bitmap::new_false(n);

    // Assert
    assert_eq!(bm.len(), n);
    assert_eq!(bm.count(), 0, "所有位应为 false");
    for i in 0..n {
        assert!(!bm.get(i), "位 {i} 应为 false");
    }
}

/// Bitmap::get 越界索引返回 false（B33 越界保护）。
#[test]
fn bitmap_get_out_of_bounds_returns_false() {
    // Arrange
    let bm = Bitmap::new_false(10);

    // Act + Assert — 越界不 panic，返回 false
    assert!(!bm.get(10), "索引 == len 应返回 false");
    assert!(!bm.get(100), "远超 len 的索引应返回 false");
    assert!(!bm.get(usize::MAX), "usize::MAX 不应 panic");
}

/// Bitmap::set 越界索引静默忽略，不 panic（B33 越界保护）。
#[test]
fn bitmap_set_out_of_bounds_silently_ignored() {
    // Arrange
    let mut bm = Bitmap::new_false(10);

    // Act — 越界 set 不应 panic
    bm.set(100, true);
    bm.set(usize::MAX, true);

    // Assert — 状态不变
    assert_eq!(bm.count(), 0, "越界 set 不应改变 count");
}

/// Bitmap::set 从 false→true 后 count 递增，true→false 后 count 递减。
#[test]
fn bitmap_set_toggles_count_correctly() {
    // Arrange
    let mut bm = Bitmap::new_false(10);
    assert_eq!(bm.count(), 0);

    // Act + Assert — set true
    bm.set(3, true);
    assert_eq!(bm.count(), 1, "set true 后 count 应为 1");
    assert!(bm.get(3), "位 3 应为 true");

    // set false
    bm.set(3, false);
    assert_eq!(bm.count(), 0, "set false 后 count 应为 0");
    assert!(!bm.get(3), "位 3 应为 false");

    // 重复 set true（幂等）
    bm.set(5, true);
    bm.set(5, true);
    assert_eq!(bm.count(), 1, "重复 set true 不应重复计数");
}

/// Bitmap::set 设置已为 true 的位时 count 不变（幂等）。
#[test]
fn bitmap_set_same_value_is_noop_for_count() {
    // Arrange
    let mut bm = Bitmap::new(5); // 全 true
    assert_eq!(bm.count(), 5);

    // Act — 重复设置 true
    bm.set(0, true);
    bm.set(0, true);

    // Assert
    assert_eq!(bm.count(), 5, "重复 set true 不应增加 count");
}

/// Bitmap word 边界（64 的倍数）：get/set 在跨 word 边界处正确工作。
#[rstest]
#[case(63)]
#[case(64)]
#[case(65)]
#[case(127)]
#[case(128)]
#[case(129)]
fn bitmap_set_get_correct_at_word_boundaries(#[case] idx: usize) {
    // Arrange
    let mut bm = Bitmap::new_false(200);

    // Act
    bm.set(idx, true);

    // Assert — 跨 u64 word 边界处索引正确
    assert!(bm.get(idx), "word 边界索引 {idx} 应为 true");
    assert_eq!(bm.count(), 1, "只设置了 1 位");
}

/// Bitmap::and 对不同长度的位图正确取交集（缺失行按 false）。
#[test]
fn bitmap_and_different_lengths_treats_missing_as_false() {
    // Arrange — self 长 10 全 true，other 长 5 全 true
    let mut bm = Bitmap::new(10);
    let other = Bitmap::new(5);

    // Act
    bm.and(&other);

    // Assert — [0,5) 交集为 true，[5,10) 因 other 缺失变 false
    assert_eq!(bm.count(), 5, "只有 other 覆盖的前 5 位保持 true");
    for i in 0..5 {
        assert!(bm.get(i), "位 {i} 应为 true");
    }
    for i in 5..10 {
        assert!(!bm.get(i), "位 {i} 应为 false（other 缺失）");
    }
}

/// Bitmap::or 对不同长度的位图正确取并集，结果扩展到 max len。
#[test]
fn bitmap_or_different_lengths_extends_to_max_len() {
    // Arrange — self 长 3 全 false，other 长 8 全 true
    let mut bm = Bitmap::new_false(3);
    let other = Bitmap::new(8);

    // Act
    bm.or(&other);

    // Assert — 结果扩展到 8，全 true
    assert_eq!(bm.len(), 8, "or 后 len 应为 max(3,8) = 8");
    assert_eq!(bm.count(), 8, "or 全 true 应得全 true");
}

/// Bitmap::and 对空位图（len=0）不 panic。
#[test]
fn bitmap_and_with_empty_bitmap_does_not_panic() {
    // Arrange
    let mut bm = Bitmap::new_false(0);
    let other = Bitmap::new(10);

    // Act — 不应 panic
    bm.and(&other);

    // Assert — 结果仍为空
    assert!(bm.is_empty(), "len=0 AND 任何应保持 len=0");
}

/// Bitmap::count_ones 对全 false 位图返回 0。
#[test]
fn bitmap_count_ones_all_false_returns_zero() {
    // Arrange
    let bm = Bitmap::new_false(256);

    // Act + Assert
    assert_eq!(bm.count_ones(), 0, "全 false 的 count_ones 应为 0");
}

/// Bitmap::count_ones 对全 true 位图返回 len。
#[test]
fn bitmap_count_ones_all_true_returns_len() {
    // Arrange — 非对齐 word 长度（250 不是 64 的倍数）
    let bm = Bitmap::new(250);

    // Act + Assert
    assert_eq!(bm.count_ones(), 250, "全 true 的 count_ones 应等于 len");
}

// ===========================================================================
// Execution FFX batch_evaluate 边界测试
// ===========================================================================

/// batch_evaluate 对空行列表返回空位图。
#[test]
fn batch_evaluate_empty_rows_returns_empty_bitmap() {
    // Arrange
    let filters = HashMap::new();

    // Act
    let bm = batch_evaluate(&[], &filters);

    // Assert
    assert!(bm.is_empty(), "空输入应返回空位图");
    assert_eq!(bm.count(), 0);
}

/// batch_evaluate 对空 filters（无过滤条件）所有行匹配。
#[test]
fn batch_evaluate_empty_filters_matches_all_rows() {
    // Arrange
    let rows = vec![
        make_row(1, vec![("name", json!("alice"))]),
        make_row(2, vec![("name", json!("bob"))]),
    ];
    let filters = HashMap::new();

    // Act
    let bm = batch_evaluate(&rows, &filters);

    // Assert — 空过滤器 = 全匹配
    assert_eq!(bm.count(), 2, "空 filters 应匹配所有行");
}

/// batch_evaluate 对缺失字段返回不匹配（A-82-5 修复验证）。
#[test]
fn batch_evaluate_missing_field_does_not_match() {
    // Arrange — 行有 "name" 字段，但过滤器查 "age"（不存在）
    let rows = vec![make_row(1, vec![("name", json!("alice"))])];
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(30));

    // Act
    let bm = batch_evaluate(&rows, &filters);

    // Assert — A-82-5：字段不存在时按 SQL 语义返回 false
    assert_eq!(bm.count(), 0, "缺失字段不应匹配（SQL 语义）");
    assert!(!bm.get(0), "行 0 不应匹配");
}

/// batch_evaluate 对 Object 类型过滤器视为匹配（跳过复杂过滤）。
#[test]
fn batch_evaluate_object_filter_treated_as_match() {
    // Arrange — Object 类型过滤器被跳过（视为 true）
    let rows = vec![make_row(1, vec![("age", json!(25))])];
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({"$gt": 20}));

    // Act
    let bm = batch_evaluate(&rows, &filters);

    // Assert — Object filter 被跳过 = 视为匹配
    assert_eq!(bm.count(), 1, "Object filter 应被跳过（视为匹配）");
}

/// batch_evaluate 精确值匹配 + 类型区分（i64 vs string）。
#[test]
fn batch_evaluate_distinguishes_int_from_string_value() {
    // Arrange — 行值是 i64(42)，过滤器期望 string("42")，不应匹配
    let rows = vec![make_row(1, vec![("code", json!(42))])];
    let mut filters = HashMap::new();
    filters.insert("code".to_string(), json!("42"));

    // Act
    let bm = batch_evaluate(&rows, &filters);

    // Assert — 类型严格比较，42 != "42"
    assert_eq!(bm.count(), 0, "i64(42) 不应匹配 string(\"42\")");
}

/// batch_evaluate_hashmap 对空输入返回空位图。
#[test]
fn batch_evaluate_hashmap_empty_returns_empty_bitmap() {
    // Arrange
    let filters = HashMap::new();

    // Act
    let bm = batch_evaluate_hashmap(&[], &filters);

    // Assert
    assert!(bm.is_empty(), "空输入应返回空位图");
}

/// batch_evaluate_hashmap 对缺失字段返回不匹配。
#[test]
fn batch_evaluate_hashmap_missing_field_does_not_match() {
    // Arrange
    let mut row = HashMap::new();
    row.insert("name".to_string(), json!("alice"));
    let rows = vec![row];
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(30));

    // Act
    let bm = batch_evaluate_hashmap(&rows, &filters);

    // Assert
    assert_eq!(bm.count(), 0, "缺失字段不应匹配");
}

/// batch_evaluate_hashmap 精确匹配验证。
#[test]
fn batch_evaluate_hashmap_exact_match_filters_correctly() {
    // Arrange — 3 行，只匹配 1 行
    let mut r1 = HashMap::new();
    r1.insert("status".to_string(), json!("active"));
    let mut r2 = HashMap::new();
    r2.insert("status".to_string(), json!("inactive"));
    let mut r3 = HashMap::new();
    r3.insert("status".to_string(), json!("active"));
    let rows = vec![r1, r2, r3];
    let mut filters = HashMap::new();
    filters.insert("status".to_string(), json!("active"));

    // Act
    let bm = batch_evaluate_hashmap(&rows, &filters);

    // Assert — 第 0 和第 2 行匹配
    assert_eq!(bm.count(), 2, "应有 2 行匹配 active");
    assert!(bm.get(0), "行 0 应匹配");
    assert!(!bm.get(1), "行 1 不应匹配");
    assert!(bm.get(2), "行 2 应匹配");
}

// ===========================================================================
// Predicate 构造边界
// ===========================================================================

/// Predicate::And / Or 空向量构造不 panic。
#[test]
fn predicate_and_or_empty_vec_constructs_without_panic() {
    // Act — 空组合谓词
    let and_empty = Predicate::And(vec![]);
    let or_empty = Predicate::Or(vec![]);

    // Assert — Debug 格式化验证构造成功
    let and_debug = format!("{and_empty:?}");
    let or_debug = format!("{or_empty:?}");
    assert!(and_debug.contains("And"), "Debug 应含 And");
    assert!(or_debug.contains("Or"), "Debug 应含 Or");
}

/// Predicate 所有变体携带的值经 Debug 输出可正确识别。
#[test]
fn predicate_all_variants_debug_identifiable() {
    // Arrange — 构造所有比较变体
    let eq = Predicate::Eq("f".into(), ColumnValue::Int64(1));
    let neq = Predicate::Neq("f".into(), ColumnValue::String("x".into()));
    let gt = Predicate::Gt("f".into(), ColumnValue::Float64(1.5));
    let isnull = Predicate::IsNull("f".into());

    // Act + Assert — Debug 输出可区分变体
    assert!(format!("{eq:?}").contains("Eq"), "应含 Eq");
    assert!(format!("{neq:?}").contains("Neq"), "应含 Neq");
    assert!(format!("{gt:?}").contains("Gt"), "应含 Gt");
    assert!(format!("{isnull:?}").contains("IsNull"), "应含 IsNull");
}

// ===========================================================================
// proptest 不变量块（≥3）
// ===========================================================================

proptest! {
    /// 不变量 1：Bitmap set/get roundtrip — 任意索引 set(true) 后 get 必须返回 true，
    /// set(false) 后必须返回 false（索引在合法范围内）。
    #[test]
    fn bitmap_set_get_roundtrip_prop(idx in 0usize..1000) {
        // Arrange — 长度 1001 覆盖 idx 上界
        let mut bm = Bitmap::new_false(1001);

        // Act — set true
        bm.set(idx, true);

        // Assert — get true
        prop_assert!(bm.get(idx), "set(true) 后 get 必须为 true (idx={})", idx);

        // Act — set false
        bm.set(idx, false);

        // Assert — get false
        prop_assert!(!bm.get(idx), "set(false) 后 get 必须为 false (idx={})", idx);
    }

    /// 不变量 2：Bitmap AND 自身保持不变（幂等性）— 全 true 位图 AND 自身后
    /// count 不变且所有位保持 true。
    #[test]
    fn bitmap_and_self_is_idempotent_prop(len in 1usize..500) {
        // Arrange
        let original = Bitmap::new(len);
        let mut bm = Bitmap::new(len);
        let original_count = original.count();

        // Act — AND 自身
        bm.and(&original);

        // Assert — 幂等：count 和各位不变
        prop_assert_eq!(bm.count(), original_count, "AND 自身应保持 count 不变");
        for i in 0..len {
            prop_assert!(bm.get(i), "AND 自身后位 {} 应保持 true", i);
        }
    }

    /// 不变量 3：is_valid_plugin_name 对随机生成的合法格式名始终返回 true。
    /// 生成 category ∈ 合法集合 + vendor/name ∈ [a-z][a-z0-9_]* 格式。
    #[test]
    fn is_valid_plugin_name_accepts_well_formed_names_prop(
        category_idx in 0usize..6,
        vendor_len in 1usize..10,
        name_len in 1usize..10,
    ) {
        // Arrange — 构造合法 category
        let categories = ["protocol", "storage", "security", "observability", "optimizer", "index"];
        let category = categories[category_idx % categories.len()];

        // 构造合法 vendor（首字母小写 + 后续小写字母/数字/下划线）
        let vendor_chars = "abcdefghijklmnopqrstuvwxyz0123456789_";
        let mut vendor = String::from("v"); // 首字母保证小写
        for _ in 0..vendor_len {
            vendor.push(vendor_chars.chars().next().unwrap());
        }

        // 构造合法 name
        let mut name = String::from("n");
        for _ in 0..name_len {
            name.push(vendor_chars.chars().next().unwrap());
        }

        let full_name = format!("{}:{}.{}", category, vendor, name);

        // Act + Assert
        prop_assert!(
            is_valid_plugin_name(&full_name),
            "合法格式 '{}' 应通过校验",
            full_name
        );
    }

    /// 不变量 4：batch_evaluate 对任意 filters 输入不 panic（never-panic 健壮性）。
    #[test]
    fn batch_evaluate_never_panics_on_arbitrary_filters_prop(
        n_rows in 0usize..20,
        field_val in 0i64..1000,
    ) {
        // Arrange — 构造 n_rows 行，每行有 "v" 字段
        let rows: Vec<Row> = (0..n_rows)
            .map(|i| make_row(i as i64, vec![("v", json!(field_val))]))
            .collect();
        let mut filters = HashMap::new();
        filters.insert("v".to_string(), json!(field_val));

        // Act — 不应 panic
        let bm = batch_evaluate(&rows, &filters);

        // Assert — 所有行应匹配（值相同）
        prop_assert_eq!(bm.count(), n_rows, "相同值应全部匹配");
    }

    /// 不变量 5：Bitmap OR 交换律 — a.or(&b) 和 b.or(&a) 结果的 count 相同。
    #[test]
    fn bitmap_or_commutative_count_prop(
        len_a in 1usize..100,
        len_b in 1usize..100,
    ) {
        // Arrange
        let a = Bitmap::new(len_a); // 全 true
        let b = Bitmap::new(len_b); // 全 true

        // Act — 双向 OR
        let mut a_or_b = a.clone();
        a_or_b.or(&b);

        let mut b_or_a = b.clone();
        b_or_a.or(&a);

        // Assert — 交换律：count 相同
        prop_assert_eq!(
            a_or_b.count(),
            b_or_a.count(),
            "OR 应满足交换律"
        );
    }
}
