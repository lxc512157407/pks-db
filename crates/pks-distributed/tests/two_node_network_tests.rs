//! 双节点 Raft 真实网络链路测试（plan41 §11.3 差距 2 / #24 W3 起步）
//!
//! 现有 `integration_tests.rs` 用 `DirectTransport` 同进程函数直调（零网络栈、
//! 零序列化），混沌/failpoints 全单机。本文件是迈向真实多机的中间台阶：
//! **同一测试进程内起两个 gRPC server（真实 TCP loopback 监听）**，
//! 出站走 `GrpcTransport`（reqwest HTTP/2 + prost 序列化 + 5 字节 gRPC 帧）——
//! 验证"端口绑定/序列化/连接建立/帧编解码/RPC 路由"全链路在真网络上成立。
//!
//! 与多机的差距（后续台阶，不在本测试断言范围）：
//! - 进程/进程隔离（WSL2 双进程或真多机）
//! - 网络分区/脑裂（需 FaultyTransport 或 Toxiproxy 注入）
//! - WAL 分叉/快照恢复链路
//!
//! 验收标准（本文件）：
//! 1. `leader_election_over_network`：N1 become_leader → RequestVote 经真网络
//!    到达 N2，投票响应正确回路。
//! 2. `log_replication_over_network`：replicate_batch(Majority) 经 AppendEntries
//!    真网络落 N2 存储；N1 commit_index 推进；N2 count>0。
//! 3. `leader_failure_detected_over_network`：杀掉 N2 server 后 N1 复制
//!    Follower 侧失败/降级（Unreachable），N1 自身数据仍在（脑裂单机安全面）。
//!
//! 测试同步主体 + server 独立后台线程 runtime（GrpcTransport 用 reqwest
//! blocking 客户端，不能在其 runtime 的异步上下文内 drop——tokio 1.53
//! "Cannot drop a runtime" 冲突实证，故走 std::thread 隔离）。
//!
//! 运行：
//! ```text
//! cargo test -p pks-distributed --features distributed --test two_node_network_tests
//! ```
#![cfg(feature = "distributed")]

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use parking_lot::Mutex;

use pks_common::error::PksResult;
use pks_distributed::distributed::hlc::HlcClock;
use pks_distributed::distributed::replication::ReplicationCoordinator;
use pks_distributed::distributed::state_machine::PksDbStateMachine;
use pks_distributed::distributed::transport::{ReplicationTransport, RequestVoteRequest};
use pks_distributed::distributed::types::{AckLevel, ClusterConfig, NodeAddr, NodeId};
use pks_distributed::grpc_transport::{CoordinatorRpcHandler, GrpcTransport, RaftGrpcServer};
use pks_distributed::storage::pks_backend::{CompactValue, Row, StorageBackend};

// ────────────────────────────────────────────────────────────────────────────────
// 测试用内存 mock 存储（integration_tests.rs 的 TestStorage 是 cfg(test) 私有，
// 集成测试不可见——复制同款最小实现，只实现 count/insert 可观测性）
// ────────────────────────────────────────────────────────────────────────────────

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

// ────────────────────────────────────────────────────────────────────────────────
// 双节点装配
// ────────────────────────────────────────────────────────────────────────────────

/// 测试用端口段：避开 integration_tests 的 18001-18003，用 181xx。
/// N1: rpc 18101（服务监听 internal = rpc+1 = 18102）
/// N2: rpc 18103（服务监听 internal = rpc+1 = 18104）
const N1_RPC_PORT_BASE: u16 = 18101;
const N2_RPC_PORT_BASE: u16 = 18103;

// 进程内原子递增端口段（见 three_node_cluster_tests 注）
static PORT_SEGMENT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);

fn next_segment() -> u16 {
    PORT_SEGMENT.fetch_add(1, std::sync::atomic::Ordering::SeqCst) * 16
}

fn node_addr(id: u64, rpc_port: u16) -> NodeAddr {
    NodeAddr {
        id: NodeId::new(id),
        rpc_addr: format!("127.0.0.1:{rpc_port}").parse().unwrap(),
        internal_addr: None, // GrpcTransport 内部派生 rpc+1；服务端也绑 rpc+1
        rack_id: None,
    }
}

/// 两节点集群配置（three_node 构造器传 2 地址——ClusterConfig.node_count
/// 按 nodes.len() 覆写，多数派=2）
fn cluster_config(local_id: u64, segment: u16) -> ClusterConfig {
    ClusterConfig::three_node(
        local_id,
        vec![node_addr(1, N1_RPC_PORT_BASE + segment), node_addr(2, N2_RPC_PORT_BASE + segment)],
    )
}

struct TestNode {
    coordinator: Arc<ReplicationCoordinator>,
    storage: Arc<MockStorage>,
    transport: Arc<GrpcTransport>,
}

impl TestNode {
    fn new(id: u64, segment: u16) -> (Self, RaftGrpcServer) {
        let config = cluster_config(id, segment);
        let storage = Arc::new(MockStorage::new());
        let sm = Arc::new(PksDbStateMachine::new(storage.clone() as Arc<dyn StorageBackend>));
        let hlc = Arc::new(HlcClock::new(NodeId::new(id)));
        let transport = Arc::new(GrpcTransport::new(&config));
        let coordinator = Arc::new(ReplicationCoordinator::new(
            config.clone(),
            transport.clone(),
            sm,
            hlc,
        ));
        let handler = Arc::new(CoordinatorRpcHandler::new(coordinator.clone()));
        let rpc_port = config
            .nodes
            .iter()
            .find(|n| n.id.0 == id)
            .unwrap()
            .rpc_addr
            .port();
        let listen_addr: SocketAddr = format!("127.0.0.1:{}", rpc_port + 1).parse().unwrap();
        let server = RaftGrpcServer::new(handler, listen_addr);
        (
            Self {
                coordinator,
                storage,
                transport,
            },
            server,
        )
    }
}

fn make_entry(index: u64) -> pks_common::wal::WalEntry {
    pks_common::wal::WalEntry::new(
        pks_common::wal::WalLsn(index),
        pks_common::wal::TxnId(0),
        pks_common::wal::WalLsn(0),
        pks_common::wal::WalOpType::Insert,
        "net_test".into(),
        index as i64,
        vec![],
    )
}

/// server 启动手柄：stop 位 + join handle。server 在独立 std::thread 上跑自己的
/// tokio runtime（与 GrpcTransport blocking 客户端的 runtime drop 语义隔离）。
struct ServerHandle {
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl ServerHandle {
    /// 后台启动 gRPC server（阻塞 accept 循环，stop 位翻转后退出）。
    fn spawn(server: RaftGrpcServer) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = stop.clone();
        let join = std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().expect("server runtime");
            rt.block_on(async move {
                tokio::select! {
                    _ = server.serve() => {},
                    _ = async {
                        while !stop_clone.load(Ordering::Relaxed) {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    } => {}
                }
            });
        });
        // 等 listener 就绪
        std::thread::sleep(Duration::from_millis(200));
        Self { stop, join: Some(join) }
    }

    fn shutdown(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

// ── 测试 ──────────────────────────────────────────────────────────────────────

/// 1. 选举链路：N1 经真网络向 N2 发 RequestVote，得票响应正确。
///    （真实选举序：先拉票后 become_leader——若先 become_leader，其内部 noop
///    会立即经 AppendEntries 推给 N2，N2 日志含 noop(1,term2) 后按 Election
///    Restriction 拒绝 last_log=(0,0) 的旧候选人，属正确语义非 bug。）
#[test]
fn leader_election_over_network() {
    let segment = next_segment();
    let (n1, server1) = TestNode::new(1, segment);
    let (_n2, server2) = TestNode::new(2, segment);

    let h1 = ServerHandle::spawn(server1);
    let h2 = ServerHandle::spawn(server2);

    // 先拉票（真网络 HTTP/2 序列化+传输）：N2 term=0 日志空，应授予 term=2 候选人
    let resp = n1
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
        .expect("RequestVote 经真网络应成功送达 N2");

    assert!(
        resp.vote_granted,
        "N2 应投票给 term=2 的候选者 N1（双方日志均空，Election Restriction 通过）"
    );
    assert_eq!(resp.term, 2, "N2 应升级到 term 2");

    // 2 票（自投+N2）≥ majority(2)，正式上任
    n1.coordinator.become_leader(2);

    h1.shutdown();
    h2.shutdown();
}

/// 2. 日志复制链路：become_leader + replicate_batch 经真网络写 N2 存储。
#[test]
fn log_replication_over_network() {
    let segment = next_segment();
    let (n1, server1) = TestNode::new(1, segment);
    let (n2, server2) = TestNode::new(2, segment);

    let h1 = ServerHandle::spawn(server1);
    let h2 = ServerHandle::spawn(server2);

    n1.coordinator.become_leader(2);

    // 复制 3 条数据（Figure 8 noop 占 index 1 → 数据 index 2..4）
    let entries = (2..=4u64).map(make_entry).collect::<Vec<_>>();
    let committed = n1
        .coordinator
        .replicate_batch(entries, AckLevel::Majority)
        .expect("Majority 复制应成功（2 节点多数派 = 2）");
    assert_eq!(committed.len(), 3, "3 条数据应全部 committed");

    // N1 commit_index 推进（noop=1 + 3 数据 = 4）
    assert_eq!(n1.coordinator.commit_index(), 4);
    // N1 本地已写
    assert_eq!(n1.storage.count("net_test").unwrap(), 3);

    // 等 N2 应用（心跳应用周期）
    std::thread::sleep(Duration::from_millis(500));
    let n2_count = n2.storage.count("net_test").unwrap();
    assert!(
        n2_count >= 3,
        "N2 经真网络应收到并应用 ≥3 条（实际 {n2_count}）"
    );

    h1.shutdown();
    h2.shutdown();
}

/// 3. 故障链路：N2 server 停止后，N1 复制降级（Follower Unreachable），
///    但 N1 自身数据与已提交状态不受影响（单节点脑裂安全面）。
#[test]
fn leader_failure_detected_over_network() {
    let segment = next_segment();
    let (n1, server1) = TestNode::new(1, segment);
    let (_n2, server2) = TestNode::new(2, segment);

    let h1 = ServerHandle::spawn(server1);
    let h2 = ServerHandle::spawn(server2);

    n1.coordinator.become_leader(2);

    // 先确认链路通（复制一条，noop 占 index 1 → 数据 index 2）
    n1.coordinator
        .replicate_batch(vec![make_entry(2)], AckLevel::Majority)
        .expect("故障前复制应成功");

    // 杀掉 N2 server
    h2.shutdown();
    // 等 TCP 半开连接排干 + 端口不可达稳定（reqwest h2 池内旧连接对端已 FIN，
    // 首次复用即会报错；给足窗口让连接池感知死亡）
    std::thread::sleep(Duration::from_millis(500));

    // N1 再复制：Follower 不可达 → Err
    let result = n1
        .coordinator
        .replicate_batch(vec![make_entry(3)], AckLevel::Majority);

    assert!(
        result.is_err(),
        "N2 下线后 Majority 复制应失败（2 节点集群缺 1 不可达）"
    );

    // N1 自身状态：commit_index 停在故障前（=2：noop 1 + 已 commit 数据 1），
    // 故障批未 commit。注：Leader 本地 apply 先于 majority 检查（replicate.rs
    // 设计：本地持久化+apply 先行，uncommitted 条目留在日志由后续覆盖），
    // 故本地 count 可含未 commit 条目——断言口径以 commit_index 为准。
    let commit_idx = n1.coordinator.commit_index();
    assert_eq!(commit_idx, 2, "commit_index 停在故障前 2（故障批未 commit）");
    assert!(
        n1.storage.count("net_test").unwrap() >= 1,
        "故障前已 commit 的 1 条仍在本地"
    );

    h1.shutdown();
}
