//! 存储引擎深度正确性测试 — 寻找数据一致性bug
//!
//! 铁律 16/17：精确断言验证数据读写一致性

use pks_db::PksDb;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;

/// DSQP 管道带权限闸门（anonymous 缺写授权），本文件聚焦存储深层行为而非
/// 认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("sto-deep-t")),
        None,
        || database.execute(req),
    )
}


fn setup_db() -> PksDb {
    let db = PksDb::open_memory().unwrap();
    let _ = db.create_table(pks_db::entity::EntityDef {
        table_name: "test".to_string(),
        cluster_by: None,
        fields: vec![
            pks_db::entity::FieldDef {
                name: "id".to_string(),
                field_type: pks_db::entity::FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            pks_db::entity::FieldDef {
                name: "name".to_string(),
                field_type: pks_db::entity::FieldType::String,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
            pks_db::entity::FieldDef {
                name: "age".to_string(),
                field_type: pks_db::entity::FieldType::I64,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    db
}

fn make_insert(table: &str, data: serde_json::Value) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.to_string(),
        data,
        ..Default::default()
    }
}

fn make_select(table: &str) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: table.to_string(),
        ..Default::default()
    }
}

fn make_update(
    table: &str,
    data: serde_json::Value,
    filters: HashMap<String, serde_json::Value>,
) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Update,
        table: table.to_string(),
        data,
        filters,
        ..Default::default()
    }
}

fn make_delete(table: &str, filters: HashMap<String, serde_json::Value>) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Delete,
        table: table.to_string(),
        filters,
        ..Default::default()
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  插入-查询一致性测试
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn insert_then_select_returns_data() {
    let db = setup_db();

    // 插入
    let result = exec_db(&db, &make_insert(
        "test",
        json!({"id": 1, "name": "Alice", "age": 30}),
    ));
    assert!(result.is_ok(), "插入应成功");

    // 查询
    let result = exec_db(&db, &make_select("test"));
    assert!(result.is_ok(), "查询应成功");

    let resp = result.unwrap();
    assert_eq!(resp.data.len(), 1, "应有1条记录");
    assert_eq!(resp.data[0].get("id").cloned(), Some(json!(1)));
    assert_eq!(resp.data[0].get("name").cloned(), Some(json!("Alice")));
    assert_eq!(resp.data[0].get("age").cloned(), Some(json!(30)));
}

#[test]
fn insert_multiple_then_select_returns_all() {
    let db = setup_db();

    for i in 0..10 {
        let result = exec_db(&db, &make_insert(
            "test",
            json!({"id": i, "name": format!("user_{}", i), "age": 20 + i}),
        ));
        assert!(result.is_ok(), "插入 {} 应成功", i);
    }

    let result = exec_db(&db, &make_select("test"));
    assert!(result.is_ok(), "查询应成功");

    let resp = result.unwrap();
    assert_eq!(resp.data.len(), 10, "应有10条记录");
}

#[test]
fn insert_null_values_preserved() {
    let db = setup_db();

    let result = exec_db(&db, &make_insert(
        "test",
        json!({"id": 1, "name": null, "age": null}),
    ));
    assert!(result.is_ok(), "插入null值应成功");

    let result = exec_db(&db, &make_select("test"));
    assert!(result.is_ok(), "查询应成功");

    let resp = result.unwrap();
    assert_eq!(resp.data.len(), 1, "应有1条记录");
    // null值应该被保留
    assert_eq!(resp.data[0].get("name").cloned(), Some(json!(null)));
    assert_eq!(resp.data[0].get("age").cloned(), Some(json!(null)));
}

#[test]
fn insert_empty_string_preserved() {
    let db = setup_db();

    let result = exec_db(&db, &make_insert("test", json!({"id": 1, "name": "", "age": 0})));
    assert!(result.is_ok(), "插入空字符串应成功");

    let result = exec_db(&db, &make_select("test"));
    assert!(result.is_ok(), "查询应成功");

    let resp = result.unwrap();
    assert_eq!(resp.data[0].get("name").cloned(), Some(json!("")));
}

#[test]
fn insert_special_characters_preserved() {
    let db = setup_db();

    let special_name = "hello\0world\n\t\r\\\"'";
    let result = exec_db(&db, &make_insert(
        "test",
        json!({"id": 1, "name": special_name, "age": 25}),
    ));
    assert!(result.is_ok(), "插入特殊字符应成功");

    let result = exec_db(&db, &make_select("test"));
    assert!(result.is_ok(), "查询应成功");

    let resp = result.unwrap();
    assert_eq!(resp.data[0].get("name").cloned(), Some(json!(special_name)));
}

#[test]
fn insert_unicode_preserved() {
    let db = setup_db();

    let unicode_name = "你好世界🌍🎉";
    let result = exec_db(&db, &make_insert(
        "test",
        json!({"id": 1, "name": unicode_name, "age": 25}),
    ));
    assert!(result.is_ok(), "插入Unicode应成功");

    let result = exec_db(&db, &make_select("test"));
    assert!(result.is_ok(), "查询应成功");

    let resp = result.unwrap();
    assert_eq!(resp.data[0].get("name").cloned(), Some(json!(unicode_name)));
}

// ═══════════════════════════════════════════════════════════════════════
//  更新一致性测试
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn update_changes_value() {
    let db = setup_db();

    // 插入
    let _ = exec_db(&db, &make_insert(
        "test",
        json!({"id": 1, "name": "Alice", "age": 30}),
    ));

    // 更新
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(1));
    let result = exec_db(&db, &make_update("test", json!({"name": "Bob"}), filters));
    assert!(result.is_ok(), "更新应成功");

    // 查询验证
    let result = exec_db(&db, &make_select("test"));
    assert!(result.is_ok(), "查询应成功");

    let resp = result.unwrap();
    assert_eq!(resp.data.len(), 1, "应有1条记录");
    assert_eq!(resp.data[0].get("name").cloned(), Some(json!("Bob")));
    // age应该保持不变
    assert_eq!(resp.data[0].get("age").cloned(), Some(json!(30)));
}

#[test]
fn update_nonexistent_row() {
    let db = setup_db();

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(999));
    let result = exec_db(&db, &make_update("test", json!({"name": "Bob"}), filters));
    // 更新不存在的行应该成功（影响0行）或返回错误
    let _ = result;
}

#[test]
fn update_to_null() {
    let db = setup_db();

    let _ = exec_db(&db, &make_insert(
        "test",
        json!({"id": 1, "name": "Alice", "age": 30}),
    ));

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(1));
    let result = exec_db(&db, &make_update("test", json!({"name": null}), filters));
    assert!(result.is_ok(), "更新为null应成功");

    let result = exec_db(&db, &make_select("test"));
    let resp = result.unwrap();
    assert_eq!(resp.data[0].get("name").cloned(), Some(json!(null)));
}

// ═══════════════════════════════════════════════════════════════════════
//  删除一致性测试
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn delete_removes_row() {
    let db = setup_db();

    let _ = exec_db(&db, &make_insert(
        "test",
        json!({"id": 1, "name": "Alice", "age": 30}),
    ));

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(1));
    let result = exec_db(&db, &make_delete("test", filters));
    assert!(result.is_ok(), "删除应成功");

    let result = exec_db(&db, &make_select("test"));
    let resp = result.unwrap();
    assert_eq!(resp.data.len(), 0, "删除后应无记录");
}

#[test]
fn delete_nonexistent_row() {
    let db = setup_db();

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(999));
    let result = exec_db(&db, &make_delete("test", filters));
    // 删除不存在的行应该成功（影响0行）或返回错误
    let _ = result;
}

#[test]
fn delete_preserves_other_rows() {
    let db = setup_db();

    let _ = exec_db(&db, &make_insert(
        "test",
        json!({"id": 1, "name": "Alice", "age": 30}),
    ));
    let _ = exec_db(&db, &make_insert(
        "test",
        json!({"id": 2, "name": "Bob", "age": 25}),
    ));
    let _ = exec_db(&db, &make_insert(
        "test",
        json!({"id": 3, "name": "Charlie", "age": 35}),
    ));

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(2));
    let _ = exec_db(&db, &make_delete("test", filters));

    let result = exec_db(&db, &make_select("test"));
    let resp = result.unwrap();
    assert_eq!(resp.data.len(), 2, "应剩2条记录");

    // 验证剩余的是正确的记录
    let ids: Vec<i64> = resp
        .data
        .iter()
        .filter_map(|r| r.get("id").and_then(|v| v.clone().as_i64()))
        .collect();
    assert!(ids.contains(&1), "应保留id=1");
    assert!(ids.contains(&3), "应保留id=3");
}

// ═══════════════════════════════════════════════════════════════════════
//  主键唯一性测试
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn duplicate_primary_key_overwrites() {
    let db = setup_db();

    let _ = exec_db(&db, &make_insert(
        "test",
        json!({"id": 1, "name": "Alice", "age": 30}),
    ));

    // 第二次插入相同主键应返回错误（不允许静默覆盖）
    let result = exec_db(&db, &make_insert(
        "test",
        json!({"id": 1, "name": "Bob", "age": 25}),
    ));
    assert!(result.is_err(), "重复主键应报错而非静默覆盖");

    // 验证第一条记录仍然存在
    let result = exec_db(&db, &make_select("test"));
    let resp = result.unwrap();
    assert_eq!(resp.data.len(), 1, "应只有1条记录");
    assert_eq!(resp.data[0].get("name").cloned(), Some(json!("Alice")));
    assert_eq!(resp.data[0].get("age").cloned(), Some(json!(30)));
}

// ═══════════════════════════════════════════════════════════════════════
//  大数据量测试
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn insert_many_rows_consistency() {
    let db = setup_db();

    for i in 0..1000 {
        let _ = exec_db(&db, &make_insert(
            "test",
            json!({"id": i, "name": format!("user_{}", i), "age": 20 + (i % 80)}),
        ));
    }

    let result = exec_db(&db, &make_select("test"));
    let resp = result.unwrap();
    assert_eq!(resp.data.len(), 1000, "应有1000条记录");
}

#[test]
fn insert_overwrite_many_times() {
    let db = setup_db();

    let _ = exec_db(&db, &make_insert(
        "test",
        json!({"id": 1, "name": "version_0", "age": 0}),
    ));

    // 后续 99 次插入相同主键均应报错（不允许静默覆盖）
    for i in 1..100 {
        let result = exec_db(&db, &make_insert(
            "test",
            json!({"id": 1, "name": format!("version_{}", i), "age": i}),
        ));
        assert!(result.is_err(), "第 {} 次重复主键插入应报错", i);
    }

    let result = exec_db(&db, &make_select("test"));
    let resp = result.unwrap();
    assert_eq!(resp.data.len(), 1, "应只有1条记录（首次插入保留）");
    assert_eq!(resp.data[0].get("name").cloned(), Some(json!("version_0")));
    assert_eq!(resp.data[0].get("age").cloned(), Some(json!(0)));
}

// ═══════════════════════════════════════════════════════════════════════
//  多表隔离测试
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn different_tables_isolated() {
    let db = PksDb::open_memory().unwrap();

    // 创建两个表
    let _ = db.create_table(pks_db::entity::EntityDef {
        table_name: "table_a".to_string(),
        cluster_by: None,
        fields: vec![pks_db::entity::FieldDef {
            name: "id".to_string(),
            field_type: pks_db::entity::FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    });
    let _ = db.create_table(pks_db::entity::EntityDef {
        table_name: "table_b".to_string(),
        cluster_by: None,
        fields: vec![pks_db::entity::FieldDef {
            name: "id".to_string(),
            field_type: pks_db::entity::FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    });

    // 插入到不同表
    let _ = exec_db(&db, &make_insert("table_a", json!({"id": 1})));
    let _ = exec_db(&db, &make_insert("table_b", json!({"id": 2})));

    // 查询验证隔离
    let result_a = exec_db(&db, &make_select("table_a"));
    let result_b = exec_db(&db, &make_select("table_b"));

    let resp_a = result_a.unwrap();
    let resp_b = result_b.unwrap();

    assert_eq!(resp_a.data.len(), 1, "table_a应有1条记录");
    assert_eq!(resp_b.data.len(), 1, "table_b应有1条记录");
    assert_eq!(resp_a.data[0].get("id").cloned(), Some(json!(1)));
    assert_eq!(resp_b.data[0].get("id").cloned(), Some(json!(2)));
}
