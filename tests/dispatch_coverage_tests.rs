//! executor/dispatch.rs coverage tests
//!
//! 通过 PksDb.execute() 走完整 dispatch 链，间接覆盖 dispatch.rs 的私有方法：
//! - execute / record_metrics：成功/失败/Metrics 跳过三种埋点路径
//! - execute_dispatch：前置处理 → 路由 → 后置
//! - verify_entity_table：豁免操作 / 表存在 / 表不存在
//! - check_dangerous_confirm：危险操作未确认 / 已确认 / dry_run / explain
//! - check_idempotency_and_cache：幂等 key 命中 / 未命中
//! - route_operation：大 match 各分支由其他模块间接覆盖，此处聚焦兜底前置逻辑

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest};
use serde_json::json;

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

/// 构造 Select 请求。
fn select_req(table: &str) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: table.to_string(),
        ..Default::default()
    }
}

/// 从 Metrics 响应读取 query_count。
fn query_count(db: &PksDb) -> u64 {
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Metrics,
            ..Default::default()
        })
        .expect("metrics must succeed");
    resp.data[0]["query_count"]
        .as_u64()
        .expect("query_count must be u64")
}

/// 从 Metrics 响应读取 error_count。
fn error_count(db: &PksDb) -> u64 {
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Metrics,
            ..Default::default()
        })
        .expect("metrics must succeed");
    resp.data[0]["error_count"]
        .as_u64()
        .expect("error_count must be u64")
}

// ============================================================
// execute + record_metrics — 埋点路径
// ============================================================

/// 成功执行的请求应使 query_count 递增（record_metrics success=true 分支）。
#[test]
fn execute_success_increments_query_count() {
    let db = make_db();
    create_simple_table(&db, "t");

    let before = query_count(&db);

    // Act — 执行一次成功 Select（空表也返回成功响应）
    let resp = db.execute(&select_req("t")).expect("select should succeed");
    assert_eq!(resp.status, "success");

    let after = query_count(&db);
    assert!(
        after > before,
        "query_count 应递增：before={}, after={}",
        before,
        after
    );
}

/// 失败执行的请求应使 error_count 递增（record_metrics success=false 分支）。
#[test]
fn execute_failure_increments_error_count() {
    let db = make_db();
    let before = error_count(&db);

    // Act — 对不存在的表 Select 触发 TableNotFound（Err 路径）
    let _ = db.execute(&select_req("nonexistent"));

    let after = error_count(&db);
    assert!(
        after > before,
        "error_count 应递增：before={}, after={}",
        before,
        after
    );
}

/// Metrics 操作自身不计入 query_count（record_metrics skip=true 早返回）。
#[test]
fn metrics_operation_not_counted_in_query_count() {
    let db = make_db();

    let before = query_count(&db);

    // Act — 多次执行 Metrics
    for _ in 0..3 {
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Metrics,
            ..Default::default()
        });
    }

    let after = query_count(&db);
    assert_eq!(
        after, before,
        "Metrics 操作不应改变 query_count：before={}, after={}",
        before, after
    );
}

// ============================================================
// verify_entity_table — 表存在性校验
// ============================================================

/// 对未注册的表执行 Select 应返回 TableNotFound（verify_entity_table false 分支）。
#[test]
fn select_on_missing_table_returns_table_not_found() {
    let db = make_db();

    let err = db
        .execute(&select_req("ghost"))
        .expect_err("missing table must error");

    let msg = format!("{}", err);
    assert!(
        msg.contains("ghost") || msg.contains("TableNotFound") || msg.contains("不存在"),
        "错误应提及缺失表，实际：{}",
        msg
    );
}

/// 事务操作（Begin）豁免表校验，无需预先建表（verify_entity_table 豁免分支）。
#[test]
fn transaction_begin_bypasses_table_check() {
    let db = make_db();

    // Begin 不应因表不存在被拦截（可能因事务逻辑返回响应，但不是 TableNotFound）
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Begin,
        ..Default::default()
    });

    // 无论 Begin 内部如何处理，都不应返回 TableNotFound 错误
    if let Err(ref e) = result {
        let msg = format!("{}", e);
        assert!(
            !msg.contains("TableNotFound") && !msg.contains("不存在"),
            "Begin 不应被表校验拦截，实际错误：{}",
            msg
        );
    }
}

// ============================================================
// check_dangerous_confirm — 危险操作二次确认
// ============================================================

/// Backup 未提供 confirm 应返回 ConfirmRequired 拒绝响应（is_dangerous && !confirmed 分支）。
#[test]
fn backup_without_confirm_returns_confirm_required() {
    let db = make_db();

    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Backup,
            data: json!({"backup_path": "F:/datachain/pks-db/target-amh/tmp/bk.pksb"}),
            ..Default::default()
        })
        .expect("dangerous reject is Ok(reject_response)");

    // Assert — 拒绝响应特征：status=error, error_code=ConfirmRequired
    assert_eq!(resp.status, "error", "未确认危险操作应为 error 状态");
    assert_eq!(
        resp.error_code,
        Some(DsqpErrorCode::ConfirmRequired),
        "error_code 应为 ConfirmRequired"
    );
    assert!(resp.error.is_some(), "拒绝响应必须带 error 描述");
    assert_eq!(resp.retryable, Some(true), "ConfirmRequired 应标记为可重试");
    assert!(resp.suggestion.is_some(), "应提供 suggestion 引导用户");
}

/// Backup 提供合法 confirm 后应越过确认关卡（进入 route_operation）。
#[test]
fn backup_with_confirm_passes_check() {
    let db = make_db();

    // 用合法 confirm 值 "yes" + 合法 backup_path（顶层字段，非 data），
    // 让 execute_backup 成功执行，证明 confirm 检查已通过。
    // PROTO-002：backup_path 必须为相对路径（拒绝绝对路径/驱动器前缀/..）
    let backup_path = "target-amh/tmp/dispatch-confirm-bk.pksb";
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Backup,
            confirm: Some("yes".into()),
            backup_path: Some(backup_path.into()),
            ..Default::default()
        })
        .expect("confirmed backup should execute successfully");

    // 不应再是 ConfirmRequired，且应成功执行
    assert_ne!(
        resp.error_code,
        Some(DsqpErrorCode::ConfirmRequired),
        "已确认后不应返回 ConfirmRequired"
    );
    assert_eq!(resp.status, "success", "合法 backup 应成功执行");
}

/// DropView 未确认应返回 ConfirmRequired（DropView 属于危险操作）。
#[test]
fn dropview_without_confirm_returns_confirm_required() {
    let db = make_db();

    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::DropView,
            table: "v1".into(),
            data: json!({"view": "v1"}),
            ..Default::default()
        })
        .expect("reject response is Ok");

    assert_eq!(resp.status, "error");
    assert_eq!(resp.error_code, Some(DsqpErrorCode::ConfirmRequired));
}

/// 非法 confirm 值（如 "no"）不被接受，仍要求确认（matches! 不匹配分支）。
#[test]
fn backup_with_invalid_confirm_still_requires_confirmation() {
    let db = make_db();

    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Backup,
            confirm: Some("no".into()),
            data: json!({"backup_path": "F:/datachain/pks-db/target-amh/tmp/bk2.pksb"}),
            ..Default::default()
        })
        .expect("Ok(reject)");

    assert_eq!(
        resp.error_code,
        Some(DsqpErrorCode::ConfirmRequired),
        "confirm=\"no\" 不应被视为合法确认"
    );
}

// ============================================================
// check_dangerous_confirm — dry_run / explain 子路由
// ============================================================

/// dry_run=true 时走 execute_dry_run，返回 operation="dry_run"（dry_run 分支）。
#[test]
fn dry_run_request_returns_dry_run_result() {
    let db = make_db();
    create_simple_table(&db, "dry");

    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "dry".into(),
            dry_run: Some(true),
            ..Default::default()
        })
        .expect("dry_run should produce response");

    assert_eq!(resp.operation, "dry_run", "operation 应为 dry_run");
    assert_eq!(resp.valid, Some(true), "合法 Select dry_run 应 valid=true");
}

/// explain=true 时走 execute_explain，返回 explain 计划（explain 分支）。
#[test]
fn explain_request_returns_execution_plan() {
    let db = make_db();
    create_simple_table(&db, "exp");

    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "exp".into(),
            explain: Some(true),
            ..Default::default()
        })
        .expect("explain should produce response");

    assert_eq!(resp.status, "success");
    assert!(resp.explain.is_some(), "explain 响应必须包含执行计划");
    let plan = resp.explain.as_ref().expect("plan");
    assert_eq!(plan["operation"], "select", "plan 应含 operation");
    assert_eq!(plan["table"], "exp", "plan 应含 table");
    assert!(plan.get("engine").is_some(), "plan 应含 engine 选择策略");
}

// ============================================================
// check_idempotency_and_cache — 幂等缓存
// ============================================================

/// 相同 idempotency_key 的第二次请求应命中缓存直接返回（idempotency 命中分支）。
#[test]
fn idempotency_key_second_call_returns_cached_response() {
    let db = make_db();
    create_simple_table(&db, "idem");

    let key = "idem-key-unique-123".to_string();

    // 第一次执行，写入幂等缓存
    let req1 = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "idem".into(),
        idempotency_key: Some(key.clone()),
        trace_id: Some("trace-first".into()),
        ..Default::default()
    };
    let resp1 = db.execute(&req1).expect("first select");
    assert_eq!(resp1.status, "success");

    // 第二次相同 key，应命中缓存（trace_id 被替换为本次请求的）
    let req2 = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "idem".into(),
        idempotency_key: Some(key),
        trace_id: Some("trace-second".into()),
        ..Default::default()
    };
    let resp2 = db.execute(&req2).expect("second select (cached)");

    assert_eq!(resp2.status, "success");
    // trace_id 应被替换为第二次请求的（证明走了缓存覆盖分支）
    assert_eq!(
        resp2.trace_id,
        Some("trace-second".into()),
        "命中缓存时 trace_id 应更新为本次请求的"
    );
}

/// 不同 idempotency_key 不应互相干扰（幂等隔离）。
#[test]
fn different_idempotency_keys_execute_independently() {
    let db = make_db();
    create_simple_table(&db, "idem2");

    let r1 = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "idem2".into(),
            idempotency_key: Some("key-a".into()),
            ..Default::default()
        })
        .expect("key-a");
    let r2 = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "idem2".into(),
            idempotency_key: Some("key-b".into()),
            ..Default::default()
        })
        .expect("key-b");

    assert_eq!(r1.status, "success");
    assert_eq!(r2.status, "success");
}
