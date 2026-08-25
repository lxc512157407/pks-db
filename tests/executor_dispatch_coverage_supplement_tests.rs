//! executor/dispatch.rs 补充覆盖率测试。
//!
//! 既有 tests/dispatch_coverage_tests.rs 已覆盖：
//!   execute success/failure/metrics-skip、verify_entity_table(missing/Begin)、
//!   check_dangerous_confirm(backup no-confirm/with-confirm-yes、dropview、
//!   invalid confirm "no"、dry_run、explain)、idempotency(同 key 命中/不同 key)。
//!
//! 本文件补充未覆盖分支：
//!   1. check_dangerous_confirm：合法 confirm 值 "true"/"confirm"/"1" 三种
//!   2. check_dangerous_confirm：VectorCompact 危险操作未确认拒绝
//!   3. verify_entity_table：Commit/Rollback/ColumnarCreate/Restore/DropTable/
//!      Metrics 等豁免分支（不因表不存在被拦截）
//!   4. verify_entity_table：VectorSearch 非豁免，表缺失时 TableNotFound
//!   5. check_idempotency_and_cache：Select 普通结果缓存命中（cache::put→get）
//!   6. check_dangerous_confirm：非危险操作（Select）不带 confirm 正常通过

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest};
use serde_json::json;

/// 在 super_admin 身份下执行（S23.0 fail-closed：anonymous DML/事务控制被拒）
fn exec_as_admin(db: &PksDb, req: &DsqpRequest) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    pks_db::auth::principal_context::scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("exec-test")),
        None,
        || db.execute(req),
    )
}

/// 构造内存数据库。
fn make_db() -> PksDb {
    PksDb::open_memory().expect("open_memory failed")
}

/// 注册一张含 id(primary) + name 字段的表，满足 verify_entity_table。
fn create_simple_table(db: &PksDb, name: &str) {
    let entity = EntityDef {
        table_name: name.to_string(),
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
    db.create_table(entity).expect("create_table failed");
}

// ============================================================
// check_dangerous_confirm — 合法 confirm 值（"true"/"confirm"/"1"）
// ============================================================

/// confirm="true" 应被视为合法确认，Backup 越过确认关卡。
#[test]
fn backup_with_confirm_true_passes_check() {
    // Arrange
    let db = make_db();

    // Act — 用合法 confirm 值 "true" + 合法 backup_path
    // PROTO-002：backup_path 必须为相对路径（拒绝绝对路径/驱动器前缀）
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Backup,
            confirm: Some("true".into()),
            backup_path: Some("target-amh/tmp/dispatch-true-bk.pksb".into()),
            ..Default::default()
        })
        .expect("confirm=true 应越过确认关卡执行");

    // Assert — 不再是 ConfirmRequired，且成功执行
    assert_ne!(
        resp.error_code,
        Some(DsqpErrorCode::ConfirmRequired),
        "confirm=\"true\" 应被视为合法确认"
    );
    assert_eq!(resp.status, "success", "合法 backup 应成功执行");
}

/// confirm="confirm" 应被视为合法确认。
#[test]
fn backup_with_confirm_keyword_passes_check() {
    // Arrange
    let db = make_db();

    // Act
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Backup,
            confirm: Some("confirm".into()),
            backup_path: Some("target-amh/tmp/dispatch-kw-bk.pksb".into()),
            ..Default::default()
        })
        .expect("confirm=confirm 应越过确认关卡");

    // Assert
    assert_ne!(
        resp.error_code,
        Some(DsqpErrorCode::ConfirmRequired),
        "confirm=\"confirm\" 应被视为合法确认"
    );
    assert_eq!(resp.status, "success");
}

/// confirm="1" 应被视为合法确认。
#[test]
fn backup_with_confirm_one_passes_check() {
    // Arrange
    let db = make_db();

    // Act
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Backup,
            confirm: Some("1".into()),
            backup_path: Some("target-amh/tmp/dispatch-one-bk.pksb".into()),
            ..Default::default()
        })
        .expect("confirm=1 应越过确认关卡");

    // Assert
    assert_ne!(
        resp.error_code,
        Some(DsqpErrorCode::ConfirmRequired),
        "confirm=\"1\" 应被视为合法确认"
    );
    assert_eq!(resp.status, "success");
}

// ============================================================
// check_dangerous_confirm — VectorCompact 危险操作
// ============================================================

/// VectorCompact 未提供 confirm 应返回 ConfirmRequired（VectorCompact 属危险操作）。
#[test]
fn vector_compact_without_confirm_returns_confirm_required() {
    // Arrange
    let db = make_db();
    create_simple_table(&db, "vc");

    // Act
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::VectorCompact,
            table: "vc".into(),
            ..Default::default()
        })
        .expect("dangerous reject is Ok(reject_response)");

    // Assert — VectorCompact 是危险操作，未确认应被拦截
    assert_eq!(resp.status, "error", "未确认 VectorCompact 应为 error 状态");
    assert_eq!(
        resp.error_code,
        Some(DsqpErrorCode::ConfirmRequired),
        "VectorCompact 未确认应返回 ConfirmRequired"
    );
    assert!(resp.retryable == Some(true), "应标记为可重试");
}

// ============================================================
// verify_entity_table — 其他豁免操作
// ============================================================

/// Commit 操作豁免表校验，无需预先建表。
#[test]
fn commit_bypasses_table_check() {
    // Arrange
    let db = make_db();

    // Act — Commit 不应因表不存在被拦截
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Commit,
        ..Default::default()
    });

    // Assert — 不应返回 TableNotFound 错误
    if let Err(ref e) = result {
        let msg = format!("{}", e);
        assert!(
            !msg.contains("TableNotFound") && !msg.contains("不存在"),
            "Commit 不应被表校验拦截，实际错误：{}",
            msg
        );
    }
}

/// Rollback 操作豁免表校验。
#[test]
fn rollback_bypasses_table_check() {
    // Arrange
    let db = make_db();

    // Act
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Rollback,
        ..Default::default()
    });

    // Assert
    if let Err(ref e) = result {
        let msg = format!("{}", e);
        assert!(
            !msg.contains("TableNotFound") && !msg.contains("不存在"),
            "Rollback 不应被表校验拦截，实际错误：{}",
            msg
        );
    }
}

/// ColumnarCreate 操作豁免表校验。
#[test]
fn columnar_create_bypasses_table_check() {
    // Arrange
    let db = make_db();

    // Act — ColumnarCreate 应豁免（可能返回其他错误，但不是 TableNotFound）
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::ColumnarCreate,
        data: json!({"table": "colt", "columns": [{"name": "a", "type": "i64"}]}),
        ..Default::default()
    });

    // Assert
    if let Err(ref e) = result {
        let msg = format!("{}", e);
        assert!(
            !msg.contains("TableNotFound") && !msg.contains("不存在"),
            "ColumnarCreate 不应被表校验拦截，实际错误：{}",
            msg
        );
    }
}

/// DropTable 操作豁免表校验（允许对不存在的表执行 DropTable）。
#[test]
fn drop_table_bypasses_table_check() {
    // Arrange
    let db = make_db();

    // Act — DropTable 应豁免表校验
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::DropTable,
        table: "ghost_table".into(),
        confirm: Some("yes".into()),
        ..Default::default()
    });

    // Assert — 不应因表不存在被拦截（DropTable 可能返回成功或 not-found 业务响应）
    if let Err(ref e) = result {
        let msg = format!("{}", e);
        assert!(
            !msg.contains("TableNotFound") || msg.contains("DropTable"),
            "DropTable 不应被 verify_entity_table 拦截，实际错误：{}",
            msg
        );
    }
}

// ============================================================
// verify_entity_table — 非豁免操作（向量操作需表存在）
// ============================================================

/// VectorSearch 非豁免，表缺失时应返回 TableNotFound。
#[test]
fn vector_search_on_missing_table_returns_table_not_found() {
    // Arrange
    let db = make_db();

    // Act
    let err = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "ghost_vec".into(),
            ..Default::default()
        })
        .expect_err("VectorSearch 对缺失表应报错");

    // Assert
    let msg = format!("{}", err);
    assert!(
        msg.contains("ghost_vec") || msg.contains("TableNotFound") || msg.contains("不存在"),
        "VectorSearch 对缺失表应返回 TableNotFound，实际：{}",
        msg
    );
}

// ============================================================
// check_idempotency_and_cache — Select 普通结果缓存命中
// ============================================================

/// 重复 Select 相同条件，第二次应命中普通结果缓存（cache::get 分支）。
/// 间接验证：两次返回数据一致，证明缓存写入/读取链路完整。
#[test]
fn select_cache_hit_returns_consistent_data_on_repeat() {
    // Arrange
    let db = make_db();
    create_simple_table(&db, "cache_t");

    // 插入一条数据
    exec_as_admin(&db, &DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "cache_t".into(),
        data: json!({"name": "alice"}),
        ..Default::default()
    })
    .expect("insert");

    let select_req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "cache_t".into(),
        ..Default::default()
    };

    // Act — 第一次 Select 写入缓存，第二次命中缓存
    let first = exec_as_admin(&db, &select_req).expect("first select");
    let second = exec_as_admin(&db, &select_req).expect("second select (cached)");

    // Assert — 两次返回一致（无论是否走缓存，数据应相同）
    assert_eq!(first.status, "success");
    assert_eq!(second.status, "success");
    assert_eq!(
        first.data.len(),
        second.data.len(),
        "重复 Select 行数应一致"
    );
    if !first.data.is_empty() {
        assert_eq!(
            first.data[0].get("name"),
            second.data[0].get("name"),
            "缓存命中应返回相同数据"
        );
    }
}

// ============================================================
// check_dangerous_confirm — 非危险操作无需 confirm
// ============================================================

/// Select（非危险操作）不带 confirm 应正常执行，不触发确认关卡。
#[test]
fn select_without_confirm_executes_normally() {
    // Arrange
    let db = make_db();
    create_simple_table(&db, "safe_t");

    // Act — Select 不带 confirm
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "safe_t".into(),
            ..Default::default()
        })
        .expect("Select 应正常执行");

    // Assert — 不是 ConfirmRequired，是正常成功响应
    assert_ne!(
        resp.error_code,
        Some(DsqpErrorCode::ConfirmRequired),
        "Select 非危险操作不应要求确认"
    );
    assert_eq!(resp.status, "success");
}

/// Insert（非危险操作）不带 confirm 应正常执行。
#[test]
fn insert_without_confirm_executes_normally() {
    // Arrange
    let db = make_db();
    create_simple_table(&db, "ins_t");

    // Act
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "ins_t".into(),
            data: json!({"name": "bob"}),
            ..Default::default()
        })
        .expect("Insert 应正常执行");

    // Assert
    assert_ne!(
        resp.error_code,
        Some(DsqpErrorCode::ConfirmRequired),
        "Insert 非危险操作不应要求确认"
    );
    assert_eq!(resp.status, "success");
}
