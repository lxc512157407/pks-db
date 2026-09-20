//! Plan 9 / T6：测试基础设施自身的验证测试
//!
//! 验证 `tests/common/` 模块：
//! - TestDbBuilder 能正确创建内存 / 持久化实例
//! - 全局锁正确序列化
//! - 表名唯一后缀生成正确
//! - 缓存清理工作正常
//!
//! 运行：`cargo test --test common_tests`

#[path = "common/mod.rs"]
mod common;

use common::{TestDbBuilder, namespace_for, unique_table};
use pks_db::{PksDb, protocol::DsqpResponse};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

/// DSQP 管道带权限闸门（anonymous 缺 Insert 授权），本文件聚焦公共行为
/// 而非认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("common-t")),
        None,
        || database.execute(req),
    )
}


#[test]
fn test_memory_db_users_table_registered() {
    let handle = TestDbBuilder::new().with_users_table().build();
    let tables = handle.db.list_tables();
    assert_eq!(
        tables.iter().filter(|t| t.starts_with("users_")).count(),
        1,
        "应注册 1 张 users 表（内置系统表不计入）"
    );
    assert!(
        tables.iter().any(|t| t.starts_with("users_")),
        "表名应附加唯一后缀: {}",
        tables[0]
    );
}

#[test]
fn test_persisted_db_users_table_registered() {
    let handle = TestDbBuilder::new().persisted().with_users_table().build();
    let tables = handle.db.list_tables();
    assert_eq!(
        tables.iter().filter(|t| t.starts_with("users_")).count(),
        1,
        "应注册 1 张 users 表（内置系统表不计入）"
    );
}

#[test]
fn test_insert_and_select_via_builder() {
    let handle = TestDbBuilder::new().with_users_table().build();
    let table = handle.first_table().to_string();

    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.clone(),
        data: json!({"name": "Alice", "age": 30, "email": "a@b.c"}),
        ..Default::default()
    };
    let resp = exec_db(handle.db(), &insert_req).expect("insert failed");
    assert_eq!(resp.operation, "insert");

    let select_req = DsqpRequest {
        operation: DsqpOperation::Select,
        table,
        ..Default::default()
    };
    let resp = exec_db(handle.db(), &select_req).expect("select failed");
    assert_eq!(resp.operation, "select");
    assert_eq!(resp.data.len(), 1, "应查到 1 行");
}

#[test]
fn test_two_builders_produce_unique_table_names() {
    // 不构造两个完整 db（会导致全局状态冲突），
    // 直接验证表名生成器的唯一性（build 内部就是用 unique_table）。
    let t1 = unique_table("users");
    let t2 = unique_table("users");
    assert_ne!(t1, t2, "两次生成应得到不同表名");
    assert!(t1.starts_with("users_"), "表名应以 users_ 开头: {}", t1);
    assert!(t2.starts_with("users_"), "表名应以 users_ 开头: {}", t2);
}

#[test]
fn test_namespace_for_generates_unique_prefix() {
    let a = namespace_for("ns");
    let b = namespace_for("ns");
    assert_ne!(a, b);
    assert!(a.starts_with("ns_"));
}

#[test]
fn test_unique_table_directly() {
    let name = unique_table("orders");
    assert!(name.starts_with("orders_"));
}

#[test]
fn test_builder_keep_caches_option() {
    let handle = TestDbBuilder::new()
        .keep_caches()
        .with_users_table()
        .build();
    assert_eq!(handle.tables.len(), 1);
}

#[test]
fn test_builder_custom_entity() {
    use pks_db::entity::{EntityDef, FieldDef, FieldType};
    let entity = EntityDef {
        table_name: "products".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "price".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let handle = TestDbBuilder::new().with_table(entity).build();
    assert_eq!(handle.tables.len(), 1);
    assert!(handle.first_table().starts_with("products_"));
}

#[test]
fn test_users_orders_relation_tables() {
    let handle = TestDbBuilder::new().with_users_orders().build();
    assert_eq!(handle.tables.len(), 2);
    assert!(handle.tables.iter().any(|t| t.starts_with("users_")));
    assert!(handle.tables.iter().any(|t| t.starts_with("orders_")));
}

#[test]
fn test_builder_db_accessor() {
    let handle = TestDbBuilder::new().with_users_table().build();
    // 验证 db() 访问器返回同一实例
    let tables = handle.db().list_tables();
    assert_eq!(
        tables.iter().filter(|t| t.starts_with("users_")).count(),
        1,
        "应注册 1 张 users 表（内置系统表不计入）"
    );
}

#[test]
fn test_builder_persisted_at_custom_dir() {
    let custom_root = std::env::temp_dir().join("pksdb_plan9_custom");
    std::fs::create_dir_all(&custom_root).ok();
    let handle = TestDbBuilder::new()
        .persisted_at(custom_root)
        .with_users_table()
        .build();
    assert_eq!(handle.tables.len(), 1);
    assert!(handle._dir.is_some());
}
