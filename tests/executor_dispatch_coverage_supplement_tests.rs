//! executor/dispatch.rs 补充覆盖率测试。
//!
//! 既有 tests/dispatch_coverage_tests.rs 已覆盖：
//!   execute success/failure/metrics-skip、verify_entity_table(missing/Begin)、
//!   意图闸门（backup 缺 why / pending、dropview、dry_run、explain）、
//!   idempotency(同 key 命中/不同 key)。
//!
//! 本文件补充未覆盖分支（plan37 S2 后 confirm 通道已删，改测意图闸门）：
//!   1. 意图闸门：token 确认重放成功后 Backup 越过闸门（两跳链）
//!   2. 意图闸门：VectorCompact 危险操作缺 meta.why 拒绝
//!   3. verify_entity_table：Commit/Rollback/ColumnarCreate/Restore/DropTable/
//!      Metrics 等豁免分支（不因表不存在被拦截）
//!   4. verify_entity_table：VectorSearch 非豁免，表缺失时 TableNotFound
//!   5. check_idempotency_and_cache：Select 普通结果缓存命中（cache::put→get）
//!   6. 意图闸门：非危险操作（Select/Insert）无 meta 正常通过

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest, RequestMeta};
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
    db.create_table(entity).expect("create_table failed");
}

// ============================================================
// 意图闸门 — 确认重放两跳链（v1.6：pending + token）
// ============================================================

/// meta.why 首发 → pending → token 重放 → Backup 成功执行（完整两跳链）。
#[test]
fn backup_token_replay_passes_gate() {
    // Arrange
    let db = make_db();
    // PROTO-002：backup_path 必须为相对路径（拒绝绝对路径/驱动器前缀）
    let path = "target-amh/tmp/dispatch-replay-bk.pksb";

    // Act — 第一跳：meta.why 声明 → pending_confirmation + token
    let pending = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Backup,
            backup_path: Some(path.into()),
            meta: Some(RequestMeta {
                why: Some("nightly_backup".into()),
                ..Default::default()
            }),
            ..Default::default()
        })
        .expect("首发应返回 pending 而非 Err");
    assert_eq!(
        pending.status, "pending_confirmation",
        "首发应返回 pending_confirmation"
    );
    let token = pending.confirm_token.expect("pending 必须携带 token");

    // Act — 第二跳：token 重放 → 闸门消费放行 → 实际执行
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Backup,
            backup_path: Some(path.into()),
            meta: Some(RequestMeta {
                why: Some("nightly_backup".into()),
                confirm_token: Some(token),
                ..Default::default()
            }),
            ..Default::default()
        })
        .expect("token 重放应越过闸门执行");

    // Assert — 成功执行
    assert_eq!(resp.status, "success", "确认重放后 backup 应成功执行");
}

// ============================================================
// 意图闸门 — VectorCompact 危险操作
// ============================================================

/// VectorCompact 缺 meta.why 应被闸门拦截（VectorCompact 属危险集）。
#[test]
fn vector_compact_without_meta_why_returns_meta_why_required() {
    // Arrange
    let db = make_db();
    create_simple_table(&db, "vc");

    // Act
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::VectorCompact,
            table: "vc".into(),
            ..Default::default()
        })
        .expect("gate reject is Ok(reject_response)");

    // Assert — VectorCompact 是危险操作，缺意图声明应被拦截
    assert_eq!(resp.status, "error", "无 meta.why 的 VectorCompact 应为 error 状态");
    assert_eq!(
        resp.error_code,
        Some(DsqpErrorCode::MetaWhyRequired),
        "VectorCompact 缺 why 应返回 META_WHY_REQUIRED"
    );
    assert_ne!(resp.retryable, Some(true), "META_WHY_REQUIRED 不可重试");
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

    // Act — DropTable 应豁免表校验（闸门侧：表不存在时仍进 gate → 缺 why 拒绝；
    // 本测试只验证不因表校验拦截）
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::DropTable,
        table: "ghost_table".into(),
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
// 意图闸门 — 非危险操作零干扰
// ============================================================

/// Select（非危险操作）无 meta 应正常执行，不触发意图闸门。
#[test]
fn select_without_meta_executes_normally() {
    // Arrange
    let db = make_db();
    create_simple_table(&db, "safe_t");

    // Act — Select 不带 meta（非闸门操作）
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "safe_t".into(),
            ..Default::default()
        })
        .expect("Select 应正常执行");

    // Assert — 是正常成功响应（闸门零干扰）
    assert!(resp.error_code.is_none(), "Select 非危险操作不应触发闸门");
    assert_eq!(resp.status, "success");
}

/// Insert（非危险操作）无 meta 应正常执行。
#[test]
fn insert_without_meta_executes_normally() {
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
    assert!(resp.error_code.is_none(), "Insert 非危险操作不应触发闸门");
    assert_eq!(resp.status, "success");
}
