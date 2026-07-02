//! PAX 持久化 save → load 往返一致性集成测试（W4，P6.R16 方案 B）
//!
//! 验证链路：PaxBackend::save(dir) → PaxBackend::open_path(dir)
//! - save 写入 schemas/*.json + <table>.pax
//! - open_path 读取并重建 tables + entity_graph
//! - 往返后 list_tables 结果应包含 save 前的表
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 行为命名）。

use std::sync::Arc;

use dashmap::DashMap;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::pax_backend::PaxBackend;
use pks_db::storage::pks_backend::StorageBackend;
use tempfile::tempdir;

// ============================================================
// helpers
// ============================================================

/// 构造带 i64 PK + String 字段的 entity
fn make_entity(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 创建带 entity_graph 的 PaxBackend（通过 pub with_entity_graph 注入）
fn make_backend_with_entity(table: &str) -> PaxBackend {
    let entity = make_entity(table);
    let eg = Arc::new(DashMap::new());
    eg.insert(table.to_string(), entity.clone());
    let backend = PaxBackend::new().with_entity_graph(eg);
    // 通过 StorageBackend::create_table 注册表结构
    <PaxBackend as StorageBackend>::create_table(&backend, &entity)
        .expect("create_table 失败");
    backend
}

// ============================================================
// 空目录首次启动
// ============================================================

/// 空目录（不存在）调用 open_path 应成功创建空引擎。
#[test]
fn open_path_nonexistent_dir_creates_empty_backend() {
    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");
    let dir = tmp.path().join("subdir_not_exist");

    // Act
    let backend = PaxBackend::open_path(&dir).expect("空目录应成功");

    // Assert — 引擎有效，tables 为空
    let tables = backend.list_tables().expect("list_tables 失败");
    assert_eq!(tables.len(), 0, "空目录应为 0 表");
}

/// 空目录（存在但无文件）调用 open_path 应成功。
#[test]
fn open_path_empty_dir_returns_empty_backend() {
    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");

    // Act
    let backend = PaxBackend::open_path(tmp.path()).expect("空目录应成功");

    // Assert
    let tables = backend.list_tables().expect("list_tables 失败");
    assert_eq!(tables.len(), 0);
}

// ============================================================
// save → open_path 往返一致性
// ============================================================

/// save 后 open_path 应恢复相同表列表。
#[test]
fn save_then_open_path_preserves_table_list() {
    // Arrange — 创建带 1 个表的 backend
    let tmp = tempdir().expect("创建临时目录失败");
    let mut backend = make_backend_with_entity("users");

    // Act — save 然后 open_path
    backend.save(tmp.path()).expect("save 失败");
    let restored = PaxBackend::open_path(tmp.path()).expect("open_path 失败");

    // Assert — 表列表应一致
    let restored_tables = restored.list_tables().expect("list_tables 失败");
    assert!(
        restored_tables.contains(&"users".to_string()),
        "恢复后应包含 users 表，实际: {:?}",
        restored_tables
    );
}

/// 空表 save → open_path 往返（无数据行，仅 schema）。
#[test]
fn save_empty_table_then_open_path_preserves_schema() {
    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");
    let mut backend = make_backend_with_entity("empty_tbl");

    // Act
    backend.save(tmp.path()).expect("save 失败");
    let restored = PaxBackend::open_path(tmp.path()).expect("open_path 失败");

    // Assert — schema 恢复（list_tables 包含表名）
    let restored_tables = restored.list_tables().expect("list_tables 失败");
    assert!(
        restored_tables.contains(&"empty_tbl".to_string()),
        "空表 schema 应被恢复"
    );
}

// ============================================================
// 插件层 create_persistent_backend
// ============================================================

/// PaxEnginePlugin.create_persistent_backend 在空目录应返回有效 backend。
#[test]
fn pax_plugin_create_persistent_on_empty_dir_returns_valid_backend() {
    use pks_db::plugin::{StorageEnginePlugin, PaxEnginePlugin};

    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");
    let plugin = PaxEnginePlugin;

    // Act
    let backend = plugin
        .create_persistent_backend(tmp.path())
        .expect("插件层应返回 Ok");

    // Assert — 是有效的 StorageBackend（可 list_tables）
    let tables = backend.list_tables().expect("list_tables 失败");
    assert_eq!(tables.len(), 0, "空目录应为 0 表");
    assert_eq!(plugin.engine_type(), "pax");
}

/// PaxEnginePlugin.create_persistent_backend 在不存在目录应自动创建。
#[test]
fn pax_plugin_create_persistent_creates_missing_dir() {
    use pks_db::plugin::{StorageEnginePlugin, PaxEnginePlugin};

    // Arrange — 不存在的嵌套目录
    let tmp = tempdir().expect("创建临时目录失败");
    let nested = tmp.path().join("a/b/c");

    let plugin = PaxEnginePlugin;

    // Act
    let result = plugin.create_persistent_backend(&nested);

    // Assert — 应成功且目录被创建
    assert!(result.is_ok(), "应自动创建嵌套目录，实际 Err = {:?}", result.err());
    assert!(nested.exists(), "目录应被创建");
}
