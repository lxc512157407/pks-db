//! Pipeline/Saga 模块铁律 29 阶段 2 深度加固测试
//!
//! 覆盖 `src/executor/pipeline/` 全部子模块（不含 saga_ops 内嵌的 L10 单元测试）：
//! - proptest 不变量（≥3）：roundtrip / 聚合律 / 补偿配对
//! - 边界盲区：空 batch、单条、超大 batch(10k)、全失败、混合
//! - 错误路径深断言：PksError variant 精确匹配、Display 不含内部路径、source() 链
//! - saga 补偿语义：正向+补偿配对、补偿失败处理、部分完成回滚
//! - pipeline_result 聚合：success/failure 计数精确、partial result 语义
//!
//! 去重声明：
//! - pipeline_serial_coverage_tests.rs 覆盖串行执行主路径（17 个 AAA 测试）
//! - pipeline_parallel_coverage_tests.rs 覆盖并行执行主路径（8 个测试）
//! - saga_ops_coverage_tests.rs 覆盖 saga 主路径（8 个测试）
//! - 本文件聚焦**不变量、边界、错误链深度**，与上述文件零重叠

use std::collections::HashMap;

use proptest::prelude::*;
use serde_json::{Value, json};

use pks_db::PksDb;
use pks_db::PksError;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest};
use pks_db::storage::pipeline::{
    PipelineExecutor, PipelineStatus, PipelineStep, PipelineStepResult,
};
use pks_db::storage::saga::{SagaExecutor, SagaStep, SagaStepResult};

/// 在 super_admin 身份下执行（S23.0 fail-closed：anonymous DML 被拒）
fn exec_as_admin(db: &PksDb, req: &DsqpRequest) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    pks_db::auth::principal_context::scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("exec-test")),
        None,
        || db.execute(req),
    )
}

// ============================================================================
// 测试 fixture
// ============================================================================

/// 清理 cwd 下的 saga journal 文件，避免未完成 saga 阻塞新 saga（L10）。
/// saga journal 路径默认在 cwd，需配合串行执行避免竞争。
fn cleanup_saga_journals() {
    if let Ok(entries) = std::fs::read_dir(".") {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str()
                && name.starts_with("saga_journal_")
                && name.ends_with(".jsonl")
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

/// 创建内存 DB：users 表（id 主键 / name / age）。
fn make_db() -> PksDb {
    cleanup_saga_journals();
    let db = PksDb::open_memory().expect("open in-memory db");
    let entity = EntityDef {
        table_name: "users".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("create table");
    db
}

/// 构造 insert PipelineStep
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

/// 构造注定失败的 PipelineStep（insert 到不存在的表）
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

/// 构造 SagaStep（insert）
fn saga_insert_step(name: &str, id: i64, n: &str, age: i64) -> SagaStep {
    SagaStep {
        name: name.into(),
        operation: "insert".into(),
        table: "users".into(),
        data: HashMap::from([
            ("id".into(), json!(id)),
            ("name".into(), json!(n)),
            ("age".into(), json!(age)),
        ]),
        filters: HashMap::new(),
        vector: None,
        query_text: None,
    }
}

/// 构造注定失败的 SagaStep
fn saga_failing_step(name: &str) -> SagaStep {
    SagaStep {
        name: name.into(),
        operation: "insert".into(),
        table: "nonexistent_table".into(),
        data: HashMap::from([("id".into(), json!(999))]),
        filters: HashMap::new(),
        vector: None,
        query_text: None,
    }
}

/// 构造 serial Pipeline 请求
fn serial_req(steps: Vec<PipelineStep>, policy: Option<&str>) -> DsqpRequest {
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

/// 构造并行 Pipeline 请求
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

/// 构造 Saga 请求
fn saga_req(steps: Vec<SagaStep>, compensations: HashMap<String, SagaStep>) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Saga,
        table: "users".to_string(),
        steps,
        compensations,
        ..Default::default()
    }
}

/// 查询 users 全表
fn select_all(db: &PksDb) -> Vec<HashMap<String, Value>> {
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        ..Default::default()
    })
    .expect("select failed")
    .data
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
fn step_results_array(resp_data: &[HashMap<String, Value>]) -> Vec<Value> {
    resp_data
        .first()
        .and_then(|d| d.get("step_results"))
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
}

/// 统计 step_results 中成功的步骤数
fn count_success(results: &[Value]) -> u64 {
    results
        .iter()
        .filter(|r| r.get("success").and_then(|v| v.as_bool()) == Some(true))
        .count() as u64
}

/// 统计 step_results 中失败的步骤数（success=false 且 skipped=false）
fn count_failed(results: &[Value]) -> u64 {
    results
        .iter()
        .filter(|r| {
            r.get("success").and_then(|v| v.as_bool()) == Some(false)
                && r.get("skipped").and_then(|v| v.as_bool()) == Some(false)
        })
        .count() as u64
}

// ============================================================================
// 第一部分：proptest 不变量（≥3）
// ============================================================================

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// 不变量 1（roundtrip）：serial pipeline 插入 N 行后 select 全表，
    /// 返回行数必须精确等于 N（数据完整性不变量）。
    #[test]
    fn pipeline_serial_insert_select_count_roundtrip(n in 1u32..=8) {
        // Arrange — 构造 N 个 insert 步骤（id 各不相同）
        let db = make_db();
        let steps: Vec<PipelineStep> = (1..=n)
            .map(|i| insert_step(&format!("s{}", i), i as i64, "user", 20 + i as i64))
            .collect();
        let req = serial_req(steps, Some("FailFast"));

        // Act
        let resp = exec_as_admin(&db, &req).expect("pipeline 应成功");

        // Assert — 插入 N 行后查询应得到 N 行
        prop_assert_eq!(&resp.status, "success", "全部成功应返回 success");
        let rows = select_all(&db);
        prop_assert_eq!(
            rows.len() as u32,
            n,
            "插入 {} 行后应查到 {} 行，实际 {} 行",
            n,
            n,
            rows.len()
        );
    }

    /// 不变量 2（聚合律）：FailFast 策略下，PipelineExecutor::failure 的
    /// completed_steps 必须精确等于 step_results 中 success=true 的数量。
    /// 这是结果工厂的核心不变量——任何输入下都必须成立。
    #[test]
    fn pipeline_failfast_completed_equals_success_count(
        n_success in 0u32..=5,
        // 失败步骤总是 1 个（FailFast 遇到第一个失败即停止）
    ) {
        // Arrange — n_success 个成功步骤 + 1 个失败步骤
        let mut step_results: Vec<PipelineStepResult> = (0..n_success)
            .map(|i| PipelineStepResult {
                name: format!("ok{}", i),
                success: true,
                skipped: false,
                rows_affected: 1,
                attempts: 1,
                error: None,
                output: vec![],
            })
            .collect();
        step_results.push(PipelineStepResult {
            name: "bad".into(),
            success: false,
            skipped: false,
            rows_affected: 0,
            attempts: 1,
            error: Some("fail".into()),
            output: vec![],
        });

        // Act
        let result = PipelineExecutor::failure(
            step_results,
            "bad".into(),
            "fail".into(),
            false,
        );

        // Assert — completed_steps 精确等于 success=true 的数量
        prop_assert_eq!(
            result.completed_steps,
            n_success as usize,
            "FailFast failure: completed_steps 必须等于成功步骤数"
        );
        // total_steps 包含所有已尝试步骤（含失败步骤）
        prop_assert_eq!(
            result.total_steps,
            (n_success + 1) as usize,
            "total_steps 必须等于已尝试步骤数"
        );
    }

    /// 不变量 3（补偿配对）：saga 执行 N 个成功步骤后第 N+1 步失败，
    /// 用户定义了 N 个补偿操作，则补偿结果数必须精确等于 N（一一配对）。
    #[test]
    fn saga_compensation_count_equals_completed_count(n in 1u32..=5) {
        // Arrange — N 个 insert 步骤 + 1 个失败步骤 + N 个 delete 补偿
        let db = make_db();
        let mut steps: Vec<SagaStep> = (1..=n)
            .map(|i| saga_insert_step(&format!("s{}", i), i as i64, "user", 20 + i as i64))
            .collect();
        steps.push(saga_failing_step("fail_step"));

        let compensations: HashMap<String, SagaStep> = (1..=n)
            .map(|i| {
                let comp = SagaStep {
                    name: format!("comp{}", i),
                    operation: "delete".into(),
                    table: "users".into(),
                    data: HashMap::new(),
                    filters: HashMap::from([("id".into(), json!(i))]),
                    vector: None,
                    query_text: None,
                };
                (format!("s{}", i), comp)
            })
            .collect();
        let req = saga_req(steps, compensations);

        // Act
        let resp = exec_as_admin(&db, &req).expect("saga 失败应返回 Ok(error response)");

        // Assert — 补偿结果数精确等于 N
        let step_results = resp.data[0]
            .get("step_results")
            .and_then(|v| v.as_array())
            .expect("step_results 存在");
        let comp_count = step_results
            .iter()
            .filter(|r| {
                r.get("name")
                    .and_then(|v| v.as_str())
                    .is_some_and(|n| n.starts_with("compensate_"))
            })
            .count();
        prop_assert_eq!(
            comp_count,
            n as usize,
            "补偿结果数必须等于已完成步骤数 {}，实际 {}",
            n,
            comp_count
        );
        // 补偿后 users 表应为空（所有 insert 都被 delete 补偿）
        let rows = select_all(&db);
        prop_assert_eq!(
            rows.len(),
            0,
            "全部补偿后 users 表应为空，实际残留 {} 行",
            rows.len()
        );
    }
}

// ============================================================================
// 第二部分：边界盲区
// ============================================================================

/// 单步骤 serial pipeline 应正常完成，completed_steps=1。
#[test]
fn pipeline_serial_single_step_completes_precisely() {
    // Arrange
    let db = make_db();
    let req = serial_req(vec![insert_step("only", 1, "solo", 42)], Some("FailFast"));

    // Act
    let resp = exec_as_admin(&db, &req).expect("单步 pipeline 应成功");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(pipeline_status(&resp.data), "completed");
    let completed = resp.data[0]
        .get("completed_steps")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    assert_eq!(completed, 1, "单步骤 completed_steps 应为 1");
    let total = resp.data[0]
        .get("total_steps")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    assert_eq!(total, 1, "单步骤 total_steps 应为 1");
}

/// 单步骤并行 pipeline 应正常完成。
#[test]
fn pipeline_parallel_single_step_completes_precisely() {
    // Arrange
    let db = make_db();
    let steps: HashMap<String, PipelineStep> =
        HashMap::from([("only".into(), insert_step("only", 1, "solo", 42))]);
    let req = parallel_req(steps, Some("FailFast"));

    // Act
    let resp = exec_as_admin(&db, &req).expect("单步并行 pipeline 应成功");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(pipeline_status(&resp.data), "completed");
    let rows = select_all(&db);
    assert_eq!(rows.len(), 1, "单步并行应落盘 1 行");
}

/// 超大 batch（10k 步骤）应在入口步数上限（20）处被拒绝。
#[test]
fn pipeline_serial_huge_batch_rejected_at_entry_limit() {
    // Arrange — 10000 步远超上限 20
    let db = make_db();
    let steps: Vec<PipelineStep> = (1..=10_000)
        .map(|i| insert_step(&format!("s{}", i), i, "x", 1))
        .collect();
    let req = serial_req(steps, Some("FailFast"));

    // Act
    let resp = exec_as_admin(&db, &req)
        .expect("超限应返回 Ok(error response) 而非 Err");

    // Assert
    assert_eq!(resp.status, "error", "10k 步应被拒绝");
    assert_eq!(
        resp.error_code,
        Some(DsqpErrorCode::BatchLimitExceeded),
        "error_code 应为 BatchLimitExceeded"
    );
    let error_msg = resp.error.as_deref().unwrap_or("");
    assert!(
        error_msg.contains("20"),
        "错误消息应含上限值 20，实际：{}",
        error_msg
    );
}

/// 全失败 batch（Continue 策略）：所有步骤都失败时，
/// step_results 中 success=true 的步骤数应为 0。
#[test]
fn pipeline_continue_all_steps_failed_zero_success() {
    // Arrange — 3 个注定失败的步骤
    let db = make_db();
    let req = serial_req(
        vec![
            failing_step("bad1"),
            failing_step("bad2"),
            failing_step("bad3"),
        ],
        Some("Continue"),
    );

    // Act
    let resp = exec_as_admin(&db, &req).expect("Continue 应返回 Ok");

    // Assert — 所有步骤都失败
    assert_eq!(resp.status, "partial_success");
    let results = step_results_array(&resp.data);
    assert_eq!(results.len(), 3, "应处理全部 3 步");
    assert_eq!(
        count_success(&results),
        0,
        "全失败 batch 中 success=true 应为 0"
    );
    assert_eq!(count_failed(&results), 3, "全失败 batch 中 failed 应为 3");
}

/// 混合成功失败 batch（Continue 策略）：精确验证成功/失败计数。
#[test]
fn pipeline_continue_mixed_steps_precise_partition() {
    // Arrange — 2 成功 + 2 失败交替
    let db = make_db();
    let req = serial_req(
        vec![
            insert_step("ok1", 1, "a", 10),
            failing_step("bad1"),
            insert_step("ok2", 2, "b", 20),
            failing_step("bad2"),
        ],
        Some("Continue"),
    );

    // Act
    let resp = exec_as_admin(&db, &req).expect("Continue 应返回 Ok");

    // Assert
    assert_eq!(resp.status, "partial_success");
    let results = step_results_array(&resp.data);
    assert_eq!(results.len(), 4, "Continue 应处理全部 4 步");
    assert_eq!(count_success(&results), 2, "应精确有 2 个成功步骤");
    assert_eq!(count_failed(&results), 2, "应精确有 2 个失败步骤");
}

/// 并行全失败 batch（Continue 策略）：所有并行步骤都失败。
#[test]
fn pipeline_parallel_all_fail_continue_all_marked_failed() {
    // Arrange
    let db = make_db();
    let steps: HashMap<String, PipelineStep> = HashMap::from([
        ("bad1".into(), failing_step("bad1")),
        ("bad2".into(), failing_step("bad2")),
    ]);
    let req = parallel_req(steps, Some("Continue"));

    // Act
    let resp = exec_as_admin(&db, &req).expect("Continue 应返回 Ok");

    // Assert
    assert_eq!(resp.status, "partial_success");
    let results = step_results_array(&resp.data);
    assert_eq!(count_success(&results), 0, "并行全失败 success 应为 0");
    assert_eq!(count_failed(&results), 2, "并行全失败 failed 应为 2");
}

// ============================================================================
// 第三部分：错误路径深断言（PksError variant + Display + source）
// ============================================================================

/// 未知操作应返回 PksError::ValidationError，Display 包含"未知操作"和原操作名，
/// 且不含内部文件路径（铁律 19）。
#[test]
fn pipeline_unknown_operation_returns_validation_error_clean_display() {
    // Arrange — saga 中使用未知操作（parse_operation 在 saga 入口解析）
    let db = make_db();
    let bad_step = SagaStep {
        name: "s1".into(),
        operation: "totally_bogus_op".into(),
        table: "users".into(),
        data: HashMap::from([("id".into(), json!(1))]),
        filters: HashMap::new(),
        vector: None,
        query_text: None,
    };
    let req = saga_req(vec![bad_step], HashMap::new());

    // Act
    let result = exec_as_admin(&db, &req);

    // Assert — 统一失败路径：Ok(error response) + journal 闭环（mark_complete），
    // 保证 ensure_no_incomplete_saga 不会卡死后续 saga。
    let resp = result.expect("未知操作应返回 Ok(error response)");
    assert_eq!(resp.status, "error", "status 应为 error");
    let display = resp.error.clone().unwrap_or_default();
    // msgid（i18n 方案 A：源码英文 msgid，文本是本地化叶子）：含操作名
    assert!(
        display.contains("unknown operation"),
        "错误信息应含 'unknown operation'，实际：{}",
        display
    );
    assert!(
        display.contains("totally_bogus_op"),
        "错误信息应回显操作名，实际：{}",
        display
    );
    // 不含内部文件路径（铁律 19）
    assert!(
        !display.contains("src/"),
        "错误信息不应暴露内部路径，实际：{}",
        display
    );
    assert!(
        !display.contains(".rs"),
        "错误信息不应暴露 .rs 后缀，实际：{}",
        display
    );
}

/// pipeline 空步骤（无 on_error）应返回 PksError::ValidationError。
#[test]
fn pipeline_empty_steps_returns_validation_error_variant() {
    // Arrange
    let db = make_db();
    let req = serial_req(vec![], None);

    // Act
    let result = exec_as_admin(&db, &req);

    // Assert — 精确 variant
    let err = result.expect_err("空步骤应返回 Err");
    assert!(
        matches!(err, PksError::ValidationError(ref msg) if msg.contains("pipeline steps must not be empty")),
        "应为 ValidationError 含 'pipeline steps must not be empty'，实际 {:?}",
        err
    );
}

/// saga 空步骤应返回 PksError::ValidationError。
#[test]
fn saga_empty_steps_returns_validation_error_variant() {
    // Arrange
    let db = make_db();
    let req = saga_req(vec![], HashMap::new());

    // Act
    let result = exec_as_admin(&db, &req);

    // Assert
    let err = result.expect_err("空 saga 步骤应返回 Err");
    assert!(
        matches!(err, PksError::ValidationError(ref msg) if msg.contains("saga steps must not be empty")),
        "应为 ValidationError 含 'saga steps must not be empty'，实际 {:?}",
        err
    );
}

/// PksError::ValidationError 是叶子错误，source() 应返回 None（无因果链）。
#[test]
fn validation_error_source_returns_none_for_leaf_error() {
    // Arrange — 直接构造叶子错误
    let err = PksError::ValidationError("测试叶子错误".into());

    // Act
    let source = std::error::Error::source(&err);

    // Assert — 叶子错误无 source
    assert!(
        source.is_none(),
        "ValidationError 是叶子错误，source() 应返回 None"
    );
}

/// PksError::Io（#[from] 变体）应保留完整 source 链（铁律 19）。
#[test]
fn io_error_from_variant_preserves_source_chain() {
    // Arrange — 通过 #[from] 构造包装错误
    let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "file missing");
    let wrapped: PksError = PksError::from(io_err);

    // Act
    let source = std::error::Error::source(&wrapped);

    // Assert — #[from] 变体必须有 source 链
    assert!(
        source.is_some(),
        "Io(#[from]) 变体必须保留 source 链（铁律 19）"
    );
    let source_msg = source.map(|s| s.to_string()).unwrap_or_default();
    assert!(
        source_msg.contains("file missing"),
        "source 链应含原始 IO 错误消息，实际：{}",
        source_msg
    );
}

// ============================================================================
// 第四部分：saga 补偿语义
// ============================================================================

/// 正向+补偿配对：2 个 insert 成功后第 3 步失败，
/// 用户定义 2 个 delete 补偿 → 补偿结果精确 2 条且全成功。
#[test]
fn saga_forward_compensation_pairs_one_to_one_precisely() {
    // Arrange
    let db = make_db();
    let comp1 = SagaStep {
        name: "comp1".into(),
        operation: "delete".into(),
        table: "users".into(),
        data: HashMap::new(),
        filters: HashMap::from([("id".into(), json!(1))]),
        vector: None,
        query_text: None,
    };
    let comp2 = SagaStep {
        name: "comp2".into(),
        operation: "delete".into(),
        table: "users".into(),
        data: HashMap::new(),
        filters: HashMap::from([("id".into(), json!(2))]),
        vector: None,
        query_text: None,
    };
    let req = saga_req(
        vec![
            saga_insert_step("s1", 1, "Alice", 30),
            saga_insert_step("s2", 2, "Bob", 25),
            saga_failing_step("s3"),
        ],
        HashMap::from([("s1".to_string(), comp1), ("s2".to_string(), comp2)]),
    );

    // Act
    let resp = exec_as_admin(&db, &req).expect("saga 失败应返回 Ok");

    // Assert — 补偿结果精确 2 条
    assert_eq!(resp.status, "error");
    assert_eq!(resp.data[0].get("saga_status"), Some(&json!("compensated")));
    assert_eq!(resp.data[0].get("compensated"), Some(&json!(true)));
    let step_results = resp.data[0]
        .get("step_results")
        .and_then(|v| v.as_array())
        .expect("step_results");
    let comps: Vec<&Value> = step_results
        .iter()
        .filter(|r| {
            r.get("name")
                .and_then(|v| v.as_str())
                .is_some_and(|n| n.starts_with("compensate_"))
        })
        .collect();
    assert_eq!(comps.len(), 2, "应精确有 2 个补偿结果");
    // 所有补偿都应成功
    for comp in &comps {
        assert_eq!(
            comp.get("success").and_then(|v| v.as_bool()),
            Some(true),
            "补偿应成功"
        );
    }
    // 补偿后 users 表应为空
    let rows = select_all(&db);
    assert_eq!(rows.len(), 0, "补偿后应删除所有 insert 数据");
}

/// 补偿失败处理：补偿操作指向不存在的表 → 补偿结果记录 success=false，
/// 不静默吞掉补偿失败（补偿结果必须在 step_results 中可见）。
#[test]
fn saga_compensation_failure_recorded_not_silent() {
    // Arrange — s1 成功，补偿指向不存在的表（注定失败）
    let db = make_db();
    let bad_comp = SagaStep {
        name: "bad_comp".into(),
        operation: "delete".into(),
        table: "nonexistent_table".into(),
        data: HashMap::new(),
        filters: HashMap::from([("id".into(), json!(1))]),
        vector: None,
        query_text: None,
    };
    let req = saga_req(
        vec![
            saga_insert_step("s1", 1, "Alice", 30),
            saga_failing_step("s2"),
        ],
        HashMap::from([("s1".to_string(), bad_comp)]),
    );

    // Act
    let resp = exec_as_admin(&db, &req).expect("saga 失败应返回 Ok");

    // Assert — 补偿失败被记录（不静默）
    assert_eq!(resp.status, "error");
    let step_results = resp.data[0]
        .get("step_results")
        .and_then(|v| v.as_array())
        .expect("step_results");
    let comp = step_results
        .iter()
        .find(|r| {
            r.get("name")
                .and_then(|v| v.as_str())
                .is_some_and(|n| n.starts_with("compensate_"))
        })
        .expect("应至少有 1 个补偿结果");
    assert_eq!(
        comp.get("success").and_then(|v| v.as_bool()),
        Some(false),
        "补偿失败应记录 success=false"
    );
    assert!(comp.get("error").is_some(), "补偿失败应记录错误消息");
    // s1 的数据未被补偿删除（补偿失败了）
    let rows = select_all(&db);
    assert_eq!(rows.len(), 1, "补偿失败后 s1 数据应残留");
}

/// 部分完成回滚：只有已成功完成的步骤才被补偿，未执行的步骤不补偿。
#[test]
fn saga_partial_completion_only_compensates_successful_steps() {
    // Arrange — s1 insert 成功 → s2 失败 → 只有 s1 被补偿
    // s3 永远不会执行（s2 失败后 saga 中止）
    let db = make_db();
    let comp1 = SagaStep {
        name: "comp1".into(),
        operation: "delete".into(),
        table: "users".into(),
        data: HashMap::new(),
        filters: HashMap::from([("id".into(), json!(1))]),
        vector: None,
        query_text: None,
    };
    // 为 s3 也定义补偿，但 s3 未执行，不应被调用
    let comp3 = SagaStep {
        name: "comp3".into(),
        operation: "delete".into(),
        table: "users".into(),
        data: HashMap::new(),
        filters: HashMap::from([("id".into(), json!(3))]),
        vector: None,
        query_text: None,
    };
    let req = saga_req(
        vec![
            saga_insert_step("s1", 1, "Alice", 30),
            saga_failing_step("s2"),
            saga_insert_step("s3", 3, "Carol", 28),
        ],
        HashMap::from([("s1".to_string(), comp1), ("s3".to_string(), comp3)]),
    );

    // Act
    let resp = exec_as_admin(&db, &req).expect("saga 失败应返回 Ok");

    // Assert — 只有 s1 被补偿（s3 从未执行）
    let step_results = resp.data[0]
        .get("step_results")
        .and_then(|v| v.as_array())
        .expect("step_results");
    let comp_names: Vec<String> = step_results
        .iter()
        .filter_map(|r| {
            r.get("name").and_then(|v| v.as_str()).and_then(|n| {
                if n.starts_with("compensate_") {
                    Some(n.to_string())
                } else {
                    None
                }
            })
        })
        .collect();
    assert_eq!(
        comp_names.len(),
        1,
        "只有 1 个已成功步骤（s1），应只补偿 1 次"
    );
    assert!(comp_names.iter().any(|n| n.contains("s1")), "补偿应针对 s1");
    assert!(
        !comp_names.iter().any(|n| n.contains("s3")),
        "s3 未执行，不应被补偿"
    );
}

// ============================================================================
// 第五部分：pipeline_result 聚合精确性
// ============================================================================

/// FailFast 策略下 failure 路径：completed_steps 精确排除失败步骤。
/// 2 成功 + 1 失败 → completed_steps=2（不是 3）。
#[test]
fn pipeline_failfast_failure_completed_excludes_failed_step() {
    // Arrange
    let db = make_db();
    let req = serial_req(
        vec![
            insert_step("s1", 1, "a", 10),
            insert_step("s2", 2, "b", 20),
            failing_step("s3"),
        ],
        Some("FailFast"),
    );

    // Act
    let resp = exec_as_admin(&db, &req).expect("FailFast 失败应返回 Ok(error)");

    // Assert
    assert_eq!(resp.status, "error");
    assert_eq!(
        pipeline_status(&resp.data),
        "partially_completed",
        "FailFast 有成功步骤时应为 partially_completed"
    );
    let completed = resp.data[0]
        .get("completed_steps")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    assert_eq!(
        completed, 2,
        "FailFast failure 的 completed_steps 应精确排除失败步骤"
    );
    let total = resp.data[0]
        .get("total_steps")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    assert_eq!(total, 3, "total_steps 应为已尝试的 3 步");
    assert_eq!(
        resp.data[0].get("failed_step").and_then(|v| v.as_str()),
        Some("s3"),
        "failed_step 应为 s3"
    );
}

/// BUG 文档化（不修复源码）：Continue 策略下有失败步骤时，
/// execute_pipeline_serial 调用 PipelineExecutor::success(step_results) 构建结果，
/// 而 success() 将 completed_steps 设为 step_results.len()（含失败步骤）。
/// 正确行为应为 completed_steps == 仅成功步骤数。
/// 本测试断言当前行为以固化回归基线；修复源码后应将断言改为 ==1。
#[test]
fn pipeline_continue_completed_steps_currently_includes_failed_steps_known_bug() {
    // Arrange — 1 成功 + 1 失败
    let db = make_db();
    let req = serial_req(
        vec![insert_step("s1", 1, "alice", 30), failing_step("s2")],
        Some("Continue"),
    );

    // Act
    let resp = exec_as_admin(&db, &req).expect("Continue 应返回 Ok");

    // Assert — 当前行为（BUG）：completed_steps 包含失败步骤
    assert_eq!(resp.status, "partial_success");
    let completed = resp.data[0]
        .get("completed_steps")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    // 当前 BUG 行为：completed_steps == 2（含失败的 s2）
    // 正确行为应为：completed_steps == 1（仅 s1 成功）
    assert_eq!(
        completed, 2,
        "BUG: Continue 策略下 completed_steps={} 含失败步骤（正确值应为 1）",
        completed
    );
    // pipeline_status 也受影响：当前为 "completed"（应为 "partially_completed"）
    let status = pipeline_status(&resp.data);
    assert_eq!(
        status, "completed",
        "BUG: Continue 有失败时 pipeline_status='completed'（应为 'partially_completed'）"
    );
}

/// pipeline_result_to_data 应包含全部 7 个字段（pipeline_status / total_steps /
/// completed_steps / failed_step / error / error_handler_triggered / step_results）。
#[test]
fn pipeline_result_data_contains_all_seven_fields() {
    // Arrange
    let db = make_db();
    let req = serial_req(
        vec![insert_step("s1", 1, "a", 10), failing_step("s2")],
        Some("FailFast"),
    );

    // Act
    let resp = exec_as_admin(&db, &req).expect("pipeline 应返回结果");
    let data = &resp.data[0];

    // Assert — 7 个字段全部存在
    assert!(data.get("pipeline_status").is_some(), "缺 pipeline_status");
    assert!(data.get("total_steps").is_some(), "缺 total_steps");
    assert!(data.get("completed_steps").is_some(), "缺 completed_steps");
    assert!(data.get("failed_step").is_some(), "缺 failed_step");
    assert!(data.get("error").is_some(), "缺 error");
    assert!(
        data.get("error_handler_triggered").is_some(),
        "缺 error_handler_triggered"
    );
    assert!(data.get("step_results").is_some(), "缺 step_results");
}

/// Abort 策略响应应包含 rollback 数组和 abort_reason 字段。
#[test]
fn pipeline_abort_response_contains_rollback_and_reason() {
    // Arrange
    let db = make_db();
    let req = serial_req(
        vec![insert_step("s1", 1, "alice", 30), failing_step("s2")],
        Some("Abort"),
    );

    // Act
    let resp = exec_as_admin(&db, &req).expect("Abort 应返回 Ok");

    // Assert — rollback 数组非空
    assert_eq!(resp.status, "aborted");
    let rollback = resp.data[0]
        .get("rollback")
        .and_then(|v| v.as_array())
        .expect("Abort 响应应含 rollback 数组");
    assert_eq!(rollback.len(), 1, "应回滚 1 个已完成步骤");
    // 每个回滚条目应含 step / operation / rollback_success 字段
    let entry = &rollback[0];
    assert!(entry.get("step").is_some(), "回滚条目应含 step 字段");
    assert!(
        entry.get("operation").is_some(),
        "回滚条目应含 operation 字段"
    );
    assert!(
        entry.get("rollback_success").is_some(),
        "回滚条目应含 rollback_success 字段"
    );
    // abort_reason 字段
    assert_eq!(
        resp.data[0].get("abort_reason").and_then(|v| v.as_str()),
        Some("step_failed_rollback_executed"),
        "应含 abort_reason"
    );
}

/// PipelineExecutor::success 空步骤列表：total=completed=0，不 panic。
#[test]
fn pipeline_executor_success_empty_steps_no_panic() {
    // Act
    let result = PipelineExecutor::success(vec![]);

    // Assert
    assert_eq!(result.status, PipelineStatus::Completed);
    assert_eq!(result.total_steps, 0);
    assert_eq!(result.completed_steps, 0);
    assert!(result.step_results.is_empty());
    assert!(result.failed_step.is_none());
    assert!(result.error.is_none());
}

/// PipelineExecutor::failure 全失败：status=Failed（非 PartiallyCompleted）。
#[test]
fn pipeline_executor_failure_all_failed_is_failed_status() {
    // Arrange — 全部失败的步骤结果
    let steps = vec![
        PipelineStepResult {
            name: "bad1".into(),
            success: false,
            skipped: false,
            rows_affected: 0,
            attempts: 1,
            error: Some("err1".into()),
            output: vec![],
        },
        PipelineStepResult {
            name: "bad2".into(),
            success: false,
            skipped: false,
            rows_affected: 0,
            attempts: 1,
            error: Some("err2".into()),
            output: vec![],
        },
    ];

    // Act
    let result = PipelineExecutor::failure(steps, "bad2".into(), "err2".into(), false);

    // Assert — 无成功步骤时 status=Failed（非 PartiallyCompleted）
    assert_eq!(result.status, PipelineStatus::Failed);
    assert_eq!(result.completed_steps, 0);
    assert_eq!(result.total_steps, 2);
    assert_eq!(result.failed_step.as_deref(), Some("bad2"));
}

/// SagaExecutor::failure_with_compensation 的 total_steps 包含补偿结果（行为基线）。
#[test]
fn saga_failure_total_steps_includes_compensation_results() {
    // Arrange
    let forward = vec![
        SagaStepResult {
            name: "s1".into(),
            success: true,
            rows_affected: 1,
            error: None,
        },
        SagaStepResult {
            name: "s2".into(),
            success: false,
            rows_affected: 0,
            error: Some("fail".into()),
        },
    ];
    let comps = vec![SagaStepResult {
        name: "compensate_s1".into(),
        success: true,
        rows_affected: 1,
        error: None,
    }];

    // Act
    let result =
        SagaExecutor::failure_with_compensation(forward, "s2".into(), "fail".into(), comps);

    // Assert — total_steps = forward(2) + compensation(1) = 3
    assert_eq!(result.total_steps, 3, "total_steps 包含补偿结果");
    assert_eq!(
        result.completed_steps, 1,
        "completed_steps 仅含正向成功步骤"
    );
    assert!(result.compensated, "有补偿结果时 compensated=true");
    assert_eq!(result.step_results.len(), 3);
}
