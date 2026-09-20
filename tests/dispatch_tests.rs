//! executor/dispatch.rs coverage tests
//!
//! 通过 PksDb.execute() 走完整 dispatch 链，间接覆盖 dispatch.rs 的私有方法：
//! - execute / record_metrics：成功/失败/Metrics 跳过三种埋点路径
//! - execute_dispatch：前置处理 → 路由 → 后置
//! - verify_entity_table：豁免操作 / 表存在 / 表不存在
//! - check_intent_gate（plan37 S2 后唯一确认通道）：毁灭操作缺 why / pending / dry_run / explain
//! - check_idempotency_and_cache：幂等 key 命中 / 未命中
//! - route_operation：大 match 各分支由其他模块间接覆盖，此处聚焦兜底前置逻辑

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest, RequestMeta};
use serde_json::json;

/// DSQP 管道带权限闸门（anonymous 缺写授权），本文件聚焦 dispatch 行为 而非
/// 认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("dispatch-t")),
        None,
        || database.execute(req),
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
    let resp = exec_db(&db, &DsqpRequest {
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
    let resp = exec_db(&db, &DsqpRequest {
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
    let resp = exec_db(&db, &select_req("t")).expect("select should succeed");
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
    let _ = exec_db(&db, &select_req("nonexistent"));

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
        let _ = exec_db(&db, &DsqpRequest {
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

    let err = exec_db(&db, &select_req("ghost"))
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
    let result = exec_db(&db, &DsqpRequest {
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
// 意图闸门（plan37 S2，DC-1 后唯一确认通道）— 毁灭性操作
// ============================================================

/// Backup 缺 meta.why → META_WHY_REQUIRED（L1 最小声明）。
#[test]
fn backup_without_meta_why_returns_meta_why_required() {
    let db = make_db();

    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Backup,
            data: json!({"backup_path": "F:/datachain/pks-db/target-amh/tmp/bk.pksb"}),
            ..Default::default()
        })
        .expect("gate reject is Ok(reject_response)");

    // Assert — 拒绝响应特征：status=error, error_code=META_WHY_REQUIRED（不可重试）
    assert_eq!(resp.status, "error", "未声明意图的危险操作应为 error 状态");
    assert_eq!(
        resp.error_code,
        Some(DsqpErrorCode::MetaWhyRequired),
        "error_code 应为 META_WHY_REQUIRED"
    );
    assert!(resp.error.is_some(), "拒绝响应必须带 error 描述");
    assert_ne!(resp.retryable, Some(true), "META_WHY_REQUIRED 不可重试");
}

/// Backup 带 meta.why 首发 → pending_confirmation + confirm_token + impact（L2 挑战）。
#[test]
fn backup_with_meta_why_returns_pending_confirmation() {
    let db = make_db();

    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Backup,
            meta: Some(RequestMeta {
                why: Some("nightly_backup".into()),
                ..Default::default()
            }),
            backup_path: Some("target-amh/tmp/dispatch-gate-bk.pksb".into()),
            ..Default::default()
        })
        .expect("gate pending is Ok(pending_response)");

    // Assert — pending 响应形状（v1.6 §10.3.16）：status + impact + confirm_token + expires_at
    assert_eq!(resp.status, "pending_confirmation", "首发应返回 pending_confirmation");
    assert!(resp.confirm_token.is_some(), "pending 响应必须携带 confirm_token");
    assert!(resp.expires_at.is_some(), "pending 响应必须携带 expires_at");
    assert!(resp.impact.is_some(), "pending 响应必须携带 impact 摘要");
    let impact = resp.impact.expect("impact");
    assert_eq!(impact["table"], "", "backup 影响摘要应回显目标表");
    assert!(resp.error.is_none(), "pending 非错误态");
}

/// DropView 缺 meta.why → META_WHY_REQUIRED（DropView 属毁灭集）。
#[test]
fn dropview_without_meta_why_returns_meta_why_required() {
    let db = make_db();

    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::DropView,
            table: "v1".into(),
            data: json!({"view": "v1"}),
            ..Default::default()
        })
        .expect("reject response is Ok");

    assert_eq!(resp.status, "error");
    assert_eq!(resp.error_code, Some(DsqpErrorCode::MetaWhyRequired));
}

// ============================================================
// check_dangerous_confirm — dry_run / explain 子路由
// ============================================================

/// dry_run=true 时走 execute_dry_run，返回 operation="dry_run"（dry_run 分支）。
#[test]
fn dry_run_request_returns_dry_run_result() {
    let db = make_db();
    create_simple_table(&db, "dry");

    let resp = exec_db(&db, &DsqpRequest {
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

    let resp = exec_db(&db, &DsqpRequest {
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
    let resp1 = exec_db(&db, &req1).expect("first select");
    assert_eq!(resp1.status, "success");

    // 第二次相同 key，应命中缓存（trace_id 被替换为本次请求的）
    let req2 = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "idem".into(),
        idempotency_key: Some(key),
        trace_id: Some("trace-second".into()),
        ..Default::default()
    };
    let resp2 = exec_db(&db, &req2).expect("second select (cached)");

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

    let r1 = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "idem2".into(),
            idempotency_key: Some("key-a".into()),
            ..Default::default()
        })
        .expect("key-a");
    let r2 = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "idem2".into(),
            idempotency_key: Some("key-b".into()),
            ..Default::default()
        })
        .expect("key-b");

    assert_eq!(r1.status, "success");
    assert_eq!(r2.status, "success");
}
