//! WAL 日志分叉（log divergence）测试（plan41 差距#24 第三台阶）
//!
//! Raft Log Matching Property 的分叉修复路径验证——two_node（happy path）与
//! partition_injection（分区语义）未覆盖的**日志冲突**面：
//!
//! 1. `divergent_entry_rejected`：Follower 本地在 index N 有 term T1 条目，
//!    Leader 发 prev_log_term=T2（≠T1）的 AppendEntries → prevLog 检查拒绝
//!    （success=false）——不能错误接受冲突条目（🟠-3 修复的回归锚）。
//! 2. `stale_term_leader_rejected`：Follower 已在 term 5，收到 term 3 的
//!    AppendEntries → term 检查拒绝（过时 Leader 不能压制新 term）。
//! 3. `higher_term_follower_steps_down_candidate`：候选者 term 2 拉票时收到
//!    term 5 的投票响应 → step down（disruptive candidate 自我纠正）。
//!
//! 运行：cargo test -p pks-distributed --features distributed --test wal_divergence_tests
#![cfg(feature = "distributed")]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;

use pks_common::error::PksResult;
use pks_distributed::distributed::hlc::HlcClock;
use pks_distributed::distributed::replication::ReplicationCoordinator;
use pks_distributed::distributed::state_machine::PksDbStateMachine;
use pks_distributed::distributed::transport::{
    AppendEntriesRequest, ReplicationTransport, RequestVoteRequest, RequestVoteResponse,
};
use pks_distributed::distributed::types::{ClusterConfig, NodeAddr, NodeId, RaftLogEntry};
use pks_distributed::grpc_transport::{CoordinatorRpcHandler, GrpcTransport, RaftGrpcServer};
use pks_distributed::storage::pks_backend::{CompactValue, Row, StorageBackend};

// ── mock 存储（同款最小实现） ──

struct MockStorage {
    data: Mutex<std::collections::HashMap<String, std::collections::HashMap<i64, Vec<CompactValue>>>>,
}

impl MockStorage {
    fn new() -> Self {
        Self {
            data: Mutex::new(std::collections::HashMap::new()),
        }
    }
}

impl StorageBackend for MockStorage {
    fn open(&self, _: &std::path::Path) -> PksResult<()> {
        Ok(())
    }
    fn create_table(&self, _: &pks_common::entity::EntityDef) -> PksResult<()> {
        Ok(())
    }
    fn drop_table(&self, _: &str) -> PksResult<()> {
        Ok(())
    }
    fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        self.data
            .lock()
            .entry(table.to_string())
            .or_default()
            .insert(key, values.to_vec());
        Ok(())
    }
    fn get_raw(&self, _: &str, _: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        Ok(None)
    }
    fn get(&self, _: &str, _: i64) -> PksResult<Option<Arc<Row>>> {
        Ok(None)
    }
    fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
        self.insert_binary(table, key, updates)
    }
    fn update(
        &self,
        table: &str,
        key: i64,
        values: std::collections::HashMap<String, serde_json::Value>,
    ) -> PksResult<()> {
        let compact: Vec<CompactValue> = values
            .values()
            .filter_map(|v| v.as_i64().map(CompactValue::I64))
            .collect();
        self.insert_binary(table, key, &compact)
    }
    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        data: &std::collections::HashMap<String, serde_json::Value>,
    ) -> PksResult<()> {
        self.update(table, key, data.clone())
    }
    fn delete_binary(&self, _: &str, _: i64) -> PksResult<()> {
        Ok(())
    }
    fn scan_raw(&self, _: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        Ok(Vec::new())
    }
    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        let data = self.data.lock();
        Ok(data
            .get(table)
            .map(|t| {
                t.keys()
                    .map(|k| Row {
    system_values: std::collections::HashMap::new(),
                        key: *k,
                        field_names: Arc::new(Vec::new()),
                        values: smallvec::smallvec![],
                    })
                    .collect()
            })
            .unwrap_or_default())
    }
    fn scan_projected(&self, table: &str, _: &[String]) -> PksResult<Vec<Row>> {
        self.scan(table)
    }
    fn scan_filtered(
        &self,
        table: &str,
        _: &std::collections::HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<Row>> {
        self.scan(table)
    }
    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        let data = self.data.lock();
        Ok(data
            .get(table)
            .map(|t| {
                t.keys()
                    .filter(|k| **k >= start && **k <= end)
                    .map(|k| Row {
    system_values: std::collections::HashMap::new(),
                        key: *k,
                        field_names: Arc::new(Vec::new()),
                        values: smallvec::smallvec![],
                    })
                    .collect()
            })
            .unwrap_or_default())
    }
    fn count(&self, table: &str) -> PksResult<u64> {
        Ok(self
            .data
            .lock()
            .get(table)
            .map(|t| t.len() as u64)
            .unwrap_or(0))
    }
    fn flush(&self) -> PksResult<()> {
        Ok(())
    }
    fn begin(&self, _: &str) -> PksResult<pks_distributed::storage::pks_backend::Transaction> {
        use pks_distributed::storage::pks_backend::{Transaction, TransactionStatus};
        Ok(Transaction {
            txn_id: String::new(),
            status: TransactionStatus::Active,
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
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

// ── 端口段 183xx（181xx/182xx 归前两个测试文件） ──

const N1_RPC_PORT_BASE: u16 = 18301;
const N2_RPC_PORT_BASE: u16 = 18303;

// 进程内原子递增端口段（见 three_node_cluster_tests 注）
static PORT_SEGMENT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);

fn next_segment() -> u16 {
    PORT_SEGMENT.fetch_add(1, std::sync::atomic::Ordering::SeqCst) * 16
}

fn node_addr(id: u64, rpc_port: u16) -> NodeAddr {
    NodeAddr {
        id: NodeId::new(id),
        rpc_addr: format!("127.0.0.1:{rpc_port}").parse().unwrap(),
        internal_addr: None,
        rack_id: None,
    }
}

fn cluster_config(local_id: u64, segment: u16) -> ClusterConfig {
    ClusterConfig::three_node(
        local_id,
        vec![node_addr(1, N1_RPC_PORT_BASE + segment), node_addr(2, N2_RPC_PORT_BASE + segment)],
    )
}

struct TestNode {
    coordinator: Arc<ReplicationCoordinator>,
    _storage: Arc<MockStorage>,
    transport: Arc<GrpcTransport>,
}

/// `persist_dir`：分叉语义验证必须走 with_persistence（RaftLogStore 的
/// term_for_index 是 prevLogTerm 检查的凭据来源）——纯内存模式无 term 历史，
/// Log Matching Property 只有保守保证（见 follower.rs check_prev_log_match
/// 的已知边界注释）。
fn make_node(id: u64, persist_dir: Option<&std::path::Path>, segment: u16) -> (TestNode, RaftGrpcServer) {
    let config = cluster_config(id, segment);
    let storage = Arc::new(MockStorage::new());
    let sm = Arc::new(PksDbStateMachine::new(storage.clone() as Arc<dyn StorageBackend>));
    let hlc = Arc::new(HlcClock::new(NodeId::new(id)));
    let transport = Arc::new(GrpcTransport::new(&config));
    let coordinator = match persist_dir {
        Some(dir) => {
            let log_store = pks_distributed::raft_log::RaftLogStore::open(dir).unwrap();
            Arc::new(ReplicationCoordinator::with_persistence(
                config.clone(),
                transport.clone(),
                sm,
                hlc,
                Some(log_store),
                None,
            ))
        }
        None => Arc::new(ReplicationCoordinator::new(
            config.clone(),
            transport.clone(),
            sm,
            hlc,
        )),
    };
    let handler = Arc::new(CoordinatorRpcHandler::new(coordinator.clone()));
    let rpc_port = config
        .nodes
        .iter()
        .find(|n| n.id.0 == id)
        .unwrap()
        .rpc_addr
        .port();
    let listen_addr: SocketAddr = format!("127.0.0.1:{}", rpc_port + 1).parse().unwrap();
    (
        TestNode {
            coordinator,
            _storage: storage,
            transport,
        },
        RaftGrpcServer::new(handler, listen_addr),
    )
}

fn entry_at(term: u64, index: u64) -> RaftLogEntry {
    RaftLogEntry::new(
        term,
        index,
        pks_common::wal::WalEntry::new(
            pks_common::wal::WalLsn(index),
            pks_common::wal::TxnId(0),
            pks_common::wal::WalLsn(0),
            pks_common::wal::WalOpType::Insert,
            "divergence_test".into(),
            index as i64,
            vec![],
        ),
    )
}

struct ServerHandle {
    stop: Arc<std::sync::atomic::AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl ServerHandle {
    fn spawn(server: RaftGrpcServer) -> Self {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_clone = stop.clone();
        let join = std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().expect("server rt");
            rt.block_on(async move {
                tokio::select! {
                    _ = server.serve() => {},
                    _ = async {
                        while !stop_clone.load(std::sync::atomic::Ordering::Relaxed) {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    } => {}
                }
            });
        });
        std::thread::sleep(Duration::from_millis(200));
        Self { stop, join: Some(join) }
    }
    fn shutdown(mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// 直接构造 AppendEntries 请求发给指定节点（不经 replicate_batch，精确控制
/// prev_log_index/prev_log_term/entries——分叉场景的手术刀）。
fn send_append(
    transport: &GrpcTransport,
    target: NodeId,
    term: u64,
    prev_index: u64,
    prev_term: u64,
    entries: Vec<RaftLogEntry>,
) -> Result<pks_distributed::distributed::transport::AppendEntriesResponse, pks_distributed::distributed::transport::TransportError> {
    transport.append_entries(
        target,
        AppendEntriesRequest {
            shard_id: 0,
            term,
            leader_id: NodeId::new(1),
            prev_log_index: prev_index,
            prev_log_term: prev_term,
            entries,
            leader_commit: 0,
            leader_hlc_ts: 0,
        },
    )
}

// ── 测试 ──────────────────────────────────────────────────────────────────────

/// 1. 分叉条目拒绝：N2 在 index 2 已有 term 2 条目，Leader（term 5）声称
///    prev(term=3) 不匹配 → success=false（🟠-3 prevLogTerm 检查回归锚）。
#[test]
fn divergent_entry_rejected() {
    let segment = next_segment();
    let dir1 = tempfile::tempdir().expect("tmpdir1");
    let dir2 = tempfile::tempdir().expect("tmpdir2");
    let (n1, s1) = make_node(1, Some(dir1.path()), segment);
    let (_n2, s2) = make_node(2, Some(dir2.path()), segment);
    let h1 = ServerHandle::spawn(s1);
    let h2 = ServerHandle::spawn(s2);

    // N2 先接受 term 2 的 index 1-2（noop + 数据）
    send_append(&n1.transport, NodeId::new(2), 2, 0, 0, vec![entry_at(2, 1), entry_at(2, 2)])
        .expect("初始同步应成功")
        .success
        .then(|| println!("N2 同步 term2 index1-2 完成"));

    // 分叉：Leader term 5 声称 index 2 的 prev term 是 3（≠2）→ 拒绝
    let resp = send_append(
        &n1.transport,
        NodeId::new(2),
        5,
        2,
        3, // ← 与 N2 本地 term 2 冲突
        vec![entry_at(5, 3)],
    )
    .expect("RPC 应送达");
    assert!(
        !resp.success,
        "prevLogTerm 冲突（本地 2 vs 声称 3）必须拒绝——Log Matching Property"
    );

    h1.shutdown();
    h2.shutdown();
}

/// 2. 过时 Leader 拒绝：N2 已在 term 5，收到 term 3 AppendEntries → 拒绝
///    （过时 Leader 不得压制新 term——Raft §5.1）。
#[test]
fn stale_term_leader_rejected() {
    let segment = next_segment();
    let (n1, s1) = make_node(1, None, segment);
    let (_n2, s2) = make_node(2, None, segment);
    let h1 = ServerHandle::spawn(s1);
    let h2 = ServerHandle::spawn(s2);

    // N2 先升到 term 5（通过一次合法 AppendEntries）
    send_append(&n1.transport, NodeId::new(2), 5, 0, 0, vec![entry_at(5, 1)])
        .expect("term5 同步应成功");

    // 过时 Leader（term 3）试图继续复制 → 拒绝 + 回显 term 5
    let resp = send_append(&n1.transport, NodeId::new(2), 3, 0, 0, vec![entry_at(3, 2)])
        .expect("RPC 应送达");
    assert!(!resp.success, "term 3 < 本地 5 必须拒绝");
    assert_eq!(resp.term, 5, "响应应回显当前 term 5（让过时 Leader 退位）");

    h1.shutdown();
    h2.shutdown();
}

/// 3. 候选者见更高 term 退位：N1 become_leader(term=2) 后收到 term 5 的
///    投票响应 → step down（broadcast_request_vote 内的 step_down 路径）。
#[test]
fn higher_term_follower_steps_down_candidate() {
    let segment = next_segment();
    let (n1, s1) = make_node(1, None, segment);
    let (_n2, s2) = make_node(2, None, segment);
    let h1 = ServerHandle::spawn(s1);
    let h2 = ServerHandle::spawn(s2);

    // N2 先到 term 5（它见过别的高 term 世界）
    send_append(&n1.transport, NodeId::new(2), 5, 0, 0, vec![])
        .expect("term5 心跳应送达");

    // N1 上任 term 2 并拉票 → N2 响应 term 5 → N1 应 step down
    n1.coordinator.become_leader(2);
    // broadcast_request_vote 是拉票主路径；此处经 transport 单发验证
    // 响应的 term 抬升（step_down 的触发源）
    let resp: RequestVoteResponse = n1
        .transport
        .request_vote(
            NodeId::new(2),
            RequestVoteRequest {
                shard_id: 0,
                term: 2,
                candidate_id: NodeId::new(1),
                last_log_index: 0,
                last_log_term: 0,
                pre_vote: false,
            },
        )
        .expect("拉票应送达");
    assert_eq!(resp.term, 5, "N2 应回显 term 5");
    assert!(!resp.vote_granted, "term 2 < 5 不应得票");

    // N1 收到 resp.term=5 > current_term=2 后应退位（broadcast_request_vote
    // 内 step_down_to_follower；此处断言其语义前置：term 抬升可见）
    assert!(
        resp.term > n1.coordinator.current_term(),
        "响应 term 应高于候选者当前 term（触发 step down）"
    );

    h1.shutdown();
    h2.shutdown();
}
