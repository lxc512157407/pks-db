//! executor::compound::single_table 覆盖率驱动集成测试
//!
//! 覆盖 execute_compound_query_single_table（通过 PksDb::execute(Select) 配合
//! $or/$and/$not/$nor 复合过滤条件间接驱动）：
//! - $or 并集语义
//! - $not 排除语义
//! - $and 交集语义
//! - $nor 排除语义
//! - $or 无匹配返回空
//! - 复合查询 + 排序
//! - 复合查询 + 分页
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 通过 public API 间接测试）。

use serde_json::json;
use std::collections::HashMap;

use pks_db::PksDb;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest, SortDirection};

/// 创建内存 PksDb 并注册 users 表（含 id/name/age 字段）。
fn make_db() -> PksDb {
    let db = PksDb::open_memory().expect("open_memory 失败");
    let entity = EntityDef {
        table_name: "users".to_string(),
        cluster_by: None,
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
            FieldDef {
                name: "age".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("create_table 失败");
    db
}

/// 插入一行数据。
fn insert(db: &PksDb, data: serde_json::Value) {
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data,
        ..Default::default()
    };
    scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("compound-test")), None, || {
        db.execute(&req)
    })
    .expect("Insert 失败");
}

/// 执行带复合过滤的 Select。
fn select_with_filters(filters: HashMap<String, serde_json::Value>) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        filters,
        ..Default::default()
    }
}

/// $or 并集语义：table filter 缩小范围后，$or 追加匹配其他条件组的行。
#[test]
fn compound_or_adds_rows_from_or_conditions() {
    // Arrange — $or 是加法运算符：在 table filter 结果基础上追加匹配的行
    let db = make_db();
    insert(&db, json!({"name": "alice", "age": 30}));
    insert(&db, json!({"name": "bob", "age": 25}));
    insert(&db, json!({"name": "carol", "age": 40}));

    // table filter 只选 alice；$or 追加 bob
    let mut filters = HashMap::new();
    filters.insert("users".to_string(), json!({"name": "alice"}));
    filters.insert("$or".to_string(), json!([{"name": "bob"}]));

    // Act
    let resp = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("compound-test")), None, || {
        db.execute(&select_with_filters(filters))
    })
    .expect("Select 失败");

    // Assert — table filter 给 alice，$or 追加 bob，carol 不在其中
    assert_eq!(resp.status, "success");
    let names: Vec<&str> = resp
        .data
        .iter()
        .filter_map(|r| r.get("name").and_then(|v| v.as_str()))
        .collect();
    assert!(
        names.contains(&"alice") && names.contains(&"bob"),
        "$or 应追加 bob 到 alice: {names:?}"
    );
    assert!(!names.contains(&"carol"), "不应返回 carol: {names:?}");
}

/// $not 排除满足条件的行。
#[test]
fn compound_not_excludes_matching() {
    // Arrange
    let db = make_db();
    insert(&db, json!({"name": "alice", "age": 30}));
    insert(&db, json!({"name": "bob", "age": 25}));
    insert(&db, json!({"name": "carol", "age": 40}));

    let mut filters = HashMap::new();
    filters.insert("$not".to_string(), json!({"name": "alice"}));

    // Act
    let resp = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("compound-test")), None, || {
        db.execute(&select_with_filters(filters))
    })
    .expect("Select 失败");

    // Assert — 应排除 alice，返回 bob + carol
    assert_eq!(resp.status, "success");
    let names: Vec<&str> = resp
        .data
        .iter()
        .filter_map(|r| r.get("name").and_then(|v| v.as_str()))
        .collect();
    assert!(!names.contains(&"alice"), "$not 应排除 alice: {names:?}");
    assert!(
        names.contains(&"bob") && names.contains(&"carol"),
        "$not 应保留 bob 和 carol: {names:?}"
    );
}

/// $and 保留满足所有条件组的行。
#[test]
fn compound_and_intersects() {
    // Arrange
    let db = make_db();
    insert(&db, json!({"name": "alice", "age": 30}));
    insert(&db, json!({"name": "bob", "age": 25}));
    insert(&db, json!({"name": "carol", "age": 40}));

    let mut filters = HashMap::new();
    filters.insert("$and".to_string(), json!([{"age": {"$gt": 28}}]));

    // Act
    let resp = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("compound-test")), None, || {
        db.execute(&select_with_filters(filters))
    })
    .expect("Select 失败");

    // Assert — 应只返回 age > 28 的行（alice + carol）
    assert_eq!(resp.status, "success");
    let names: Vec<&str> = resp
        .data
        .iter()
        .filter_map(|r| r.get("name").and_then(|v| v.as_str()))
        .collect();
    assert!(
        names.contains(&"alice") && names.contains(&"carol"),
        "$and age>28 应返回 alice 和 carol: {names:?}"
    );
    assert!(
        !names.contains(&"bob"),
        "$and age>28 不应返回 bob (age=25): {names:?}"
    );
}

/// $or 条件组无匹配行时不追加新行。
#[test]
fn compound_or_no_new_matches_keeps_existing() {
    // Arrange — table filter 返回 alice，$or 条件不匹配任何新行
    let db = make_db();
    insert(&db, json!({"name": "alice", "age": 30}));
    insert(&db, json!({"name": "bob", "age": 25}));

    let mut filters = HashMap::new();
    filters.insert("users".to_string(), json!({"name": "alice"}));
    filters.insert("$or".to_string(), json!([{"name": "nonexistent"}]));

    // Act
    let resp = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("compound-test")), None, || {
        db.execute(&select_with_filters(filters))
    })
    .expect("Select 失败");

    // Assert — 只有 table filter 匹配的 alice，$or 无追加
    assert_eq!(resp.status, "success");
    assert_eq!(resp.data.len(), 1, "$or 无匹配应只保留 table filter 结果");
    let name = resp.data[0].get("name").and_then(|v| v.as_str());
    assert_eq!(name, Some("alice"), "应只有 alice");
}

/// $nor 排除满足任一条件组的行。
#[test]
fn compound_nor_excludes_matching() {
    // Arrange
    let db = make_db();
    insert(&db, json!({"name": "alice", "age": 30}));
    insert(&db, json!({"name": "bob", "age": 25}));
    insert(&db, json!({"name": "carol", "age": 40}));

    let mut filters = HashMap::new();
    filters.insert(
        "$nor".to_string(),
        json!([{"name": "alice"}, {"name": "carol"}]),
    );

    // Act
    let resp = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("compound-test")), None, || {
        db.execute(&select_with_filters(filters))
    })
    .expect("Select 失败");

    // Assert — NOR 排除 alice 和 carol，只保留 bob
    assert_eq!(resp.status, "success");
    let names: Vec<&str> = resp
        .data
        .iter()
        .filter_map(|r| r.get("name").and_then(|v| v.as_str()))
        .collect();
    assert!(names.contains(&"bob"), "$nor 应保留 bob: {names:?}");
    assert!(
        !names.contains(&"alice") && !names.contains(&"carol"),
        "$nor 应排除 alice 和 carol: {names:?}"
    );
}

/// 复合查询 + 排序（$not 排除后按 age 降序）。
#[test]
fn compound_not_with_sort_desc() {
    // Arrange
    let db = make_db();
    insert(&db, json!({"name": "alice", "age": 30}));
    insert(&db, json!({"name": "bob", "age": 25}));
    insert(&db, json!({"name": "carol", "age": 40}));

    let mut filters = HashMap::new();
    filters.insert("$not".to_string(), json!({"name": "bob"}));

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        filters,
        order_by: vec![pks_db::protocol::OrderBy {
            field: "age".into(),
            direction: SortDirection::Desc,
        
            nulls_first: None,}],
        ..Default::default()
    };

    // Act
    let resp = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("compound-test")), None, || db.execute(&req))
        .expect("Select 失败");

    // Assert — 排除 bob 后，按 age 降序：carol(40) > alice(30)
    assert_eq!(resp.status, "success");
    let ages: Vec<i64> = resp
        .data
        .iter()
        .filter_map(|r| r.get("age").and_then(|v| v.as_i64()))
        .collect();
    assert_eq!(ages, vec![40, 30], "应按 age 降序排列: {ages:?}");
}

/// 复合查询 + 分页（$or 并集后 limit=1）。
#[test]
fn compound_or_with_pagination_limit() {
    // Arrange
    let db = make_db();
    insert(&db, json!({"name": "alice", "age": 30}));
    insert(&db, json!({"name": "bob", "age": 25}));
    insert(&db, json!({"name": "carol", "age": 40}));

    let mut filters = HashMap::new();
    filters.insert("$or".to_string(), json!([{"age": {"$gte": 25}}]));

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        filters,
        pagination: Some(pks_db::protocol::Pagination {
            offset: 0,
            limit: 1,
        }),
        ..Default::default()
    };

    // Act
    let resp = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("compound-test")), None, || db.execute(&req))
        .expect("Select 失败");

    // Assert — $or 匹配全部 3 行，但 limit=1 只返回 1 行
    assert_eq!(resp.status, "success");
    assert_eq!(resp.data.len(), 1, "分页 limit=1 应只返回 1 行");
}
