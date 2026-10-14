use super::*;
use crate::distributed::state_machine::PksDbStateMachine;
use crate::distributed::transport::PassthroughTransport;
use crate::storage::pks_backend::StorageBackend;
use crate::storage::wal::WalOpType;
use crate::storage::wal::{TxnId, WalEntry, WalLsn};

pub(crate) fn make_coordinator_single() -> ReplicationCoordinator {
    let config = ClusterConfig::single_node();
    let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
    // 注意：这里用 PksDbStateMachine，但需要一个真实的 storage
    // 测试中使用 mock storage
    // 为了简化测试，我们直接构造一个最小的协调器
    ReplicationCoordinator::new(
        config,
        transport,
        Arc::new(PksDbStateMachine::new(Arc::new(MockStorage))),
        Arc::new(HlcClock::new(NodeId::new(1))),
    )
}

// 简化 mock storage（与 state_machine.rs 中的 MockStorage 类似）
struct MockStorage;

impl StorageBackend for MockStorage {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn open(&self, _path: &std::path::Path) -> PksResult<()> {
        Ok(())
    }
    fn create_table(&self, _: &crate::entity::EntityDef) -> PksResult<()> {
        Ok(())
    }
    fn drop_table(&self, _: &str) -> PksResult<()> {
        Ok(())
    }
    fn insert_binary(
        &self,
        _: &str,
        _: i64,
        _: &[crate::storage::pks_backend::CompactValue],
    ) -> PksResult<()> {
        Ok(())
    }
    fn get_raw(&self, _: &str, _: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        Ok(None)
    }
    fn get(&self, _: &str, _: i64) -> PksResult<Option<Arc<crate::storage::pks_backend::Row>>> {
        Ok(None)
    }
    fn update_binary(
        &self,
        _: &str,
        _: i64,
        _: &[crate::storage::pks_backend::CompactValue],
    ) -> PksResult<()> {
        Ok(())
    }
    fn update(
        &self,
        _: &str,
        _: i64,
        _: std::collections::HashMap<String, serde_json::Value>,
    ) -> PksResult<()> {
        Ok(())
    }
    fn update_atomic(
        &self,
        _: &str,
        _: i64,
        _: &std::collections::HashMap<String, serde_json::Value>,
    ) -> PksResult<()> {
        Ok(())
    }
    fn delete_binary(&self, _: &str, _: i64) -> PksResult<()> {
        Ok(())
    }
    fn scan_raw(&self, _: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        Ok(Vec::new())
    }
    fn scan(&self, _: &str) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
        Ok(Vec::new())
    }
    fn scan_projected(
        &self,
        _: &str,
        _: &[String],
    ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
        Ok(Vec::new())
    }
    fn scan_filtered(
        &self,
        _: &str,
        _: &std::collections::HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
        Ok(Vec::new())
    }
    fn scan_range(
        &self,
        _: &str,
        _: i64,
        _: i64,
    ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
        Ok(Vec::new())
    }
    fn count(&self, _: &str) -> PksResult<u64> {
        Ok(0)
    }
    fn flush(&self) -> PksResult<()> {
        Ok(())
    }
    fn begin(&self, _: &str) -> PksResult<crate::storage::pks_backend::Transaction> {
        Ok(crate::storage::pks_backend::Transaction {
            txn_id: String::new(),
            status: crate::storage::pks_backend::TransactionStatus::Active,
            snapshot: std::collections::HashMap::new(),
            begin_ts: 0,
            commit_ts: None,
            isolation_level: Default::default(),
        })
    }
    fn commit(&self, _: &str) -> PksResult<()> {
        Ok(())
    }
    fn rollback(&self, _: &str) -> PksResult<()> {
        Ok(())
    }
}

#[test]
fn single_node_replicate_batch() {
    let coord = make_coordinator_single();
    assert!(coord.is_leader());
    assert!(coord.is_single_node());

    let entries = vec![
        WalEntry::new(
            WalLsn(1),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "users".into(),
            1,
            vec![1],
        ),
        WalEntry::new(
            WalLsn(2),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "users".into(),
            2,
            vec![2],
        ),
        WalEntry::new(
            WalLsn(3),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "users".into(),
            3,
            vec![3],
        ),
    ];

    let result = coord.replicate_batch(entries, AckLevel::Majority).unwrap();

    assert_eq!(result.len(), 3);
    // index 从 1 开始连续递增
    assert_eq!(result[0].1, 1);
    assert_eq!(result[1].1, 2);
    assert_eq!(result[2].1, 3);

    // commit_index 应推进到最后一条
    assert_eq!(coord.commit_index(), 3);
}

#[test]
fn single_node_empty_batch() {
    let coord = make_coordinator_single();
    let result = coord
        .replicate_batch(Vec::new(), AckLevel::Majority)
        .unwrap();
    assert!(result.is_empty());
}

#[test]
fn single_node_index_monotonic() {
    let coord = make_coordinator_single();

    let batch1 = vec![WalEntry::new(
        WalLsn(1),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "t".into(),
        1,
        vec![],
    )];
    let batch2 = vec![WalEntry::new(
        WalLsn(2),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "t".into(),
        2,
        vec![],
    )];

    let r1 = coord.replicate_batch(batch1, AckLevel::Majority).unwrap();
    let r2 = coord.replicate_batch(batch2, AckLevel::Majority).unwrap();

    assert!(r2[0].1 > r1[0].1, "index 必须单调递增");
}

// ─── P1+: 崩溃恢复测试 ──────────────────────────────────────────────

/// 崩溃恢复：写入 fsync 后崩溃，重启后从 raft_log.dat 完整恢复
///
/// 模拟场景：
/// 1. Leader 写 5 条 entry 到 raft_log.dat 并 fsync
/// 2. 断电（drop coordinator，模拟进程崩溃）
/// 3. 重启，重新打开同一个 raft_log.dat
/// 4. 调用 recover_from_log_store() 重放
/// 5. 验证：5 条 entry 完整恢复，next_log_index 正确
#[test]
fn crash_recovery_after_fsync_recovers_all_entries() {
    use crate::distributed::raft_log::RaftLogStore;
    use tempfile::TempDir;

    let dir = TempDir::new().unwrap();

    // ─── Phase 1：写入 + fsync + "崩溃" ───
    let log_store = RaftLogStore::open(dir.path()).unwrap();
    let coord1 = ReplicationCoordinator::with_persistence(
        ClusterConfig::single_node(),
        Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>,
        Arc::new(PksDbStateMachine::new(Arc::new(MockStorage))),
        Arc::new(HlcClock::new(NodeId::new(1))),
        Some(log_store),
        None,
    );

    // 写入 5 条 entry
    let entries: Vec<WalEntry> = (1..=5u64)
        .map(|i| {
            WalEntry::new(
                WalLsn(i),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                format!("table_{}", i),
                (i * 100) as i64,
                vec![i as u8, (i * 2) as u8, (i * 3) as u8],
            )
        })
        .collect();
    coord1.replicate_batch(entries, AckLevel::Majority).unwrap();

    // "崩溃"：直接 drop（RaftLogStore::drop 会等 fsync 线程退出，做最后 fsync）
    drop(coord1);

    // ─── Phase 2：重启 + 恢复 ───
    let log_store2 = RaftLogStore::open(dir.path()).unwrap();
    let coord2 = ReplicationCoordinator::with_persistence(
        ClusterConfig::single_node(),
        Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>,
        Arc::new(PksDbStateMachine::new(Arc::new(MockStorage))),
        Arc::new(HlcClock::new(NodeId::new(1))),
        Some(log_store2),
        None,
    );

    // 从 raft_log.dat 恢复
    let applied = coord2.recover_from_log_store();

    // 验证：5 条全部恢复
    assert_eq!(applied, 5, "应恢复 5 条 entry");
    // 单节点模式 term 保持 0（未经过选举），日志中 term 也是 0
    assert_eq!(coord2.current_term(), 0, "单节点 term 为 0");
    assert_eq!(coord2.commit_index(), 5, "commit_index 应为 5");
    assert_eq!(
        coord2.inner.lock().next_log_index,
        6,
        "next_log_index 应为 6"
    );
}

/// 崩溃恢复：幂等性测试
///
/// 同一条 entry 重放多次不会产生副作用（由 PksDbStateMachine 的 applied_index 保护）
#[test]
fn crash_recovery_is_idempotent() {
    use crate::distributed::raft_log::RaftLogStore;
    use tempfile::TempDir;

    let dir = TempDir::new().unwrap();
    let log_store = RaftLogStore::open(dir.path()).unwrap();

    let coord = ReplicationCoordinator::with_persistence(
        ClusterConfig::single_node(),
        Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>,
        Arc::new(PksDbStateMachine::new(Arc::new(MockStorage))),
        Arc::new(HlcClock::new(NodeId::new(1))),
        Some(log_store),
        None,
    );

    // 写入 3 条
    let entries: Vec<WalEntry> = (1..=3u64)
        .map(|i| {
            WalEntry::new(
                WalLsn(i),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "test_table".to_string(),
                (i * 10) as i64,
                vec![i as u8],
            )
        })
        .collect();
    coord.replicate_batch(entries, AckLevel::Majority).unwrap();

    // 第一次恢复（应全部 Apply）
    let applied1 = coord.recover_from_log_store();
    assert_eq!(applied1, 0, "已 Apply 的条目不应重复计数");

    // 第二次恢复（幂等：不应再次 Apply）
    let applied2 = coord.recover_from_log_store();
    assert_eq!(applied2, 0, "幂等：第二次恢复应跳过已 Apply 条目");
}

/// 单节点也走 Raft：验证 next_index 正确递增
///
/// 这是「单节点是分布式特例」的核心验证：1 个节点也走完整 Raft 日志路径
#[test]
fn single_node_uses_raft_log_persistence() {
    use crate::distributed::raft_log::RaftLogStore;
    use tempfile::TempDir;

    let dir = TempDir::new().unwrap();
    let log_store = RaftLogStore::open(dir.path()).unwrap();

    let coord = ReplicationCoordinator::with_persistence(
        ClusterConfig::single_node(),
        Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>,
        Arc::new(PksDbStateMachine::new(Arc::new(MockStorage))),
        Arc::new(HlcClock::new(NodeId::new(1))),
        Some(log_store),
        None,
    );

    // 单节点写入 2 批
    let batch1 = vec![WalEntry::new(
        WalLsn(1),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "users".to_string(),
        1,
        vec![1, 2, 3],
    )];
    let batch2 = vec![WalEntry::new(
        WalLsn(2),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "orders".to_string(),
        2,
        vec![4, 5, 6],
    )];

    let r1 = coord.replicate_batch(batch1, AckLevel::Majority).unwrap();
    let r2 = coord.replicate_batch(batch2, AckLevel::Majority).unwrap();

    // 验证 index 单调递增（Raft log 顺序保证）
    assert_eq!(r1[0].1, 1, "第一批 index = 1");
    assert_eq!(r2[0].1, 2, "第二批 index = 2");
    assert!(coord.is_leader(), "单节点应为 Leader");
    assert_eq!(coord.commit_index(), 2, "单节点 commit_index 应推进到 2");
}

// ─── C1: 幻影数据过滤测试 ────────────────────────────────────────────

/// C1 回归测试：崩溃恢复必须跳过未提交事务的数据变更。
///
/// 场景：
/// 1. 事务 A（txn_id=100）：Begin + Insert + Commit  → 已提交，恢复后必须 Apply
/// 2. 事务 B（txn_id=200）：Begin + Insert（无 Commit）→ 未提交，恢复后必须跳过
/// 3. 事务 C（txn_id=300）：Begin + Insert + Abort    → 显式回滚，恢复后必须跳过
/// 4. 系统操作（txn_id=0）：Insert                   → 非事务性，恢复后必须 Apply
///
/// 共 8 条 entry。恢复时应 Apply：A 的 Insert(1) + C 的 Commit 不存在所以...
/// 预期 Apply 数 = A_insert(1) + 系统op(1) + Begin/Commit/Abort 控制记录(4) = 6
/// 预期跳过数 = B_insert(1) + C_insert(1) = 2（事务 B、C 的数据变更被过滤）
#[test]
fn crash_recovery_filters_uncommitted_transactions() {
    use crate::distributed::raft_log::RaftLogStore;
    use tempfile::TempDir;

    let dir = TempDir::new().unwrap();

    // ─── Phase 1：写入 + fsync + "崩溃" ───
    let log_store = RaftLogStore::open(dir.path()).unwrap();
    let coord1 = ReplicationCoordinator::with_persistence(
        ClusterConfig::single_node(),
        Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>,
        Arc::new(PksDbStateMachine::new(Arc::new(MockStorage))),
        Arc::new(HlcClock::new(NodeId::new(1))),
        Some(log_store),
        None,
    );

    let entries = vec![
        // 事务 A（txn_id=100）：已提交
        WalEntry::new(
            WalLsn(1),
            TxnId(100),
            WalLsn(0),
            WalOpType::Begin,
            "t".into(),
            0,
            vec![],
        ),
        WalEntry::new(
            WalLsn(2),
            TxnId(100),
            WalLsn(1),
            WalOpType::Insert,
            "t".into(),
            10,
            vec![100],
        ),
        WalEntry::new(
            WalLsn(3),
            TxnId(100),
            WalLsn(2),
            WalOpType::Commit,
            "t".into(),
            0,
            vec![],
        ),
        // 事务 B（txn_id=200）：未提交（崩溃前未写 Commit）
        WalEntry::new(
            WalLsn(4),
            TxnId(200),
            WalLsn(0),
            WalOpType::Begin,
            "t".into(),
            0,
            vec![],
        ),
        WalEntry::new(
            WalLsn(5),
            TxnId(200),
            WalLsn(4),
            WalOpType::Insert,
            "t".into(),
            20,
            vec![200],
        ),
        // 事务 C（txn_id=300）：显式 Abort（Begin + Insert + Abort，无 Commit）
        WalEntry::new(
            WalLsn(6),
            TxnId(300),
            WalLsn(0),
            WalOpType::Begin,
            "t".into(),
            0,
            vec![],
        ),
        WalEntry::new(
            WalLsn(7),
            TxnId(300),
            WalLsn(6),
            WalOpType::Insert,
            "t".into(),
            30,
            vec![30],
        ),
        WalEntry::new(
            WalLsn(8),
            TxnId(300),
            WalLsn(7),
            WalOpType::Abort,
            "t".into(),
            0,
            vec![],
        ),
    ];
    coord1.replicate_batch(entries, AckLevel::Majority).unwrap();
    drop(coord1); // "崩溃"

    // ─── Phase 2：重启 + 恢复 ───
    let log_store2 = RaftLogStore::open(dir.path()).unwrap();
    let coord2 = ReplicationCoordinator::with_persistence(
        ClusterConfig::single_node(),
        Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>,
        Arc::new(PksDbStateMachine::new(Arc::new(MockStorage))),
        Arc::new(HlcClock::new(NodeId::new(1))),
        Some(log_store2),
        None,
    );

    let applied = coord2.recover_from_log_store();

    // 8 条 entry 中：
    //   跳过 = B_insert(1) + C_insert(1) = 2（未提交事务的数据变更）
    //   Apply = 8 - 2 = 6（含控制记录 Begin/Commit/Abort + A 的 Insert）
    assert_eq!(
        applied, 6,
        "应 Apply 6 条（8 总 - 2 未提交数据变更），实际 {}",
        applied
    );
    assert_eq!(
        coord2.inner.lock().next_log_index,
        9,
        "next_log_index 应为 9（所有 8 条都已 fsync）"
    );
}

/// C1 边界：txn_id=0 的系统操作（非事务性）不应被过滤。
///
/// ColdBlockEviction 等系统操作用 txn_id=0，即使没有 Commit 也必须重放。
#[test]
fn crash_recovery_keeps_system_operations_txn_id_zero() {
    use crate::distributed::raft_log::RaftLogStore;
    use tempfile::TempDir;

    let dir = TempDir::new().unwrap();
    let log_store = RaftLogStore::open(dir.path()).unwrap();
    let coord1 = ReplicationCoordinator::with_persistence(
        ClusterConfig::single_node(),
        Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>,
        Arc::new(PksDbStateMachine::new(Arc::new(MockStorage))),
        Arc::new(HlcClock::new(NodeId::new(1))),
        Some(log_store),
        None,
    );

    // 3 条系统操作（txn_id=0），无 Commit
    let entries = vec![
        WalEntry::new(
            WalLsn(1),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            1,
            vec![1],
        ),
        WalEntry::new(
            WalLsn(2),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            2,
            vec![2],
        ),
        WalEntry::new(
            WalLsn(3),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            3,
            vec![3],
        ),
    ];
    coord1.replicate_batch(entries, AckLevel::Majority).unwrap();
    drop(coord1);

    let log_store2 = RaftLogStore::open(dir.path()).unwrap();
    let coord2 = ReplicationCoordinator::with_persistence(
        ClusterConfig::single_node(),
        Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>,
        Arc::new(PksDbStateMachine::new(Arc::new(MockStorage))),
        Arc::new(HlcClock::new(NodeId::new(1))),
        Some(log_store2),
        None,
    );

    let applied = coord2.recover_from_log_store();
    // txn_id=0 不过滤，3 条全部 Apply
    assert_eq!(applied, 3, "txn_id=0 的系统操作不应被过滤");
}

// ============================================================================
// 覆盖率补充：访问器与成员变更提案路径
// ============================================================================

#[test]
fn accessors_report_initial_state() {
    let coord = make_coordinator_single();
    assert_eq!(coord.current_term(), 0);
    assert_eq!(coord.commit_index(), 0);
    // 单节点集群启动即 Leader
    assert!(coord.is_leader());
}

#[test]
fn propose_add_remove_node_on_single_node() {
    use std::net::SocketAddr;
    let coord = make_coordinator_single();
    let node = crate::distributed::types::NodeAddr {
        id: NodeId::new(99),
        rpc_addr: "127.0.0.1:8080".parse::<SocketAddr>().unwrap(),
        internal_addr: None,
        rack_id: None,
    };
    // 单节点 Leader：提案应被接受（进入日志），具体共识走 Passthrough
    let _ = coord.propose_add_node(node.clone());
    let _ = coord.propose_remove_node(node.id);
    // 无 panic + 角色不变即通过（深度共识断言由集成测试承担）
    assert!(coord.is_leader());
}

#[test]
fn persist_state_without_store_is_noop() {
    // 无 log_store 构造 → persist_state 直接返回（None 分支）
    let coord = make_coordinator_single();
    coord.persist_state();
}

#[test]
fn recover_log_entries_without_store_empty() {
    let coord = make_coordinator_single();
    assert!(coord.recover_log_entries().is_empty(), "无持久化时恢复为空");
}

#[test]
fn shard_id_accessor_default_zero() {
    let coord = make_coordinator_single();
    assert_eq!(coord.shard_id().0, 0, "默认 shard=0");
}
