//! plan41 §11.19：⑥节点 apply / 快照安装 failpoint 注入点验证测试。
//!
//! 验证契约（nemesis 标定前置——注入点必须在真实路径上，100% 注入必见故障）：
//! - `follower_apply_entries`：Follower apply 整批拒绝 → AppendEntries 失败响应
//! - `install_snapshot_send`：Leader 快照发送腿 → TransportError
//! - `install_snapshot_restore`：Follower 快照安装腿 → 显式失败响应（不静默成功）
//!
//! 串行要求：fail::cfg 是进程级全局注册表，必须 --test-threads=1 跑本文件。
#![cfg(all(test, feature = "failpoints"))]

use super::*;
use crate::distributed::state_machine::PksDbStateMachine;
use crate::distributed::transport::AppendEntriesRequest;
use crate::distributed::transport::InstallSnapshotRequest;
use crate::distributed::transport::{PassthroughTransport, ReplicationTransport};
use crate::storage::pks_backend::StorageBackend;
use crate::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};
use std::sync::Arc;

/// 与 tests.rs 同款 MockStorage（复刻而非 pub 化——tests.rs 的 MockStorage 是其私有项）
struct FailpointMockStorage;

impl StorageBackend for FailpointMockStorage {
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
    fn delete(&self, _: &str, _: i64) -> PksResult<()> {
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
            isolation_level: crate::storage::pks_backend::IsolationLevel::default(),
        })
    }
    fn commit(&self, _: &str) -> PksResult<()> {
        Ok(())
    }
    fn rollback(&self, _: &str) -> PksResult<()> {
        Ok(())
    }
}

fn make_coordinator() -> ReplicationCoordinator {
    let config = ClusterConfig::single_node();
    let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
    ReplicationCoordinator::new(
        config,
        transport,
        Arc::new(PksDbStateMachine::new(Arc::new(FailpointMockStorage))),
        Arc::new(HlcClock::new(NodeId::new(1))),
    )
}

fn make_entry(index: u64, term: u64) -> RaftLogEntry {
    RaftLogEntry {
        term,
        index,
        shard_id: 0,
        wal_entry: WalEntry::new(
            WalLsn(index),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            index as i64,
            Vec::new(),
        ),
        membership: None,
    }
}

/// 注入点 1：follower_apply_entries——100% 注入下 Apply 必拒绝
#[test]
fn failpoint_follower_apply_rejects() {
    // FIX 2026-10-22（chronic-red 立案修复）：P0-D1（bc1acc81c，09-29）把 apply 从
    // "收到即 apply"（apply_entries_on_follower）延迟到 "commit 推进后补 apply"
    // （apply_committed_on_follower，仅 commit_advanced 时调用）。本测试的请求
    // leader_commit=0 永不推进 commit → failpoint 注入点根本不执行 → 注入后仍
    // success=true，自 10-01 起连红（夜巡 26/27 常态）。测试意图（failpoint 注入
    // apply 必拒绝）在 P0-D1 语义下依然合法，修场景：baseline 推进 commit 到 1
    // （entry#1 真正 apply），注入阶段再发 entry#2 + leader_commit=2 制造第二次
    // commit 推进 → apply_pending_upto 处理 index2（> last_applied=1）→ failpoint
    // 触发 → apply 失败拒绝本消息。
    let coord = make_coordinator();
    let baseline_req = AppendEntriesRequest {
        shard_id: 0,
        term: 1,
        leader_id: NodeId::new(2),
        prev_log_index: 0,
        prev_log_term: 0,
        entries: vec![make_entry(1, 1)],
        leader_commit: 1,
        leader_hlc_ts: 0,
    };

    // 基线：无注入时 entry#1 落日志且 commit 推进到 1，apply 成功（success=true）
    let baseline = coord.handle_append_entries(baseline_req);
    assert!(baseline.success, "baseline without injection must succeed");

    // 注入：apply 整批拒绝——entry#2 + leader_commit=2 推进 commit 触发 apply
    let injected_req = AppendEntriesRequest {
        shard_id: 0,
        term: 1,
        leader_id: NodeId::new(2),
        prev_log_index: 1,
        prev_log_term: 1,
        entries: vec![make_entry(2, 1)],
        leader_commit: 2,
        leader_hlc_ts: 0,
    };
    fail::cfg("follower_apply_entries", "return").unwrap();
    let resp = coord.handle_append_entries(injected_req);
    fail::cfg("follower_apply_entries", "off").unwrap();

    assert!(!resp.success, "injected apply must be rejected");
}

/// 注入点 2：install_snapshot_send——Leader 发送腿注入必 TransportError
#[test]
fn failpoint_snapshot_send_fails() {
    let coord = make_coordinator();
    let req = InstallSnapshotRequest {
        shard_id: 0,
        term: 1,
        leader_id: NodeId::new(1),
        last_included_index: 10,
        last_included_term: 1,
        data: Vec::new(),
        done: true,
    };

    fail::cfg("install_snapshot_send", "return").unwrap();
    let result = coord.install_snapshot_to_peer(NodeId::new(2), req);
    fail::cfg("install_snapshot_send", "off").unwrap();
    assert!(result.is_err(), "injected snapshot send must fail");
}

/// 注入点 3：install_snapshot_restore——Follower 安装腿注入必显式失败响应
/// （CR-2026-09-06-#4 契约：失败不得静默成功——Leader 会据此重试）
#[test]
fn failpoint_snapshot_restore_explicit_failure() {
    let coord = make_coordinator();
    let req = InstallSnapshotRequest {
        shard_id: 0,
        term: 1,
        leader_id: NodeId::new(2),
        last_included_index: 5,
        last_included_term: 1,
        data: Vec::new(),
        done: true,
    };

    // PassthroughTransport 的 install_snapshot 走本节点 handle——注入 restore 腿
    fail::cfg("install_snapshot_restore", "return").unwrap();
    let resp = coord.handle_install_snapshot(req);
    fail::cfg("install_snapshot_restore", "off").unwrap();

    assert!(
        !resp.install_ok,
        "injected restore must be explicit failure (install_ok=false)"
    );
}

/// 解注入后恢复：注入点关闭 → 行为回归基线（防"注入后卡死"形态）
#[test]
fn failpoint_cleanup_restores_baseline() {
    let coord = make_coordinator();
    let req = AppendEntriesRequest {
        shard_id: 0,
        term: 1,
        leader_id: NodeId::new(2),
        prev_log_index: 0,
        prev_log_term: 0,
        entries: vec![make_entry(1, 1)],
        leader_commit: 0,
        leader_hlc_ts: 0,
    };

    fail::cfg("follower_apply_entries", "return").unwrap();
    let _ = coord.handle_append_entries(req.clone());
    fail::cfg("follower_apply_entries", "off").unwrap();

    let resp = coord.handle_append_entries(req);
    assert!(resp.success, "after off, behavior must return to baseline");
}

// ============================================================================
// plan41 §11.27：Raft follower 语义杀手组（grad3 missed 45 突变的补杀）
//
// grad3 实测（mutants_grad3_pks-distributed_20260915_084919）：
// 91 mutants → 45 missed / 33 caught / 13 unviable（score 42.3%）。
// 存活全部聚类于：term 门 / check_prev_log_match（Log Matching）/
// handle_install_snapshot 新鲜度守卫 / recover_from_wal。本组逐面补杀。
// ============================================================================

/// term 门（follower.rs:26 存活族）：过期 term 的 AppendEntries 必拒且不推进任期
#[test]
fn append_entries_rejects_stale_term() {
    let coord = make_coordinator();
    // 先让 Follower 见过 term=5
    let warm = AppendEntriesRequest {
        shard_id: 0,
        term: 5,
        leader_id: NodeId::new(2),
        prev_log_index: 0,
        prev_log_term: 0,
        entries: vec![],
        leader_commit: 0,
        leader_hlc_ts: 0,
    };
    assert!(coord.handle_append_entries(warm).success);

    // 过期 term=3 的请求必须被拒绝
    let stale = AppendEntriesRequest {
        shard_id: 0,
        term: 3,
        leader_id: NodeId::new(3),
        prev_log_index: 0,
        prev_log_term: 0,
        entries: vec![make_entry(1, 3)],
        leader_commit: 0,
        leader_hlc_ts: 0,
    };
    let resp = coord.handle_append_entries(stale);
    assert!(!resp.success, "stale term must be rejected");
    assert_eq!(resp.term, 5, "response must carry current (higher) term");
}

/// hole 拒绝（follower.rs:90 存活族）：first.index 跳过 prev+1 制造空洞必拒
#[test]
fn append_entries_rejects_log_hole() {
    let coord = make_coordinator();
    // prev_log_index=0 但 first.index=5（应为 1）→ 空洞
    let hole = AppendEntriesRequest {
        shard_id: 0,
        term: 1,
        leader_id: NodeId::new(2),
        prev_log_index: 0,
        prev_log_term: 0,
        entries: vec![make_entry(5, 1)],
        leader_commit: 0,
        leader_hlc_ts: 0,
    };
    let resp = coord.handle_append_entries(hole);
    assert!(!resp.success, "log hole (first.index != prev+1) must be rejected");
}

/// commit 推进（follower.rs:167 存活族）：leader_commit 只前进不回退，且被 match_index 封顶
#[test]
fn append_entries_commit_advances_bounded() {
    let coord = make_coordinator();
    // 复制 2 条 + leader_commit=10（> match_index=2）→ commit 被 min(10, 2)=2 封顶
    let req = AppendEntriesRequest {
        shard_id: 0,
        term: 1,
        leader_id: NodeId::new(2),
        prev_log_index: 0,
        prev_log_term: 0,
        entries: vec![make_entry(1, 1), make_entry(2, 1)],
        leader_commit: 10,
        leader_hlc_ts: 0,
    };
    let resp = coord.handle_append_entries(req);
    assert!(resp.success);
    assert_eq!(resp.match_index, 2, "match_index must reflect applied entries");

    // 后续 leader_commit=0 不得回退已推进的 commit（视觉上无从读取，用
    // 下一条请求的成功与 match_index 不回退间接锁死）
    let req2 = AppendEntriesRequest {
        shard_id: 0,
        term: 1,
        leader_id: NodeId::new(2),
        prev_log_index: 2,
        prev_log_term: 1,
        entries: vec![make_entry(3, 1)],
        leader_commit: 0,
        leader_hlc_ts: 0,
    };
    let resp2 = coord.handle_append_entries(req2);
    assert!(resp2.success);
    assert_eq!(resp2.match_index, 3, "match_index must keep advancing");
}

/// check_prev_log_match 纯函数边界（follower.rs:282/286/300 存活族）——
/// Log Matching Property 的判定矩阵
#[test]
fn prev_log_match_decision_matrix() {
    // check_prev_log_match 是私有纯函数，同 crate 测试直接调用
    let no_store: Option<parking_lot::Mutex<crate::distributed::raft_log::RaftLogStore>> = None;
    let _ = &no_store;

    // 规则 1：prev_log_index == 0 恒匹配（Leader 从头重传）
    assert!(ReplicationCoordinator::check_prev_log_match(0, 0, 3, 1, &no_store));
    // 规则 2：prev <= commit → 已 commit 日志 term 隐含匹配（term 值无关）
    assert!(ReplicationCoordinator::check_prev_log_match(2, 99, 3, 5, &no_store));
    // 规则 3（内存模式）：prev < next_log_index 匹配；>= next 拒绝（空洞）
    assert!(ReplicationCoordinator::check_prev_log_match(3, 1, 0, 5, &no_store));
    assert!(!ReplicationCoordinator::check_prev_log_match(5, 1, 0, 5, &no_store));
    assert!(!ReplicationCoordinator::check_prev_log_match(9, 1, 0, 5, &no_store));
}

// ============================================================================
// plan41 §11.28：快照/恢复面杀手组（grad3 残余 38 存活中的快照面 24 补杀）
// ============================================================================

/// InstallSnapshot 语义矩阵（snapshot.rs:16/25/34 存活族）：
/// ①term 过期拒 ②旧快照（last_included < commit）拒 ③新鲜快照接受并推进 commit
#[test]
fn install_snapshot_semantics_matrix() {
    let coord = make_coordinator();

    // ①term 过期：Follower 当前 term=0，先见 term=5 的快照建立基线
    let fresh5 = InstallSnapshotRequest {
        shard_id: 0,
        term: 5,
        leader_id: NodeId::new(2),
        last_included_index: 3,
        last_included_term: 5,
        data: Vec::new(),
        done: true,
    };
    let resp = coord.handle_install_snapshot(fresh5);
    assert!(resp.install_ok, "fresh snapshot must install");
    assert_eq!(coord.current_term(), 5, "term must advance");
    assert_eq!(coord.commit_index(), 3, "commit must advance to last_included");

    // term=3 的过期快照必须拒（install_ok=false 且不回退 commit）
    let stale_term = InstallSnapshotRequest {
        shard_id: 0,
        term: 3,
        leader_id: NodeId::new(3),
        last_included_index: 9,
        last_included_term: 3,
        data: Vec::new(),
        done: true,
    };
    let resp = coord.handle_install_snapshot(stale_term);
    assert!(!resp.install_ok, "stale-term snapshot must be rejected");
    assert_eq!(coord.commit_index(), 3, "rejected snapshot must not touch commit");

    // ②旧快照（last_included=2 < commit=3）必须拒（CR-#4 新鲜度守卫）
    let stale_snap = InstallSnapshotRequest {
        shard_id: 0,
        term: 6,
        leader_id: NodeId::new(3),
        last_included_index: 2,
        last_included_term: 6,
        data: Vec::new(),
        done: true,
    };
    let resp = coord.handle_install_snapshot(stale_snap);
    assert!(!resp.install_ok, "stale snapshot (older than commit) must be rejected");
    assert_eq!(coord.commit_index(), 3, "stale snapshot must not roll back commit");

    // ③新鲜快照（term 更高 + index 更大）接受并推进
    let fresh6 = InstallSnapshotRequest {
        shard_id: 0,
        term: 6,
        leader_id: NodeId::new(3),
        last_included_index: 7,
        last_included_term: 6,
        data: Vec::new(),
        done: true,
    };
    let resp = coord.handle_install_snapshot(fresh6);
    assert!(resp.install_ok, "fresh snapshot must install");
    assert_eq!(coord.commit_index(), 7, "commit must advance to 7");
    assert!(coord.next_log_index() >= 8, "next_log_index must advance past snapshot ({}:93/98 族)", coord.next_log_index());
}

/// recover_from_wal（snapshot.rs:168/174 存活族）：max_lsn+1 推进、空集不动
#[test]
fn recover_from_wal_advances_next_log_index() {
    let coord = make_coordinator();
    let baseline = coord.next_log_index();

    // 空 entries：next_log_index 不动
    coord.recover_from_wal(&[]);
    assert_eq!(coord.next_log_index(), baseline, "empty recovery must not advance");

    // 两条 WAL（lsn 1/2）：next = max_lsn + 1 = 3
    let entries = vec![
        WalEntry::new(WalLsn(1), pks_common::wal::TxnId(0), WalLsn(0), WalOpType::Insert, "t".into(), 1, Vec::new()),
        WalEntry::new(WalLsn(2), pks_common::wal::TxnId(0), WalLsn(0), WalOpType::Insert, "t".into(), 2, Vec::new()),
    ];
    let applied = coord.recover_from_wal(&entries);
    // make_entry 的 data 为空——state_machine 侧重放计数可为 0，
    // 本测试锁的是 next_log_index 推进面（snapshot.rs:174 族）
    let _ = applied;
    assert_eq!(coord.next_log_index(), 3, "next_log_index = max_lsn + 1 (snapshot.rs:174 族)");
}

/// recover_from_log_store（snapshot.rs:252 存活族）：term 恢复到日志最大 term
#[test]
fn recover_from_log_store_restores_term() {
    use crate::distributed::raft_log::RaftLogStore;
    use tempfile::TempDir;

    let dir = TempDir::new().unwrap();
    let mut log_store = RaftLogStore::open(dir.path()).unwrap();
    // 三条 term=7 的条目（txn_id=0 系统操作，免 C1 过滤）
    let entries: Vec<RaftLogEntry> = (1..=3u64)
        .map(|i| RaftLogEntry {
            term: 7,
            shard_id: 0, // 单 group 测试场景默认；Multi-Raft 由 replicate_batch 显式填充（types.rs 同款默认）
            index: i,
            wal_entry: WalEntry::new(
                WalLsn(i),
                pks_common::wal::TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "t".into(),
                i as i64,
                Vec::new(),
            ),
            membership: None,
        })
        .collect();
    log_store.append_entries(&entries, true).unwrap();

    let config = ClusterConfig::single_node();
    let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
    let coord = ReplicationCoordinator::with_persistence(
        config,
        transport,
        Arc::new(PksDbStateMachine::new(Arc::new(FailpointMockStorage))),
        Arc::new(HlcClock::new(NodeId::new(1))),
        Some(log_store),
        None,
    );
    let applied = coord.recover_from_log_store();
    assert_eq!(applied, 3, "all entries must replay");
    assert_eq!(coord.current_term(), 7, "term must recover to max log term (252 族)");
    assert_eq!(coord.commit_index(), 3, "single-node commit = max_index");
    assert_eq!(coord.next_log_index(), 4, "next = max_index + 1");
}

/// replay_entries_during_recovery 的 C1 过滤（snapshot.rs:302/328 存活族）：
/// 未提交事务的数据变更必须跳过（防幻影数据），已提交/系统操作照常重放
#[test]
fn recover_filters_uncommitted_txn_mutations() {
    use crate::distributed::raft_log::RaftLogStore;
    use tempfile::TempDir;

    let dir = TempDir::new().unwrap();
    let mut log_store = RaftLogStore::open(dir.path()).unwrap();
    let mk = |index: u64, txn: u64, op: WalOpType| RaftLogEntry {
        term: 1,
        shard_id: 0, // 单 group 测试场景默认；Multi-Raft 由 replicate_batch 显式填充（types.rs 同款默认）
        index,
        wal_entry: WalEntry::new(
            WalLsn(index),
            pks_common::wal::TxnId(txn),
            WalLsn(0),
            op,
            "t".into(),
            index as i64,
            Vec::new(),
        ),
        membership: None,
    };
    // idx1: 系统插入（txn=0 不过滤）；idx2: 未提交事务插入（txn=5，无 Commit 帧）→ 跳过
    let entries = vec![mk(1, 0, WalOpType::Insert), mk(2, 5, WalOpType::Insert)];
    log_store.append_entries(&entries, true).unwrap();

    let config = ClusterConfig::single_node();
    let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
    let coord = ReplicationCoordinator::with_persistence(
        config,
        transport,
        Arc::new(PksDbStateMachine::new(Arc::new(FailpointMockStorage))),
        Arc::new(HlcClock::new(NodeId::new(1))),
        Some(log_store),
        None,
    );
    let applied = coord.recover_from_log_store();
    assert_eq!(applied, 1, "only the system entry replays; uncommitted txn must be skipped (302/328 族)");
}

// ============================================================================
// plan41 §11.29：truncate_divergent_entries 杀手（残余 19 中可测试缺口）
// ============================================================================

/// truncate_divergent_entries（follower.rs:196/200 存活族）：
/// 分叉日志截断——本地 term≠leader term 时从该 index 起截断
#[test]
fn truncate_divergent_entries_test() {
    use crate::distributed::raft_log::RaftLogStore;
    use tempfile::TempDir;

    let dir = TempDir::new().unwrap();
    let mut log_store = RaftLogStore::open(dir.path()).unwrap();
    let mk = |index: u64, term: u64| RaftLogEntry {
        term,
        shard_id: 0, // 单 group 测试场景默认；Multi-Raft 由 replicate_batch 显式填充（types.rs 同款默认）
        index,
        wal_entry: WalEntry::new(
            WalLsn(index),
            pks_common::wal::TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            index as i64,
            Vec::new(),
        ),
        membership: None,
    };
    // 本地已有 index=3/term=2，Leader 同步 index=3/term=3 → 分叉
    log_store
        .append_entries(&[mk(1, 1), mk(2, 2), mk(3, 2)], true)
        .unwrap();

    let config = ClusterConfig::single_node();
    let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
    let coord = ReplicationCoordinator::with_persistence(
        config,
        transport,
        Arc::new(PksDbStateMachine::new(Arc::new(FailpointMockStorage))),
        Arc::new(HlcClock::new(NodeId::new(1))),
        Some(log_store),
        None,
    );

    // 分叉 AppendEntries（prev=2 匹配 + index=3 term=3 vs 本地 term=2）→ 截断分叉后缀
    let resp = coord.handle_append_entries(AppendEntriesRequest {
        shard_id: 0,
        term: 3,
        leader_id: NodeId::new(2),
        prev_log_index: 2,
        prev_log_term: 2,
        entries: vec![mk(3, 3)],
        leader_commit: 0,
        leader_hlc_ts: 0,
    });
    assert!(resp.success, "divergent suffix must be truncated then accepted");
    // 截断后本地 index=3 的 term 必须已是新 term=3（分叉消除）
    let t = coord
        .log_store
        .as_ref()
        .map(|s| s.lock().term_for_index(3))
        .flatten();
    assert_eq!(t, Some(3), "index 3 must now hold leader term 3 (Log Matching)");

    // 反例：非分叉（同 term 重传）不得误截断——prev=1 + [index2/term2, index3/term3]
    // 幂等重放成功
    let resp2 = coord.handle_append_entries(AppendEntriesRequest {
        shard_id: 0,
        term: 3,
        leader_id: NodeId::new(2),
        prev_log_index: 1,
        prev_log_term: 1,
        entries: vec![mk(2, 2), mk(3, 3)],
        leader_commit: 0,
        leader_hlc_ts: 0,
    });
    assert!(resp2.success, "non-divergent replay must succeed without truncation");
}

// ============================================================================

// ============================================================================
// plan41 §11.30：第三轮精准杀手（残余 18 中的可杀 10 个）
// 剩余 8 个为不可观察等价变异（voted_for 无公开访问器/skipped 计数只进日志/
// 相等时赋同值），见台账甄别记录。
// ============================================================================

/// follower.rs:167 族（==/</>= 三个变异）：commit_index 只前进不回退
#[test]
fn commit_index_never_regresses_on_equal_or_lower_leader_commit() {
    let coord = make_coordinator();
    // 装快照 commit=3
    coord.handle_install_snapshot(InstallSnapshotRequest {
        shard_id: 0,
        term: 5,
        leader_id: NodeId::new(2),
        last_included_index: 3,
        last_included_term: 5,
        data: vec![],
        done: true,
    });
    assert_eq!(coord.commit_index(), 3);

    // leader_commit == commit 时不得回退
    let resp = coord.handle_append_entries(AppendEntriesRequest {
        shard_id: 0,
        term: 5,
        leader_id: NodeId::new(2),
        prev_log_index: 1,
        prev_log_term: 1,
        entries: vec![],
        leader_commit: 3,
        leader_hlc_ts: 0,
    });
    assert!(resp.success);
    assert_eq!(coord.commit_index(), 3, "equal leader_commit must not regress commit");

    // leader_commit < commit 时不得回退
    let resp = coord.handle_append_entries(AppendEntriesRequest {
        shard_id: 0,
        term: 5,
        leader_id: NodeId::new(2),
        prev_log_index: 1,
        prev_log_term: 1,
        entries: vec![],
        leader_commit: 0,
        leader_hlc_ts: 0,
    });
    assert!(resp.success);
    assert_eq!(coord.commit_index(), 3, "lower leader_commit must not regress");
}

/// snapshot.rs:34：同边界幂等重装
#[test]
fn install_snapshot_idempotent_at_same_boundary() {
    let coord = make_coordinator();
    coord.handle_install_snapshot(InstallSnapshotRequest {
        shard_id: 0, term: 5, leader_id: NodeId::new(2),
        last_included_index: 3, last_included_term: 5, data: vec![], done: true,
    });
    let resp = coord.handle_install_snapshot(InstallSnapshotRequest {
        shard_id: 0, term: 5, leader_id: NodeId::new(2),
        last_included_index: 3, last_included_term: 5, data: vec![], done: true,
    });
    assert!(resp.install_ok, "same-boundary replay must be accepted");
}

/// snapshot.rs:103：truncate(from) 保留 index < from（不改动已有条目内容）
#[test]
fn truncate_preserves_kept_range() {
    use crate::distributed::raft_log::RaftLogStore;
    use tempfile::TempDir;
    let dir = TempDir::new().unwrap();
    let mut store = RaftLogStore::open(dir.path()).unwrap();
    let mk = |i: u64, t: u64| RaftLogEntry {
        term: t, index: i,
        shard_id: 0, // 单 group 测试场景默认；Multi-Raft 由 replicate_batch 显式填充（types.rs 同款默认）
        wal_entry: WalEntry::new(WalLsn(i), pks_common::wal::TxnId(0), WalLsn(0), WalOpType::Insert, "t".into(), i as i64, vec![]),
        membership: None,
    };
    store.append_entries(&[mk(1,1), mk(2,1), mk(3,1), mk(4,1)], true).unwrap();
    // truncate(3) 保留 index < 3 → 1,2 保留；3,4 删除
    store.truncate(3).unwrap();
    assert_eq!(store.term_for_index(1), Some(1), "idx1 survive");
    assert_eq!(store.term_for_index(2), Some(1), "idx2 survive");
    assert_eq!(store.term_for_index(3), None, "idx3 truncated");
    assert_eq!(store.term_for_index(4), None, "idx4 truncated");
}

/// snapshot.rs:172：空恢复不回落
#[test]
fn recover_wal_empty_does_not_regress_next() {
    let coord = make_coordinator();
    let e = WalEntry::new(WalLsn(5), pks_common::wal::TxnId(0), WalLsn(0), WalOpType::Insert, "t".into(), 5, vec![]);
    coord.recover_from_wal(&[e]);
    assert_eq!(coord.next_log_index(), 6);
    coord.recover_from_wal(&[]);
    assert_eq!(coord.next_log_index(), 6, "empty must not reset");
}

/// follower.rs:282：prev=0 恒匹配
#[test]
fn prev_log_zero_matches_after_commit() {
    let coord = make_coordinator();
    coord.handle_install_snapshot(InstallSnapshotRequest {
        shard_id: 0, term: 5, leader_id: NodeId::new(2),
        last_included_index: 3, last_included_term: 5, data: vec![], done: true,
    });
    let resp = coord.handle_append_entries(AppendEntriesRequest {
        shard_id: 0, term: 5, leader_id: NodeId::new(2),
        prev_log_index: 0, prev_log_term: 0, entries: vec![make_entry(1, 5)],
        leader_commit: 0, leader_hlc_ts: 0,
    });
    assert!(resp.success, "prev=0 must match");
}

/// snapshot.rs:328：membership 计数
#[test]
fn recover_counts_membership() {
    use crate::distributed::membership::{MembershipChange, MembershipChangeKind};
    use crate::distributed::raft_log::RaftLogStore;
    use crate::distributed::types::NodeAddr;
    use tempfile::TempDir;
    let dir = TempDir::new().unwrap();
    let mut log_store = RaftLogStore::open(dir.path()).unwrap();
    let mk = |i: u64, m| RaftLogEntry {
        term: 1, index: i,
        shard_id: 0, // 单 group 测试场景默认；Multi-Raft 由 replicate_batch 显式填充（types.rs 同款默认）
        wal_entry: WalEntry::new(WalLsn(i), pks_common::wal::TxnId(0), WalLsn(0), WalOpType::Insert, "t".into(), i as i64, vec![]),
        membership: m,
    };
    let node = NodeAddr::new(NodeId::new(9), "127.0.0.1:9009".parse().unwrap());
    let mem = Some(MembershipChange { kind: MembershipChangeKind::AddNode, node });
    log_store.append_entries(&[mk(1, None), mk(2, mem)], true).unwrap();
    let coord = ReplicationCoordinator::with_persistence(
        ClusterConfig::single_node(),
        Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>,
        Arc::new(PksDbStateMachine::new(Arc::new(FailpointMockStorage))),
        Arc::new(HlcClock::new(NodeId::new(1))), Some(log_store), None,
    );
    let applied = coord.recover_from_log_store();
    assert_eq!(applied, 2, "membership must count");
}

/// snapshot.rs:302：全跳过返回 0
#[test]
fn recover_all_uncommitted_applies_zero() {
    use crate::distributed::raft_log::RaftLogStore;
    use tempfile::TempDir;
    let dir = TempDir::new().unwrap();
    let mut log_store = RaftLogStore::open(dir.path()).unwrap();
    let mk = |i: u64, t: u64| RaftLogEntry {
        term: 1, index: i,
        shard_id: 0, // 单 group 测试场景默认；Multi-Raft 由 replicate_batch 显式填充（types.rs 同款默认）
        wal_entry: WalEntry::new(WalLsn(i), pks_common::wal::TxnId(t), WalLsn(0), WalOpType::Insert, "t".into(), i as i64, vec![]),
        membership: None,
    };
    // txn=7/8 无 Commit 帧 → 全部跳过
    log_store.append_entries(&[mk(1, 7), mk(2, 8)], true).unwrap();
    let coord = ReplicationCoordinator::with_persistence(
        ClusterConfig::single_node(),
        Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>,
        Arc::new(PksDbStateMachine::new(Arc::new(FailpointMockStorage))),
        Arc::new(HlcClock::new(NodeId::new(1))), Some(log_store), None,
    );
    let applied = coord.recover_from_log_store();
    assert_eq!(applied, 0, "all uncommitted applies nothing");
}


/// plan41 §11.31：membership 持久化 roundtrip 契约——
/// 写入 Some(MembershipChange) 的条目经 append→read 往返后 membership 必须存活。
/// 此前 encode_entry 完全漏写该字段（E5c 崩溃恢复重放在持久化路径上空转）。
#[test]
fn raft_log_membership_roundtrip_survives() {
    use crate::distributed::membership::{MembershipChange, MembershipChangeKind};
    use crate::distributed::raft_log::RaftLogStore;
    use crate::distributed::types::NodeAddr;
    use tempfile::TempDir;

    let dir = TempDir::new().unwrap();
    let mut store = RaftLogStore::open(dir.path()).unwrap();
    let node = NodeAddr::new(NodeId::new(9), "127.0.0.1:9009".parse().unwrap());
    let mem = Some(MembershipChange { kind: MembershipChangeKind::AddNode, node });
    let plain = |i: u64| RaftLogEntry {
        term: 1, index: i,
        shard_id: 0, // 单 group 测试场景默认；Multi-Raft 由 replicate_batch 显式填充（types.rs 同款默认）
        wal_entry: WalEntry::new(WalLsn(i), pks_common::wal::TxnId(0), WalLsn(0), WalOpType::Insert, "t".into(), i as i64, vec![]),
        membership: None,
    };
    let mut e2 = plain(2);
    e2.membership = mem;
    store.append_entries(&[plain(1), e2], true).unwrap();
    drop(store);

    // 重开读回：membership 必须存活
    let store2 = RaftLogStore::open(dir.path()).unwrap();
    let recovered = store2.recover_all_entries().unwrap();
    assert_eq!(recovered.len(), 2);
    assert!(recovered[0].membership.is_none(), "plain entry stays None");
    let m = recovered[1].membership.as_ref().expect("membership must survive roundtrip (§11.31 bug lock)");
    assert!(matches!(m.kind, MembershipChangeKind::AddNode));
    assert_eq!(m.node.id, NodeId::new(9));
    assert_eq!(m.node.rpc_addr.port(), 9009);
}


/// plan41 §11.32：voted_for 保 voted_for 观察面（可杀 follower.rs:26 / snapshot.rs:25 的 >= 变异）
/// 场景：term 相等时不得清空 voted_for（Raft 同任期选举安全）
#[test]
fn same_term_does_not_reset_voted_for() {
    use crate::distributed::raft_log::RaftStateStore;
    use tempfile::TempDir;

    let dir = TempDir::new().unwrap();
    // 预置 voted_for=Some(77), term=5（模拟节点在 term=5 已投过票）
    let state_store = RaftStateStore::open(dir.path()).unwrap();
    state_store.save(5, Some(NodeId::new(77))).unwrap();
    // 同时预置 log_store 保证 recover 不会重置 term

    let config = ClusterConfig::single_node();
    let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
    let coord = ReplicationCoordinator::with_persistence(
        config,
        transport,
        Arc::new(PksDbStateMachine::new(Arc::new(FailpointMockStorage))),
        Arc::new(HlcClock::new(NodeId::new(1))),
        None,
        Some(state_store),
    );
    assert_eq!(coord.current_term(), 5);
    assert_eq!(coord.voted_for(), Some(NodeId::new(77)));

    // 同 term AppendEntries（合法 Leader 心跳）：voted_for 必须保持——
    // `>=` 变异会误清空 voted_for → 同 term 内节点可再次投票（违反 Raft 安全性）
    let resp = coord.handle_append_entries(AppendEntriesRequest {
        shard_id: 0,
        term: 5,
        leader_id: NodeId::new(2),
        prev_log_index: 0,
        prev_log_term: 0,
        entries: vec![],
        leader_commit: 0,
        leader_hlc_ts: 0,
    });
    assert!(resp.success);
    assert_eq!(coord.voted_for(), Some(NodeId::new(77)),
        "same-term AppendEntries must NOT clear voted_for (follower.rs:26 >= mutant)");

    // 同 term InstallSnapshot：voted_for 同样必须保持（snapshot.rs:25 >= mutant）
    let snap_resp = coord.handle_install_snapshot(InstallSnapshotRequest {
        shard_id: 0,
        term: 5,
        leader_id: NodeId::new(2),
        last_included_index: 10,
        last_included_term: 4,
        data: vec![],
        done: true,
    });
    assert!(snap_resp.install_ok);
    assert_eq!(coord.voted_for(), Some(NodeId::new(77)),
        "same-term InstallSnapshot must NOT clear voted_for (snapshot.rs:25 >= mutant)");

    // 高 term 消息才允许清空（Raft 进入新任期重置投票）
    coord.handle_append_entries(AppendEntriesRequest {
        shard_id: 0,
        term: 6,
        leader_id: NodeId::new(2),
        prev_log_index: 10,
        prev_log_term: 4,
        entries: vec![],
        leader_commit: 0,
        leader_hlc_ts: 0,
    });
    assert_eq!(coord.voted_for(), None, "higher term must reset voted_for");
    assert_eq!(coord.current_term(), 6);
}


/// plan41 §11.32：recover_from_log_store 的 term 恢复门（snapshot.rs:252 >= 变异）——
/// max_term == current_term 时不得清 voted_for（同任期已投的票必须保留）
#[test]
fn recover_equal_term_keeps_voted_for() {
    use crate::distributed::raft_log::{RaftLogStore, RaftStateStore};
    use tempfile::TempDir;

    let dir = TempDir::new().unwrap();
    // 预置状态：term=3 已投 node-77
    let state_store = RaftStateStore::open(dir.path()).unwrap();
    state_store.save(3, Some(NodeId::new(77))).unwrap();

    // 日志最大 term 也是 3（与 current_term 相等）
    let mut log_store = RaftLogStore::open(dir.path()).unwrap();
    let mk = |i: u64, t: u64| RaftLogEntry {
        term: t, index: i,
        shard_id: 0, // 单 group 测试场景默认；Multi-Raft 由 replicate_batch 显式填充（types.rs 同款默认）
        wal_entry: WalEntry::new(WalLsn(i), pks_common::wal::TxnId(0), WalLsn(0), WalOpType::Insert, "t".into(), i as i64, vec![]),
        membership: None,
    };
    log_store.append_entries(&[mk(1, 3), mk(2, 3)], true).unwrap();

    let config = ClusterConfig::single_node();
    let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
    let coord = ReplicationCoordinator::with_persistence(
        config,
        transport,
        Arc::new(PksDbStateMachine::new(Arc::new(FailpointMockStorage))),
        Arc::new(HlcClock::new(NodeId::new(1))),
        Some(log_store),
        Some(state_store),
    );
    assert_eq!(coord.voted_for(), Some(NodeId::new(77)), "initial voted_for loaded");

    // 恢复：max_term(3) == current_term(3) → voted_for 必须保持；
    // `>=` 变异会清空 → 节点在同任期可重复投票
    let applied = coord.recover_from_log_store();
    assert_eq!(applied, 2);
    assert_eq!(coord.current_term(), 3);
    assert_eq!(coord.voted_for(), Some(NodeId::new(77)),
        "recover with equal max_term must NOT clear voted_for (snapshot.rs:252 >= mutant)");
}


/// plan41 §11.33 修复：分叉后缀比 Leader 发的更长，确保残留可观察
/// 场景：本地 1,2,3,4,5(term=2)，Leader 发 prev=2,entries=[3,4](term=3)，分叉点在 3
/// 正确：truncate(3) 删掉 3,4,5 → 追加 3,4 → term_for_index(5) 不存在
/// 变异：append 直接写 3,4 → index 5 的 term=2 残留 → term_for_index(5)=Some(2) 可观察
#[test]
fn truncate_divergent_residual_tail() {
    use crate::distributed::raft_log::RaftLogStore;
    use tempfile::TempDir;

    let dir = TempDir::new().unwrap();
    let mut log_store = RaftLogStore::open(dir.path()).unwrap();
    let mk = |i: u64, t: u64| RaftLogEntry {
        term: t, index: i,
        shard_id: 0, // 单 group 测试场景默认；Multi-Raft 由 replicate_batch 显式填充（types.rs 同款默认）
        wal_entry: WalEntry::new(WalLsn(i), pks_common::wal::TxnId(0), WalLsn(0), WalOpType::Insert, "t".into(), i as i64, vec![]),
        membership: None,
    };
    // 本地 1,2,3,4,5(term=2) —— 3,4,5 全部是分叉后缀，比 Leader 发的长
    log_store.append_entries(&[mk(1,2), mk(2,2), mk(3,2), mk(4,2), mk(5,2)], true).unwrap();

    let config = ClusterConfig::single_node();
    let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
    let coord = ReplicationCoordinator::with_persistence(
        config,
        transport,
        Arc::new(PksDbStateMachine::new(Arc::new(FailpointMockStorage))),
        Arc::new(HlcClock::new(NodeId::new(1))),
        Some(log_store),
        None,
    );

    // Leader 只发 3,4 —— 不截断则 index 5 残留
    let resp = coord.handle_append_entries(AppendEntriesRequest {
        shard_id: 0,
        term: 3,
        leader_id: NodeId::new(2),
        prev_log_index: 2,
        prev_log_term: 2,
        entries: vec![mk(3, 3), mk(4, 3)],
        leader_commit: 4,
        leader_hlc_ts: 0,
    });
    assert!(resp.success);

    let store = coord.log_store.as_ref().unwrap();
    let g = store.lock();
    // 关键断言：index 5 不存在或 term 被覆盖
    // 正确行为：truncate(3) 后 index 5 不存在
    // 变异行为：append 只写 3,4，index 5 的 term=2 残留
    let term5 = g.term_for_index(5);
    assert!(term5.is_none(), "index 5 must be truncated away (kills 196/200)");
    // 如果变异生效：term5 = Some(2)
}

/// plan41 §11.33：持久空 store + 装快照 → check_prev_log_match 在内存模式（无 log_store 分支）被短路
/// 场景：持久 store 为空（log_store=None），装快照 commit=3，next=4，然后 prev=1,commit=3 的心跳
/// 原码：prev=0 短路 → true；变异：false && ... → 进内存模式 else 分支 prev<next → true（等价）
/// 需持久 store（log_store=Some）但内容被 truncate 成空，然后装快照
#[test]
fn prev_log_match_with_truncated_empty_store() {
    use crate::distributed::raft_log::{RaftLogStore, RaftStateStore};
    use tempfile::TempDir;

    let dir = TempDir::new().unwrap();
    // 初始有日志
    let mut log_store = RaftLogStore::open(dir.path()).unwrap();
    let mk = |i: u64, t: u64| RaftLogEntry {
        term: t, index: i,
        shard_id: 0, // 单 group 测试场景默认；Multi-Raft 由 replicate_batch 显式填充（types.rs 同款默认）
        wal_entry: WalEntry::new(WalLsn(i), pks_common::wal::TxnId(0), WalLsn(0), WalOpType::Insert, "t".into(), i as i64, vec![]),
        membership: None,
    };
    log_store.append_entries(&[mk(1, 1), mk(2, 2), mk(3, 2)], true).unwrap();
    // 模拟被 truncate 成空（install_snapshot 时 truncate(last+1)）
    // 注意：install_snapshot 用 log_store，所以我们要重新打开并确保 truncate 生效
    drop(log_store);
    let mut log_store2 = RaftLogStore::open(dir.path()).unwrap();
    log_store2.truncate(4).unwrap(); // truncate(4) 保留 index<4 → 全删
    drop(log_store2);

    let config = ClusterConfig::single_node();
    let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
    let log_store = RaftLogStore::open(dir.path()).unwrap();
    let coord = ReplicationCoordinator::with_persistence(
        config,
        transport,
        Arc::new(PksDbStateMachine::new(Arc::new(FailpointMockStorage))),
        Arc::new(HlcClock::new(NodeId::new(1))),
        Some(log_store),
        None,
    );

    // 装快照 commit=3，next=4（truncate 后 store 为空）
    coord.handle_install_snapshot(InstallSnapshotRequest {
        shard_id: 0, term: 5, leader_id: NodeId::new(2),
        last_included_index: 3, last_included_term: 5, data: vec![], done: true,
    });

    // 心跳 prev=1,commit=3：原码 A=0 false，B=1<=3 true → true
    // 变异 &&：A false → false → 进 store 分支 → term_for_index(1)=None → false → 拒绝
    let resp = coord.handle_append_entries(AppendEntriesRequest {
        shard_id: 0, term: 5, leader_id: NodeId::new(2),
        prev_log_index: 1, prev_log_term: 1, entries: vec![],
        leader_commit: 3, leader_hlc_ts: 0,
    });
    assert!(resp.success, "heartbeat must match even with empty truncated store (kills 282)");
}


/// plan41 §11.34：InstallSnapshot truncate 边界（可杀 snapshot.rs:103 +/-1 变异）
/// 场景：磁盘有 index 1,2,3，装快照 last_included=2
/// 正确：truncate(3) 保留 1,2，删 3
/// 变异 +→*：truncate(2) 删 1,2，保留 3 → index 2 不存在
/// 变异 +→-：truncate(1) 删全部 → index 1 不存在
#[test]
fn install_snapshot_truncate_boundary() {
    use crate::distributed::raft_log::RaftLogStore;
    use tempfile::TempDir;

    let dir = TempDir::new().unwrap();
    let mut log_store = RaftLogStore::open(dir.path()).unwrap();
    let mk = |i: u64, t: u64| RaftLogEntry {
        term: t, index: i,
        shard_id: 0, // 单 group 测试场景默认；Multi-Raft 由 replicate_batch 显式填充（types.rs 同款默认）
        wal_entry: WalEntry::new(WalLsn(i), pks_common::wal::TxnId(0), WalLsn(0), WalOpType::Insert, "t".into(), i as i64, vec![]),
        membership: None,
    };
    // 预置 1,2,3
    log_store.append_entries(&[mk(1, 1), mk(2, 2), mk(3, 2)], true).unwrap();

    let config = ClusterConfig::single_node();
    let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
    let coord = ReplicationCoordinator::with_persistence(
        config,
        transport,
        Arc::new(PksDbStateMachine::new(Arc::new(FailpointMockStorage))),
        Arc::new(HlcClock::new(NodeId::new(1))),
        Some(log_store),
        None,
    );

    // 装快照 last_included=2，触发 truncate(3)
    let resp = coord.handle_install_snapshot(InstallSnapshotRequest {
        shard_id: 0,
        term: 5,
        leader_id: NodeId::new(2),
        last_included_index: 2,
        last_included_term: 5,
        data: vec![],
        done: true,
    });
    assert!(resp.install_ok);

    // 验证磁盘真实残留（term_for_index 会被快照边界遮蔽，必须读文件）
    // 正确 truncate(3)：磁盘保留 1,2
    // 变异 *1 → truncate(2)：磁盘只留 1（index 2 被误删）
    // 变异 -1 → truncate(1)：磁盘全空
    let store = coord.log_store.as_ref().unwrap();
    let remaining: Vec<u64> = store.lock().recover_all_entries().unwrap().iter().map(|e| e.index).collect();
    assert_eq!(remaining, vec![1, 2], "disk must keep entries 1,2 (kills +/-1 mutants)");
}


/// plan41 §11.34：create_snapshot truncate 边界（可杀 snapshot.rs:131 的 +→* 变异）
/// 场景：应用条目 1,2 后 create_snapshot → applied_index=2 → truncate(3) 保留 1,2
/// 变异 +→*：truncate(2) → 磁盘只剩 1（index 2 被误删）
#[test]
fn create_snapshot_truncate_boundary() {
    use crate::distributed::raft_log::RaftLogStore;
    use tempfile::TempDir;

    let dir = TempDir::new().unwrap();
    let mut log_store = RaftLogStore::open(dir.path()).unwrap();
    let mk = |i: u64, t: u64| RaftLogEntry {
        term: t, index: i,
        shard_id: 0, // 单 group 测试场景默认；Multi-Raft 由 replicate_batch 显式填充（types.rs 同款默认）
        wal_entry: WalEntry::new(WalLsn(i), pks_common::wal::TxnId(0), WalLsn(0), WalOpType::Insert, "t".into(), i as i64, vec![]),
        membership: None,
    };
    // 预置 3（比要 apply 的 1,2 大，制造冲突让 append 追加新条目）
    log_store.append_entries(&[mk(3, 1)], true).unwrap();

    let config = ClusterConfig::single_node();
    let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
    let coord = ReplicationCoordinator::with_persistence(
        config,
        transport,
        Arc::new(PksDbStateMachine::new(Arc::new(FailpointMockStorage))),
        Arc::new(HlcClock::new(NodeId::new(1))),
        Some(log_store),
        None,
    );

    // 应用条目 1,2（commit=2）→ applied_index=2
    let resp = coord.handle_append_entries(AppendEntriesRequest {
        shard_id: 0,
        term: 1,
        leader_id: NodeId::new(2),
        prev_log_index: 0,
        prev_log_term: 0,
        entries: vec![mk(1, 1), mk(2, 1)],
        leader_commit: 2,
        leader_hlc_ts: 0,
    });
    assert!(resp.success);

    // Leader 侧 create_snapshot → applied_index=2 → truncate(3) 保留 1,2 删 3
    let snapshot = coord.create_snapshot().unwrap();
    assert_eq!(snapshot.last_included_index, 2, "snapshot boundary = applied_index");

    // 磁盘验证：必须保留 1,2（变异 *1 → truncate(2) 只剩 1）
    let store = coord.log_store.as_ref().unwrap();
    let remaining: Vec<u64> = store.lock().recover_all_entries().unwrap().iter().map(|e| e.index).collect();
    assert_eq!(remaining, vec![1, 2], "disk must keep 1,2 (3 truncated, kills 131)");
}
