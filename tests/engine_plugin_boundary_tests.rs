#![allow(clippy::cognitive_complexity)]
//! engine/plugin 低优先级模块边界值与异常值测试（阶段 2 深度加固）
//!
//! 覆盖目标：
//! - src/engine/builder.rs / config.rs / table_handles.rs / entity_persist.rs
//! - src/plugin/registry.rs / protocol.rs / storage.rs / security.rs / index.rs / observability.rs
//!
//! 本文件只补边界/异常缺口，避免重复已有 coverage 测试的 happy-path。

use pks_db::config::{PksConfig, PluginConfig};
use pks_db::engine::{PksDb, PksDbBuilder};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::error::PksError;
use pks_db::plugin::registry::RegistryError;
use pks_db::plugin::{
    BitcaskEnginePlugin, DsqpProtocolPlugin, IndexPlugin, ObservabilityPlugin, PaxEnginePlugin,
    Plugin, PluginCategory, PluginRegistry, PluginRegistryExt, SmCryptoPlugin,
    StorageEnginePlugin, registry_defaults,
};
use pks_db::plugin::PluginExt;
use rstest::rstest;
use std::collections::HashMap;
use std::sync::Arc;
use tempfile::tempdir;

/// 测试用通用插件，可控制 name / version / category。
struct BoundaryPlugin {
    name: &'static str,
    version: (u32, u32, u32),
    category: PluginCategory,
}

impl Plugin for BoundaryPlugin {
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

/// 测试用索引插件，验证预留 trait 的边界行为。
struct BoundaryIndexPlugin;

impl Plugin for BoundaryIndexPlugin {
    fn name(&self) -> &str {
        "index:pks.boundary_index"
    }

    fn version(&self) -> (u32, u32, u32) {
        (0, 0, 1)
    }

    fn category(&self) -> PluginCategory {
        PluginCategory::Index
    }
}

impl IndexPlugin for BoundaryIndexPlugin {
    fn index_type(&self) -> &str {
        "hnsw"
    }
}

/// 测试用可观测性插件，验证预留 trait 的边界行为。
struct BoundaryObservabilityPlugin;

impl Plugin for BoundaryObservabilityPlugin {
    fn name(&self) -> &str {
        "observability:pks.boundary_observer"
    }

    fn version(&self) -> (u32, u32, u32) {
        (0, 0, 1)
    }

    fn category(&self) -> PluginCategory {
        PluginCategory::Observability
    }
}

impl ObservabilityPlugin for BoundaryObservabilityPlugin {
    fn observer_name(&self) -> &str {
        "metrics"
    }
}

/// 构造最小实体定义 fixture。
fn make_entity(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

                default_expr: None,
}],
        relations: HashMap::new(),
        mode: Default::default(),
        checks: std::collections::HashMap::new(),
    foreign_keys: std::collections::HashMap::new(),
    indexes: std::collections::HashMap::new(),
}
}

/// 构造合法测试插件。
fn plugin(
    name: &'static str,
    version: (u32, u32, u32),
    category: PluginCategory,
) -> Arc<dyn Plugin> {
    Arc::new(BoundaryPlugin {
        name,
        version,
        category,
    })
}

/// 插件名格式边界：空、裸名、大写、缺 vendor、非法 category 必须返回 InvalidName。
#[rstest]
#[case::empty("")]
#[case::bare_name("bitcask")]
#[case::upper_category("Storage:pks.bitcask")]
#[case::upper_name("storage:pks.BitCask")]
#[case::missing_vendor("storage:bitcask")]
#[case::unknown_category("cache:pks.bitcask")]
#[case::unicode("index:pks.索引")]
#[case::contains_nul("index:pks.bad\0name")]
fn plugin_registry_rejects_invalid_name_boundaries(#[case] name: &'static str) {
    // Arrange
    let registry = PluginRegistry::new();

    // Act
    let result = registry.register(plugin(name, (1, 0, 0), PluginCategory::Index));

    // Assert
    match result {
        Err(RegistryError::InvalidName(actual)) => {
            assert_eq!(actual, name, "InvalidName 应精确回显非法插件名");
        }
        other => panic!("非法插件名 {name:?} 应返回 InvalidName，实际: {other:?}"),
    }
    assert_eq!(registry.count(), 0, "非法插件不得写入 registry");
}

/// 合规三段式插件名覆盖 6 个合法 category，注册后可按原名查询。
#[rstest]
#[case::protocol("protocol:pks.dsqp_ext", PluginCategory::Protocol)]
#[case::storage("storage:pks.bitcask_ext", PluginCategory::Storage)]
#[case::security("security:pks.sm_crypto_ext", PluginCategory::Security)]
#[case::observability("observability:pks.metrics_ext", PluginCategory::Observability)]
#[case::optimizer("optimizer:pks.cost_based", PluginCategory::Optimizer)]
#[case::index("index:pks.hnsw_ext", PluginCategory::Index)]
fn plugin_registry_accepts_valid_three_part_names(
    #[case] name: &'static str,
    #[case] category: PluginCategory,
) {
    // Arrange
    let registry = PluginRegistry::new();

    // Act
    registry
        .register(plugin(name, (1, 2, 3), category))
        .expect("合规三段式插件名应注册成功");

    // Assert
    assert!(registry.contains(name), "注册后应可按原名查询");
    assert_eq!(registry.version(name), Some((1, 2, 3)), "版本应精确保留");
    assert_eq!(registry.category_of(name), Some(category), "分类应精确保留");
}

/// 同名同版本重复注册必须幂等，同名异版本必须返回 NameConflict 且保留旧版本。
#[test]
fn plugin_registry_duplicate_registration_is_idempotent_or_conflict() {
    // Arrange
    let registry = PluginRegistry::new();
    registry
        .register(plugin(
            "index:pks.dup_boundary",
            (1, 0, 0),
            PluginCategory::Index,
        ))
        .expect("首次注册应成功");

    // Act
    let same = registry.register(plugin(
        "index:pks.dup_boundary",
        (1, 0, 0),
        PluginCategory::Index,
    ));
    let conflict = registry.register(plugin(
        "index:pks.dup_boundary",
        (2, 0, 0),
        PluginCategory::Index,
    ));

    // Assert
    assert!(same.is_ok(), "同名同版本应幂等成功");
    match conflict {
        Err(RegistryError::NameConflict(name, old, new)) => {
            assert_eq!(name, "index:pks.dup_boundary");
            assert_eq!(old, (1, 0, 0));
            assert_eq!(new, (2, 0, 0));
        }
        other => panic!("同名异版本应返回 NameConflict，实际: {other:?}"),
    }
    assert_eq!(registry.count(), 1, "冲突注册不得覆盖旧插件");
    assert_eq!(registry.version("index:pks.dup_boundary"), Some((1, 0, 0)));
}

/// 禁用 bitcask 插件但保留 pax 时，builder 默认引擎应回退到 pax 并成功构建
/// （F2a 配套：默认引擎 pax，禁 bitcask 留 pax 的配置合法，见 builder.rs 回退逻辑）。
#[test]
fn engine_builder_falls_back_when_bitcask_disabled() {
    // Arrange
    let config = PluginConfig {
        bitcask_enabled: false,
        pax_enabled: true,
        dsqp_enabled: true,
        crypto_enabled: true,
    };

    // Act
    let result = PksDbBuilder::memory().with_plugin_config(&config).build();

    // Assert：pax 仍可用，构建成功（不再期待 PluginError）
    let db = result.expect("禁 bitcask 留 pax 时构建应成功（回退语义）");
    assert!(
        db.registry().contains("storage:pks.pax"),
        "pax 插件应已注册"
    );
}

/// builder 多次 build 使用不同实例应互不共享表句柄状态。
#[test]
fn engine_builder_multiple_builds_do_not_share_table_handles() {
    // Arrange
    let db1 = PksDbBuilder::memory().build().expect("db1 应构建成功");
    let db2 = PksDbBuilder::memory().build().expect("db2 应构建成功");
    let table = "builder_multi_table";

    // Act
    db1.create_table(make_entity(table))
        .expect("db1 建表应成功");

    // Assert
    assert!(
        db1.get_table_handle(table).is_some(),
        "db1 应持有新建表句柄"
    );
    assert!(
        db2.get_table_handle(table).is_none(),
        "db2 不应泄漏 db1 的表句柄"
    );
}

/// get_table_handle 对不存在、空字符串、大小写不同表名都应返回 None。
#[rstest]
#[case::missing("missing_table")]
#[case::empty("")]
#[case::case_mismatch("USERS")]
fn engine_table_handle_missing_boundaries_return_none(#[case] table: &str) {
    // Arrange
    let db = PksDbBuilder::memory().build().expect("内存 DB 应构建成功");
    db.create_table(make_entity("users")).expect("建表应成功");

    // Act
    let handle = db.get_table_handle(table);

    // Assert
    assert!(
        handle.is_none(),
        "未注册或大小写不匹配表名 {table:?} 应返回 None"
    );
}

/// create_table 对重复表名应报错拒绝（防 schema 覆盖致数据损坏），
/// 且不产生第二份表名、原句柄不受影响（bitcask_backend backend_impl.rs:33 硬化语义）。
#[test]
fn engine_create_table_duplicate_table_name_is_rejected() {
    // Arrange
    let db = PksDbBuilder::memory().build().expect("内存 DB 应构建成功");
    let table = "dup_table_boundary";
    db.create_table(make_entity(table)).expect("首次建表应成功");

    // Act
    let result = db.create_table(make_entity(table));

    // Assert
    let err = result.expect_err("重复建表应报错拒绝（不允许静默覆盖 schema）");
    assert!(
        err.to_string().contains("already exists"),
        "错误消息应指出表已存在，实际: {err}"
    );
    let occurrences = db.list_tables().into_iter().filter(|t| t == table).count();
    assert_eq!(occurrences, 1, "拒绝后不得产生第二份表定义");
    assert!(
        db.get_table_handle(table).is_some(),
        "拒绝后原表句柄仍应存在"
    );
}

/// entity_persist 对空持久化目录应无错误返回，schema 列表保持为空。
#[test]
fn engine_open_path_empty_directory_has_no_tables() {
    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("empty_engine_db");

    // Act
    let db = PksDb::open_path(&path).expect("空持久化路径应可打开");

    // Assert：系统表（__audit_log/__pks_users 等）随库自动建，用户表应为空
    let user_tables: Vec<String> = db
        .list_tables()
        .into_iter()
        .filter(|t| !t.starts_with("__"))
        .collect();
    assert!(
        user_tables.is_empty(),
        "空目录不应加载出用户表定义，实际: {:?}",
        user_tables
    );
    assert!(
        db.get_table_handle("missing").is_none(),
        "空目录中不存在任何表句柄"
    );
}

/// open_with_config 对临时目录路径应成功打开，并保持空表状态。
#[test]
fn engine_open_with_config_temp_directory_path_has_no_tables() {
    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("configured_engine_db");
    let config = PksConfig::default();

    // Act
    let db = PksDb::open_with_config(&path, config).expect("临时目录路径应可打开");

    // Assert：系统表（__audit_log/__pks_users 等）随库自动建，用户表应为空
    let user_tables: Vec<String> = db
        .list_tables()
        .into_iter()
        .filter(|t| !t.starts_with("__"))
        .collect();
    assert!(
        user_tables.is_empty(),
        "新配置库不应包含用户表定义，实际: {:?}",
        user_tables
    );
    assert!(
        db.get_table_handle("missing").is_none(),
        "新配置库不存在 missing 表句柄"
    );
}

/// PAX 持久化模式在 W4 审计补救后已支持，返回 Ok。
#[test]
fn plugin_pax_persistent_backend_succeeds() {
    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");
    let registry = registry_defaults();

    // Act
    let result = registry.create_persistent_backend_by("pax", tmp.path());

    // Assert — W4 后 PAX 支持持久化
    assert!(
        result.is_ok(),
        "PAX 持久化应成功（W4 审计补救），实际返回 Err: {:?}",
        result.err()
    );
}

/// 未知存储引擎类型查询应返回 DatabaseError 且保留原始引擎名。
#[rstest]
#[case::empty("")]
#[case::unknown("not_registered")]
#[case::case_mismatch("Bitcask")]
fn plugin_storage_backend_unknown_engine_returns_database_error(#[case] engine: &str) {
    // Arrange
    let registry = registry_defaults();

    // Act
    let result = registry.create_memory_backend_by(engine);

    // Assert
    match result {
        Err(PksError::DatabaseError(msg)) => {
            assert!(msg.contains(engine), "错误应回显未知引擎名，实际: {msg}");
            assert!(msg.contains("未注册"), "错误应说明未注册，实际: {msg}");
        }
        other => panic!(
            "未知引擎应返回 DatabaseError，实际类型非预期: {}",
            other.is_ok()
        ),
    }
}

/// 默认核心插件 name/category/version 边界值必须保持稳定。
#[test]
fn plugin_core_plugins_expose_stable_metadata() {
    // Arrange
    let protocol = DsqpProtocolPlugin;
    let bitcask = BitcaskEnginePlugin;
    let pax = PaxEnginePlugin;
    let security = SmCryptoPlugin;

    // Act + Assert
    assert_eq!(protocol.name(), "protocol:pks.dsqp");
    assert_eq!(protocol.category(), PluginCategory::Protocol);
    assert_eq!(protocol.version(), (0, 5, 0));

    assert_eq!(bitcask.name(), "storage:pks.bitcask");
    assert_eq!(bitcask.category(), PluginCategory::Storage);
    assert_eq!(bitcask.engine_type(), "bitcask");
    assert!(
        bitcask.as_storage_engine().is_some(),
        "Bitcask 必须可作为存储引擎发现"
    );

    assert_eq!(pax.name(), "storage:pks.pax");
    assert_eq!(pax.category(), PluginCategory::Storage);
    assert_eq!(pax.engine_type(), "pax");
    assert!(
        pax.as_storage_engine().is_some(),
        "PAX 必须可作为存储引擎发现"
    );

    assert_eq!(security.name(), "security:pks.sm_crypto");
    assert_eq!(security.category(), PluginCategory::Security);
    assert_eq!(security.version(), (0, 1, 0));
}

/// 预留 IndexPlugin / ObservabilityPlugin trait 对空名称不做额外修饰，直接返回实现值。
#[test]
fn plugin_reserved_traits_return_exact_type_names() {
    // Arrange
    let index = BoundaryIndexPlugin;
    let observer = BoundaryObservabilityPlugin;

    // Act
    let index_type = index.index_type();
    let observer_name = observer.observer_name();

    // Assert
    assert_eq!(
        index_type, "hnsw",
        "IndexPlugin::index_type 应精确返回实现值"
    );
    assert_eq!(
        observer_name, "metrics",
        "ObservabilityPlugin::observer_name 应精确返回实现值"
    );
    assert_eq!(index.name(), "index:pks.boundary_index");
    assert_eq!(observer.name(), "observability:pks.boundary_observer");
}
