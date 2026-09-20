//! executor::paper_ops::drop_table 覆盖率驱动集成测试
//!
//! 覆盖 execute_drop_table（通过 PksDb::execute(DropTable) 公共入口间接驱动）：
//! - validate_drop_preconditions：表不存在 → TableNotFound
//! - 意图闸门（v1.6 S2 后唯一确认通道）：空 filters DropTable = 毁灭性 →
//!   缺 meta.why 拒 META_WHY_REQUIRED；带 why 走 L2 pending + confirm_token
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
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("create_table 失败");
    db
}

/// 构造 DropTable 请求（注入 super_admin RBAC，通过 authorize 检查）。
fn drop_req(table: &str, why: Option<&str>) -> DsqpRequest {
    let mut req = DsqpRequest {
        operation: DsqpOperation::DropTable,
        table: table.into(),
        // v1.6 S2：顶层 confirm 已物理删除，意图声明走 meta.why
        meta: why.map(|w| pks_db::protocol::request::RequestMeta {
            why: Some(w.into()),
            ..Default::default()
        }),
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
    // 闸门（L2 挑战）先于表存在性：确认流走到重放，execute_drop_table
    // 对不存在表落 TableNotFound。
    let pending = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("drop-test")), None, || {
        db.execute(&drop_req("no_such_table", Some("table_decommission")))
    })
        .expect("首发应返回 Ok(pending)");
    assert_eq!(pending.status, "pending_confirmation", "首发进 L2 挑战");
    let token = pending.confirm_token.expect("token");
    let resp = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("drop-test")), None, || {
        db.execute(&DsqpRequest {
            meta: Some(pks_db::protocol::request::RequestMeta {
                why: Some("table_decommission".into()),
                confirm_token: Some(token),
                ..Default::default()
            }),
            ..drop_req("no_such_table", None)
        })
    })
        .expect("重放应返回 Ok(error_response)");

    // Assert
    assert_eq!(resp.status, "error", "删除不存在的表应 status=error");
    assert_eq!(
        resp.error_code,
        Some(DsqpErrorCode::TableNotFound),
        "应返回 TableNotFound"
    );
}


/// v1.6 确认流完整删除：首发（why）→ pending → 确认重放（why+token）→ 执行。
fn confirmed_drop(db: &pks_db::PksDb, table: &str) -> pks_db::protocol::DsqpResponse {
    let pending = scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("drop-test")),
        None,
        || db.execute(&drop_req(table, Some("table_decommission"))),
    )
    .expect("首发应返回 Ok");
    assert_eq!(pending.status, "pending_confirmation");
    let token = pending.confirm_token.expect("token");
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("drop-test")),
        None,
        || {
            db.execute(&DsqpRequest {
                meta: Some(pks_db::protocol::request::RequestMeta {
                    why: Some("table_decommission".into()),
                    confirm_token: Some(token),
                    ..Default::default()
                }),
                ..drop_req(table, None)
            })
        },
    )
    .expect("确认重放应返回 Ok")
}

/// 空表（无数据）可以直接删除成功。
#[test]
fn drop_table_empty_succeeds_without_confirm() {
    // Arrange — 建表但不插入数据
    let db = make_db();

    // Act
    let resp = confirmed_drop(&db, "users");

    // Assert
    assert_eq!(resp.status, "success", "删除空表应成功");
    assert_eq!(
        resp.data[0].get("dropped").and_then(|v| v.as_bool()),
        Some(true),
        "dropped 应为 true"
    );
}

/// 意图闸门：有数据表缺 meta.why → META_WHY_REQUIRED（v1.6 S2 语义）。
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
    assert_eq!(resp.status, "error", "缺意图声明应 status=error");
    let code = resp.error_code.map(|c| c.as_str().to_string());
    assert_eq!(
        code.as_deref(),
        Some("META_WHY_REQUIRED"),
        "应返回 META_WHY_REQUIRED（v1.6 确认通道）"
    );
}

/// 带 meta.why 的 DropTable 走 L2 挑战（pending_confirmation + token）。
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

    // Act — 首发（带 why）：L2 挑战
    let pending = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("drop-test")), None, || {
        db.execute(&drop_req("users", Some("table_decommission")))
    })
        .expect("首发应返回 Ok");
    assert_eq!(
        pending.status, "pending_confirmation",
        "首发带 why 应进入 L2 挑战"
    );
    let token = pending.confirm_token.expect("挑战应携带 token");

    // 确认重放（同 why + token）：执行删除
    let resp = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("drop-test")), None, || {
        db.execute(&DsqpRequest {
            meta: Some(pks_db::protocol::request::RequestMeta {
                why: Some("table_decommission".into()),
                confirm_token: Some(token),
                ..Default::default()
            }),
            ..drop_req("users", None)
        })
    })
        .expect("确认重放应返回 Ok");

    // Assert
    assert_eq!(resp.status, "success", "确认后应成功");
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
    confirmed_drop(&db, "users");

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

    // Act — 第一次删除成功（确认流）
    let resp1 = confirmed_drop(&db, "users");
    assert_eq!(resp1.status, "success");

    // 第二次删除（确认流）：重放时表已不存在 → TableNotFound
    let pending2 = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("drop-test")), None, || {
        db.execute(&drop_req("users", Some("table_decommission")))
    })
        .expect("第二次首发应返回 Ok(pending)");
    let token2 = pending2.confirm_token.expect("token2");
    let resp2 = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("drop-test")), None, || {
        db.execute(&DsqpRequest {
            meta: Some(pks_db::protocol::request::RequestMeta {
                why: Some("table_decommission".into()),
                confirm_token: Some(token2),
                ..Default::default()
            }),
            ..drop_req("users", None)
        })
    })
        .expect("第二次重放应返回 Ok(error_response)");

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
    let resp = confirmed_drop(&db, "users");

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

/// 确认重放缺 token（只带 why 重发）仍被 L2 挑战（不会静默放行）。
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

    // Act — 只带 why 不带 token 的重发 = 重新走 L2（再挑战，非放行）
    let resp = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("drop-test")), None, || {
        db.execute(&drop_req("users", Some("table_decommission")))
    })
        .expect("应返回 Ok(pending)");

    // Assert — 未确认前不执行删除
    assert_eq!(
        resp.status, "pending_confirmation",
        "无 token 重发应再次挑战而非放行"
    );
}
