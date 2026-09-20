//! W7: 简化 MVCC（方案 C）— Snapshot Isolation 集成测试
//!
//! 测试覆盖：
//! 1. TimestampOracle: monotonic ts / active tracking / min_active
//! 2. Transaction: begin_ts / commit_ts 字段
//! 3. 事务生命周期: begin → commit → 时间戳验证
//! 4. 并发事务隔离: begin_ts 单调递增
//! 5. rollback 清理活跃事务
//! 6. 事务写入提交可见性 + 回滚恢复

use pks_db::entity::EntityDef;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;
use pks_db::storage::pks_backend::{TimestampOracle, Transaction, TransactionStatus};
use serde_json::json;
use std::collections::HashMap;

// ── TimestampOracle 单元测试 ───────────────────────────────────

#[test]
fn oracle_begin_returns_monotonic_timestamps() {
    let oracle = TimestampOracle::new();
    let t1 = oracle.begin();
    let t2 = oracle.begin();
    let t3 = oracle.begin();
    assert!(t2 > t1, "时间戳必须单调递增");
    assert!(t3 > t2);
}

#[test]
fn oracle_commit_removes_from_active_set() {
    let oracle = TimestampOracle::new();
    let ts = oracle.begin();
    assert!(oracle.is_active(ts));
    assert_eq!(oracle.active_count(), 1);

    let commit_ts = oracle.commit(ts);
    assert!(!oracle.is_active(ts));
    assert_eq!(oracle.active_count(), 0);
    assert!(commit_ts > ts, "commit_ts > begin_ts");
}

#[test]
fn oracle_rollback_removes_from_active_set() {
    let oracle = TimestampOracle::new();
    let ts = oracle.begin();
    assert_eq!(oracle.active_count(), 1);

    oracle.rollback(ts);
    assert!(!oracle.is_active(ts));
    assert_eq!(oracle.active_count(), 0);
}

#[test]
fn oracle_min_active_ts_tracks_oldest() {
    let oracle = TimestampOracle::new();
    let t1 = oracle.begin();
    let t2 = oracle.begin();
    let _t3 = oracle.begin();

    assert_eq!(
        oracle.min_active_ts(),
        t1,
        "min_active_ts 应为最早 begin 的 t1"
    );
    assert_eq!(oracle.active_count(), 3);

    oracle.commit(t1);
    assert_eq!(oracle.min_active_ts(), t2, "t1 提交后 min 应为 t2");
    assert_eq!(oracle.active_count(), 2);
}

#[test]
fn oracle_no_active_returns_max() {
    let oracle = TimestampOracle::new();
    assert_eq!(oracle.min_active_ts(), u64::MAX);
    assert_eq!(oracle.active_count(), 0);
}

// ── Transaction 结构体测试 ─────────────────────────────────────

#[test]
fn transaction_has_begin_and_commit_ts_fields() {
    let oracle = TimestampOracle::new();
    let begin_ts = oracle.begin();

    let txn = Transaction {
        txn_id: "test_txn".into(),
        status: TransactionStatus::Active,
        snapshot: HashMap::new(),
        begin_ts,
        commit_ts: None,
    };

    assert_eq!(txn.begin_ts, begin_ts);
    assert!(txn.commit_ts.is_none());
    assert_eq!(txn.status, TransactionStatus::Active);
}

#[test]
fn transaction_commit_sets_commit_ts() {
    let oracle = TimestampOracle::new();
    let begin_ts = oracle.begin();
    let commit_ts = oracle.commit(begin_ts);

    let txn = Transaction {
        txn_id: "test_txn".into(),
        status: TransactionStatus::Committed,
        snapshot: HashMap::new(),
        begin_ts,
        commit_ts: Some(commit_ts),
    };

    assert!(txn.commit_ts.is_some());
    assert!(txn.commit_ts.unwrap() > begin_ts);
}

// ── BitcaskBackend 事务 SI 测试 ────────────────────────────────

fn make_table(table: &str) -> BitcaskBackend {
    let backend = BitcaskBackend::open_memory().expect("创建内存后端失败");
    backend
        .create_table(&EntityDef {
            table_name: table.into(),
        cluster_by: None,
            ..Default::default()
        })
        .expect("创建表应成功");
    backend
}

#[test]
fn bitcask_begin_assigns_begin_ts() {
    let backend = make_table("test");

    let txn = backend.begin("txn_1").expect("开启事务应成功");

    // W7: begin_ts 应为非零值
    assert!(txn.begin_ts > 0, "begin_ts 必须非零");
    assert!(txn.commit_ts.is_none(), "新事务 commit_ts 应为 None");
    assert_eq!(txn.status, TransactionStatus::Active);
}

#[test]
fn bitcask_concurrent_txns_different_begin_ts() {
    let backend = make_table("concurrent");

    let t1 = backend.begin("t1").expect("T1 begin 应成功");
    let t2 = backend.begin("t2").expect("T2 begin 应成功");

    // 两个事务应有不同的 begin_ts（单调递增）
    assert_ne!(t1.begin_ts, t2.begin_ts, "并发事务 begin_ts 必须不同");
    assert!(t2.begin_ts > t1.begin_ts);

    // 提交 T1
    backend.commit("t1").expect("T1 commit 应成功");

    // 回滚 T2
    backend.rollback("t2").expect("T2 rollback 应成功");

    // 重新开启 T3，begin_ts 应继续递增
    let t3 = backend.begin("t3").expect("T3 begin 应成功");
    assert!(
        t3.begin_ts > t2.begin_ts,
        "新事务 begin_ts 必须大于之前的最大值"
    );
}

#[test]
fn bitcask_transactional_write_commit_visibility() {
    let backend = make_table("vis_test");

    // 开启事务并写入数据
    let _txn = backend.begin("write_txn").expect("begin 应成功");
    let data: HashMap<String, serde_json::Value> = vec![("name".to_string(), json!("alice"))]
        .into_iter()
        .collect();
    backend
        .insert_with_txn("vis_test", 1, data, Some("write_txn"))
        .expect("事务写入应成功");

    // 提交
    backend.commit("write_txn").expect("commit 应成功");

    // 提交后：数据应持久化可见
    let row = backend
        .get("vis_test", 1)
        .expect("读取应成功")
        .expect("行应存在");
    assert_eq!(row.get("name").and_then(|v| v.as_str()), Some("alice"));
}

#[test]
fn bitcask_transactional_rollback_restores_state() {
    let backend = make_table("rb_test");

    // 先写入初始数据（非事务模式）
    let initial: HashMap<String, serde_json::Value> = vec![("name".to_string(), json!("original"))]
        .into_iter()
        .collect();
    backend
        .insert("rb_test", 1, initial)
        .expect("初始写入应成功");

    // 开启事务，修改数据
    let _txn = backend.begin("modify_txn").expect("begin 应成功");

    let updated: HashMap<String, serde_json::Value> = vec![("name".to_string(), json!("modified"))]
        .into_iter()
        .collect();
    backend
        .update_with_txn("rb_test", 1, updated, Some("modify_txn"))
        .expect("事务更新应成功");

    // 回滚
    backend.rollback("modify_txn").expect("rollback 应成功");

    // 验证数据恢复为原始值
    let row = backend
        .get("rb_test", 1)
        .expect("读取应成功")
        .expect("行应存在");
    assert_eq!(
        row.get("name").and_then(|v| v.as_str()),
        Some("original"),
        "rollback 后应恢复原始值"
    );

    // 回滚后事务已结束（再次回滚应报错）
    let result = backend.rollback("modify_txn");
    assert!(result.is_err(), "已回滚的事务不能再次回滚");
}

#[test]
fn bitcask_duplicate_txn_id_rejected() {
    let backend = make_table("dup_test");

    backend.begin("dup_txn").expect("首次 begin 应成功");
    let result = backend.begin("dup_txn");
    assert!(result.is_err(), "重复 txn_id 应被拒绝");
}

#[test]
fn bitcask_commit_nonexistent_txn_errors() {
    let backend = make_table("err_test");

    let result = backend.commit("nonexistent");
    assert!(result.is_err(), "提交不存在的事务应报错");
}

#[test]
fn bitcask_rollback_nonexistent_txn_errors() {
    let backend = make_table("err_test2");

    let result = backend.rollback("nonexistent");
    assert!(result.is_err(), "回滚不存在的事务应报错");
}
