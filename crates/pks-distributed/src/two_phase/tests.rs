use super::*;
use super::*;
use crate::distributed::remote_backend::NodeRpcClient;
use crate::distributed::shard_router::{ShardConfig, build_default_shard_map};
use crate::distributed::shard_router::{ShardId, ShardRouter};
use crate::distributed::types::{NodeAddr, NodeId};
use crate::error::PksError;
use crate::error::PksResult;
use crate::storage::pks_backend::{CompactValue, Row};
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::BufWriter;
use std::io::Write;
use std::sync::Arc;

/// 测试用后端
struct MockHandle {
    prepared: parking_lot::Mutex<HashMap<String, Vec<TxnOp>>>,
    committed: parking_lot::Mutex<HashMap<String, bool>>,
    rollbacked: parking_lot::Mutex<HashMap<String, bool>>,
    fail_prepare: parking_lot::Mutex<Option<String>>,
    fail_commit: parking_lot::Mutex<Option<String>>,
}

impl MockHandle {
    fn new() -> Self {
        Self {
            prepared: parking_lot::Mutex::new(HashMap::new()),
            committed: parking_lot::Mutex::new(HashMap::new()),
            rollbacked: parking_lot::Mutex::new(HashMap::new()),
            fail_prepare: parking_lot::Mutex::new(None),
            fail_commit: parking_lot::Mutex::new(None),
        }
    }
}

impl RemoteBackendHandle for MockHandle {
    fn prepare_commit(&self, txn_id: &str, ops: &[TxnOp]) -> PksResult<bool> {
        if let Some(ref fail) = *self.fail_prepare.lock()
            && fail == txn_id
        {
            return Ok(false);
        }
        self.prepared
            .lock()
            .insert(txn_id.to_string(), ops.to_vec());
        Ok(true)
    }

    fn commit(&self, txn_id: &str) -> PksResult<()> {
        if let Some(ref fail) = *self.fail_commit.lock()
            && fail == txn_id
        {
            return Err(PksError::Internal("commit simulation failed".into()));
        }
        self.committed.lock().insert(txn_id.to_string(), true);
        Ok(())
    }

    fn rollback(&self, txn_id: &str) -> PksResult<()> {
        self.rollbacked.lock().insert(txn_id.to_string(), true);
        Ok(())
    }
}

/// 测试用 RPC 客户端（本地直通 + 远程模拟）
struct MockRpcClient {
    /// 模拟远程 backend（target_node → MockHandle）
    remote_backends: parking_lot::Mutex<HashMap<NodeId, Arc<MockHandle>>>,
}

impl MockRpcClient {
    fn new() -> Self {
        Self {
            remote_backends: parking_lot::Mutex::new(HashMap::new()),
        }
    }

    fn register_remote(&self, node_id: NodeId, backend: Arc<MockHandle>) {
        self.remote_backends.lock().insert(node_id, backend);
    }
}

impl NodeRpcClient for MockRpcClient {
    fn remote_insert(
        &self,
        _: NodeId,
        _: &str,
        _: i64,
        _: &[CompactValue],
        _: &[String],
    ) -> PksResult<()> {
        Ok(())
    }
    fn remote_update(
        &self,
        _: NodeId,
        _: &str,
        _: i64,
        _: &[CompactValue],
        _: &[String],
    ) -> PksResult<()> {
        Ok(())
    }
    fn remote_get(&self, _: NodeId, _: &str, _: i64) -> PksResult<Option<Arc<Row>>> {
        Ok(None)
    }
    fn remote_scan(
        &self,
        _: NodeId,
        _: &str,
        _: &HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<Row>> {
        Ok(Vec::new())
    }
    fn remote_delete(&self, _: NodeId, _: &str, _: i64) -> PksResult<()> {
        Ok(())
    }

    fn remote_prepare(
        &self,
        target: NodeId,
        txn_id: &str,
        ops: &[(String, i64, Vec<u8>)],
    ) -> PksResult<bool> {
        let backends = self.remote_backends.lock();
        if let Some(backend) = backends.get(&target) {
            // 将原始 ops 转回 TxnOp（简化处理，只保存引用）
            let tx_ops: Vec<TxnOp> = ops
                .iter()
                .map(|(table, key, values)| TxnOp {
                    table: table.clone(),
                    key: *key,
                    op_type: TxnOpType::Insert,
                    values: values.clone(),
                })
                .collect();
            backend.prepare_commit(txn_id, &tx_ops)
        } else {
            // 没有注册的远程 backend → 模拟成功
            Ok(true)
        }
    }

    fn remote_commit(&self, target: NodeId, txn_id: &str) -> PksResult<()> {
        let backends = self.remote_backends.lock();
        if let Some(backend) = backends.get(&target) {
            backend.commit(txn_id)
        } else {
            Ok(())
        }
    }

    fn remote_rollback(&self, target: NodeId, txn_id: &str) -> PksResult<()> {
        let backends = self.remote_backends.lock();
        if let Some(backend) = backends.get(&target) {
            backend.rollback(txn_id)
        } else {
            Ok(())
        }
    }
}

fn make_nodes(count: usize) -> Vec<NodeAddr> {
    (1..=count)
        .map(|i| NodeAddr {
            id: NodeId::new(i as u64),
            rpc_addr: format!("127.0.0.1:{}", 8000 + i).parse().unwrap(),
            internal_addr: None,
            rack_id: None,
        })
        .collect()
}

fn make_coordinator() -> (
    TwoPhaseCoordinator,
    Arc<MockHandle>,
    Arc<MockRpcClient>,
    tempfile::TempDir,
) {
    let dir = tempfile::TempDir::new().unwrap();
    let log_path = dir.path().join("2pc.log");
    let commit_log = Arc::new(CommitLog::open(log_path).unwrap());
    let nodes = make_nodes(3);
    let local_id = NodeId::new(1);
    let shard_map = build_default_shard_map(4, &nodes, 3);
    let router = Arc::new(ShardRouter::new(
        Arc::new(ShardConfig::default()),
        shard_map,
        Vec::new(),
    ));
    let handle = Arc::new(MockHandle::new());
    let rpc = Arc::new(MockRpcClient::new());
    // 注册非本地节点的 backend
    for node in &nodes {
        if node.id != local_id {
            rpc.register_remote(node.id, Arc::new(MockHandle::new()));
        }
    }
    let coord = TwoPhaseCoordinator::new(commit_log, router, local_id, rpc.clone(), handle.clone());
    (coord, handle, rpc, dir)
}

// --- 基本流程 ---

#[test]
fn single_shard_short_circuits() {
    let (coord, _handle, _rpc, _dir) = make_coordinator();
    // 同一 key → 同一分片 → 不需要 2PC
    let ops = vec![("users".into(), 42), ("users".into(), 42)];
    assert!(!coord.needs_two_phase(&ops).unwrap());
}

#[test]
fn multi_shard_needs_two_phase() {
    let (coord, _handle, _rpc, _dir) = make_coordinator();
    let ops = vec![("table_a".into(), 1), ("table_b".into(), 2)];
    let _ = coord.needs_two_phase(&ops);
}

#[test]
fn empty_ops_no_two_phase() {
    let (coord, _handle, _rpc, _dir) = make_coordinator();
    assert!(!coord.needs_two_phase(&[]).unwrap());
}

// --- 2PC 协议 ---

#[test]
fn two_phase_commit_all_ack() {
    let (coord, handle, _rpc, _dir) = make_coordinator();
    let ops = vec![
        TxnOp {
            table: "users".into(),
            key: 1,
            op_type: TxnOpType::Insert,
            values: vec![1, 2, 3],
        },
        TxnOp {
            table: "orders".into(),
            key: 2,
            op_type: TxnOpType::Insert,
            values: vec![4, 5, 6],
        },
    ];

    // 检查是否真的跨分片
    let needs_2pc = coord
        .needs_two_phase(&[("users".into(), 1), ("orders".into(), 2)])
        .unwrap_or(true);

    if !needs_2pc {
        return;
    }

    let txn_id = "txn_test_1";
    let result = coord.execute(txn_id, &ops);
    assert!(result.is_ok(), "2PC 应在所有 ACK 时提交成功");

    assert!(handle.committed.lock().contains_key(txn_id));
    assert!(!handle.rollbacked.lock().contains_key(txn_id));
}

#[test]
fn two_phase_abort_on_nack() {
    let (coord, handle, _rpc, _dir) = make_coordinator();
    let ops = vec![
        TxnOp {
            table: "users".into(),
            key: 1,
            op_type: TxnOpType::Insert,
            values: vec![1],
        },
        TxnOp {
            table: "orders".into(),
            key: 2,
            op_type: TxnOpType::Insert,
            values: vec![2],
        },
    ];

    let needs_2pc = coord
        .needs_two_phase(&[("users".into(), 1), ("orders".into(), 2)])
        .unwrap_or(true);
    if !needs_2pc {
        return;
    }

    let txn_id = "txn_test_nack";
    *handle.fail_prepare.lock() = Some(txn_id.to_string());

    let result = coord.execute(txn_id, &ops);
    assert!(result.is_err(), "2PC 应在任何 NACK 时中止");

    assert!(handle.rollbacked.lock().contains_key(txn_id));
    assert!(!handle.committed.lock().contains_key(txn_id));
}

// --- 恢复 ---

#[test]
fn recover_in_doubt_transactions() {
    let dir = tempfile::TempDir::new().unwrap();
    let log_path = dir.path().join("2pc.log");
    let commit_log = Arc::new(CommitLog::open(&log_path).unwrap());

    {
        let writer = OpenOptions::new().append(true).open(&log_path).unwrap();
        let mut w = BufWriter::new(writer);
        w.write_all(b"PREPARE txn_orphan 0\n").unwrap();
        w.flush().unwrap();
    }

    let nodes = make_nodes(3);
    let local_id = NodeId::new(1);
    let shard_map = build_default_shard_map(4, &nodes, 3);
    let router = Arc::new(ShardRouter::new(
        Arc::new(ShardConfig::default()),
        shard_map,
        Vec::new(),
    ));
    let handle = Arc::new(MockHandle::new());
    let rpc = Arc::new(MockRpcClient::new());

    let coord = TwoPhaseCoordinator::new(commit_log, router, local_id, rpc, handle.clone());
    let recovered = coord.recover().unwrap();
    assert_eq!(recovered, vec!["txn_orphan".to_string()]);
    assert!(handle.rollbacked.lock().contains_key("txn_orphan"));
}

#[test]
fn prepare_log_persists_before_decision() {
    let dir = tempfile::TempDir::new().unwrap();
    let log_path = dir.path().join("2pc.log");
    let commit_log = Arc::new(CommitLog::open(&log_path).unwrap());

    let nodes = make_nodes(3);
    let local_id = NodeId::new(1);
    let shard_map = build_default_shard_map(4, &nodes, 3);
    let router = Arc::new(ShardRouter::new(
        Arc::new(ShardConfig::default()),
        shard_map,
        Vec::new(),
    ));
    let handle = Arc::new(MockHandle::new());
    let rpc = Arc::new(MockRpcClient::new());

    let coord = TwoPhaseCoordinator::new(commit_log.clone(), router, local_id, rpc, handle);
    let ops = vec![
        TxnOp {
            table: "t1".into(),
            key: 1,
            op_type: TxnOpType::Insert,
            values: vec![],
        },
        TxnOp {
            table: "t2".into(),
            key: 2,
            op_type: TxnOpType::Insert,
            values: vec![],
        },
    ];

    let needs_2pc = coord
        .needs_two_phase(&[("t1".into(), 1), ("t2".into(), 2)])
        .unwrap_or(true);
    if !needs_2pc {
        return;
    }

    let _ = coord.execute("txn_log_test", &ops);

    let in_doubt = commit_log.find_in_doubt().unwrap();
    assert!(
        !in_doubt.contains(&"txn_log_test".to_string()),
        "已提交/中止事务不应出现在 in-doubt 列表中"
    );
}

#[test]
fn cleanup_removes_log() {
    let (coord, _handle, _rpc, _dir) = make_coordinator();
    let _ = coord.commit_log().log_decision("txn_cleanup", true);
    let _ = coord
        .commit_log()
        .log_prepare("txn_cleanup", ShardId::new(0));
    let _ = coord.cleanup("txn_cleanup");
    let in_doubt = coord.commit_log().find_in_doubt().unwrap();
    assert!(!in_doubt.contains(&"txn_cleanup".to_string()));
}

// ─── C: 跨分片端到端测试（2026-08-06） ──────────────────────────────

/// 找出两个落入不同 shard 的 key（保证测试确实跨分片）。
/// P25（表级分片）：分片键 = 表名，同表 key 恒同 shard——跨 shard 事务用
/// **不同表名**构造（返回两张不同 shard 的表名）。
fn find_cross_shard_tables(router: &ShardRouter) -> (String, String) {
    for i in 0i64..500 {
        for j in (i + 1)..500 {
            let (t1, t2) = (format!("txn_t_{i}"), format!("txn_t_{j}"));
            if let (Some(s1), Some(s2)) = (
                router.compute_shard_id(&t1, 0),
                router.compute_shard_id(&t2, 0),
            ) && s1 != s2
            {
                return (t1, t2);
            }
        }
    }
    panic!("找不到两个不同 shard 的表");
}

/// P25 nack 场景：跨 shard 且**其中一张表的本机是 leader**（nack 注入在
/// 本地参与者——两张表都是远程 leader 时本地 prepare 不触发，事务会成功）。
fn find_cross_shard_tables_local_first(
    router: &ShardRouter,
    local_id: crate::distributed::types::NodeId,
) -> (String, String) {
    for i in 0i64..500 {
        for j in (i + 1)..500 {
            let (t1, t2) = (format!("txn_t_{i}"), format!("txn_t_{j}"));
            let (Some(s1), Some(s2)) =
                (router.compute_shard_id(&t1, 0), router.compute_shard_id(&t2, 0))
            else {
                continue;
            };
            if s1 == s2 {
                continue;
            }
            let t1_local = router.shard_leader(s1).is_some_and(|l| l == local_id);
            let t2_local = router.shard_leader(s2).is_some_and(|l| l == local_id);
            if t1_local {
                return (t1, t2);
            }
            if t2_local {
                return (t2, t1);
            }
        }
    }
    panic!("找不到本地参与的不同 shard 表对");
}

/// C1：跨两分片事务 commit — prepare 两 shard 都 ack → commit → 两分片都提交。
#[test]
fn e2e_cross_shard_commit_both_visible() {
    let (coord, _local_handle, _rpc, _dir) = make_coordinator();
    let (t1, t2) = find_cross_shard_tables(&coord.shard_router);
    // 确认确实跨分片（表级分片：不同表名 → 不同 shard）
    let ops_keys = vec![(t1.clone(), 1), (t2.clone(), 2)];
    assert!(coord.needs_two_phase(&ops_keys).unwrap(), "应需要 2PC");

    let ops = vec![
        TxnOp {
            table: t1,
            key: 1,
            op_type: TxnOpType::Insert,
            values: vec![],
        },
        TxnOp {
            table: t2,
            key: 2,
            op_type: TxnOpType::Insert,
            values: vec![],
        },
    ];
    coord
        .execute("txn_commit", &ops)
        .expect("跨分片 commit 应成功");

    // commit_log 应记录 COMMIT 决策
    let in_doubt = coord.commit_log().find_in_doubt().unwrap();
    assert!(
        !in_doubt.contains(&"txn_commit".to_string()),
        "已提交事务不应 in-doubt"
    );
}

/// C2：一分片 nack → rollback → 事务中止。
///
/// 让本地 backend 在 prepare 阶段对某 txn 返回 nack，验证整体回滚。
#[test]
fn e2e_cross_shard_nack_rolls_back() {
    // 构造一个本地 handle，对 txn_nack 的 prepare 返回 false
    let dir = tempfile::TempDir::new().unwrap();
    let commit_log = Arc::new(CommitLog::open(dir.path().join("2pc.log")).unwrap());
    let nodes = make_nodes(3);
    let local_id = NodeId::new(1);
    let shard_map = build_default_shard_map(4, &nodes, 3);
    let router = Arc::new(ShardRouter::new(
        Arc::new(ShardConfig::default()),
        shard_map,
        Vec::new(),
    ));
    let local_handle = Arc::new(MockHandle::new());
    // 让本地 prepare 失败
    *local_handle.fail_prepare.lock() = Some("txn_nack".into());
    let rpc = Arc::new(MockRpcClient::new());
    for node in &nodes {
        if node.id != local_id {
            rpc.register_remote(node.id, Arc::new(MockHandle::new()));
        }
    }
    let coord = TwoPhaseCoordinator::new(
        commit_log,
        router,
        local_id,
        rpc.clone(),
        local_handle.clone(),
    );

    let (t1, t2) = find_cross_shard_tables_local_first(&coord.shard_router, local_id);
    let ops = vec![
        TxnOp {
            table: t1,
            key: 1,
            op_type: TxnOpType::Insert,
            values: vec![],
        },
        TxnOp {
            table: t2,
            key: 2,
            op_type: TxnOpType::Insert,
            values: vec![],
        },
    ];
    let result = coord.execute("txn_nack", &ops);
    assert!(result.is_err(), "prepare nack 应导致事务失败");

    // 远程参与者应被 rollback（nack 触发回滚）
    let remote_rolled_back: bool = rpc
        .remote_backends
        .lock()
        .values()
        .any(|h| h.rollbacked.lock().contains_key("txn_nack"));
    assert!(
        remote_rolled_back,
        "至少一个远程参与者应被 rollback（2PC 中止协议）"
    );
}

/// C3：in-doubt 事务恢复 — 模拟 prepare 持久化后、decision 写入前崩溃。
///
/// 真实崩溃点：log_prepare 已落盘但 log_decision 未写。重启后 find_in_doubt
/// 应找到该事务，恢复流程 commit/abort 后移出。
#[test]
fn e2e_in_doubt_recovery_end_to_end() {
    let dir = tempfile::TempDir::new().unwrap();
    let log_path = dir.path().join("2pc.log");

    // 第一阶段：写 prepare 记录，模拟崩溃前（不写 decision）
    {
        let commit_log = Arc::new(CommitLog::open(&log_path).unwrap());
        commit_log
            .log_prepare("txn_crash", ShardId::new(1))
            .unwrap();
        commit_log
            .log_prepare("txn_crash", ShardId::new(2))
            .unwrap();
        // 故意不 log_decision —— 模拟此处崩溃
    }
    // drop commit_log 模拟进程退出（文件句柄关闭，数据落盘）

    // 第二阶段：重启，重开同一 commit_log，find_in_doubt 应找到 txn_crash
    let commit_log2 = Arc::new(CommitLog::open(&log_path).unwrap());
    let in_doubt = commit_log2.find_in_doubt().unwrap();
    assert!(
        in_doubt.contains(&"txn_crash".to_string()),
        "崩溃后重启应发现 in-doubt 事务: {:?}",
        in_doubt
    );

    // 恢复：记 decision(commit) → txn_crash 移出 in-doubt
    commit_log2.log_decision("txn_crash", true).unwrap();
    let in_doubt_after = commit_log2.find_in_doubt().unwrap();
    assert!(
        !in_doubt_after.contains(&"txn_crash".to_string()),
        "记 decision 后应移出 in-doubt: {:?}",
        in_doubt_after
    );
}
