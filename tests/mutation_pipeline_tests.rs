//! ROUND-16: 变异攻击测试 - Pipeline 重试逻辑
//!
//! 对 pipeline_serial.rs 的重试逻辑进行深度变异攻击

use std::collections::HashMap;

use serde_json::json;

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest};
use pks_db::storage::pipeline::PipelineStep;
use pks_db::storage::pipeline_condition::WhenCondition;

/// DSQP 管道带权限闸门（anonymous 缺写授权），本文件聚焦变异攻击场景而非
/// 认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("mut-pipe-t")),
        None,
        || database.execute(req),
    )
}


// ============================================================================
// Test Fixtures
// ============================================================================

fn make_db() -> PksDb {
    let db = PksDb::open_memory().expect("open in-memory db 应成功");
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
    db.create_table(entity).expect("create table 应成功");
    db
}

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

// ============================================================================
// 变异攻击：Pipeline 重试逻辑
// ============================================================================

/// 变异攻击：max_attempts=0 应该钳位为1
#[test]
fn mutation_retry_zero_attempts() {
    let db = make_db();

    let mut step = insert_step("test", 1, "alice", 30);
    step.retry = Some(pks_db::storage::pipeline::RetryPolicy {
        max_attempts: 0, // 0次尝试
        delay_ms: 0,
    });

    let resp = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".to_string(),
        pipeline_steps: vec![step],
        ..Default::default()
    });

    // max_attempts=0 应该钳位为1，至少执行1次
    assert!(resp.is_ok(), "max_attempts=0 应该至少执行1次");
    let r = resp.unwrap();
    assert_eq!(r.status, "success", "max_attempts=0 应该成功");
}

/// 变异攻击：max_attempts=1 应该只执行1次
#[test]
fn mutation_retry_one_attempt() {
    let db = make_db();

    let mut step = insert_step("test", 1, "alice", 30);
    step.retry = Some(pks_db::storage::pipeline::RetryPolicy {
        max_attempts: 1,
        delay_ms: 0,
    });

    let resp = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".to_string(),
        pipeline_steps: vec![step],
        ..Default::default()
    });

    assert!(resp.is_ok(), "max_attempts=1 应该成功");
}

/// 变异攻击：失败步骤的重试
#[test]
fn mutation_retry_on_failure() {
    let db = make_db();

    let mut step = failing_step("failing");
    step.retry = Some(pks_db::storage::pipeline::RetryPolicy {
        max_attempts: 3, // 重试3次
        delay_ms: 0,
    });

    let resp = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".to_string(),
        pipeline_steps: vec![step],
        ..Default::default()
    });

    // 重试3次后仍然失败
    let r = resp.unwrap();
    assert_eq!(r.status, "error", "重试3次后应该返回错误");
}

/// 变异攻击：FailFast 策略
#[test]
fn mutation_failfast_policy() {
    let db = make_db();

    let resp = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".to_string(),
        pipeline_steps: vec![
            insert_step("step1", 1, "alice", 30),
            failing_step("step2"),              // 这步会失败
            insert_step("step3", 2, "bob", 25), // 这步不会执行
        ],
        error_policy: Some("fail_fast".to_string()),
        ..Default::default()
    });

    let r = resp.unwrap();
    assert_eq!(r.status, "error", "FailFast 策略应该返回错误");

    // 验证 step3 没有执行
    let select_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            ..Default::default()
        })
        .expect("查询应成功");

    assert_eq!(select_resp.total, Some(1), "FailFast 策略下只有 step1 执行");
}

/// 变异攻击：Continue 策略
#[test]
fn mutation_continue_policy() {
    let db = make_db();

    let resp = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".to_string(),
        pipeline_steps: vec![
            insert_step("step1", 1, "alice", 30),
            failing_step("step2"),              // 这步会失败
            insert_step("step3", 2, "bob", 25), // 这步会继续执行
        ],
        error_policy: Some("continue".to_string()),
        ..Default::default()
    });

    let r = resp.unwrap();
    assert_eq!(
        r.status, "partial_success",
        "Continue 策略应该返回 partial_success"
    );

    // 验证 step3 也执行了
    let select_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            ..Default::default()
        })
        .expect("查询应成功");

    assert_eq!(
        select_resp.total,
        Some(2),
        "Continue 策略下 step1 和 step3 都执行"
    );
}

/// 变异攻击：Abort 策略
#[test]
fn mutation_abort_policy() {
    let db = make_db();

    let resp = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".to_string(),
        pipeline_steps: vec![
            insert_step("step1", 1, "alice", 30),
            insert_step("step2", 2, "bob", 25),
            failing_step("step3"), // 这步会失败
        ],
        error_policy: Some("abort".to_string()),
        ..Default::default()
    });

    let r = resp.unwrap();
    assert_eq!(r.status, "aborted", "Abort 策略应该返回 aborted");

    // 验证 step1 和 step2 被回滚
    let select_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            ..Default::default()
        })
        .expect("查询应成功");

    // Abort 策略应该回滚已执行的步骤
    assert_eq!(
        select_resp.total,
        Some(0),
        "Abort 策略应该回滚所有已执行步骤"
    );
}

/// 变异攻击：when 条件跳过
#[test]
fn mutation_when_condition_skip() {
    let db = make_db();

    // 第一步成功（使用唯一id避免测试间干扰），第二步的 when 条件不满足
    let mut step2 = insert_step("step2", 99902, "bob", 25);
    step2.when = Some(WhenCondition::Expr(
        "${step1.nonexistent} == true".to_string(),
    ));

    let resp = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".to_string(),
        pipeline_steps: vec![
            insert_step("step1", 99901, "charlie", 35),
            step2, // when 条件不满足，应该跳过
        ],
        ..Default::default()
    });

    let r = resp.unwrap();
    assert_eq!(r.status, "success", "when 条件跳过应该返回 success");

    // 验证 step1 的数据存在，step2 的数据不存在
    let select_step1 = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            filters: HashMap::from([("id".to_string(), json!(99901))]),
            ..Default::default()
        })
        .expect("查询 step1 应成功");
    assert_eq!(select_step1.total, Some(1), "step1 数据应该存在");

    // 验证 step2 被跳过（数据不存在）
    let select_step2 = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            filters: HashMap::from([("id".to_string(), json!(99902))]),
            ..Default::default()
        })
        .expect("查询 step2 应成功");
    assert_eq!(select_step2.total, Some(0), "step2 应被跳过，数据不应存在");
}

/// 变异攻击：空 pipeline 应该返回错误
#[test]
fn mutation_empty_pipeline() {
    let db = make_db();

    let resp = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".to_string(),
        pipeline_steps: vec![],
        ..Default::default()
    });

    // 空 pipeline 应该返回错误
    assert!(resp.is_err(), "空 pipeline 应该返回错误");
}

/// 变异攻击：超过20步应该返回错误
#[test]
fn mutation_too_many_steps() {
    let db = make_db();

    let steps: Vec<_> = (0..21)
        .map(|i| insert_step(&format!("step_{}", i), i as i64, "test", 20))
        .collect();

    let resp = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".to_string(),
        pipeline_steps: steps,
        ..Default::default()
    });

    // 应该返回错误
    match resp {
        Ok(r) => {
            assert_eq!(r.status, "error", "超过20步应该返回错误状态");
            assert_eq!(
                r.error_code,
                Some(DsqpErrorCode::BatchLimitExceeded),
                "应该返回 BatchLimitExceeded 错误码"
            );
        }
        Err(_) => {
            // 返回错误也是可以接受的
        }
    }
}

/// 变异攻击：并行模式不支持 when 条件
#[test]
fn mutation_parallel_rejects_when() {
    let db = make_db();

    let mut step = insert_step("test", 1, "alice", 30);
    step.when = Some(WhenCondition::Expr("${prev.success} == true".to_string()));

    let mut parallel_steps = HashMap::new();
    parallel_steps.insert("test".to_string(), step);

    let resp = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".to_string(),
        pipeline_steps: vec![],
        pipeline_steps_parallel: Some(parallel_steps),
        ..Default::default()
    });

    // 并行模式不支持 when 条件
    let r = resp.unwrap();
    assert_eq!(r.status, "error", "并行模式不支持 when 条件");
    assert_eq!(
        r.error_code,
        Some(DsqpErrorCode::InvalidRequest),
        "应该返回 InvalidRequest 错误码"
    );
}
