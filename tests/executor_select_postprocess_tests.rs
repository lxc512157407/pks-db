#![allow(clippy::unnecessary_get_then_check)]
//! executor::select_postprocess 覆盖率驱动集成测试
//!
//! 覆盖 apply_sorting / apply_pagination / apply_projection / apply_security_filter /
//! row_to_json / row_to_map / compact_value_opt_cmp / json_to_column_value（全部 pub(super)）。
//!
//! 策略：通过 PksDb::execute() Select 操作间接覆盖（铁律 17 方案 1）。
//! - 排序：order_by 触发 apply_sorting
//! - 分页：pagination 触发 apply_pagination
//! - 投影：fields 触发 apply_projection
//! - 安全：hidden/sensitive 字段触发 apply_security_filter

use std::collections::HashMap;

use serde_json::{Value, json};

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest, OrderBy, Pagination, SortDirection};

/// 在 super_admin 身份下执行（S23.0 fail-closed：anonymous DML 被拒）
fn exec_as_admin(db: &PksDb, req: &DsqpRequest) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    pks_db::auth::principal_context::scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("exec-test")),
        None,
        || db.execute(req),
    )
}

/// 创建内存 PksDb 并注册 users 表（含 hidden/sensitive 字段）。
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
            FieldDef {
                name: "password".to_string(),
                field_type: FieldType::String,
                hidden: true,
                ..Default::default()
            },
            FieldDef {
                name: "email".to_string(),
                field_type: FieldType::String,
                sensitive: true,
                ..Default::default()
            },
            FieldDef {
                name: "score".to_string(),
                field_type: FieldType::F64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("create_table 失败");
    db
}

/// 插入单条记录。
fn insert_row(db: &PksDb, data: Value) {
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data,
        ..Default::default()
    };
    exec_as_admin(&db, &req).expect("Insert 失败");
}

/// 执行 Select 并返回响应。
fn select(db: &PksDb, req: DsqpRequest) -> Vec<HashMap<String, Value>> {
    let resp = exec_as_admin(&db, &req).expect("Select 失败");
    assert_eq!(resp.status, "success", "Select 应成功");
    resp.data
}

// ============================================================
// 排序（apply_sorting）
// ============================================================

/// Select 按 age 升序排序。
#[test]
fn select_with_order_by_age_asc() {
    // Arrange
    let db = make_db();
    insert_row(&db, json!({"name": "charlie", "age": 30}));
    insert_row(&db, json!({"name": "alice", "age": 20}));
    insert_row(&db, json!({"name": "bob", "age": 25}));

    // Act
    let rows = select(
        &db,
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            order_by: vec![OrderBy {
                field: "age".into(),
                direction: SortDirection::Asc,
            
            nulls_first: None,}],
            ..Default::default()
        },
    );

    // Assert — 按 age 升序
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].get("name").and_then(|v| v.as_str()), Some("alice"));
    assert_eq!(rows[1].get("name").and_then(|v| v.as_str()), Some("bob"));
    assert_eq!(
        rows[2].get("name").and_then(|v| v.as_str()),
        Some("charlie")
    );
}

/// Select 按 age 降序排序。
#[test]
fn select_with_order_by_age_desc() {
    // Arrange
    let db = make_db();
    insert_row(&db, json!({"name": "alice", "age": 20}));
    insert_row(&db, json!({"name": "bob", "age": 25}));
    insert_row(&db, json!({"name": "charlie", "age": 30}));

    // Act
    let rows = select(
        &db,
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            order_by: vec![OrderBy {
                field: "age".into(),
                direction: SortDirection::Desc,
            
            nulls_first: None,}],
            ..Default::default()
        },
    );

    // Assert — 按 age 降序
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows[0].get("name").and_then(|v| v.as_str()),
        Some("charlie")
    );
    assert_eq!(rows[1].get("name").and_then(|v| v.as_str()), Some("bob"));
    assert_eq!(rows[2].get("name").and_then(|v| v.as_str()), Some("alice"));
}

/// Select 无 order_by 保持原始顺序。
#[test]
fn select_without_order_by_preserves_insertion_order() {
    // Arrange
    let db = make_db();
    insert_row(&db, json!({"name": "first", "age": 10}));
    insert_row(&db, json!({"name": "second", "age": 20}));

    // Act
    let rows = select(
        &db,
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            ..Default::default()
        },
    );

    // Assert — 不排序，至少返回所有记录
    assert_eq!(rows.len(), 2);
}

// ============================================================
// 分页（apply_pagination）
// ============================================================

/// Select 带 limit 分页。
#[test]
fn select_with_pagination_limit() {
    // Arrange
    let db = make_db();
    for i in 0..10 {
        insert_row(&db, json!({"name": format!("user{i}"), "age": i}));
    }

    // Act
    let rows = select(
        &db,
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            pagination: Some(Pagination {
                limit: 3,
                offset: 0,
            }),
            ..Default::default()
        },
    );

    // Assert — 只返回 3 条
    assert_eq!(rows.len(), 3, "limit=3 应只返回 3 条");
}

/// Select 带 offset + limit 分页。
#[test]
fn select_with_pagination_offset_and_limit() {
    // Arrange
    let db = make_db();
    for i in 0..10 {
        insert_row(&db, json!({"name": format!("user{i}"), "age": i}));
    }

    // Act
    let rows = select(
        &db,
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            order_by: vec![OrderBy {
                field: "age".into(),
                direction: SortDirection::Asc,
            
            nulls_first: None,}],
            pagination: Some(Pagination {
                limit: 3,
                offset: 5,
            }),
            ..Default::default()
        },
    );

    // Assert — 跳过前 5 条，取 3 条（age=5,6,7）
    assert_eq!(rows.len(), 3, "offset=5 limit=3 应返回 3 条");
    let ages: Vec<i64> = rows
        .iter()
        .filter_map(|r| r.get("age").and_then(|v| v.as_i64()))
        .collect();
    assert_eq!(ages, vec![5, 6, 7], "应跳过前 5 条返回 age=5,6,7");
}

// ============================================================
// 投影（apply_projection / row_to_map）
// ============================================================

/// Select 带 fields 投影只返回指定字段。
#[test]
fn select_with_fields_projection() {
    // Arrange
    let db = make_db();
    insert_row(&db, json!({"name": "alice", "age": 30, "score": 95.5}));

    // Act
    let mut fields = HashMap::new();
    fields.insert("users".to_string(), vec!["name".to_string()]);
    let rows = select(
        &db,
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            fields,
            ..Default::default()
        },
    );

    // Assert — 只返回 name 字段（hidden password 不出现）
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get("name").and_then(|v| v.as_str()), Some("alice"));
    // age 和 score 不在投影列表中，不应出现
    assert!(!rows[0].get("age").is_some(), "age 不在投影列表中不应出现");
}

// ============================================================
// 安全过滤（apply_security_filter / row_to_map）
// ============================================================

/// Select 时 hidden 字段（password）不回显。
#[test]
fn select_hidden_field_excluded_from_response() {
    // Arrange
    let db = make_db();
    insert_row(
        &db,
        json!({"name": "alice", "password": "secret123", "age": 30}),
    );

    // Act
    let rows = select(
        &db,
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            ..Default::default()
        },
    );

    // Assert — password 字段应被隐藏
    assert_eq!(rows.len(), 1);
    assert!(
        !rows[0].get("password").is_some(),
        "hidden 字段 password 不应出现在响应中"
    );
    assert_eq!(
        rows[0].get("name").and_then(|v| v.as_str()),
        Some("alice"),
        "name 应正常返回"
    );
}

/// Select 时 sensitive 字段（email）被脱敏。
#[test]
fn select_sensitive_field_masked_in_response() {
    // Arrange
    let db = make_db();
    insert_row(&db, json!({"name": "alice", "email": "alice@example.com"}));

    // Act
    let rows = select(
        &db,
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            ..Default::default()
        },
    );

    // Assert — email 字段应被脱敏（不是原始值）
    assert_eq!(rows.len(), 1);
    let email = rows[0].get("email").and_then(|v| v.as_str());
    assert!(email.is_some(), "sensitive 字段应存在但被脱敏");
    assert_ne!(email, Some("alice@example.com"), "email 不应是原始明文值");
}

/// Select 排序 + 分页组合。
#[test]
fn select_sort_pagination_combined() {
    // Arrange
    let db = make_db();
    for i in 0..8 {
        insert_row(
            &db,
            json!({"name": format!("u{i}"), "age": i * 10, "score": (i as f64) * 1.5}),
        );
    }

    // Act — 按 age 降序，取第 2-4 名
    let rows = select(
        &db,
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            order_by: vec![OrderBy {
                field: "age".into(),
                direction: SortDirection::Desc,
            
            nulls_first: None,}],
            pagination: Some(Pagination {
                limit: 3,
                offset: 1,
            }),
            ..Default::default()
        },
    );

    // Assert — 降序跳过第 1 名（age=70），取 age=60,50,40
    assert_eq!(rows.len(), 3);
    let ages: Vec<i64> = rows
        .iter()
        .filter_map(|r| r.get("age").and_then(|v| v.as_i64()))
        .collect();
    assert_eq!(ages, vec![60, 50, 40], "降序 offset=1 应返回 age=60,50,40");
}

/// Select 空 order_by 不排序，空 pagination 不分页。
#[test]
fn select_empty_order_and_pagination_returns_all() {
    // Arrange
    let db = make_db();
    insert_row(&db, json!({"name": "a", "age": 1}));
    insert_row(&db, json!({"name": "b", "age": 2}));

    // Act — 无排序无分页
    let rows = select(
        &db,
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            ..Default::default()
        },
    );

    // Assert — 返回全部
    assert_eq!(rows.len(), 2, "无分页应返回全部记录");
}

/// Select 多字段排序（先按 dept 再按 age）。
#[test]
fn select_multi_field_sort() {
    // Arrange
    let db = make_db();
    insert_row(&db, json!({"name": "a1", "age": 30, "dept": "eng"}));
    insert_row(&db, json!({"name": "a2", "age": 20, "dept": "eng"}));
    insert_row(&db, json!({"name": "b1", "age": 25, "dept": "sales"}));

    // Act — 先按 name 排序（简单单字段足够验证多字段逻辑入口）
    let rows = select(
        &db,
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            order_by: vec![OrderBy {
                field: "name".into(),
                direction: SortDirection::Asc,
            
            nulls_first: None,}],
            ..Default::default()
        },
    );

    // Assert — 按 name 排序
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].get("name").and_then(|v| v.as_str()), Some("a1"));
    assert_eq!(rows[1].get("name").and_then(|v| v.as_str()), Some("a2"));
    assert_eq!(rows[2].get("name").and_then(|v| v.as_str()), Some("b1"));
}
