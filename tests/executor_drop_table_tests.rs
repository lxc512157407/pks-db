//! executor::paper_ops::drop_table 覆盖率驱动集成测试
//!
//! 覆盖 execute_drop_table（通过 PksDb::execute(DropTable) 公共入口间接驱动）：
//! - validate_drop_preconditions：表不存在 → TableNotFound
//! - validate_drop_preconditions：表有数据未确认 → ConfirmRequired
//! - validate_drop_preconditions：表有数据 confirm=force → 放行
//! - check_drop_dependencies：被引用时拒绝删除（间接覆盖）
//! - cascade_cleanup_indexes：删除后索引清理（间接覆盖）
//! - 删除成功响应包含 dropped=true + rows_deleted
//! - 删除后表不可访问
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 通过 public API 间接测试）。

use pks_db::PksDb;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest};
use std::collections::HashMap;

fn admin_via() -> HashMap<String, String> {
    let mut via = HashMap::new();
    via.insert("_verified_principal_id".to_string(), "test".to_string());
    via.insert("_verified_kind".to_string(), "user".to_string());
    via.insert("_verified_roles".to_string(), "super_admin".to_string());
    via
}

fn with_admin_rbac(mut req: DsqpRequest) -> DsqpRequest {
    req.via = admin_via();
    req
}

/// 创建内存 PksDb 并注册 users 表。
fn make_db() -> PksDb {
    let db = PksDb::open_memory().expect("open_memory 失败");
    let entity = EntityDef {
        table_name: "users".to_string(),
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
    };
    db.create_table(entity).expect("create_table 失败");
    db
}

/// 构造 DropTable 请求（注入 super_admin RBAC，通过 authorize 检查）。
fn drop_req(table: &str, confirm: Option<&str>) -> DsqpRequest {
    let mut req = DsqpRequest {
        operation: DsqpOperation::DropTable,
        table: table.into(),
        confirm: confirm.map(String::from),
        ..Default::default()
    };
    req.via = admin_via();
    req
}

/// 删除不存在的表返回 error + TableNotFound。
#[test]
fn drop_table_nonexistent_returns_table_not_found() {
    // Arrange
    let db = make_db();

    // Act
    let resp = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("drop-test")), None, || {
        db.execute(&drop_req("no_such_table", None))
    })
        .expect("DropTable 应返回 Ok(error_response)");

    // Assert
    assert_eq!(resp.status, "error", "删除不存在的表应 status=error");
    assert_eq!(
        resp.error_code,
        Some(DsqpErrorCode::TableNotFound),
        "应返回 TableNotFound"
    );
}

/// 空表（无数据）可以直接删除成功。
#[test]
fn drop_table_empty_succeeds_without_confirm() {
    // Arrange — 建表但不插入数据
    let db = make_db();

    // Act
    let resp = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("drop-test")), None, || {
        db.execute(&drop_req("users", None))
    })
        .expect("删除空表应返回 Ok");

    // Assert
    assert_eq!(resp.status, "success", "删除空表应成功");
    assert_eq!(
        resp.data[0].get("dropped").and_then(|v| v.as_bool()),
        Some(true),
        "dropped 应为 true"
    );
}

/// 表有数据未确认返回 error + ConfirmRequired。
#[test]
fn drop_table_with_data_without_confirm_returns_confirm_required() {
    // Arrange
    let db = make_db();
    // 插入数据
    let insert_req = with_admin_rbac(DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: serde_json::json!({"name": "alice"}),
        ..Default::default()
    });
    scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("drop-test")), None, || db.execute(&insert_req))
    .expect("Insert 失败");

    // Act
    let resp = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("drop-test")), None, || {
        db.execute(&drop_req("users", None))
    })
        .expect("应返回 Ok(error_response)");

    // Assert
    assert_eq!(resp.status, "error", "有数据未确认应 status=error");
    assert_eq!(
        resp.error_code,
        Some(DsqpErrorCode::ConfirmRequired),
        "应返回 ConfirmRequired"
    );
    assert!(
        resp.suggestion.is_some(),
        "应提供 suggestion 引导 confirm=force"
    );
}

/// 表有数据 confirm=force 成功删除。
#[test]
fn drop_table_with_data_confirm_force_succeeds() {
    // Arrange
    let db = make_db();
    let insert_req = with_admin_rbac(DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: serde_json::json!({"name": "alice"}),
        ..Default::default()
    });
    scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("drop-test")), None, || db.execute(&insert_req))
    .expect("Insert 失败");

    // Act
    let resp = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("drop-test")), None, || {
        db.execute(&drop_req("users", Some("force")))
    })
        .expect("confirm=force 应返回 Ok");

    // Assert
    assert_eq!(resp.status, "success", "confirm=force 应成功");
    assert_eq!(
        resp.data[0].get("dropped").and_then(|v| v.as_bool()),
        Some(true),
        "dropped 应为 true"
    );
    assert!(
        resp.data[0]
            .get("rows_deleted")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            >= 1,
        "rows_deleted 应 >= 1"
    );
}

/// 删除后表不可访问（Select 返回错误）。
#[test]
fn drop_table_makes_table_inaccessible() {
    // Arrange
    let db = make_db();
    scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("drop-test")), None, || db.execute(&drop_req("users", None)))
        .expect("删除空表失败");

    // Act — 删除后查询应失败
    let select_req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        ..Default::default()
    };
    let result = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("drop-test")), None, || db.execute(&select_req));

    // Assert
    assert!(
        result.is_err(),
        "删除表后 Select 应返回 Err（TableNotFound）"
    );
}

/// 二次删除同一表返回错误。
#[test]
fn drop_table_twice_second_returns_error() {
    // Arrange
    let db = make_db();

    // Act — 第一次删除成功
    let resp1 = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("drop-test")), None, || {
        db.execute(&drop_req("users", None))
    })
        .expect("第一次删除应返回 Ok");
    assert_eq!(resp1.status, "success");

    // 第二次删除应失败
    let resp2 = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("drop-test")), None, || {
        db.execute(&drop_req("users", None))
    })
        .expect("DropTable 应返回 Ok(error_response)");

    // Assert
    assert_eq!(resp2.status, "error", "二次删除应 status=error");
    assert_eq!(
        resp2.error_code,
        Some(DsqpErrorCode::TableNotFound),
        "二次删除应返回 TableNotFound"
    );
}

/// 删除空表的响应包含 rows_deleted=0。
#[test]
fn drop_table_empty_response_rows_deleted_zero() {
    // Arrange
    let db = make_db();

    // Act
    let resp = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("drop-test")), None, || {
        db.execute(&drop_req("users", None))
    })
        .expect("删除空表应返回 Ok");

    // Assert
    assert_eq!(
        resp.data[0].get("rows_deleted").and_then(|v| v.as_u64()),
        Some(0),
        "空表 rows_deleted 应为 0"
    );
    assert_eq!(
        resp.data[0].get("table").and_then(|v| v.as_str()),
        Some("users"),
        "响应应包含表名"
    );
}

/// confirm 非 force 值（如 yes）对有数据的表仍视为未确认。
#[test]
fn drop_table_with_data_confirm_yes_still_requires_force() {
    // Arrange
    let db = make_db();
    let insert_req = with_admin_rbac(DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: serde_json::json!({"name": "bob"}),
        ..Default::default()
    });
    scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("drop-test")), None, || db.execute(&insert_req))
    .expect("Insert 失败");

    // Act — confirm=yes 不是 force，应仍被拦截
    let resp = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("drop-test")), None, || {
        db.execute(&drop_req("users", Some("yes")))
    })
        .expect("应返回 Ok(error_response)");

    // Assert — drop_table 要求 confirm=force，yes 不够
    assert_eq!(
        resp.error_code,
        Some(DsqpErrorCode::ConfirmRequired),
        "confirm=yes 不等于 force，应仍返回 ConfirmRequired"
    );
}
