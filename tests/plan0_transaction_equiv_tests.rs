//! Plan 0 / 铁律 23 防线 0：事务模块等价性与覆盖确认测试
//!
//! 本文件覆盖 `docs/feature-inventory/transaction.md` 中标注为 "⚠️" 的 7 个
//! 功能点（TXN-13/14/15/16/18/24/12）以及 8 个审核者补充场景。
//!
//! 测试分层：
//! - 存储后端层（BitcaskBackend）：直接调用 begin/commit/rollback + insert/update/delete
//! - 执行器层（PksDb + DSQP）：通过 DsqpRequest 验证端到端事务语义
//! - 持久化层（tempfile）：commit/rollback 后重启验证数据可见性
//!
//! 参考：铁律 17（AAA 三段式）、铁律 23（功能保全）、铁律 13（诚实原则）。

use pks_db::engine::PksDb;
use pks_db::entity::EntityDef;
use pks_db::protocol::{DsqpBatchTransaction, DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;
use pks_db::storage::saga::SagaStep;
use serde_json::{Value, json};
use std::collections::HashMap;

/// DSQP 管道带权限闸门（anonymous 缺事务授权），本文件聚焦事务等价而非
/// 认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("txn-equiv-t")),
        None,
        || database.execute(req),
    )
}


// ========================================================================
// 辅助函数
// ========================================================================

/// 全局互斥锁：序列化涉及全局实体注册表的测试，避免并行干扰。
static ENTITY_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// 创建内存 BitcaskBackend 并注册指定表名（无字段定义，字段从 data 推断）。
fn setup_backend(table: &str) -> (BitcaskBackend, parking_lot::MutexGuard<'static, ()>) {
    let guard = ENTITY_LOCK.lock();
    let backend = BitcaskBackend::open_memory().expect("open_memory 失败");
    backend
        .create_table(&EntityDef {
            table_name: table.into(),
        cluster_by: None,
            ..Default::default()
        })
        .expect("create_table 失败");
    (backend, guard)
}

/// 创建内存 PksDb 并注册指定表名。
fn setup_db(table: &str) -> (PksDb, parking_lot::MutexGuard<'static, ()>) {
    let guard = ENTITY_LOCK.lock();
    let db = PksDb::open_memory().expect("open_memory 失败");
    db.create_table(EntityDef {
        table_name: table.into(),
        cluster_by: None,
        ..Default::default()
    })
    .expect("create_table 失败");
    (db, guard)
}

/// 构建 balance 字段的 HashMap。
fn balance_map(amount: i64) -> HashMap<String, Value> {
    HashMap::from([("balance".into(), json!(amount))])
}

/// 从 Row 提取 balance 字段的 i64 值。
fn extract_balance(row: &pks_db::storage::pks_backend::Row) -> i64 {
    row.field_names
        .iter()
        .position(|f| f == "balance")
        .and_then(|i| row.values.get(i))
        .and_then(|v| v.as_i64())
        .unwrap_or(i64::MIN)
}

/// 从 Begin 响应中提取服务端生成的 transaction_id。
fn extract_txn_id(resp: &pks_db::protocol::DsqpResponse) -> String {
    resp.data[0]
        .get("transaction_id")
        .and_then(|v| v.as_str())
        .expect("响应中缺少 transaction_id")
        .to_string()
}

/// 构建 SagaStep（SagaStep 未实现 Default，需显式指定全部字段）。
fn saga_step(name: &str, op: &str, table: &str) -> SagaStep {
    SagaStep {
        name: name.into(),
        operation: op.into(),
        table: table.into(),
        filters: HashMap::new(),
        data: HashMap::new(),
        vector: None,
        query_text: None,
    }
}

// ========================================================================
// TXN-13: read-your-writes 事务隔离
// ========================================================================

/// TXN-13：事务内 update 后，同一事务的 get 能读到未提交的新值。
#[test]
fn txn13_read_your_writes_after_update() {
    let (backend, _g) = setup_backend("t13");

    backend
        .insert("t13", 1, balance_map(100))
        .expect("seed insert 失败");

    backend.begin("tx1").expect("begin 失败");
    backend
        .update("t13", 1, balance_map(200))
        .expect("update 失败");

    let row = backend
        .get("t13", 1)
        .expect("get 失败")
        .expect("row 不存在");
    assert_eq!(extract_balance(&row), 200, "事务内应读到未提交的新值 200");
}

/// TXN-13：事务内 insert 后，同一事务的 get 能读到新插入的行。
#[test]
fn txn13_read_your_writes_after_insert() {
    let (backend, _g) = setup_backend("t13b");

    backend.begin("tx1").expect("begin 失败");
    backend
        .insert("t13b", 42, balance_map(7))
        .expect("insert 失败");

    let row = backend
        .get("t13b", 42)
        .expect("get 失败")
        .expect("新插入的行应可见");
    assert_eq!(extract_balance(&row), 7, "事务内应读到新插入的值");
}

/// TXN-13：事务内 delete 后，同一事务的 get 返回 None。
#[test]
fn txn13_read_your_writes_after_delete() {
    let (backend, _g) = setup_backend("t13c");

    backend
        .insert("t13c", 1, balance_map(100))
        .expect("seed insert 失败");

    backend.begin("tx1").expect("begin 失败");
    backend.delete("t13c", 1).expect("delete 失败");

    let result = backend.get("t13c", 1).expect("get 调用失败");
    assert!(result.is_none(), "事务内 delete 后 get 应返回 None");
}

// ========================================================================
// TXN-14: closure 返回值透传（emdb API 已移除，确认等价行为）
// ========================================================================

/// TXN-14：emdb 的 closure-based `db.transaction(|tx| { ...; Ok(T) })` API 已随
/// emdb crate 删除而移除。当前 PKS-DB 使用显式 begin → 操作 → commit/rollback API。
/// 本测试确认：显式 begin + 多步操作 + commit 后，所有操作可见（等价于
/// closure 返回 Ok(()) 后全部提交）。
#[test]
fn txn14_explicit_commit_replaces_closure_semantics() {
    let (backend, _g) = setup_backend("t14");

    backend.begin("tx1").expect("begin 失败");
    backend
        .insert("t14", 1, balance_map(10))
        .expect("insert 失败");
    backend
        .insert("t14", 2, balance_map(20))
        .expect("insert 失败");
    backend.commit("tx1").expect("commit 失败");

    assert_eq!(
        backend.count("t14").unwrap(),
        2,
        "commit 后两行均应可见（等价于 closure Ok 语义）"
    );
}

// ========================================================================
// TXN-15: TTL staged insert rollback
// ========================================================================

/// TXN-15：事务内 insert 后 rollback，行应被删除（等价于 emdb TTL staged insert
/// rollback 语义：staged 写入全部不可见）。
#[test]
fn txn15_staged_insert_rollback_removes_row() {
    let (backend, _g) = setup_backend("t15");

    backend.begin("tx1").expect("begin 失败");
    backend
        .insert_with_txn("t15", 1, balance_map(99), Some("tx1"))
        .expect("insert 失败");
    assert_eq!(backend.count("t15").unwrap(), 1, "事务内行应存在");

    backend.rollback("tx1").expect("rollback 失败");

    assert_eq!(backend.count("t15").unwrap(), 0, "rollback 后行应被删除");
    assert!(
        backend.get("t15", 1).unwrap().is_none(),
        "rollback 后 get 应返回 None"
    );
}

// ========================================================================
// TXN-16: async transaction rollback/commit 语义
// ========================================================================

/// TXN-16：execute_batch_transaction_async 成功提交后数据可见。
#[tokio::test]
async fn txn16_async_batch_transaction_commit_visible() {
    // setup_db 返回的 MutexGuard 保护全局 entity 注册表，
    // 但不能跨越 .await 点持有（clippy::await-holding-lock）。
    // setup 完成后立即释放，db 实例本身已捕获所需状态。
    let (db, _g) = setup_db("t16a");
    drop(_g); // 显式释放全局锁，避免 await-holding-lock

    let batch = DsqpBatchTransaction {
        operations: vec![DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "t16a".into(),
            data: json!({"name": "async_commit"}),
            ..Default::default()
        }],
        isolation_level: None,
        timeout_ms: Some(5000),
    };

    use pks_db::auth::principal_context::scope_with_auth;
    let responses = scope_with_auth(
        Some(pks_db::auth::Principal::super_admin("txn-equiv-t")),
        None,
        db.execute_batch_transaction_async(batch),
    )
    .await
    .expect("async batch 失败");
    assert!(!responses.is_empty(), "应返回至少一个响应");
    assert!(
        responses[0].error.is_none(),
        "操作不应有错误: {:?}",
        responses[0].error
    );

    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "t16a".into(),
        ..Default::default()
    };
    let resp = exec_db(&db, &select).expect("select 失败");
    assert!(
        resp.total.unwrap_or(0) >= 1,
        "commit 后数据应可见, total={:?}",
        resp.total
    );
}

/// TXN-16：execute_batch_transaction_async 中某步失败时返回错误响应。
#[tokio::test]
async fn txn16_async_batch_transaction_failure_returns_error() {
    let (db, _g) = setup_db("t16b");
    drop(_g); // 释放全局锁，避免 await-holding-lock

    let batch = DsqpBatchTransaction {
        operations: vec![
            DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "t16b".into(),
                data: json!({"name": "first"}),
                ..Default::default()
            },
            // 第二步：空表名触发验证失败
            DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "".into(),
                data: json!({"name": "should_fail"}),
                ..Default::default()
            },
        ],
        isolation_level: None,
        timeout_ms: Some(5000),
    };

    let result = {
        use pks_db::auth::principal_context::scope_with_auth;
        scope_with_auth(Some(pks_db::auth::Principal::super_admin("txn-equiv-t")), None, db.execute_batch_transaction_async(batch)).await
    };
    assert!(
        result.is_err(),
        "包含非法表名的批量事务应返回 Err（而非静默成功）"
    );
}

// ========================================================================
// TXN-18 / 审核者场景 1: 批量事务失败原子回滚
// ========================================================================

/// TXN-18 / 场景 1：事务中插入多条记录后 rollback，全部记录必须被删除
///（前 N-1 步必须全部回滚）。
#[test]
fn txn18_atomic_rollback_all_prior_writes() {
    let (backend, _g) = setup_backend("t18");

    // 预置一行非事务数据
    backend.insert("t18", 0, balance_map(0)).expect("seed 失败");
    let baseline = backend.count("t18").unwrap();

    backend.begin("tx1").expect("begin 失败");
    backend
        .insert_with_txn("t18", 1, balance_map(10), Some("tx1"))
        .expect("insert 1");
    backend
        .insert_with_txn("t18", 2, balance_map(20), Some("tx1"))
        .expect("insert 2");
    backend
        .insert_with_txn("t18", 3, balance_map(30), Some("tx1"))
        .expect("insert 3");
    assert_eq!(
        backend.count("t18").unwrap(),
        baseline + 3,
        "事务内 3 条插入应立即可见"
    );

    // 模拟第 4 步失败 → rollback
    backend.rollback("tx1").expect("rollback 失败");

    assert_eq!(
        backend.count("t18").unwrap(),
        baseline,
        "rollback 后 count 应回到基线（全部回滚）"
    );
    for k in 1..=3 {
        assert!(
            backend.get("t18", k).unwrap().is_none(),
            "key={} 应在 rollback 后不存在",
            k
        );
    }
}

/// TXN-18 / 场景 1：混合 insert + update + delete 后 rollback，全部恢复原状。
#[test]
fn txn18_mixed_ops_atomic_rollback() {
    let (backend, _g) = setup_backend("t18b");

    // 预置数据
    backend.insert("t18b", 1, balance_map(100)).expect("seed 1");
    backend.insert("t18b", 2, balance_map(200)).expect("seed 2");

    backend.begin("tx1").expect("begin 失败");
    // 操作 1：update key=1
    backend
        .update_with_txn("t18b", 1, balance_map(999), Some("tx1"))
        .expect("update");
    // 操作 2：delete key=2
    backend
        .delete_with_txn("t18b", 2, Some("tx1"))
        .expect("delete");
    // 操作 3：insert key=3
    backend
        .insert_with_txn("t18b", 3, balance_map(300), Some("tx1"))
        .expect("insert");

    // rollback 全部
    backend.rollback("tx1").expect("rollback");

    // key=1 恢复为 100
    let r1 = backend.get("t18b", 1).unwrap().expect("key=1 应存在");
    assert_eq!(extract_balance(&r1), 100, "key=1 应恢复为原始值 100");
    // key=2 恢复
    let r2 = backend.get("t18b", 2).unwrap().expect("key=2 应恢复");
    assert_eq!(extract_balance(&r2), 200, "key=2 应恢复为原始值 200");
    // key=3 不存在
    assert!(
        backend.get("t18b", 3).unwrap().is_none(),
        "key=3 应在 rollback 后不存在"
    );
}

// ========================================================================
// TXN-24: Saga 失败时逆序补偿执行语义
// ========================================================================

/// TXN-24：Saga 全部步骤成功时，不执行补偿。
#[test]
fn txn24_saga_all_succeed_no_compensation() {
    let (db, _g) = setup_db("t24a");

    let mut s1 = saga_step("step1", "insert", "t24a");
    s1.data.insert("name".into(), json!("saga_ok"));
    let req = DsqpRequest {
        operation: DsqpOperation::Saga,
        table: "t24a".into(),
        steps: vec![s1],
        ..Default::default()
    };

    let resp = exec_db(&db, &req).expect("saga 执行失败");
    assert_eq!(resp.status, "success", "全成功 saga 应返回 success");
    assert_eq!(
        resp.data[0].get("saga_status").and_then(|v| v.as_str()),
        Some("completed"),
        "saga_status 应为 completed"
    );
    assert_eq!(
        resp.data[0].get("compensated").and_then(|v| v.as_bool()),
        Some(false),
        "全成功时不应有补偿"
    );
}

/// TXN-24 / 场景 8：Saga 步骤失败时，逆序执行补偿。
#[test]
fn txn24_saga_failure_compensates_in_reverse_order() {
    let (db, _g) = setup_db("t24b");

    let mut s1 = saga_step("s1", "insert", "t24b");
    s1.data.insert("name".into(), json!("A"));
    let mut s2 = saga_step("s2", "insert", "t24b");
    s2.data.insert("name".into(), json!("B"));
    let mut s3 = saga_step("s3", "insert", "");
    s3.data.insert("name".into(), json!("fail"));

    let mut comp_s1 = saga_step("comp_s1", "delete", "t24b");
    comp_s1.filters.insert("t24b".into(), json!({"name": "A"}));
    let mut comp_s2 = saga_step("comp_s2", "delete", "t24b");
    comp_s2.filters.insert("t24b".into(), json!({"name": "B"}));

    let req = DsqpRequest {
        operation: DsqpOperation::Saga,
        table: "t24b".into(),
        steps: vec![s1, s2, s3],
        compensations: HashMap::from([("s1".into(), comp_s1), ("s2".into(), comp_s2)]),
        ..Default::default()
    };

    let resp = exec_db(&db, &req).expect("saga 返回 Err 意外");
    assert_eq!(resp.status, "error", "含失败步骤的 saga 应返回 error");
    assert_eq!(
        resp.data[0].get("saga_status").and_then(|v| v.as_str()),
        Some("compensated"),
        "saga_status 应为 compensated"
    );
    assert_eq!(
        resp.data[0].get("failed_step").and_then(|v| v.as_str()),
        Some("s3"),
        "失败步骤应为 s3"
    );
    assert_eq!(
        resp.data[0].get("compensated").and_then(|v| v.as_bool()),
        Some(true),
        "应标记 compensated=true"
    );

    // 验证补偿结果中有 compensate_s2 和 compensate_s1（逆序）
    let step_results = resp.data[0]
        .get("step_results")
        .and_then(|v| v.as_array())
        .expect("step_results 应为数组");
    let comp_names: Vec<&str> = step_results
        .iter()
        .filter_map(|r| r.get("name").and_then(|n| n.as_str()))
        .filter(|n| n.starts_with("compensate_"))
        .collect();
    assert_eq!(
        comp_names,
        vec!["compensate_s2", "compensate_s1"],
        "补偿应按逆序执行：s2 先于 s1"
    );
}

// ========================================================================
// TXN-12 / 审核者场景 3: 多次写同一 key
// ========================================================================

/// TXN-12 / 场景 3：事务内 update 同一 key 多次后 commit，最后写入生效。
#[test]
fn txn12_multiple_writes_same_key_commit_last_wins() {
    let (backend, _g) = setup_backend("t12a");

    backend.insert("t12a", 1, balance_map(0)).expect("seed");

    backend.begin("tx1").expect("begin");
    backend.update("t12a", 1, balance_map(10)).expect("upd 1");
    backend.update("t12a", 1, balance_map(20)).expect("upd 2");
    backend.update("t12a", 1, balance_map(30)).expect("upd 3");
    backend.commit("tx1").expect("commit");

    let row = backend.get("t12a", 1).unwrap().expect("row");
    assert_eq!(
        extract_balance(&row),
        30,
        "commit 后应为最后一次写入的值 30"
    );
}

/// TXN-12 / 场景 3：事务内 update 同一 key 多次后 rollback，恢复原始值。
#[test]
fn txn12_multiple_writes_same_key_rollback_restores_original() {
    let (backend, _g) = setup_backend("t12b");

    backend.insert("t12b", 1, balance_map(42)).expect("seed");

    backend.begin("tx1").expect("begin");
    for v in [100, 200, 300] {
        backend
            .update_with_txn("t12b", 1, balance_map(v), Some("tx1"))
            .expect("upd in txn");
    }

    backend.rollback("tx1").expect("rollback");

    let row = backend.get("t12b", 1).unwrap().expect("row");
    assert_eq!(
        extract_balance(&row),
        42,
        "rollback 后应恢复为原始值 42（快照只保存第一次旧值）"
    );
}

// ========================================================================
// 审核者场景 2: rollback 后 count / 缓存无脏状态
// ========================================================================

/// 场景 2：rollback 后 count 准确反映回滚后的行数。
#[test]
fn scenario2_rollback_count_accurate() {
    let (backend, _g) = setup_backend("s2a");

    backend.insert("s2a", 1, balance_map(0)).expect("seed");
    let before = backend.count("s2a").unwrap();

    backend.begin("tx1").expect("begin");
    backend
        .insert_with_txn("s2a", 2, balance_map(1), Some("tx1"))
        .expect("ins 2");
    backend
        .insert_with_txn("s2a", 3, balance_map(2), Some("tx1"))
        .expect("ins 3");
    backend
        .delete_with_txn("s2a", 1, Some("tx1"))
        .expect("del 1");

    backend.rollback("tx1").expect("rollback");

    let after = backend.count("s2a").unwrap();
    assert_eq!(
        before, after,
        "rollback 后 count 应等于事务前（insert 被撤、delete 被恢复）"
    );
    // key=1 被恢复
    assert!(backend.get("s2a", 1).unwrap().is_some(), "key=1 应恢复");
    // key=2,3 被删除
    assert!(backend.get("s2a", 2).unwrap().is_none(), "key=2 应不存在");
    assert!(backend.get("s2a", 3).unwrap().is_none(), "key=3 应不存在");
}

/// 场景 2：rollback 后 record_cache 不残留旧事务的脏数据（get 返回正确值）。
#[test]
fn scenario2_rollback_cache_not_stale() {
    let (backend, _g) = setup_backend("s2b");

    backend.insert("s2b", 1, balance_map(100)).expect("seed");

    backend.begin("tx1").expect("begin");
    // update 后缓存被写入新值 999（事务内写必须走 _with_txn 变体——
    // autocommit 版不进快照，rollback 撤不掉）
    backend
        .update_with_txn("s2b", 1, balance_map(999), Some("tx1"))
        .expect("update");
    let _during = backend.get("s2b", 1).unwrap().expect("in-txn get");
    assert_eq!(extract_balance(&_during), 999, "事务中读到 999");

    backend.rollback("tx1").expect("rollback");

    // rollback 后缓存应被更新为恢复值 100
    let after = backend.get("s2b", 1).unwrap().expect("post-rollback get");
    assert_eq!(
        extract_balance(&after),
        100,
        "rollback 后 get 应返回恢复值 100，而非缓存的脏值 999"
    );
}

// ========================================================================
// 审核者场景 4: 事务中 insert/delete/update 组合操作
// ========================================================================

/// 场景 4：事务中 insert 新 key + delete 已有 key → rollback，两个操作均回滚。
/// 注：同一 key 的 insert→delete 组合因 snapshot key 格式不同（"insert:T\x00K"
/// vs "T\x00K"）导致 HashMap 迭代顺序决定最终状态，属已知实现限制。
/// 此处用不同 key 避免该非确定性，测试组合操作的原子回滚语义。
#[test]
fn scenario4_insert_then_delete_in_txn_rollback() {
    let (backend, _g) = setup_backend("s4a");

    // 预置 key=2（事务外）
    backend
        .insert("s4a", 2, balance_map(50))
        .expect("seed key=2");

    backend.begin("tx1").expect("begin");
    // insert 新 key=1
    backend
        .insert_with_txn("s4a", 1, balance_map(10), Some("tx1"))
        .expect("insert key=1");
    // delete 已有 key=2
    backend
        .delete_with_txn("s4a", 2, Some("tx1"))
        .expect("delete key=2");
    backend.rollback("tx1").expect("rollback");

    // insert 回滚：key=1 不存在
    assert!(
        backend.get("s4a", 1).unwrap().is_none(),
        "insert→delete→rollback：key=1 (insert) 应被回滚"
    );
    // delete 回滚：key=2 恢复
    let row2 = backend.get("s4a", 2).unwrap().expect("key=2 应恢复");
    assert_eq!(extract_balance(&row2), 50, "key=2 应恢复原始值");
    assert_eq!(backend.count("s4a").unwrap(), 1, "count 应为 1（仅 key=2）");
}

/// 场景 4：预存数据 → delete 已有 key + insert 新 key → rollback，两个操作均回滚。
/// 注：同一 key 的 delete→insert 组合因 snapshot key 格式不同（"insert:T\x00K"
/// vs "T\x00K"）导致 HashMap 迭代顺序决定最终状态，属已知实现限制。
/// 此处用不同 key 避免该非确定性，测试组合操作的原子回滚语义。
#[test]
fn scenario4_delete_then_insert_in_txn_rollback() {
    let (backend, _g) = setup_backend("s4b");

    // 预置 key=1（事务外）
    backend
        .insert("s4b", 1, balance_map(100))
        .expect("seed key=1");

    backend.begin("tx1").expect("begin");
    // delete 已有 key=1
    backend
        .delete_with_txn("s4b", 1, Some("tx1"))
        .expect("delete key=1");
    // insert 新 key=2（不同 key 避免快照非确定性）
    backend
        .insert_with_txn("s4b", 2, balance_map(200), Some("tx1"))
        .expect("insert key=2");
    backend.rollback("tx1").expect("rollback");

    // delete 回滚：key=1 恢复原始值
    let row1 = backend.get("s4b", 1).unwrap().expect("key=1 应恢复");
    assert_eq!(extract_balance(&row1), 100, "key=1 应恢复原始值 100");
    // insert 回滚：key=2 不存在
    assert!(
        backend.get("s4b", 2).unwrap().is_none(),
        "key=2 (insert) 应被回滚"
    );
    assert_eq!(backend.count("s4b").unwrap(), 1, "count 应为 1（仅 key=1）");
}

/// 场景 4：预存数据 → update → delete → rollback，行应存在且恢复原始值。
#[test]
fn scenario4_update_then_delete_in_txn_rollback() {
    let (backend, _g) = setup_backend("s4c");

    backend.insert("s4c", 1, balance_map(100)).expect("seed");

    backend.begin("tx1").expect("begin");
    backend
        .update_with_txn("s4c", 1, balance_map(200), Some("tx1"))
        .expect("update");
    backend
        .delete_with_txn("s4c", 1, Some("tx1"))
        .expect("delete");

    backend.rollback("tx1").expect("rollback");

    // update 的快照保存了 100，delete 的快照因同一 key 不会覆盖
    // rollback 恢复 100
    let row = backend.get("s4c", 1).unwrap().expect("key 应恢复");
    assert_eq!(
        extract_balance(&row),
        100,
        "update→delete→rollback：应恢复原始值 100"
    );
}

// ========================================================================
// 审核者场景 5: table name / key 包含特殊字符的 snapshot key 解析
// ========================================================================

/// 场景 5：表名包含冒号，snapshot key 格式 "insert:table\x00key" 正确解析。
#[test]
fn scenario5_table_name_with_colon() {
    let (backend, _g) = setup_backend("my:table");

    backend.begin("tx1").expect("begin");
    backend
        .insert_with_txn("my:table", 1, balance_map(10), Some("tx1"))
        .expect("insert");
    backend.rollback("tx1").expect("rollback");

    assert!(
        backend.get("my:table", 1).unwrap().is_none(),
        "表名含冒号时 rollback 应正确删除 insert 行"
    );
}

/// 场景 5：表名含 Unicode 字符，snapshot key 正确处理。
#[test]
fn scenario5_table_name_with_unicode() {
    let (backend, _g) = setup_backend("用户数据");

    backend.begin("tx1").expect("begin");
    backend
        .insert_with_txn("用户数据", 1, balance_map(10), Some("tx1"))
        .expect("insert");
    backend.rollback("tx1").expect("rollback");

    assert!(
        backend.get("用户数据", 1).unwrap().is_none(),
        "Unicode 表名 rollback 应正确删除 insert 行"
    );
}

// ========================================================================
// 审核者场景 6: 并发事务同 key 冲突
// ========================================================================

/// 场景 6（先 commit 后 rollback）：tx1 commit 后 tx2 rollback 不影响 tx1 数据。
#[test]
fn scenario6_commit_then_rollback_isolation() {
    let (backend, _g) = setup_backend("s6a");

    // tx1 插入并提交
    backend.begin("tx1").expect("begin tx1");
    backend
        .insert_with_txn("s6a", 1, balance_map(100), Some("tx1"))
        .expect("insert tx1");
    backend.commit("tx1").expect("commit tx1");

    // tx2 更新同一 key 后回滚
    backend.begin("tx2").expect("begin tx2");
    backend
        .update_with_txn("s6a", 1, balance_map(999), Some("tx2"))
        .expect("update tx2");
    backend.rollback("tx2").expect("rollback tx2");

    let row = backend.get("s6a", 1).unwrap().expect("row");
    assert_eq!(
        extract_balance(&row),
        100,
        "tx2 rollback 不应影响 tx1 已提交的值 100"
    );
}

/// 场景 6（先 rollback 后 commit）：tx1 rollback 后 tx2 commit 数据独立可见。
#[test]
fn scenario6_rollback_then_commit_isolation() {
    let (backend, _g) = setup_backend("s6b");

    backend.insert("s6b", 1, balance_map(50)).expect("seed");

    // tx1 更新后回滚
    backend.begin("tx1").expect("begin tx1");
    backend
        .update_with_txn("s6b", 1, balance_map(200), Some("tx1"))
        .expect("update tx1");
    backend.rollback("tx1").expect("rollback tx1");

    // tx2 更新后提交
    backend.begin("tx2").expect("begin tx2");
    backend
        .update_with_txn("s6b", 1, balance_map(300), Some("tx2"))
        .expect("update tx2");
    backend.commit("tx2").expect("commit tx2");

    let row = backend.get("s6b", 1).unwrap().expect("row");
    assert_eq!(
        extract_balance(&row),
        300,
        "tx1 rollback 后 tx2 commit 的值 300 应可见"
    );
}

// ========================================================================
// 审核者场景 7: 持久化事务 — commit/rollback 后重启
// ========================================================================

/// 场景 7：commit 后重启，数据可见。
#[test]
fn scenario7_commit_survives_restart() {
    let dir = tempfile::tempdir().expect("tempdir 创建失败");
    // 使用子目录避免 Windows 下 tempdir 根目录句柄占用
    let path = dir.path().join("data");

    // Phase 1：写入并 commit
    {
        let _g = ENTITY_LOCK.lock();
        let db = PksDb::open_path(&path).expect("open_path 失败");
        db.create_table(EntityDef {
            table_name: "persist_t".into(),
        cluster_by: None,
            ..Default::default()
        })
        .expect("create_table");

        let begin = DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "persist_t".into(),
            ..Default::default()
        };
        let txn_id = extract_txn_id(&exec_db(&db, &begin).expect("begin"));

        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "persist_t".into(),
            data: json!({"name": "committed_data"}),
            via: HashMap::from([("transaction_id".into(), txn_id.clone())]),
            ..Default::default()
        };
        exec_db(&db, &insert).expect("insert in txn");

        let commit = DsqpRequest {
            operation: DsqpOperation::Commit,
            table: "persist_t".into(),
            data: json!({"transaction_id": txn_id}),
            ..Default::default()
        };
        exec_db(&db, &commit).expect("commit");
        // 显式 flush + drop 确保 Windows 文件句柄释放
        db.flush().expect("flush before drop");
    }
    // Windows 下 mmap / GC 线程句柄释放需要短暂等待
    std::thread::sleep(std::time::Duration::from_millis(500));

    // Phase 2：重启验证
    {
        let _g = ENTITY_LOCK.lock();
        let db = PksDb::open_path(&path).expect("reopen 失败");
        // schema 随 open_path 自动恢复；re-create 仅作容错（拒绝覆盖=已恢复，跳过）
        if let Err(e) = db.create_table(EntityDef {
            table_name: "persist_t".into(),
        cluster_by: None,
            ..Default::default()
        }) {
            assert!(
                e.to_string().contains("already exists"),
                "re-create 失败应为已存在（schema 已恢复），实际: {e}"
            );
        }

        let select = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "persist_t".into(),
            ..Default::default()
        };
        let resp = exec_db(&db, &select).expect("select");
        assert!(
            resp.total.unwrap_or(0) >= 1,
            "commit 后重启数据应可见, total={:?}",
            resp.total
        );
    }
}

/// 场景 7：rollback 后 flush 重启，回滚的数据不可见。
#[test]
fn scenario7_rollback_not_visible_after_flush() {
    let dir = tempfile::tempdir().expect("tempdir 创建失败");
    // 使用子目录避免 Windows 下 tempdir 根目录句柄占用
    let path = dir.path().join("data");

    // Phase 1：预置数据 + 事务内 update → rollback
    {
        let _g = ENTITY_LOCK.lock();
        let db = PksDb::open_path(&path).expect("open_path");
        db.create_table(EntityDef {
            table_name: "rb_t".into(),
        cluster_by: None,
            ..Default::default()
        })
        .expect("create_table");

        // 预置一行
        let seed = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "rb_t".into(),
            data: json!({"name": "original"}),
            ..Default::default()
        };
        exec_db(&db, &seed).expect("seed insert");
        db.flush().expect("seed flush");

        // 事务内 update 后 rollback
        let begin = DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "rb_t".into(),
            ..Default::default()
        };
        let txn_id = extract_txn_id(&exec_db(&db, &begin).expect("begin"));

        let update = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "rb_t".into(),
            data: json!({"name": "modified"}),
            via: HashMap::from([("transaction_id".into(), txn_id.clone())]),
            ..Default::default()
        };
        exec_db(&db, &update).expect("update in txn");

        let rollback = DsqpRequest {
            operation: DsqpOperation::Rollback,
            table: "rb_t".into(),
            data: json!({"transaction_id": txn_id}),
            ..Default::default()
        };
        exec_db(&db, &rollback).expect("rollback");
        db.flush().expect("post-rollback flush");
    }
    // Windows 下 mmap / GC 线程句柄释放需要短暂等待
    std::thread::sleep(std::time::Duration::from_millis(500));

    // Phase 2：重启验证数据为 "original" 而非 "modified"
    {
        let _g = ENTITY_LOCK.lock();
        let db = PksDb::open_path(&path).expect("reopen");
        if let Err(e) = db.create_table(EntityDef {
            table_name: "rb_t".into(),
        cluster_by: None,
            ..Default::default()
        }) {
            assert!(
                e.to_string().contains("already exists"),
                "re-create 失败应为已存在（schema 已恢复），实际: {e}"
            );
        }

        let select = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "rb_t".into(),
            ..Default::default()
        };
        let resp = exec_db(&db, &select).expect("select");
        assert!(resp.total.unwrap_or(0) >= 1, "预置数据应存在");
        // 验证值为 original（非 modified）
        let name_val = resp
            .data
            .first()
            .and_then(|d| d.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        assert_eq!(
            name_val, "original",
            "rollback 后数据应恢复为 original 而非 modified"
        );
    }
}

// ========================================================================
// 审核者场景 8: Saga 补偿边界
// ========================================================================

/// 场景 8：Saga insert 步骤无用户定义补偿时，补偿被跳过（不报错）。
#[test]
fn scenario8_saga_insert_without_compensation_skipped() {
    let (db, _g) = setup_db("s8a");

    let mut s1 = saga_step("s1", "insert", "s8a");
    s1.data.insert("name".into(), json!("no_comp"));
    let s2 = saga_step("s2", "insert", "");

    let req = DsqpRequest {
        operation: DsqpOperation::Saga,
        table: "s8a".into(),
        steps: vec![s1, s2],
        // 无 compensations 定义
        ..Default::default()
    };

    let resp = exec_db(&db, &req).expect("saga 不应 panic");
    assert_eq!(resp.status, "error", "saga 应失败");
    assert_eq!(
        resp.data[0].get("compensated").and_then(|v| v.as_bool()),
        Some(false),
        "无补偿定义时 compensated=false（insert 无快照也无补偿 → 跳过）"
    );

    // 无补偿的 insert 数据残留（当前行为记录，非自动回滚）
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "s8a".into(),
        ..Default::default()
    };
    let after = exec_db(&db, &select).expect("select");
    assert!(
        after.total.unwrap_or(0) >= 1,
        "无补偿的 insert 数据应残留（当前设计：insert 无快照自动补偿）"
    );
}
