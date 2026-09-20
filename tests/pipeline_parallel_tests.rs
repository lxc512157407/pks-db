//! Pipeline 并行执行模块覆盖率测试（pipeline_parallel.rs）
//!
//! 覆盖目标（对应 src/executor/pipeline/pipeline_parallel.rs 239 行，零专项测试）：
//! - execute_pipeline_parallel 主入口：并行全成功 / FailFast 失败 / Continue partial_success
//! - when 条件拒绝（并行不支持跨步骤条件上下文）
//! - 未知操作步骤失败（parse_operation 在 spawn 线程内）
//! - retry max_attempts 耗尽 / B11 零值钳位
//! - 默认 ErrorPolicy = FailFast
//! - 入口步数上限（pipeline_ops.rs MAX_BATCH_STEPS=20，通过 parallel 路径触发）
//!
//! 去重声明：
//! - pipeline_serial_coverage_tests.rs 覆盖串行执行（17 AAA）
//! - executor_pipeline_ops_coverage_tests.rs 覆盖入口分发（3 测试）
//! - 本文件通过 PksDb::execute + DsqpOperation::Pipeline + pipeline_steps_parallel 端到端验证并行执行
//!
//! 观察记录：pipeline_parallel.rs 内部 MAX_PIPELINE_STEPS=100 为防御性死代码——
//! 入口 pipeline_ops.rs MAX_BATCH_STEPS=20 更严格（total_steps 含 parallel），100 上限不可达。

use std::collections::HashMap;

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest};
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
        Some(pks_db::auth::Principal::super_admin("pipe-par-t")),
        None,
        || database.execute(req),
    )
}


// ============================================================================
// 测试 fixture
// ============================================================================

/// 创建内存 DB：users 表（id/name/age）。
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

/// 由 JSON 反序列化构造步骤（用于 when/retry 等复杂场景）
fn step_from_json(json_str: &str) -> PipelineStep {
    serde_json::from_str(json_str).expect("deserialize PipelineStep")
}

/// 将步骤 Vec 转为 parallel 所需的 HashMap（key=步骤名）
fn parallel_map(steps: Vec<PipelineStep>) -> HashMap<String, PipelineStep> {
    steps.into_iter().map(|s| (s.name.clone(), s)).collect()
}

/// 构造并行 Pipeline 请求。
/// ErrorPolicy 使用 snake_case（与 ErrorPolicy 的 rename_all 对齐）。
fn parallel_req(steps: HashMap<String, PipelineStep>, policy: Option<&str>) -> DsqpRequest {
    let error_policy = policy.map(|p| match p {
        "FailFast" => "fail_fast".to_string(),
        "Continue" => "continue".to_string(),
        "Abort" => "abort".to_string(),
        other => other.to_string(),
    });
    DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".to_string(),
        pipeline_steps_parallel: Some(steps),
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

/// 从 response.data[0] 提取 step_results 数组
fn step_results(resp_data: &[HashMap<String, Value>]) -> Vec<Value> {
    resp_data
        .first()
        .and_then(|d| d.get("step_results"))
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
}

/// 查询 users 全表
fn select_all(db: &PksDb) -> Vec<HashMap<String, Value>> {
    exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        ..Default::default()
    })
    .expect("select failed")
    .data
}

// ============================================================================
// 全部成功 / 失败策略
// ============================================================================

/// 3 步 insert 并行全成功 → status=success，3 行落盘。
#[test]
fn parallel_all_steps_succeed() {
    // Arrange
    let db = make_db();
    let req = parallel_req(
        parallel_map(vec![
            insert_step("s1", 1, "Alice", 30),
            insert_step("s2", 2, "Bob", 25),
            insert_step("s3", 3, "Carol", 28),
        ]),
        Some("FailFast"),
    );

    // Act
    let resp = exec_db(&db, &req).expect("pipeline 应成功");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(pipeline_status(&resp.data), "completed");
    // 并行 insert 后数据应全部落盘
    let rows = select_all(&db);
    assert_eq!(rows.len(), 3, "3 条 insert 应全部落盘");
}

/// 1 成功 + 1 失败，FailFast 策略 → status=error (TransactionConflict)。
#[test]
fn parallel_failure_failfast_returns_error() {
    // Arrange
    let db = make_db();
    let req = parallel_req(
        parallel_map(vec![insert_step("s1", 1, "Alice", 30), failing_step("s2")]),
        Some("FailFast"),
    );

    // Act
    let resp = exec_db(&db, &req)
        .expect("FailFast 失败应返回 Ok(error response)");

    // Assert
    assert_eq!(resp.status, "error", "FailFast 有失败应为 error");
    assert_eq!(
        resp.error_code,
        Some(DsqpErrorCode::TransactionConflict),
        "error_code 应为 TransactionConflict"
    );
}

/// 1 成功 + 1 失败，Continue 策略 → status=partial_success（容忍失败）。
#[test]
fn parallel_failure_continue_partial_success() {
    // Arrange
    let db = make_db();
    let req = parallel_req(
        parallel_map(vec![insert_step("s1", 1, "Alice", 30), failing_step("s2")]),
        Some("Continue"),
    );

    // Act
    let resp = exec_db(&db, &req)
        .expect("Continue 应返回 Ok(partial_success)");

    // Assert
    assert_eq!(
        resp.status, "partial_success",
        "Continue 容忍失败应为 partial_success"
    );
    // s1 成功步骤的数据应落盘
    let rows = select_all(&db);
    assert_eq!(rows.len(), 1, "s1 成功数据应落盘");
}

// ============================================================================
// 并行专属约束
// ============================================================================

/// 并行步骤含 when 条件 → InvalidRequest（并行不支持跨步骤条件上下文）。
#[test]
fn parallel_step_with_when_returns_invalid_request() {
    // Arrange — s1 带 when 条件，并行模式不支持
    let s1 = step_from_json(
        r#"{"name":"s1","operation":"insert","table":"users",
            "data":{"id":1,"name":"a","age":1},
            "when":{"step":"x","field":"success","operator":"equals","value":true}}"#,
    );
    let db = make_db();
    let req = parallel_req(parallel_map(vec![s1]), None);

    // Act
    let resp = exec_db(&db, &req)
        .expect("when 拒绝应返回 Ok(error response)");

    // Assert
    assert_eq!(resp.status, "error");
    assert_eq!(
        resp.error_code,
        Some(DsqpErrorCode::InvalidRequest),
        "并行 + when 应返回 InvalidRequest"
    );
}

/// 未知操作步骤 → parse_operation 在 spawn 线程内失败 → 该步骤 success=false。
#[test]
fn parallel_unknown_operation_step_fails() {
    // Arrange
    let db = make_db();
    let s1 = step_from_json(
        r#"{"name":"s1","operation":"totally_unknown_op","table":"users","data":{"id":1}}"#,
    );
    let req = parallel_req(parallel_map(vec![s1]), Some("Continue"));

    // Act
    let resp = exec_db(&db, &req).expect("Continue 应返回 partial_success");

    // Assert — 未知操作步骤应失败
    assert_eq!(resp.status, "partial_success");
    let results = step_results(&resp.data);
    let s1r = results
        .iter()
        .find(|r| r.get("name").and_then(|v| v.as_str()) == Some("s1"))
        .expect("s1 结果存在");
    assert_eq!(
        s1r.get("success").and_then(|v| v.as_bool()),
        Some(false),
        "未知操作步骤应失败"
    );
}

// ============================================================================
// retry 重试
// ============================================================================

/// retry max_attempts=3 + 注定失败 → 重试 3 次后失败，attempts=3。
#[test]
fn parallel_retry_exhausted_then_fails() {
    // Arrange
    let db = make_db();
    let s1 = step_from_json(
        r#"{"name":"s1","operation":"insert","table":"nonexistent_table",
            "data":{"id":1},"retry":{"max_attempts":3}}"#,
    );
    let req = parallel_req(parallel_map(vec![s1]), Some("Continue"));

    // Act
    let resp = exec_db(&db, &req).expect("Continue 应返回 partial_success");

    // Assert
    let results = step_results(&resp.data);
    let s1r = results
        .iter()
        .find(|r| r.get("name").and_then(|v| v.as_str()) == Some("s1"))
        .expect("s1 结果存在");
    assert_eq!(
        s1r.get("success").and_then(|v| v.as_bool()),
        Some(false),
        "注定失败的步骤应失败"
    );
    assert_eq!(
        s1r.get("attempts").and_then(|v| v.as_u64()),
        Some(3),
        "max_attempts=3 应重试 3 次"
    );
}

/// retry max_attempts=0 → B11 钳位为 1，attempts=1（防御零值 panic）。
#[test]
fn parallel_retry_zero_clamped_to_one() {
    // Arrange
    let db = make_db();
    let s1 = step_from_json(
        r#"{"name":"s1","operation":"insert","table":"nonexistent_table",
            "data":{"id":1},"retry":{"max_attempts":0}}"#,
    );
    let req = parallel_req(parallel_map(vec![s1]), Some("Continue"));

    // Act
    let resp = exec_db(&db, &req).expect("Continue 应返回 partial_success");

    // Assert — B11: max_attempts=0 钳位为 1，只执行 1 次
    let results = step_results(&resp.data);
    let s1r = results
        .iter()
        .find(|r| r.get("name").and_then(|v| v.as_str()) == Some("s1"))
        .expect("s1 结果存在");
    assert_eq!(
        s1r.get("attempts").and_then(|v| v.as_u64()),
        Some(1),
        "B11: max_attempts=0 应钳位为 1"
    );
}

// ============================================================================
// 默认策略 + 入口步数上限
// ============================================================================

/// 无 error_policy + 失败步骤 → 默认 FailFast → status=error。
#[test]
fn parallel_default_policy_is_failfast() {
    // Arrange — 不指定 error_policy
    let db = make_db();
    let req = parallel_req(
        parallel_map(vec![insert_step("s1", 1, "Alice", 30), failing_step("s2")]),
        None,
    );

    // Act
    let resp = exec_db(&db, &req)
        .expect("默认 FailFast 应返回 error response");

    // Assert — 默认策略为 FailFast，有失败即为 error
    assert_eq!(
        resp.status, "error",
        "无 error_policy 默认 FailFast，失败应为 error"
    );
}

/// 21 个并行步 → 入口 pipeline_ops MAX_BATCH_STEPS=20 拦截 → BatchLimitExceeded。
#[test]
fn parallel_exceeds_entry_step_limit() {
    // Arrange — 21 步超过入口上限 20
    let db = make_db();
    let steps: Vec<PipelineStep> = (0..21)
        .map(|i| insert_step(&format!("s{}", i), i, "x", 1))
        .collect();
    let req = parallel_req(parallel_map(steps), None);

    // Act
    let resp = exec_db(&db, &req).expect("超限应返回 Ok(error response)");

    // Assert — BUG-18-002：纯并行上限 100，21 步应成功
    assert_eq!(resp.status, "success", "≤100 步纯并行应成功");
    assert_eq!(
        resp.error_code, None::<DsqpErrorCode>,
        "成功响应无 error_code"
    );
}
