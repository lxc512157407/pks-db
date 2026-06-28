//! executor/transaction.rs TTL 超时路径补充测试
//!
//! 覆盖 check_txn_ttl 中 elapsed > TXN_TTL_SECS 的拒绝分支（L180-189）。
//! 通过 #[doc(hidden)] pub txn_start_times() 注入旧时间戳，无需等待 30s。
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn make_executor() -> DsqpExecutor {
    let storage: Arc<dyn pks_db::storage::StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建后端失败"));
    DsqpExecutor::new(storage)
}

fn begin_req() -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Begin,
        ..Default::default()
    }
}

fn commit_req(txn_id: &str) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Commit,
        data: json!({"transaction_id": txn_id}),
        ..Default::default()
    }
}

fn rollback_req(txn_id: &str) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Rollback,
        data: json!({"transaction_id": txn_id}),
        ..Default::default()
    }
}

/// 从 begin 响应中提取 txn_id
fn extract_txn_id(resp: &pks_db::protocol::DsqpResponse) -> String {
    resp.data[0]["transaction_id"]
        .as_str()
        .expect("txn_id")
        .to_string()
}

// ============================================================
// TTL 超时 — commit 被拒绝
// ============================================================

/// begin 后将 txn_start_times 中的时间戳改为 31 秒前，
/// 随后 commit 应被 TTL 检查拒绝。
#[test]
fn commit_rejected_when_txn_exceeds_ttl() {
    let executor = make_executor();
    let resp = executor.execute_begin(&begin_req()).expect("begin");
    let txn_id = extract_txn_id(&resp);

    // 注入旧时间戳：模拟事务已超过 TTL（TXN_TTL_SECS = 30）
    {
        let mut times = executor.txn_start_times().write().unwrap();
        times.insert(txn_id.clone(), Instant::now() - Duration::from_secs(31));
    }

    let err = executor
        .execute_commit(&commit_req(&txn_id))
        .expect_err("超时事务 commit 应被拒绝");

    let msg = format!("{}", err);
    assert!(
        msg.contains("已超时") || msg.contains("TTL"),
        "错误应提及超时/TTL，实际：{}",
        msg
    );
}

// ============================================================
// TTL 超时 — rollback 被拒绝
// ============================================================

/// begin 后将 txn_start_times 中的时间戳改为 31 秒前，
/// 随后 rollback 应被 TTL 检查拒绝。
#[test]
fn rollback_rejected_when_txn_exceeds_ttl() {
    let executor = make_executor();
    let resp = executor.execute_begin(&begin_req()).expect("begin");
    let txn_id = extract_txn_id(&resp);

    {
        let mut times = executor.txn_start_times().write().unwrap();
        times.insert(txn_id.clone(), Instant::now() - Duration::from_secs(31));
    }

    let err = executor
        .execute_rollback(&rollback_req(&txn_id))
        .expect_err("超时事务 rollback 应被拒绝");

    let msg = format!("{}", err);
    assert!(
        msg.contains("已超时") || msg.contains("TTL"),
        "错误应提及超时/TTL，实际：{}",
        msg
    );
}

// ============================================================
// TTL 边界 — 刚好 30 秒（不超过）不应被拒绝
// ============================================================

/// begin 后将时间戳改为恰好 30 秒前（== TXN_TTL_SECS），
/// commit 应通过 TTL 检查（条件是 > TTL 而非 >=）。
#[test]
fn commit_allowed_at_exact_ttl_boundary() {
    let executor = make_executor();
    let resp = executor.execute_begin(&begin_req()).expect("begin");
    let txn_id = extract_txn_id(&resp);

    {
        let mut times = executor.txn_start_times().write().unwrap();
        // 30 秒前（== TTL），check_txn_ttl 条件是 > TTL，所以 30 不超过
        times.insert(txn_id.clone(), Instant::now() - Duration::from_secs(30));
    }

    // 应该通过 TTL 检查（可能因其他原因失败，但不应因 TTL 失败）
    let result = executor.execute_commit(&commit_req(&txn_id));
    if let Err(ref e) = result {
        let msg = format!("{}", e);
        assert!(
            !msg.contains("已超时"),
            "恰好 30s 不应触发 TTL 超时，实际：{}",
            msg
        );
    }
}

// ============================================================
// TTL 清理 — commit/rollback 后时间戳被移除
// ============================================================

/// commit 成功后，txn_start_times 中对应条目应被移除。
#[test]
fn commit_removes_start_time_entry() {
    let executor = make_executor();
    let resp = executor.execute_begin(&begin_req()).expect("begin");
    let txn_id = extract_txn_id(&resp);

    // commit 前：存在
    assert!(
        executor
            .txn_start_times()
            .read()
            .unwrap()
            .contains_key(&txn_id),
        "commit 前应有时间戳记录"
    );

    executor
        .execute_commit(&commit_req(&txn_id))
        .expect("commit");

    // commit 后：不存在
    assert!(
        !executor
            .txn_start_times()
            .read()
            .unwrap()
            .contains_key(&txn_id),
        "commit 后应移除时间戳记录"
    );
}

/// rollback 成功后，txn_start_times 中对应条目应被移除。
#[test]
fn rollback_removes_start_time_entry() {
    let executor = make_executor();
    let resp = executor.execute_begin(&begin_req()).expect("begin");
    let txn_id = extract_txn_id(&resp);

    assert!(
        executor
            .txn_start_times()
            .read()
            .unwrap()
            .contains_key(&txn_id),
        "rollback 前应有时间戳记录"
    );

    executor
        .execute_rollback(&rollback_req(&txn_id))
        .expect("rollback");

    assert!(
        !executor
            .txn_start_times()
            .read()
            .unwrap()
            .contains_key(&txn_id),
        "rollback 后应移除时间戳记录"
    );
}
