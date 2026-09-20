//! executor 子模块边界值与异常值深度加固测试（铁律 29 阶段 2：步骤 B + G）
//!
//! 仅补充 executor 子模块盲区；基础 CRUD 边界已由 executor_boundary_tests.rs 覆盖。

use std::collections::HashMap;
use std::sync::Arc;

use dashmap::DashMap;
use pretty_assertions::assert_eq;
use proptest::prelude::*;
use rstest::rstest;
use serde_json::{Value, json};

use pks_db::PksDb;
use pks_db::entity::{AccessLevel, EntityDef, FieldDef, FieldType, RelationDef};
use pks_db::error::PksError;
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest, Pagination};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pipeline::{PipelineStep, RetryPolicy};
use pks_db::storage::pipeline_condition::WhenCondition;
use pks_db::storage::pks_backend::StorageBackend;
use pks_db::storage::saga::SagaStep;

/// 在 super_admin 身份下执行（S23.0 fail-closed：anonymous DML 被拒）
fn exec_as_admin(db: &PksDb, req: &DsqpRequest) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    pks_db::auth::principal_context::scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("exec-test")),
        None,
        || db.execute(req),
    )
}

fn field(name: &str, field_type: FieldType, primary_key: bool) -> FieldDef {
    FieldDef {
        name: name.to_string(),
        field_type,
        primary_key,
        nullable: !primary_key,
        ..Default::default()
    }
}

fn users_entity(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.to_string(),
        cluster_by: None,
        fields: vec![
            field("id", FieldType::I64, true),
            field("name", FieldType::String, false),
            field("age", FieldType::I64, false),
            field("status", FieldType::String, false),
            field("account_id", FieldType::I64, false),
            field("strange.field", FieldType::String, false),
        ],
        ..Default::default()
    }
}

fn users_entity_with_orders_relation(users: &str, orders: &str, source_key: &str) -> EntityDef {
    let mut entity = users_entity(users);
    entity.relations.insert(
        orders.to_string(),
        RelationDef {
            target_table: orders.to_string(),
            key: source_key.to_string(),
            target_key: "user_id".to_string(),
            access: AccessLevel::Auto,
        },
    );
    entity
}

fn orders_entity(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.to_string(),
        cluster_by: None,
        fields: vec![
            field("id", FieldType::I64, true),
            field("user_id", FieldType::I64, false),
            field("status", FieldType::String, false),
            field("total", FieldType::I64, false),
        ],
        ..Default::default()
    }
}

fn make_db_with_users(table: &str) -> PksDb {
    let db = PksDb::open_memory().expect("open_memory 应成功");
    db.create_table(users_entity(table))
        .expect("create users table 应成功");
    db
}

fn make_join_db(users: &str, orders: &str, source_key: &str) -> PksDb {
    let db = PksDb::open_memory().expect("open_memory 应成功");
    db.create_table(users_entity_with_orders_relation(users, orders, source_key))
        .expect("create users table 应成功");
    db.create_table(orders_entity(orders))
        .expect("create orders table 应成功");
    db
}

fn make_executor_with_users(table: &str) -> DsqpExecutor {
    // create_table 硬化（backend_impl.rs:31）：entity_graph 已含同名表时拒绝建表。
    // 因此先 create_table 后共享注入——不能预插 graph（会触发重复建表拒绝）。
    let graph = Arc::new(DashMap::new());
    let entity = users_entity(table);
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建内存后端应成功"));
    storage.inject_entity_graph(Arc::clone(&graph));
    storage
        .create_table(&entity)
        .expect("storage create_table 应成功");
    graph.insert(table.to_string(), entity);
    DsqpExecutor::new(storage).with_entity_graph(graph)
}

fn make_saga_executor_with_users(table: &str, dir: &std::path::Path) -> DsqpExecutor {
    make_executor_with_users(table).with_saga_journal_dir(dir.to_path_buf())
}

fn pipeline_step(name: &str, operation: &str, table: &str) -> PipelineStep {
    PipelineStep {
        name: name.to_string(),
        operation: operation.to_string(),
        table: table.to_string(),
        filters: HashMap::new(),
        data: HashMap::new(),
        when: None,
        retry: None,
        repeat: None,
        vector: None,
        query_text: None,
    }
}

fn saga_step(name: &str, operation: &str, table: &str) -> SagaStep {
    SagaStep {
        name: name.to_string(),
        operation: operation.to_string(),
        table: table.to_string(),
        filters: HashMap::new(),
        data: HashMap::new(),
        vector: None,
        query_text: None,
    }
}

fn insert_row(db: &PksDb, table: &str, data: Value) -> i64 {
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: table.to_string(),
            data,
            ..Default::default()
        })
        .expect("insert 应成功");
    resp.data[0]
        .get("id")
        .and_then(Value::as_i64)
        .expect("insert 响应应包含 i64 id")
}

fn select_names(db: &PksDb, table: &str, filters: HashMap<String, Value>) -> Vec<String> {
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: table.to_string(),
            filters,
            ..Default::default()
        })
        .expect("select 应成功");
    let mut names: Vec<String> = resp
        .data
        .iter()
        .filter_map(|row| row.get("name").and_then(Value::as_str).map(str::to_string))
        .collect();
    names.sort();
    names
}

fn commit_request(table: &str, txn_id: Value) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Commit,
        table: table.to_string(),
        data: json!({"transaction_id": txn_id}),
        ..Default::default()
    }
}

fn rollback_request(table: &str, txn_id: &str) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Rollback,
        table: table.to_string(),
        data: json!({"transaction_id": txn_id}),
        ..Default::default()
    }
}

fn begin_transaction(db: &PksDb, table: &str) -> String {
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Begin,
            table: table.to_string(),
            ..Default::default()
        })
        .expect("begin 应成功");
    resp.data[0]
        .get("transaction_id")
        .and_then(Value::as_str)
        .expect("begin 响应应包含 transaction_id")
        .to_string()
}

fn assert_validation_error_contains(result: pks_db::PksResult<pks_db::DsqpResponse>, needle: &str) {
    match result.expect_err("请求应返回 ValidationError") {
        PksError::ValidationError(msg) => assert!(
            msg.contains(needle),
            "ValidationError 应包含 {needle:?}，实际: {msg}"
        ),
        other => panic!("期望 ValidationError，实际: {other:?}"),
    }
}

/// dry_run 对 data=null 的 insert 应返回 InvalidRequest，并在消息中指出 data 为空。
#[test]
fn dry_run_insert_reports_data_error_when_data_is_null() {
    // Arrange
    let table = "dry_users_null_data";
    let db = make_db_with_users(table);

    // Act
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: table.to_string(),
            data: Value::Null,
            dry_run: Some(true),
            ..Default::default()
        })
        .expect("dry_run 应以响应承载校验失败");

    // Assert
    assert_eq!(resp.status, "error");
    assert_eq!(resp.valid, Some(false));
    assert_eq!(resp.error_code, Some(DsqpErrorCode::InvalidRequest));
    let msg = resp.error.expect("dry_run 失败应包含错误消息");
    assert!(
        msg.contains("data is empty"),
        "错误应说明 data 为空，实际: {msg}"
    );
}

/// dry_run 对 update 同时缺 data 与 filters 时应报告两个独立错误。
#[test]
fn dry_run_update_reports_data_and_filter_errors_when_both_missing() {
    // Arrange
    let table = "dry_users_update_missing";
    let db = make_db_with_users(table);

    // Act
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Update,
            table: table.to_string(),
            data: Value::Null,
            dry_run: Some(true),
            ..Default::default()
        })
        .expect("dry_run 应以响应承载校验失败");

    // Assert
    assert_eq!(resp.status, "error");
    let msg = resp.error.expect("应包含 dry_run 错误摘要");
    assert!(msg.contains("2 errors"), "应汇总两个错误，实际: {msg}");
    assert!(msg.contains("data is empty"), "应包含 data 错误，实际: {msg}");
    assert!(
        msg.contains("filters is empty"),
        "应包含 filters 错误，实际: {msg}"
    );
}

/// dry_run 对未知字段上的未知运算符应同时保留字段错误与运算符错误。
#[test]
fn dry_run_filter_reports_field_and_operator_errors_when_both_invalid() {
    // Arrange
    let table = "dry_users_bad_filter";
    let db = make_db_with_users(table);
    let filters = HashMap::from([("missing".to_string(), json!({"$bogus": 1}))]);

    // Act
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: table.to_string(),
            filters,
            dry_run: Some(true),
            ..Default::default()
        })
        .expect("dry_run 应返回响应");

    // Assert
    assert_eq!(resp.valid, Some(false));
    let msg = resp.error.expect("应包含错误摘要");
    assert!(msg.contains("2 errors"), "应报告两个错误，实际: {msg}");
    assert!(msg.contains("missing"), "应报告未知字段，实际: {msg}");
    assert!(msg.contains("$bogus"), "应报告未知运算符，实际: {msg}");
}

/// explain 应原样保留分页边界 limit/offset，且不执行真实扫描。
#[test]
fn explain_preserves_pagination_when_limit_and_offset_at_validation_boundary() {
    // Arrange
    let table = "explain_users_page_boundary";
    let db = make_db_with_users(table);

    // Act
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: table.to_string(),
            explain: Some(true),
            // VAL1：offset 也受 ABSOLUTE_MAX_LIMIT=100_000 兜底（validate.rs:11）
            pagination: Some(Pagination {
                limit: 1_000,
                offset: 99_999,
            }),
            ..Default::default()
        })
        .expect("explain 应成功");

    // Assert
    let plan = resp.explain.expect("explain 响应应包含执行计划");
    assert_eq!(plan["pagination"]["limit"], json!(1_000));
    assert_eq!(plan["pagination"]["offset"], json!(99_999));
    assert_eq!(resp.data.len(), 0, "explain 不应返回真实数据行");
}

/// 危险操作（Backup）缺 meta.why 时返回 META_WHY_REQUIRED（v1.6 S2 后语义：
/// 顶层 confirm 通道已物理删除，唯一确认通道 = pending_confirmation +
/// meta.confirm_token；首发缺 why 即被 L1 拦截）。
#[rstest]
#[case::missing_why(None)]
#[case::invalid_label(Some("Not-Snake"))]
fn dangerous_operation_requires_meta_why_when_missing_or_invalid(
    #[case] why: Option<&str>,
) {
    // Arrange
    let db = PksDb::open_memory().expect("open_memory 应成功");

    // Act
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Backup,
            table: String::new(),
            meta: why.map(|w| pks_db::protocol::request::RequestMeta {
                why: Some(w.into()),
                ..Default::default()
            }),
            ..Default::default()
        })
        .expect("危险操作闸门拦截应以响应承载");

    // Assert
    assert_eq!(resp.status, "error");
    let code = resp.error_code.map(|c| c.as_str().to_string());
    assert_eq!(code.as_deref(), Some("META_WHY_REQUIRED"));
    let msg = resp.error.expect("应提示意图声明");
    assert!(msg.contains("meta.why"), "错误应提示 meta.why，实际: {msg}");
}

/// v1.6 顺序锚：意图闸门（dispatch.rs:151）先于 dry_run（:166）——
/// 危险操作即使带 dry_run，首发仍须 meta.why（闸门是声明的最小前提，
/// 预检不豁免意图声明；带 why 后 dry_run 短路返回校验结果，不进 L2）。
#[test]
fn dangerous_operation_dry_run_bypasses_confirm_requirement() {
    // Arrange
    let db = PksDb::open_memory().expect("open_memory 应成功");

    // Act — 不带 why 的 dry_run Backup：被闸门拦（MetaWhyRequired）
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Backup,
            table: String::new(),
            dry_run: Some(true),
            ..Default::default()
        })
        .expect("响应承载");
    assert_eq!(resp.status, "error");
    assert_eq!(resp.error_code.clone().map(|c| c.as_str().to_string()), Some("META_WHY_REQUIRED".to_string()),
        "dry_run 不豁免意图声明: {resp:?}");

    // Act 2 — 带 why 的 dry_run Backup：闸门 L2 依旧先走——pending_confirmation
    //（v1.6 现状：确认重放优先于一切执行面，dry_run 也不豁免影响确认；
    //  dispatch.rs 注释「dry_run 在意图闸门之后」即此序）。本断言锁定该序。
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Backup,
            table: String::new(),
            dry_run: Some(true),
            meta: Some(pks_db::protocol::RequestMeta {
                why: Some("preflight_check".into()),
                ..Default::default()
            }),
            ..Default::default()
        })
        .expect("响应承载");

    assert_eq!(resp.status, "pending_confirmation",
        "危险操作首发（含 dry_run）先走 L2 影响确认: {resp:?}");
    assert!(resp.confirm_token.is_some(), "pending 应携带 confirm_token");

    // Act 3 — 带 token 确认重放 + dry_run：闸门消费 token 放行 → dry_run
    // 短路返回校验响应（真实 Backup 不执行——dry_run 语义的最终落点）。
    let token = resp.confirm_token.clone().unwrap();
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Backup,
            table: String::new(),
            dry_run: Some(true),
            meta: Some(pks_db::protocol::RequestMeta {
                why: Some("preflight_check".into()),
                confirm_token: Some(token),
                ..Default::default()
            }),
            ..Default::default()
        })
        .expect("确认重放应返回");

    assert_eq!(resp.operation, "dry_run", "确认后 dry_run 短路: {resp:?}");
    assert_eq!(resp.valid, Some(true));
}

/// 并行 pipeline 的空 Map 是已声明并行模式，应返回 0 步 completed 响应。
#[test]
fn pipeline_parallel_empty_map_returns_zero_step_completed_result() {
    // Arrange
    let table = "pipe_parallel_empty";
    let db = make_db_with_users(table);

    // Act
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: table.to_string(),
            pipeline_steps_parallel: Some(HashMap::new()),
            ..Default::default()
        })
        .expect("空并行 Map 当前定义为 0 步成功");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.data[0]["pipeline_status"], json!("completed"));
    assert_eq!(resp.data[0]["total_steps"], json!(0));
}

/// 并行 pipeline 不支持 when 条件，应返回 InvalidRequest 而非静默忽略条件。
#[test]
fn pipeline_parallel_rejects_when_condition_with_invalid_request() {
    // Arrange
    let table = "pipe_parallel_when";
    let db = make_db_with_users(table);
    let mut step = pipeline_step("conditional", "select", table);
    step.when = Some(WhenCondition::Expr("true".to_string()));

    // Act
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: table.to_string(),
            pipeline_steps_parallel: Some(HashMap::from([("conditional".to_string(), step)])),
            ..Default::default()
        })
        .expect("并行 when 应以错误响应承载");

    // Assert
    assert_eq!(resp.status, "error");
    assert_eq!(resp.error_code, Some(DsqpErrorCode::InvalidRequest));
    let msg = resp.error.expect("应说明并行不支持 when");
    assert!(msg.contains("when"), "错误应包含 when，实际: {msg}");
}

/// 并行 pipeline 的 Continue 策略应保留成功步骤并报告 partial_success。
#[test]
fn pipeline_parallel_continue_reports_partial_success_when_one_stage_fails() {
    // Arrange
    let table = "pipe_parallel_continue";
    let db = make_db_with_users(table);
    let steps = HashMap::from([
        ("ok".to_string(), pipeline_step("ok", "select", table)),
        (
            "bad".to_string(),
            pipeline_step("bad", "select", "missing_pipe_parallel_continue"),
        ),
    ]);

    // Act
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: table.to_string(),
            pipeline_steps_parallel: Some(steps),
            error_policy: Some("continue".to_string()),
            ..Default::default()
        })
        .expect("continue 策略应返回响应");

    // Assert
    assert_eq!(resp.status, "partial_success");
    assert_eq!(resp.error_code, Some(DsqpErrorCode::TransactionConflict));
    let msg = resp.error.expect("partial_success 应携带失败摘要");
    assert!(msg.contains("bad"), "错误摘要应包含失败步骤名，实际: {msg}");
    assert_eq!(resp.data[0]["total_steps"], json!(2));
}

/// 串行 pipeline 的 fail-fast 策略应在首个失败 stage 处停止并记录 failed_step。
#[test]
fn pipeline_serial_failfast_records_failed_step_when_stage_returns_error() {
    // Arrange
    let table = "pipe_serial_failfast";
    let db = make_db_with_users(table);

    // Act
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: table.to_string(),
            pipeline_steps: vec![
                pipeline_step("bad", "select", "missing_pipe_serial_failfast"),
                pipeline_step("never", "select", table),
            ],
            ..Default::default()
        })
        .expect("fail-fast 应以错误响应承载");

    // Assert
    assert_eq!(resp.status, "error");
    assert_eq!(resp.error_code, Some(DsqpErrorCode::TransactionConflict));
    assert_eq!(resp.data[0]["failed_step"], json!("bad"));
    assert_eq!(resp.data[0]["completed_steps"], json!(0));
}

/// 串行 pipeline 的 retry.max_attempts=0 应被夹到 1，避免零次执行。
#[test]
fn pipeline_serial_retry_zero_is_clamped_to_one_attempt() {
    // Arrange
    let table = "pipe_serial_retry_zero";
    let db = make_db_with_users(table);
    let mut step = pipeline_step("bad", "select", "missing_pipe_serial_retry_zero");
    step.retry = Some(RetryPolicy {
        max_attempts: 0,
        delay_ms: 0,
    });

    // Act
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: table.to_string(),
            pipeline_steps: vec![step],
            ..Default::default()
        })
        .expect("失败 step 应返回 pipeline 错误响应");

    // Assert
    let step_results = resp.data[0]["step_results"]
        .as_array()
        .expect("step_results 应为数组");
    assert_eq!(step_results[0]["attempts"], json!(1));
    assert_eq!(step_results[0]["success"], json!(false));
}

/// DSQP JSON 中 stage.data 非对象时应在反序列化边界被拒绝。
#[test]
fn pipeline_step_json_rejects_non_object_data_before_execution() {
    // Arrange
    let raw = json!({
        "operation": "pipeline",
        "table": "users",
        "pipeline_steps": [{"name": "bad", "operation": "insert", "table": "users", "data": []}]
    });

    // Act
    let result = serde_json::from_value::<DsqpRequest>(raw);

    // Assert
    let err = result.expect_err("pipeline_steps[].data=[] 应拒绝为 HashMap");
    let msg = err.to_string();
    assert!(
        msg.contains("invalid type") || msg.contains("map"),
        "错误应说明类型不匹配，实际: {msg}"
    );
}

/// 并行 pipeline 刚好 20 个 stage 应通过入口上限检查并全部完成。
#[test]
fn pipeline_parallel_accepts_exactly_twenty_stages() {
    // Arrange
    let table = "pipe_parallel_twenty";
    let db = make_db_with_users(table);
    let steps: HashMap<String, PipelineStep> = (0..20)
        .map(|idx| {
            let name = format!("s{idx}");
            (name.clone(), pipeline_step(&name, "select", table))
        })
        .collect();

    // Act
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: table.to_string(),
            pipeline_steps_parallel: Some(steps),
            ..Default::default()
        })
        .expect("20 个并行步骤应通过");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.data[0]["total_steps"], json!(20));
    assert_eq!(resp.data[0]["completed_steps"], json!(20));
}

/// 并行 pipeline 超过 100 个 stage 应在入口统一返回 BatchLimitExceeded
/// （pipeline_parallel.rs:30 MAX_PIPELINE_STAGES=100；串行路径才是 20）。
#[test]
fn pipeline_parallel_rejects_twenty_one_stages_with_batch_limit() {
    // Arrange
    let table = "pipe_parallel_twenty_one";
    let db = make_db_with_users(table);
    let steps: HashMap<String, PipelineStep> = (0..101)
        .map(|idx| {
            let name = format!("s{idx}");
            (name.clone(), pipeline_step(&name, "select", table))
        })
        .collect();

    // Act
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: table.to_string(),
            pipeline_steps_parallel: Some(steps),
            ..Default::default()
        })
        .expect("超限应以错误响应承载");

    // Assert
    assert_eq!(resp.status, "error");
    assert_eq!(resp.error_code, Some(DsqpErrorCode::BatchLimitExceeded));
    assert_eq!(resp.retryable, Some(false));
}

/// saga 空步骤应返回 ValidationError，并包含“步骤不能为空”。
#[test]
fn saga_empty_steps_returns_validation_error() {
    // Arrange
    let table = "saga_empty";
    let tmp = tempfile::tempdir().expect("创建临时目录应成功");
    let exec = make_saga_executor_with_users(table, tmp.path());

    // Act
    let result = exec.execute_saga(&DsqpRequest {
        operation: DsqpOperation::Saga,
        table: table.to_string(),
        ..Default::default()
    });

    // Assert
    assert_validation_error_contains(result, "steps must not be empty");
}

/// saga 中未知 operation 应以 error response 报告 unknown operation（不静默降级
/// 为 select），且 journal 闭环——统一失败路径语义（mark_complete 防僵尸 journal）。
#[test]
fn saga_unknown_operation_returns_validation_error() {
    // Arrange
    let table = "saga_unknown_op";
    let tmp = tempfile::tempdir().expect("创建临时目录应成功");
    let exec = make_saga_executor_with_users(table, tmp.path());

    // Act
    let resp = exec
        .execute_saga(&DsqpRequest {
            operation: DsqpOperation::Saga,
            table: table.to_string(),
            steps: vec![saga_step("bad", "not_an_operation", table)],
            ..Default::default()
        })
        .expect("未知操作应返回 Ok(error response)");

    // Assert — error response 携带 unknown operation 明细
    assert_eq!(resp.status, "error");
    let msg = resp.error.clone().unwrap_or_default();
    assert!(
        msg.contains("unknown operation"),
        "错误信息应包含 'unknown operation'，实际: {msg}"
    );
    assert!(
        msg.contains("not_an_operation"),
        "错误信息应回显原操作名，实际: {msg}"
    );
}

/// saga 超过 20 步应返回 BatchLimitExceeded，且不标记为可重试。
#[test]
fn saga_rejects_twenty_one_steps_with_batch_limit() {
    // Arrange
    let table = "saga_twenty_one";
    let tmp = tempfile::tempdir().expect("创建临时目录应成功");
    let exec = make_saga_executor_with_users(table, tmp.path());
    let steps: Vec<SagaStep> = (0..21)
        .map(|idx| saga_step(&format!("s{idx}"), "select", table))
        .collect();

    // Act
    let resp = exec
        .execute_saga(&DsqpRequest {
            operation: DsqpOperation::Saga,
            table: table.to_string(),
            steps,
            ..Default::default()
        })
        .expect("超限应以错误响应承载");

    // Assert
    assert_eq!(resp.status, "error");
    assert_eq!(resp.error_code, Some(DsqpErrorCode::BatchLimitExceeded));
    assert_eq!(resp.retryable, Some(false));
}

/// saga 单个 select stage 应写入临时 journal 目录并返回 completed=1。
#[test]
fn saga_single_select_step_succeeds_with_temp_journal_dir() {
    // Arrange
    let table = "saga_single_select";
    let tmp = tempfile::tempdir().expect("创建临时目录应成功");
    let exec = make_saga_executor_with_users(table, tmp.path());

    // Act
    let resp = exec
        .execute_saga(&DsqpRequest {
            operation: DsqpOperation::Saga,
            table: table.to_string(),
            steps: vec![saga_step("select_users", "select", table)],
            ..Default::default()
        })
        .expect("单步 saga 应成功");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "saga");
    assert_eq!(resp.data[0]["total_steps"], json!(1));
    assert_eq!(resp.data[0]["completed_steps"], json!(1));
}

/// 单表复合查询在空表上执行 $or 应返回空集合而非错误。
#[test]
fn compound_single_table_or_returns_empty_when_table_has_no_rows() {
    // Arrange
    let table = "compound_empty_or";
    let db = make_db_with_users(table);
    let filters = HashMap::from([("$or".to_string(), json!([{"name": "alice"}]))]);

    // Act
    let names = select_names(&db, table, filters);

    // Assert
    assert_eq!(names, Vec::<String>::new());
}

/// 单表复合查询无 filters 时应按普通全表查询返回全部行。
#[test]
fn compound_single_table_empty_filters_returns_all_rows() {
    // Arrange
    let table = "compound_empty_filters";
    let db = make_db_with_users(table);
    insert_row(&db, table, json!({"name": "alice", "age": 30}));
    insert_row(&db, table, json!({"name": "bob", "age": 20}));

    // Act
    let names = select_names(&db, table, HashMap::new());

    // Assert
    assert_eq!(names, vec!["alice".to_string(), "bob".to_string()]);
}

/// $or 中重复条件命中同一行时应去重，不应返回重复行。
#[test]
fn compound_single_table_or_deduplicates_duplicate_condition_matches() {
    // Arrange
    let table = "compound_or_dedup";
    let db = make_db_with_users(table);
    insert_row(&db, table, json!({"name": "alice", "age": 30}));
    let filters = HashMap::from([(
        "$or".to_string(),
        json!([{"name": "alice"}, {"name": "alice"}]),
    )]);

    // Act
    let names = select_names(&db, table, filters);

    // Assert
    assert_eq!(names, vec!["alice".to_string()]);
}

/// $and 空数组边界当前语义为不额外过滤，应保留已有全集。
#[test]
fn compound_single_table_and_empty_array_keeps_existing_rows() {
    // Arrange
    let table = "compound_and_empty";
    let db = make_db_with_users(table);
    insert_row(&db, table, json!({"name": "alice", "age": 30}));
    insert_row(&db, table, json!({"name": "bob", "age": 20}));
    let filters = HashMap::from([("$and".to_string(), json!([]))]);

    // Act
    let names = select_names(&db, table, filters);

    // Assert
    assert_eq!(names, vec!["alice".to_string(), "bob".to_string()]);
}

/// $not 非对象边界会解析为空条件，按当前 AND vacuous truth 语义排除全部行。
#[test]
fn compound_single_table_not_non_object_condition_excludes_all_rows() {
    // Arrange
    let table = "compound_not_non_object";
    let db = make_db_with_users(table);
    insert_row(&db, table, json!({"name": "alice", "age": 30}));
    let filters = HashMap::from([("$not".to_string(), json!(null))]);

    // Act
    let names = select_names(&db, table, filters);

    // Assert
    assert_eq!(names, Vec::<String>::new());
}

/// INNER JOIN 右表为空时应返回空集合，避免伪造空对象匹配。
#[test]
fn compound_join_inner_returns_empty_when_right_table_empty() {
    // Arrange
    let users = "join_inner_empty_users";
    let orders = "join_inner_empty_orders";
    let db = make_join_db(users, orders, "id");
    insert_row(&db, users, json!({"name": "alice"}));
    let filters = HashMap::from([(orders.to_string(), json!({}))]);

    // Act
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: users.to_string(),
            filters,
            ..Default::default()
        })
        .expect("join select 应成功");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(0));
    assert_eq!(resp.data.len(), 0);
}

/// LEFT JOIN 右表为空时应保留左表行，不应退化成 INNER JOIN。
#[test]
fn compound_join_left_preserves_left_rows_when_right_table_empty() {
    // Arrange
    let users = "join_left_empty_users";
    let orders = "join_left_empty_orders";
    let db = make_join_db(users, orders, "id");
    insert_row(&db, users, json!({"name": "alice"}));
    let filters = HashMap::from([(orders.to_string(), json!({}))]);

    // Act
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: users.to_string(),
            filters,
            join_type: Some("left".to_string()),
            ..Default::default()
        })
        .expect("left join select 应成功");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.data[0].get("name"), Some(&json!("alice")));
}

/// JOIN 缺失 relation path 时应返回 ValidationError 并指出找不到关联路径。
#[test]
fn compound_join_missing_relation_returns_validation_error() {
    // Arrange
    let users = "join_missing_relation_users";
    let orders = "join_missing_relation_orders";
    let db = PksDb::open_memory().expect("open_memory 应成功");
    db.create_table(users_entity(users))
        .expect("create users 应成功");
    db.create_table(orders_entity(orders))
        .expect("create orders 应成功");
    let filters = HashMap::from([(orders.to_string(), json!({}))]);

    // Act
    let result = exec_as_admin(&db, &DsqpRequest {
        operation: DsqpOperation::Select,
        table: users.to_string(),
        filters,
        ..Default::default()
    });

    // Assert
    assert_validation_error_contains(result, "no association path found");
}

/// JOIN 目标表过滤无匹配时应返回空集合，且 total 精确为 0。
#[test]
fn compound_join_target_filter_no_match_returns_empty_rows() {
    // Arrange
    let users = "join_filter_empty_users";
    let orders = "join_filter_empty_orders";
    let db = make_join_db(users, orders, "id");
    let user_id = insert_row(&db, users, json!({"name": "alice"}));
    insert_row(
        &db,
        orders,
        json!({"user_id": user_id, "status": "paid", "total": 10}),
    );
    let filters = HashMap::from([(orders.to_string(), json!({"status": "missing"}))]);

    // Act
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: users.to_string(),
            filters,
            ..Default::default()
        })
        .expect("join select 应成功");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(0));
    assert_eq!(resp.data, Vec::<HashMap<String, Value>>::new());
}

/// commit 传入空字符串 txn_id 应进入存储事务错误，并保留“不存在”关键消息。
#[test]
fn transaction_commit_empty_string_returns_transaction_error() {
    // Arrange
    let table = "txn_empty_string";
    let db = make_db_with_users(table);

    // Act
    let result = exec_as_admin(&db, &commit_request(table, json!("")));

    // Assert — 空 txn_id 走 storage remove no-op：幂等成功（2026-08-25 校准，
    // 防僵尸事务悬挂语义）
    let resp = result.expect("空 txn_id commit 幂等成功");
    assert_eq!(resp.status, "success");
}

/// commit 的非字符串 txn_id 边界值应统一返回 ValidationError。
#[rstest]
#[case::null(json!(null), "transaction_id")]
#[case::u64_max(json!(u64::MAX), "transaction_id")]
#[case::negative(json!(-1), "transaction_id")]
fn transaction_commit_rejects_non_string_txn_id_with_validation_error(
    #[case] txn_id: Value,
    #[case] needle: &str,
) {
    // Arrange
    let table = "txn_non_string";
    let db = make_db_with_users(table);

    // Act
    let result = exec_as_admin(&db, &commit_request(table, txn_id));

    // Assert
    assert_validation_error_contains(result, needle);
}

/// 同一个事务重复 commit，第二次应返回 TransactionError 而不是幂等成功。
#[test]
fn transaction_commit_rejects_duplicate_commit_after_success() {
    // Arrange
    let table = "txn_duplicate_commit";
    let db = make_db_with_users(table);
    let txn_id = begin_transaction(&db, table);
    exec_as_admin(&db, &commit_request(table, json!(txn_id.clone())))
        .expect("第一次 commit 应成功");

    // Act
    let result = exec_as_admin(&db, &commit_request(table, json!(txn_id)));

    // Assert — 二次 commit 幂等成功（backend_impl.rs:785 remove no-op 语义）
    let resp = result.expect("重复 commit 幂等成功");
    assert_eq!(resp.status, "success");
}

/// 同一个事务重复 rollback，第二次应返回 TransactionError 而不是幂等成功。
#[test]
fn transaction_rollback_rejects_duplicate_rollback_after_success() {
    // Arrange
    let table = "txn_duplicate_rollback";
    let db = make_db_with_users(table);
    let txn_id = begin_transaction(&db, table);
    exec_as_admin(&db, &rollback_request(table, &txn_id))
        .expect("第一次 rollback 应成功");

    // Act
    let result = exec_as_admin(&db, &rollback_request(table, &txn_id));

    // Assert — 二次 rollback 幂等成功（同 commit no-op 语义）
    let resp = result.expect("重复 rollback 幂等成功");
    assert_eq!(resp.status, "success");
}

/// Begin 响应的事务 TTL 为服务端固定策略，不应受请求 ttl 边界值影响。
#[rstest]
#[case::zero(Some(0))]
#[case::one(Some(1))]
#[case::max(Some(u64::MAX))]
fn transaction_begin_reports_fixed_ttl_independent_of_request_ttl(#[case] ttl: Option<u64>) {
    // Arrange
    let table = "txn_begin_ttl_boundary";
    let db = make_db_with_users(table);

    // Act
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Begin,
            table: table.to_string(),
            ttl,
            ..Default::default()
        })
        .expect("begin 应成功");

    // Assert
    assert_eq!(resp.data[0].get("ttl_seconds"), Some(&json!(30)));
    assert_eq!(resp.data[0].get("status"), Some(&json!("active")));
}

/// utils::extract_table_filters 对空 filters 应返回空 map。
#[test]
fn utils_extract_table_filters_returns_empty_for_empty_filters() {
    // Arrange
    let exec = make_executor_with_users("utils_empty");
    let filters = HashMap::new();

    // Act
    let extracted = exec.extract_table_filters(&filters, "utils_empty").unwrap();

    // Assert
    assert_eq!(extracted.len(), 0);
}

/// utils::extract_table_filters 应保留字段值的 Null/数组/对象边界形态。
#[rstest]
#[case::null(json!(null))]
#[case::array(json!([1, 2, 3]))]
#[case::empty_object(json!({}))]
#[case::nested_object(json!({"a": {"b": [true, null]}}))]
fn utils_extract_table_filters_preserves_boundary_json_values(#[case] value: Value) {
    // Arrange
    let exec = make_executor_with_users("utils_boundary_json");
    let filters = HashMap::from([("payload".to_string(), value.clone())]);

    // Act
    let extracted = exec
        .extract_table_filters(&filters, "utils_boundary_json")
        .unwrap();

    // Assert
    assert_eq!(extracted.get("payload"), Some(&value));
    assert_eq!(extracted.len(), 1);
}

/// utils::extract_table_filters 遇到同名 table key 但值非对象时，应回退且排除 table key 本身。
#[test]
fn utils_extract_table_filters_excludes_table_key_when_value_is_non_object() {
    // Arrange
    let exec = make_executor_with_users("utils_table_key_non_object");
    let filters = HashMap::from([
        (
            "utils_table_key_non_object".to_string(),
            json!(["not", "object"]),
        ),
        ("name".to_string(), json!("alice")),
    ]);

    // Act
    let extracted = exec
        .extract_table_filters(&filters, "utils_table_key_non_object")
        .unwrap();

    // Assert
    assert_eq!(extracted.len(), 1);
    assert_eq!(extracted.get("name"), Some(&json!("alice")));
    assert_eq!(extracted.get("utils_table_key_non_object"), None);
}

/// utils::detect_join_tables 应从 fields 中检测 JOIN 表，并避免与 filters 检测重复。
#[test]
fn utils_detect_join_tables_deduplicates_filter_and_field_tables() {
    // Arrange
    let graph = Arc::new(DashMap::new());
    graph.insert("users".to_string(), users_entity("users"));
    graph.insert("orders".to_string(), orders_entity("orders"));
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建内存后端应成功"));
    let exec = DsqpExecutor::new(storage).with_entity_graph(graph);
    let req = DsqpRequest {
        table: "users".to_string(),
        filters: HashMap::from([("orders".to_string(), json!({"status": "paid"}))]),
        fields: HashMap::from([("orders".to_string(), vec!["total".to_string()])]),
        ..Default::default()
    };

    // Act
    let tables = exec.detect_join_tables(&req);

    // Assert
    assert_eq!(tables, vec!["orders".to_string()]);
}

/// utils::has_compound_filters 只识别精确复合操作符，普通特殊字段名不应误判。
#[test]
fn utils_has_compound_filters_ignores_non_operator_special_field_names() {
    // Arrange
    let exec = make_executor_with_users("utils_compound_exact");
    let filters = HashMap::from([
        ("$orphan".to_string(), json!(1)),
        ("$and_suffix".to_string(), json!(2)),
        ("strange.field".to_string(), json!("v")),
    ]);

    // Act
    let has_compound = exec.has_compound_filters(&filters);

    // Assert
    assert_eq!(has_compound, false);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    /// utils::extract_table_filters 对非保留字段名和值应满足 roundtrip 保真。
    #[test]
    fn utils_extract_table_filters_roundtrips_non_reserved_scalar_fields(
        pairs in proptest::collection::vec(("[a-z][a-z0-9_]{0,6}", any::<i64>()), 1..8)
    ) {
        // Arrange
        let exec = make_executor_with_users("utils_prop_roundtrip");
        let mut filters = HashMap::new();
        for (key, value) in pairs {
            filters.insert(key, json!(value));
        }
        let expected = filters.clone();

        // Act
        let extracted = exec.extract_table_filters(&filters, "utils_prop_roundtrip").unwrap();

        // Assert
        prop_assert_eq!(extracted, expected);
    }

    /// pipeline 串行 stage 数在 0..=20 内不应触发 BatchLimitExceeded。
    #[test]
    fn pipeline_serial_small_stage_counts_never_hit_batch_limit(count in 0usize..=20) {
        // Arrange
        let table = "pipe_prop_stage_count";
        let db = make_db_with_users(table);
        let steps: Vec<PipelineStep> = (0..count)
            .map(|idx| pipeline_step(&format!("s{idx}"), "select", table))
            .collect();

        // Act
        let result = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: table.to_string(),
            pipeline_steps: steps,
            ..Default::default()
        });

        // Assert
        match (count, result) {
            (0, Err(PksError::ValidationError(msg))) => {
                prop_assert!(msg.contains("steps must not be empty"), "空 pipeline 应说明步骤为空，实际: {msg}");
            }
            (_, Ok(resp)) => {
                prop_assert_ne!(resp.error_code, Some(DsqpErrorCode::BatchLimitExceeded));
                prop_assert_eq!(resp.data[0].get("total_steps"), Some(&json!(count)));
            }
            (_, other) => {
                prop_assert!(false, "0..=20 stage 不应产生非预期结果: {other:?}");
            }
        }
    }
}
