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

    // 基线：无注入时 apply 成功（success=true）
    let baseline = coord.handle_append_entries(req.clone());
    assert!(baseline.success, "baseline without injection must succeed");

    // 注入：apply 整批拒绝
    fail::cfg("follower_apply_entries", "return").unwrap();
    let resp = coord.handle_append_entries(req);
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
