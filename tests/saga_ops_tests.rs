//! Saga 跨表事务编排模块覆盖率测试（saga_ops.rs）
//!
//! 覆盖目标（对应 src/executor/pipeline/saga_ops.rs，实际源码 ~290 行）：
//! - execute_saga 主入口：空步骤 / 步数超限 / 全部成功 / 中间失败补偿
//! - B12 快照捕获与补偿恢复（update/delete + filters）
//! - 用户定义 compensation 回退（insert 无快照走 compensation 分支）
//! - B13 未知操作解析错误
//! - L10 连续 saga（前次完成后不阻塞后次）
//!
//! 去重声明：
//! - saga_ops.rs 内嵌测试（L297-332）仅覆盖 ensure_no_incomplete_saga 静态方法
//! - 本文件通过 PksDb::execute + DsqpOperation::Saga 端到端验证 execute_saga 全路径

use std::collections::HashMap;

use pks_db::PksDb;
use pks_db::auth::Principal;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest};
use pks_db::storage::saga::SagaStep;
use serde_json::{Value, json};

/// F1 后 RBAC fail-closed（public 仅 Select），DML/DDL 统一以超管身份执行
/// （与 tests/dsqp_metamorphic.rs 同模式）。
fn exec_as_admin<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    scope_with_auth_sync(Some(Principal::super_admin("saga-test")), None, f)
}

// ============================================================================
// 测试 fixture
// ============================================================================

/// 清理 cwd 下的 saga journal 文件，避免未完成 saga 阻塞新 saga（L10）。
/// 必须配合 --test-threads=1 串行执行。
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

/// 创建内存 DB：users 表（id/name/age）。
/// 每次调用前清理 saga journal，确保 L10 不被前次残留阻塞。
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
    exec_as_admin(|| db.create_table(entity)).expect("create table");
    db
}

/// 构造通用 SagaStep
fn step(
    name: &str,
    op: &str,
    table: &str,
    data: HashMap<String, Value>,
    filters: HashMap<String, Value>,
) -> SagaStep {
    SagaStep {
        name: name.into(),
        operation: op.into(),
        table: table.into(),
        data,
        filters,
        vector: None,
        query_text: None,
    }
}

/// 构造 insert 步骤
fn insert_step(name: &str, id: i64, n: &str, age: i64) -> SagaStep {
    step(
        name,
        "insert",
        "users",
        HashMap::from([
            ("id".into(), json!(id)),
            ("name".into(), json!(n)),
            ("age".into(), json!(age)),
        ]),
        HashMap::new(),
    )
}

/// 构造注定失败的步骤（insert 到不存在的表）
fn failing_step(name: &str) -> SagaStep {
    step(
        name,
        "insert",
        "nonexistent_table",
        HashMap::from([("id".into(), json!(999))]),
        HashMap::new(),
    )
}

/// 构造 saga 请求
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
    exec_as_admin(|| {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            ..Default::default()
        })
    })
    .expect("select failed")
    .data
}

/// 通过 DsqpRequest 直接插入种子数据
fn seed_insert(db: &PksDb, id: i64, name: &str, age: i64) {
    exec_as_admin(|| {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"id": id, "name": name, "age": age}),
            ..Default::default()
        })
    })
    .expect("seed insert failed");
}

// ============================================================================
// 测试用例
// ============================================================================

/// 空步骤列表应在写 journal 前返回 ValidationError。
#[test]
fn saga_empty_steps_returns_validation_error() {
    let db = make_db();
    let req = saga_req(vec![], HashMap::new());
    let err = exec_as_admin(|| db.execute(&req)).expect_err("空步骤应返回错误");
    assert!(
        err.to_string().contains("saga steps must not be empty"),
        "unexpected error: {}",
        err
    );
}

/// 21 步超过 MAX_BATCH_STEPS=20，应返回 error response + BatchLimitExceeded。
#[test]
fn saga_exceeds_step_limit_returns_batch_error() {
    let db = make_db();
    let steps: Vec<SagaStep> = (0..21)
        .map(|i| insert_step(&format!("s{}", i), i, "x", 1))
        .collect();
    let req = saga_req(steps, HashMap::new());
    let resp = exec_as_admin(|| db.execute(&req)).expect("超限应返回 Ok(error response)");
    assert_eq!(resp.status, "error", "status 应为 error");
    assert_eq!(
        resp.error_code,
        Some(DsqpErrorCode::BatchLimitExceeded),
        "error_code 应为 BatchLimitExceeded"
    );
}

/// 3 步全部成功 → saga_status=completed, completed_steps=3。
#[test]
fn saga_all_steps_succeed() {
    let db = make_db();
    let req = saga_req(
        vec![
            insert_step("s1", 1, "Alice", 30),
            insert_step("s2", 2, "Bob", 25),
            insert_step("s3", 3, "Carol", 28),
        ],
        HashMap::new(),
    );
    let resp = exec_as_admin(|| db.execute(&req)).expect("saga 应成功");
    assert_eq!(resp.status, "success", "status 应为 success");
    assert_eq!(resp.data.len(), 1, "应返回 1 行汇总");
    let row = &resp.data[0];
    assert_eq!(row.get("saga_status"), Some(&json!("completed")));
    assert_eq!(row.get("total_steps"), Some(&json!(3)));
    assert_eq!(row.get("completed_steps"), Some(&json!(3)));
    assert_eq!(row.get("compensated"), Some(&json!(false)));
    // 验证数据已落盘
    let rows = select_all(&db);
    assert_eq!(rows.len(), 3, "3 条 insert 应全部落盘");
}

/// 2 步成功 + 第 3 步失败，用户定义 compensation → 补偿删除前 2 步数据。
#[test]
fn saga_failure_triggers_user_compensation() {
    let db = make_db();
    let comp1 = step(
        "comp1",
        "delete",
        "users",
        HashMap::new(),
        HashMap::from([("id".into(), json!(1))]),
    );
    let comp2 = step(
        "comp2",
        "delete",
        "users",
        HashMap::new(),
        HashMap::from([("id".into(), json!(2))]),
    );
    let req = saga_req(
        vec![
            insert_step("s1", 1, "Alice", 30),
            insert_step("s2", 2, "Bob", 25),
            failing_step("s3"),
        ],
        HashMap::from([("s1".to_string(), comp1), ("s2".to_string(), comp2)]),
    );
    let resp = exec_as_admin(|| db.execute(&req))
        .expect("saga 失败应返回 Ok(error response)");
    assert_eq!(resp.status, "error", "status 应为 error");
    let row = &resp.data[0];
    assert_eq!(row.get("saga_status"), Some(&json!("compensated")));
    assert_eq!(row.get("failed_step"), Some(&json!("s3")));
    assert_eq!(row.get("compensated"), Some(&json!(true)));
    // 补偿后 s1/s2 数据被删除
    let rows = select_all(&db);
    assert_eq!(rows.len(), 0, "用户定义补偿应删除 s1/s2 数据");
}

/// insert 无快照且无用户 compensation → 跳过补偿，compensated=false。
#[test]
fn saga_failure_no_compensation_skips() {
    let db = make_db();
    let req = saga_req(
        vec![insert_step("s1", 1, "Alice", 30), failing_step("s2")],
        HashMap::new(),
    );
    let resp = exec_as_admin(|| db.execute(&req))
        .expect("saga 失败应返回 Ok(error response)");
    assert_eq!(resp.status, "error");
    let row = &resp.data[0];
    assert_eq!(row.get("saga_status"), Some(&json!("compensated")));
    // insert 无快照无 compensation → 跳过 → compensated=false
    assert_eq!(row.get("compensated"), Some(&json!(false)));
    // s1 数据未被补偿，仍然残留
    let rows = select_all(&db);
    assert_eq!(rows.len(), 1, "无补偿时 s1 数据应残留");
}

/// B12: update + filters → 自动快照 → 失败后用快照恢复原始值。
#[test]
fn saga_update_snapshot_compensation_restores_original() {
    let db = make_db();
    seed_insert(&db, 1, "Alice", 30);

    let update_step = step(
        "s1",
        "update",
        "users",
        HashMap::from([("age".into(), json!(99))]),
        HashMap::from([("id".into(), json!(1))]),
    );
    let req = saga_req(vec![update_step, failing_step("s2")], HashMap::new());
    let resp = exec_as_admin(|| db.execute(&req)).expect("saga 失败");
    assert_eq!(resp.status, "error");
    let row = &resp.data[0];
    assert_eq!(
        row.get("compensated"),
        Some(&json!(true)),
        "有快照应触发补偿"
    );
    // B12: 快照补偿应恢复 age=30
    let rows = select_all(&db);
    assert_eq!(rows.len(), 1, "补偿后应恢复 1 行");
    assert_eq!(
        rows[0].get("age"),
        Some(&json!(30)),
        "B12 快照补偿应恢复 age 为 30"
    );
}

/// B12: delete + filters → 自动快照 → 失败后用快照恢复（Insert 原数据）。
#[test]
fn saga_delete_snapshot_compensation_restores_original() {
    let db = make_db();
    seed_insert(&db, 1, "Alice", 30);

    let delete_step = step(
        "s1",
        "delete",
        "users",
        HashMap::new(),
        HashMap::from([("id".into(), json!(1))]),
    );
    let req = saga_req(vec![delete_step, failing_step("s2")], HashMap::new());
    let resp = exec_as_admin(|| db.execute(&req)).expect("saga 失败");
    assert_eq!(resp.status, "error");
    let row = &resp.data[0];
    assert_eq!(row.get("compensated"), Some(&json!(true)));
    // B12: delete 快照补偿应恢复原始数据
    let rows = select_all(&db);
    assert_eq!(rows.len(), 1, "补偿后应恢复 1 行");
    assert_eq!(rows[0].get("name"), Some(&json!("Alice")));
    assert_eq!(rows[0].get("age"), Some(&json!(30)));
}

/// B13: 未知操作字符串应返回 ValidationError（不静默变为 Select）。
#[test]
fn saga_unknown_operation_returns_error() {
    let db = make_db();
    let bad_step = step(
        "s1",
        "totally_unknown_op",
        "users",
        HashMap::from([("id".into(), json!(1))]),
        HashMap::new(),
    );
    let req = saga_req(vec![bad_step], HashMap::new());
    // 解析失败走统一失败路径：Ok(error response) + journal 闭环（mark_complete），
    // 保证 ensure_no_incomplete_saga 不会卡死后续 saga。
    let resp = exec_as_admin(|| db.execute(&req)).expect("未知操作应返回 Ok(error response)");
    assert_eq!(resp.status, "error", "status 应为 error");
    let msg = resp.error.clone().unwrap_or_default();
    // parse_operation 委托 DsqpOperation::from_str，msgid 含 unknown operation
    assert!(
        msg.contains("unknown operation"),
        "错误信息应包含 'unknown operation'，实际: {}",
        msg
    );
    assert!(
        msg.contains("totally_unknown_op"),
        "错误信息应回显原操作名，实际: {}",
        msg
    );
}

/// L10 正面：第一个 saga 完成后（mark_complete），第二个 saga 应正常启动。
#[test]
fn saga_completed_allows_subsequent_saga() {
    let db = make_db();
    // 第一次 saga
    let req1 = saga_req(vec![insert_step("s1", 1, "Alice", 30)], HashMap::new());
    let resp1 = exec_as_admin(|| db.execute(&req1)).expect("第一次 saga 应成功");
    assert_eq!(resp1.status, "success");
    // 第二次 saga（同一 db 实例，同一 journal 文件）
    let req2 = saga_req(vec![insert_step("s2", 2, "Bob", 25)], HashMap::new());
    let resp2 = exec_as_admin(|| db.execute(&req2)).expect("第二次 saga 不应被阻塞");
    assert_eq!(resp2.status, "success", "前次已完成，不应阻塞后续");
    // 验证两次 saga 的数据都在
    let rows = select_all(&db);
    assert_eq!(rows.len(), 2, "两次 saga 各插入 1 行");
}
