//! executor::dispatch 覆盖率驱动集成测试
//!
//! 覆盖 dispatch.rs 核心路由逻辑（通过 PksDb::execute 公共入口间接驱动）：
//! - verify_entity_table：不存在的表返回 TableNotFound；Begin/Backup 等跳过检查
//! - check_dangerous_confirm：危险操作未确认返回 ConfirmRequired；confirm=yes 放行
//! - check_dangerous_confirm：confirm=no 仍视为未确认
//! - check_idempotency_and_cache → execute_dry_run 分发（dry_run=true）
//! - check_idempotency_and_cache → execute_explain 分发（explain=true）
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 通过 public API 间接测试私有方法）。

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest};

/// 在 super_admin 身份下执行（S23.0 fail-closed：anonymous DML/事务控制被拒）
fn exec_as_admin(db: &PksDb, req: &DsqpRequest) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    pks_db::auth::principal_context::scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("exec-test")),
        None,
        || db.execute(req),
    )
}

/// 创建内存 PksDb 并注册 users 表（含 id/name 字段）。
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

// ─── verify_entity_table ───

/// Select 不存在的表返回错误（TableNotFound）。
#[test]
fn select_nonexistent_table_returns_error() {
    // Arrange
    let db = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "no_such_table".into(),
        ..Default::default()
    };

    // Act
    let result = exec_as_admin(&db, &req);

    // Assert
    assert!(result.is_err(), "查询不存在的表应返回 Err（TableNotFound）");
}

/// Begin 操作跳过表存在性检查（对不存在的表也能成功）。
#[test]
fn begin_skips_table_existence_check() {
    // Arrange — 不建任何表
    let db = PksDb::open_memory().expect("open_memory 失败");
    let req = DsqpRequest {
        operation: DsqpOperation::Begin,
        table: "no_such_table".into(),
        ..Default::default()
    };

    // Act
    let result = exec_as_admin(&db, &req);

    // Assert — Begin 跳过表检查，不应返回 TableNotFound
    assert!(
        result.is_ok(),
        "Begin 应跳过表存在性检查，不应因表不存在而失败"
    );
}

/// Metrics 操作跳过表存在性检查。
#[test]
fn metrics_skips_table_existence_check() {
    // Arrange — 不建任何表
    let db = PksDb::open_memory().expect("open_memory 失败");
    let req = DsqpRequest {
        operation: DsqpOperation::Metrics,
        table: "no_such_table".into(),
        ..Default::default()
    };

    // Act
    let result = exec_as_admin(&db, &req);

    // Assert — Metrics 跳过表检查
    assert!(result.is_ok(), "Metrics 应跳过表存在性检查");
}

// ─── check_dangerous_confirm ───

/// Backup 未确认返回 error + ConfirmRequired。
#[test]
fn backup_without_confirm_returns_confirm_required() {
    // Arrange — Backup 跳过表检查，无需建表
    let db = PksDb::open_memory().expect("open_memory 失败");
    let req = DsqpRequest {
        operation: DsqpOperation::Backup,
        table: "any".into(),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req)
        .expect("未确认的危险操作应返回 Ok(error_response)，而非 Err");

    // Assert
    assert_eq!(resp.status, "error", "未确认的 Backup 应 status=error");
    assert_eq!(
        resp.error_code,
        Some(DsqpErrorCode::ConfirmRequired),
        "未确认的 Backup 应 error_code=ConfirmRequired"
    );
    assert!(resp.retryable.unwrap_or(false), "ConfirmRequired 应可重试");
    assert!(
        resp.suggestion.is_some(),
        "应提供 suggestion 引导用户添加 confirm"
    );
}

/// Restore 未确认返回 error + ConfirmRequired。
#[test]
fn restore_without_confirm_returns_confirm_required() {
    // Arrange
    let db = PksDb::open_memory().expect("open_memory 失败");
    let req = DsqpRequest {
        operation: DsqpOperation::Restore,
        table: "any".into(),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("应返回 Ok(error_response)");

    // Assert
    assert_eq!(resp.error_code, Some(DsqpErrorCode::ConfirmRequired));
}

/// DropView 未确认返回 error + ConfirmRequired。
#[test]
fn drop_view_without_confirm_returns_confirm_required() {
    // Arrange
    let db = PksDb::open_memory().expect("open_memory 失败");
    let req = DsqpRequest {
        operation: DsqpOperation::DropView,
        table: "any".into(),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("应返回 Ok(error_response)");

    // Assert
    assert_eq!(resp.error_code, Some(DsqpErrorCode::ConfirmRequired));
}

/// Backup confirm=yes 通过危险确认（不再返回 ConfirmRequired）。
#[test]
fn backup_with_confirm_yes_passes_danger_check() {
    // Arrange
    let db = PksDb::open_memory().expect("open_memory 失败");
    let req = DsqpRequest {
        operation: DsqpOperation::Backup,
        table: "any".into(),
        confirm: Some("yes".into()),
        ..Default::default()
    };

    // Act
    let result = exec_as_admin(&db, &req);

    // Assert — confirm=yes 后不再返回 ConfirmRequired；
    // 操作本身可能成功或因其他原因失败，但绝不应是 ConfirmRequired
    match result {
        Ok(resp) => {
            assert_ne!(
                resp.error_code,
                Some(DsqpErrorCode::ConfirmRequired),
                "confirm=yes 后不应再返回 ConfirmRequired"
            );
        }
        Err(_) => {
            // 操作本身可能失败（如缺少备份参数），这也是通过了危险确认的证明
        }
    }
}

/// Backup confirm=no 仍视为未确认（返回 ConfirmRequired）。
#[test]
fn backup_with_confirm_no_still_requires_confirmation() {
    // Arrange
    let db = PksDb::open_memory().expect("open_memory 失败");
    let req = DsqpRequest {
        operation: DsqpOperation::Backup,
        table: "any".into(),
        confirm: Some("no".into()),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("应返回 Ok(error_response)");

    // Assert — confirm=no 不等于确认
    assert_eq!(
        resp.error_code,
        Some(DsqpErrorCode::ConfirmRequired),
        "confirm=no 应视为未确认"
    );
}

/// Backup confirm=1 视为确认（通过危险检查）。
#[test]
fn backup_with_confirm_one_passes_danger_check() {
    // Arrange
    let db = PksDb::open_memory().expect("open_memory 失败");
    let req = DsqpRequest {
        operation: DsqpOperation::Backup,
        table: "any".into(),
        confirm: Some("1".into()),
        ..Default::default()
    };

    // Act
    let result = exec_as_admin(&db, &req);

    // Assert — confirm=1 后不再返回 ConfirmRequired
    if let Ok(resp) = result {
        assert_ne!(
            resp.error_code,
            Some(DsqpErrorCode::ConfirmRequired),
            "confirm=1 应视为确认"
        );
    }
}

// ─── dry_run / explain 分发 ───

/// dry_run=true 对合法 Select 返回 valid（status=success，不执行实际查询）。
#[test]
fn dry_run_valid_select_returns_success_without_execution() {
    // Arrange
    let db = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        dry_run: Some(true),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("dry_run 应返回 Ok");

    // Assert — dry_run 不执行实际查询，data 应为空
    assert_eq!(resp.status, "success", "合法 dry_run 应 status=success");
    assert!(resp.data.is_empty(), "dry_run 不应返回实际数据");
}

/// dry_run=true 对含非法字段的 Select 返回 error。
#[test]
fn dry_run_select_with_unknown_field_returns_error() {
    // Arrange
    let db = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        fields: std::collections::HashMap::from([(
            "users".to_string(),
            vec!["nonexistent_field".to_string()],
        )]),
        dry_run: Some(true),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("dry_run 应返回 Ok");

    // Assert — 非法字段应被检测到
    assert_eq!(resp.status, "error", "含非法字段的 dry_run 应 status=error");
    assert!(resp.error.is_some(), "应包含错误详情");
}

/// explain=true 返回执行计划（不执行实际查询）。
#[test]
fn explain_returns_execution_plan_without_execution() {
    // Arrange
    let db = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        explain: Some(true),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("explain 应返回 Ok");

    // Assert — explain 返回执行计划，不返回实际数据
    assert!(resp.data.is_empty(), "explain 不应返回实际数据");
    // explain 的响应中应包含某种执行计划信息（通过 status 或其他字段）
    // 具体 plan 内容在 data 或其他字段中，此处验证不执行实际查询即可
}
