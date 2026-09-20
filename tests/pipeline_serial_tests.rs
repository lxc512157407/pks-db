//! Pipeline 串行执行模块覆盖率补强测试（pipeline_serial.rs）
//!
//! 覆盖目标（对应 src/executor/pipeline/pipeline_serial.rs 412 行，零专项测试）：
//! - execute_pipeline_serial 主入口：全部成功（FailFast/Continue/Abort 三策略）
//! - 步数上限检查（入口 pipeline_ops.rs MAX_BATCH_STEPS=20）
//! - when 条件跳过 / 满足 / 跨步骤 context 依赖
//! - 重试 retry max_attempts（耗尽 / 默认 1 / B11 零值钳位）
//! - FailFast 失败 + on_error 处理器
//! - Abort 失败 + 逆序回滚（含 H10 INSERT id 精确过滤）
//! - Continue 失败 + warning（partial_success）
//! - 默认策略 = FailFast
//!
//! 去重声明：
//! - executor_pipeline_ops_coverage_tests.rs 仅覆盖 execute_pipeline 入口分发（3 测试）
//! - 本文件通过 PksDb::execute + DsqpOperation::Pipeline 端到端验证串行执行全路径

use std::collections::HashMap;

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::pipeline::PipelineStep;
use serde_json::{Value, json};

/// DSQP 管道带权限闸门（anonymous 缺写授权），本文件聚焦 Pipeline 行为而非
/// 认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("pipe-ser-t")),
        None,
        || database.execute(req),
    )
}


// ============================================================================
// 测试 fixture
// ============================================================================

/// 创建测试 DB：users 表（id/name/age）
fn make_db() -> PksDb {
    let db = PksDb::open_memory().expect("open in-memory db");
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
    db.create_table(entity).expect("create table");
    db
}

/// 构造 insert 步骤
fn insert_step(name: &str, id: i64, n: &str, age: i64) -> PipelineStep {
    PipelineStep {
        name: name.into(),
        operation: "insert".into(),
        table: "users".into(),
        data: HashMap::from([
            ("id".into(), json!(id)),
            ("name".into(), json!(n)),
            ("age".into(), json!(age)),
        ]),
        filters: HashMap::new(),
        when: None,
        retry: None,
        repeat: None,
        vector: None,
        query_text: None,
    }
}

/// 构造注定失败的步骤（insert 到不存在的表）
fn failing_step(name: &str) -> PipelineStep {
    PipelineStep {
        name: name.into(),
        operation: "insert".into(),
        table: "nonexistent_table".into(),
        data: HashMap::from([("id".into(), json!(999))]),
        filters: HashMap::new(),
        when: None,
        retry: None,
        repeat: None,
        vector: None,
        query_text: None,
    }
}

/// 由 JSON 反序列化构造步骤（用于 when 条件等复杂场景）
fn step_from_json(json_str: &str) -> PipelineStep {
    serde_json::from_str(json_str).expect("deserialize PipelineStep")
}

/// 构造 Pipeline 请求。
/// 注意：ErrorPolicy 使用 `#[serde(rename_all = "snake_case")]`，
/// 故 helper 内部将 PascalCase 输入（"Abort"）转为 snake_case（"abort"）以匹配序列化格式。
fn pipeline_req(steps: Vec<PipelineStep>, policy: Option<&str>) -> DsqpRequest {
    let error_policy = policy.map(|p| match p {
        "FailFast" => "fail_fast".to_string(),
        "Continue" => "continue".to_string(),
        "Abort" => "abort".to_string(),
        other => other.to_string(),
    });
    DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".to_string(),
        pipeline_steps: steps,
        error_policy,
        ..Default::default()
    }
}

/// 从 response.data[0] 提取 pipeline_status
fn pipeline_status(resp_data: &[HashMap<String, Value>]) -> &str {
    resp_data
        .first()
        .and_then(|d| d.get("pipeline_status"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
}

// ============================================================================
// 全部成功路径（三种 ErrorPolicy）
// ============================================================================

/// 2 步 insert 全部成功，FailFast 策略 → status=success。
#[test]
fn pipeline_all_steps_succeed_with_failfast() {
    // Arrange
    let db = make_db();
    let req = pipeline_req(
        vec![
            insert_step("s1", 1, "alice", 30),
            insert_step("s2", 2, "bob", 25),
        ],
        Some("FailFast"),
    );

    // Act
    let resp = exec_db(&db, &req).expect("pipeline 执行失败");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(pipeline_status(&resp.data), "completed");
    let completed = resp.data[0]
        .get("completed_steps")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    assert_eq!(completed, 2, "2 步应全部完成");
}

/// 2 步 insert 全部成功，Continue 策略 → status=success（无失败无 warning）。
#[test]
fn pipeline_all_steps_succeed_with_continue() {
    let db = make_db();
    let req = pipeline_req(
        vec![
            insert_step("s1", 1, "alice", 30),
            insert_step("s2", 2, "bob", 25),
        ],
        Some("Continue"),
    );

    let resp = exec_db(&db, &req).expect("pipeline 失败");

    assert_eq!(resp.status, "success");
    assert_eq!(pipeline_status(&resp.data), "completed");
}

/// 2 步 insert 全部成功，Abort 策略 → status=success（无失败不触发回滚）。
#[test]
fn pipeline_all_steps_succeed_with_abort() {
    let db = make_db();
    let req = pipeline_req(
        vec![
            insert_step("s1", 1, "alice", 30),
            insert_step("s2", 2, "bob", 25),
        ],
        Some("Abort"),
    );

    let resp = exec_db(&db, &req).expect("pipeline 失败");

    assert_eq!(resp.status, "success");
    assert_eq!(pipeline_status(&resp.data), "completed");
}

// ============================================================================
// 步数上限 + 空步骤
// ============================================================================

/// 超过入口步数上限（MAX_BATCH_STEPS=20）→ BatchLimitExceeded。
#[test]
fn pipeline_exceeds_step_limit_returns_error() {
    // Arrange — 21 步（超过入口 20 上限）
    let steps: Vec<PipelineStep> = (1..=21)
        .map(|i| insert_step(&format!("s{i}"), i, "x", 20))
        .collect();
    let req = pipeline_req(steps, Some("FailFast"));

    // Act
    let resp = exec_db(&db_for_limit_test(), &req).expect("不应返回 Err");

    // Assert
    assert_eq!(resp.status, "error");
    assert_eq!(
        resp.error_code,
        Some(pks_db::protocol::DsqpErrorCode::BatchLimitExceeded)
    );
}

/// 辅助：为步数上限测试创建 DB（单表即可）
fn db_for_limit_test() -> PksDb {
    make_db()
}

/// 空步骤 + 无 on_error → Err(ValidationError)。
#[test]
fn pipeline_empty_steps_no_on_error_returns_err() {
    // Arrange
    let db = make_db();
    let req = pipeline_req(vec![], None);

    // Act
    let result = exec_db(&db, &req);

    // Assert — execute_pipeline 入口返回 Err
    assert!(result.is_err(), "空步骤无 on_error 应返回 Err");
}

// ============================================================================
// when 条件 + context 依赖
// ============================================================================

/// when 条件不满足 → 步骤被跳过（skipped=true）。
#[test]
fn pipeline_when_condition_skips_step() {
    // Arrange — step2 when(step1.success == false) → step1 成功后条件不满足 → 跳过
    let s2 = step_from_json(
        r#"{"name":"s2","operation":"insert","table":"users",
            "data":{"id":2,"name":"bob","age":25},
            "when":{"step":"s1","field":"success","operator":"equals","value":false}}"#,
    );
    let req = pipeline_req(
        vec![insert_step("s1", 1, "alice", 30), s2],
        Some("Continue"),
    );

    // Act
    let resp = db_execute(&make_db(), &req);

    // Assert — step2 被跳过，只有 step1 完成
    assert_eq!(resp.status, "success");
    let step_results = resp.data[0]
        .get("step_results")
        .and_then(|v| v.as_array())
        .expect("step_results 存在");
    // step2 应标记 skipped
    let s2_result = step_results
        .iter()
        .find(|r| r.get("name").and_then(|v| v.as_str()) == Some("s2"))
        .expect("s2 结果存在");
    assert_eq!(
        s2_result.get("skipped").and_then(|v| v.as_bool()),
        Some(true),
        "s2 应被跳过"
    );
}

/// when 条件满足 → 步骤正常执行。
#[test]
fn pipeline_when_condition_executes_step() {
    // Arrange — step2 when(step1.success == true) → step1 成功后条件满足 → 执行
    let s2 = step_from_json(
        r#"{"name":"s2","operation":"insert","table":"users",
            "data":{"id":2,"name":"bob","age":25},
            "when":{"step":"s1","field":"success","operator":"equals","value":true}}"#,
    );
    let req = pipeline_req(
        vec![insert_step("s1", 1, "alice", 30), s2],
        Some("FailFast"),
    );

    // Act
    let resp = db_execute(&make_db(), &req);

    // Assert — 2 步全部完成
    let completed = resp.data[0]
        .get("completed_steps")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    assert_eq!(completed, 2, "when 条件满足时 2 步应全完成");
}

/// 跨步骤 context 依赖：step2 when(step1.rows_affected > 0)。
#[test]
fn pipeline_context_dependency_chains_steps() {
    // Arrange
    let s2 = step_from_json(
        r#"{"name":"s2","operation":"insert","table":"users",
            "data":{"id":2,"name":"bob","age":25},
            "when":{"step":"s1","field":"rows_affected","operator":"greaterThan","value":0}}"#,
    );
    let req = pipeline_req(
        vec![insert_step("s1", 1, "alice", 30), s2],
        Some("FailFast"),
    );

    // Act
    let resp = db_execute(&make_db(), &req);

    // Assert
    let completed = resp.data[0]
        .get("completed_steps")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    assert_eq!(completed, 2, "step1 rows_affected>0 时 step2 应执行");
}

// ============================================================================
// 重试 retry max_attempts
// ============================================================================

/// 注定失败的步骤 retry max_attempts=3 → 尝试 3 次后仍失败。
#[test]
fn pipeline_retry_exhausts_max_attempts() {
    // Arrange
    let mut step = failing_step("bad");
    step.retry = Some(pks_db::storage::pipeline::RetryPolicy {
        max_attempts: 3,
        delay_ms: 0,
    });
    let req = pipeline_req(vec![step], Some("Continue"));

    // Act
    let resp = db_execute(&make_db(), &req);

    // Assert — attempts 应为 3
    let step_results = resp.data[0]
        .get("step_results")
        .and_then(|v| v.as_array())
        .expect("step_results");
    let bad = step_results
        .iter()
        .find(|r| r.get("name").and_then(|v| v.as_str()) == Some("bad"))
        .expect("bad 结果");
    assert_eq!(
        bad.get("attempts").and_then(|v| v.as_u64()),
        Some(3),
        "retry=3 应尝试 3 次"
    );
    assert_eq!(bad.get("success").and_then(|v| v.as_bool()), Some(false));
}

/// 无 retry → 默认尝试 1 次。
#[test]
fn pipeline_retry_default_is_one_attempt() {
    let req = pipeline_req(vec![failing_step("bad")], Some("Continue"));
    let resp = db_execute(&make_db(), &req);

    let step_results = resp.data[0]
        .get("step_results")
        .and_then(|v| v.as_array())
        .expect("step_results");
    let bad = step_results
        .iter()
        .find(|r| r.get("name").and_then(|v| v.as_str()) == Some("bad"))
        .expect("bad 结果");
    assert_eq!(
        bad.get("attempts").and_then(|v| v.as_u64()),
        Some(1),
        "无 retry 应只尝试 1 次"
    );
}

/// B11 防御：retry max_attempts=0 → 钳位为 1（防止死循环/空执行）。
#[test]
fn pipeline_retry_zero_clamped_to_one() {
    let mut step = failing_step("bad");
    step.retry = Some(pks_db::storage::pipeline::RetryPolicy {
        max_attempts: 0,
        delay_ms: 0,
    });
    let req = pipeline_req(vec![step], Some("Continue"));
    let resp = db_execute(&make_db(), &req);

    let step_results = resp.data[0]
        .get("step_results")
        .and_then(|v| v.as_array())
        .expect("step_results");
    let bad = step_results
        .iter()
        .find(|r| r.get("name").and_then(|v| v.as_str()) == Some("bad"))
        .expect("bad 结果");
    assert_eq!(
        bad.get("attempts").and_then(|v| v.as_u64()),
        Some(1),
        "max_attempts=0 应钳位为 1（B11）"
    );
}

// ============================================================================
// FailFast 失败 + on_error 处理器
// ============================================================================

/// FailFast 策略：step2 失败 → status=error，failed_step=step2。
#[test]
fn pipeline_failfast_failure_returns_error() {
    let req = pipeline_req(
        vec![insert_step("s1", 1, "alice", 30), failing_step("s2")],
        Some("FailFast"),
    );
    let resp = db_execute(&make_db(), &req);

    assert_eq!(resp.status, "error");
    let failed = resp.data[0].get("failed_step").and_then(|v| v.as_str());
    assert_eq!(failed, Some("s2"), "应报告失败步骤 s2");
}

/// FailFast + on_error 处理器执行成功 → error_handler_triggered=true。
#[test]
fn pipeline_failfast_with_on_error_handler_triggered() {
    let db = make_db();
    let mut req = pipeline_req(
        vec![insert_step("s1", 1, "alice", 30), failing_step("s2")],
        Some("FailFast"),
    );
    req.on_error = vec![insert_step("cleanup", 99, "cleanup", 0)];

    let resp = exec_db(&db, &req).expect("pipeline 不应 panic");

    // Assert — on_error 处理器应执行成功
    let triggered = resp.data[0]
        .get("error_handler_triggered")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    assert!(triggered, "on_error 处理器执行成功应设 triggered=true");
}

// ============================================================================
// Abort 失败 + 逆序回滚
// ============================================================================

/// Abort 策略：step1 insert 成功 → step2 失败 → 回滚 step1（H10 id 精确过滤）。
#[test]
fn pipeline_abort_rolls_back_insert() {
    // Arrange
    let db = make_db();
    let req = pipeline_req(
        vec![insert_step("s1", 1, "alice", 30), failing_step("s2")],
        Some("Abort"),
    );

    // Act
    let resp = exec_db(&db, &req).expect("pipeline 不应 panic");

    // Assert — status=aborted，rollback 数组非空
    assert_eq!(resp.status, "aborted");
    let rollback = resp.data[0].get("rollback").and_then(|v| v.as_array());
    assert!(rollback.is_some_and(|r| !r.is_empty()), "应有回滚记录");

    // Assert — H10：回滚后 users 表中 id=1 应被删除
    let select_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("id".into(), json!(1))]),
            ..Default::default()
        })
        .expect("select 失败");
    assert!(select_resp.data.is_empty(), "Abort 回滚后 id=1 应被删除");
}

/// Abort 多步逆序回滚：3 步成功 → step4 失败 → 逆序回滚 3 步。
#[test]
fn pipeline_abort_reverse_order_multiple_rollback() {
    let db = make_db();
    let req = pipeline_req(
        vec![
            insert_step("s1", 1, "a", 10),
            insert_step("s2", 2, "b", 20),
            insert_step("s3", 3, "c", 30),
            failing_step("s4"),
        ],
        Some("Abort"),
    );

    let resp = exec_db(&db, &req).expect("pipeline 不应 panic");

    // Assert — rollback 数组应有 3 个元素（s3, s2, s1 逆序）
    assert_eq!(resp.status, "aborted");
    let rollback = resp.data[0]
        .get("rollback")
        .and_then(|v| v.as_array())
        .expect("rollback 存在");
    assert_eq!(rollback.len(), 3, "应回滚 3 个已完成步骤");

    // 验证逆序：第一个回滚的应是最后完成的 s3
    let first_rollback_step = rollback[0]
        .get("step")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    assert_eq!(first_rollback_step, "s3", "逆序回滚：第一个应回滚 s3");
}

// ============================================================================
// Continue 失败 + warning
// ============================================================================

/// Continue 策略：step2 失败 → status=partial_success + warning。
#[test]
fn pipeline_continue_partial_success_with_warning() {
    let req = pipeline_req(
        vec![insert_step("s1", 1, "alice", 30), failing_step("s2")],
        Some("Continue"),
    );
    let resp = db_execute(&make_db(), &req);

    // Assert — partial_success + warning
    assert_eq!(resp.status, "partial_success");
    assert!(!resp.warnings.is_empty(), "Continue 策略失败应生成 warning");
    let warning_code = resp.warnings.first().map(|w| w.code.as_str());
    assert_eq!(
        warning_code,
        Some("PIPELINE_STEP_FAILED"),
        "warning code 应为 PIPELINE_STEP_FAILED"
    );
}

// ============================================================================
// 默认策略
// ============================================================================

/// 无 error_policy → 默认 FailFast 行为（step2 失败 → status=error）。
#[test]
fn pipeline_default_policy_is_failfast() {
    let req = pipeline_req(
        vec![insert_step("s1", 1, "alice", 30), failing_step("s2")],
        None, // 无 policy
    );
    let resp = db_execute(&make_db(), &req);

    // Assert — 默认 FailFast：失败即中止
    assert_eq!(resp.status, "error");
}

// ============================================================================
// 辅助函数
// ============================================================================

/// 执行 pipeline 并断言不 panic
fn db_execute(db: &PksDb, req: &DsqpRequest) -> pks_db::protocol::DsqpResponse {
    exec_db(&db, req).expect("pipeline 执行不应返回 Err")
}
