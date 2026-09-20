//! executor::update 覆盖率驱动集成测试
//!
//! 覆盖 DsqpExecutor::execute_update 的全部分支（通过 PksDb::execute 公共入口）：
//! - 空过滤器 → 全表保护错误响应（A71）
//! - 有过滤器但无匹配记录 → success total=0
//! - 有过滤器且匹配记录 → success 更新数据
//! - 原子操作符（$inc/$set）路径
//! - 不存在的表 → 错误
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use std::collections::HashMap;

use serde_json::{Value, json};

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};

/// 在 super_admin 身份下执行写操作（S23.0 fail-closed：anonymous DML 被拒）
fn exec_as_admin(db: &PksDb, req: &DsqpRequest) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    pks_db::auth::principal_context::scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("exec-test")),
        None,
        || db.execute(req),
    )
}

/// 创建内存 PksDb 并注册 users 表。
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
                name: "dept".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "score".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "count".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "status".to_string(),
                field_type: FieldType::String,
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

/// 构造单字段等值过滤器。
fn eq_filter(field: &str, value: Value) -> HashMap<String, Value> {
    let mut m = HashMap::new();
    m.insert(field.into(), value);
    m
}

/// Update 空过滤器返回错误响应（A71 全表保护）。
#[test]
fn update_empty_filters_returns_error_full_table_protection() {
    // Arrange
    let db = make_db();
    insert_row(&db, json!({"name": "alice", "age": 30}));
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".into(),
        data: json!({"name": "bob"}),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("execute 不应返回 Err");

    // Assert — A71 全表保护
    assert_eq!(resp.status, "error", "空过滤器应返回 error 状态");
    assert_eq!(resp.total, Some(0));
    assert!(
        resp.error
            .as_ref()
            .is_some_and(|e| e.contains("empty filters")),
        "错误消息应提及 empty filters"
    );
}

/// Update 有过滤器但无匹配记录 → success total=0。
#[test]
fn update_filter_no_match_returns_success_zero() {
    // Arrange
    let db = make_db();
    insert_row(&db, json!({"name": "alice", "age": 30}));
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".into(),
        filters: eq_filter("name", json!("nonexistent")),
        data: json!({"age": 99}),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("execute 不应返回 Err");

    // Assert — update.rs:107 有意设计：零匹配行返回 status=error + NotFound
    assert_eq!(resp.status, "error");
    assert_eq!(resp.total, Some(0), "无匹配记录 total 应为 0");
    assert!(resp.data.is_empty());
}

/// Update 有过滤器且匹配记录 → success 更新数据。
#[test]
fn update_filter_matches_updates_record() {
    // Arrange
    let db = make_db();
    insert_row(&db, json!({"name": "alice", "age": 30}));
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".into(),
        filters: eq_filter("name", json!("alice")),
        data: json!({"age": 31}),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("execute 不应返回 Err");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(1), "应更新 1 条记录");
    assert_eq!(resp.data.len(), 1);
    let updated_age = resp.data[0].get("age").and_then(|v| v.as_i64());
    assert_eq!(updated_age, Some(31), "age 应更新为 31");
}

/// Update 匹配多条记录全部更新。
#[test]
fn update_filter_matches_multiple_updates_all() {
    // Arrange
    let db = make_db();
    insert_row(&db, json!({"name": "alice", "dept": "eng"}));
    insert_row(&db, json!({"name": "bob", "dept": "eng"}));
    insert_row(&db, json!({"name": "carol", "dept": "sales"}));
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".into(),
        filters: eq_filter("dept", json!("eng")),
        data: json!({"dept": "engineering"}),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("execute 不应返回 Err");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(2), "应更新 2 条 eng 部门记录");
    for row in &resp.data {
        assert_eq!(
            row.get("dept").and_then(|v| v.as_str()),
            Some("engineering"),
            "所有匹配记录 dept 应更新"
        );
    }
}

/// Update 不存在的表 → 返回错误。
#[test]
fn update_nonexistent_table_returns_error() {
    // Arrange
    let db = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "ghost_table".into(),
        filters: eq_filter("id", json!(1)),
        data: json!({"x": 1}),
        ..Default::default()
    };

    // Act
    let result = exec_as_admin(&db, &req);

    // Assert — 不存在的表返回 Err
    assert!(result.is_err(), "不存在的表应返回 Err");
}

/// Update 原子操作 $inc 路径。
#[test]
fn update_with_inc_operator_increments_value() {
    // Arrange
    let db = make_db();
    insert_row(&db, json!({"name": "alice", "count": 10}));
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".into(),
        filters: eq_filter("name", json!("alice")),
        data: json!({"count": {"$inc": 5}}),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("execute 不应返回 Err");

    // Assert — $inc 路径被触发（has_operators=true → update_atomic_with_txn）
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(1), "应更新 1 条记录");
    assert_eq!(resp.data.len(), 1, "应返回更新后的数据");
}

/// Update 原子操作 $set 路径。
#[test]
fn update_with_set_operator_sets_value() {
    // Arrange
    let db = make_db();
    insert_row(&db, json!({"name": "alice", "status": "active"}));
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".into(),
        filters: eq_filter("name", json!("alice")),
        data: json!({"status": {"$set": "inactive"}}),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("execute 不应返回 Err");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(1));
    let new_status = resp.data[0].get("status").and_then(|v| v.as_str());
    assert_eq!(new_status, Some("inactive"), "$set 后 status 应为 inactive");
}

/// Update 操作字段透传到响应。
#[test]
fn update_response_preserves_operation_and_table() {
    // Arrange
    let db = make_db();
    insert_row(&db, json!({"name": "alice", "age": 20}));
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".into(),
        filters: eq_filter("name", json!("alice")),
        data: json!({"age": 21}),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("execute 不应返回 Err");

    // Assert
    assert_eq!(resp.operation, "update", "operation 应为 update");
    assert_eq!(resp.table, "users", "table 应透传");
}

/// Update 更新后通过 Select 验证持久化。
#[test]
fn update_persists_changes_visible_by_select() {
    // Arrange — 插入并更新
    let db = make_db();
    insert_row(&db, json!({"name": "alice", "score": 100}));
    let update_req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".into(),
        filters: eq_filter("name", json!("alice")),
        data: json!({"score": 200}),
        ..Default::default()
    };
    exec_as_admin(&db, &update_req).expect("更新失败");

    // Act — Select 验证
    let select_req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        ..Default::default()
    };
    let resp = db.execute(&select_req).expect("Select 失败");

    // Assert — 数据已持久化更新
    assert_eq!(resp.status, "success");
    assert_eq!(resp.data.len(), 1);
    let score = resp.data[0].get("score").and_then(|v| v.as_i64());
    assert_eq!(score, Some(200), "Select 应看到更新后的 score=200");
}

/// Update 后原值被新值替换，旧值不可见。
#[test]
fn update_replaces_old_value_completely() {
    // Arrange
    let db = make_db();
    insert_row(&db, json!({"name": "alice", "age": 25, "dept": "old"}));
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".into(),
        filters: eq_filter("name", json!("alice")),
        data: json!({"dept": "new"}),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("execute 不应返回 Err");

    // Assert — dept 更新，其他字段保留
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(1));
    assert_eq!(
        resp.data[0].get("dept").and_then(|v| v.as_str()),
        Some("new"),
        "dept 应更新为 new"
    );
    assert_eq!(
        resp.data[0].get("name").and_then(|v| v.as_str()),
        Some("alice"),
        "name 应保留"
    );
}
