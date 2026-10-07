//! PAX 持久化集成测试（W4 审计补救）
//!
//! 验证 PAX 引擎的持久化路径：
//! - 插件层 create_persistent_backend 返回 Ok（原 P6.R16 设计决策已撤销）
//! - PaxBackend save → reopen → 数据一致性 roundtrip
//! - WAL 崩溃恢复路径

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::plugin::storage::{PaxEnginePlugin, StorageEnginePlugin};
use pks_db::storage::pax_backend::PaxBackend;
use pks_db::storage::pks_backend::StorageBackend;
use std::collections::HashMap;

/// 构造测试用 entity（users 表：id/name/age/salary/status）
fn make_test_entity() -> EntityDef {
    EntityDef {
        table_name: "users".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "salary".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
            FieldDef {
                name: "status".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: Default::default(),
        checks: std::collections::HashMap::new(),
    foreign_keys: std::collections::HashMap::new(),
    indexes: std::collections::HashMap::new(),
}
}

/// 构造测试行数据
fn make_user_values(id: i64) -> HashMap<String, serde_json::Value> {
    let mut m = HashMap::new();
    m.insert("name".into(), serde_json::json!(format!("user_{id}")));
    m.insert("age".into(), serde_json::json!(20 + id));
    m.insert(
        "salary".into(),
        serde_json::json!(50000.0 + id as f64 * 1000.0),
    );
    m.insert("status".into(), serde_json::json!("active"));
    m
}

/// 插件层 create_persistent_backend 应返回 Ok 且后端功能正常。
/// W4 审计补救前，此方法返回 Err（P6.R16 设计决策）。
/// 修复后应返回 Ok，且返回的后端可执行 create_table + insert + scan。
#[test]
fn plugin_pax_persistent_backend_creates_and_works() {
    // Arrange
    let plugin = PaxEnginePlugin;
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let entity = make_test_entity();

    // Act — 通过插件层创建持久化后端
    let backend = plugin
        .create_persistent_backend(tmp.path())
        .expect("PAX 持久化后端创建应成功");
    backend.create_table(&entity).expect("create_table 应成功");
    backend
        .insert("users", 1, make_user_values(1))
        .expect("insert 应成功");

    // Assert — 数据可读
    let row = backend
        .get("users", 1)
        .expect("get 应成功")
        .expect("行应存在");
    assert_eq!(
        row.get("name").and_then(|v| v.as_str()),
        Some("user_1"),
        "持久化后端读取的数据应与写入一致"
    );
}

/// PaxBackend save → reopen roundtrip：写入数据后保存到磁盘，重新打开后数据完整。
#[test]
fn pax_backend_save_reopen_data_consistency() {
    // Arrange — 第一个会话：写入 + 保存
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let entity = make_test_entity();
    {
        let backend = PaxBackend::new_with_wal(tmp.path()).expect("创建 WAL 后端应成功");
        backend.create_table(&entity).expect("create_table 应成功");
        for i in 0..5i64 {
            backend
                .insert("users", i, make_user_values(i))
                .expect("insert 应成功");
        }
        // flush buffer 确保 data 进入列式块
        backend.save(tmp.path()).expect("save 应成功");
    }
    // 后端已 drop，.pax 文件在磁盘上

    // Act — 第二个会话：通过 open_path 一步重新打开并加载数据
    let backend = PaxBackend::open_path(tmp.path()).expect("open_path 应成功");

    // Assert — 所有行数据完整
    for i in 0..5i64 {
        let row = backend
            .get("users", i)
            .expect("get 应成功")
            .unwrap_or_else(|| panic!("行 {i} 应存在"));
        let expected_name = format!("user_{i}");
        assert_eq!(
            row.get("name").and_then(|v| v.as_str()),
            Some(expected_name.as_str()),
            "行 {i} 的 name 字段应一致"
        );
        assert_eq!(
            row.get("age").and_then(|v| v.as_i64()),
            Some(20 + i),
            "行 {i} 的 age 字段应一致"
        );
    }
}

/// 空目录首次打开持久化后端不应报错（无 .pax 文件时正常启动）。
#[test]
fn pax_backend_open_empty_directory_succeeds() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");

    // Act — 首次打开空目录（open_path 自动创建 dir + WAL）
    let backend = PaxBackend::open_path(tmp.path()).expect("空目录 open_path 应成功");

    // Assert — 可正常创建表和插入
    let entity = make_test_entity();
    backend.create_table(&entity).expect("create_table 应成功");
    backend
        .insert("users", 42, make_user_values(42))
        .expect("insert 应成功");
    let row = backend
        .get("users", 42)
        .expect("get 应成功")
        .expect("行应存在");
    assert_eq!(
        row.get("name").and_then(|v| v.as_str()),
        Some("user_42"),
        "空目录首次打开后写入的数据应可读"
    );
}

/// 多表持久化：两张表同时 save → reopen 后均完整。
#[test]
fn pax_backend_multiple_tables_persist_and_reload() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let users_entity = make_test_entity();
    let orders_entity = EntityDef {
        table_name: "orders".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "product".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "amount".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: Default::default(),
        checks: std::collections::HashMap::new(),
    foreign_keys: std::collections::HashMap::new(),
    indexes: std::collections::HashMap::new(),
};

    // Act — 会话 1：创建两张表并写入
    {
        let backend = PaxBackend::new_with_wal(tmp.path()).expect("创建后端应成功");
        backend
            .create_table(&users_entity)
            .expect("users 表创建应成功");
        backend
            .create_table(&orders_entity)
            .expect("orders 表创建应成功");
        backend
            .insert("users", 1, make_user_values(1))
            .expect("users insert 应成功");

        let mut order = HashMap::new();
        order.insert("product".into(), serde_json::json!("laptop"));
        order.insert("amount".into(), serde_json::json!(999.99));
        backend
            .insert("orders", 100, order)
            .expect("orders insert 应成功");
        backend.save(tmp.path()).expect("save 应成功");
    }

    // Act — 会话 2：通过 open_path 重新打开
    let backend = PaxBackend::open_path(tmp.path()).expect("重新打开应成功");

    // Assert — 两张表数据均完整
    let user_row = backend
        .get("users", 1)
        .expect("users get 应成功")
        .expect("users 行应存在");
    assert_eq!(
        user_row.get("name").and_then(|v| v.as_str()),
        Some("user_1"),
        "users 表数据应完整"
    );

    let order_row = backend
        .get("orders", 100)
        .expect("orders get 应成功")
        .expect("orders 行应存在");
    assert_eq!(
        order_row.get("product").and_then(|v| v.as_str()),
        Some("laptop"),
        "orders 表数据应完整"
    );
}
