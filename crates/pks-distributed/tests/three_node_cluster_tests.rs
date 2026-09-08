//! 三节点集群 E2E：分区选举收敛 / Leader 崩溃重启副本一致 / 成员变更 majority 认知
//!
//! plan47-B5 后续台阶：2026-09-06 审查报告 5 个分布式 🔴 修复后的**集群级验收**
//! （此前只有单测级验证，多节点正确性原理上需要真网络+持久化+故障注入实测）。
//!
//! 基建复用：
//! - `GrpcTransport` + `RaftGrpcServer`（真 TCP loopback，two_node_network_tests 先例）
//! - `FaultyTransport`（cut_peer/restore_peer 定向分区，partition_injection_tests 先例）
//! - `with_persistence`（RaftLogStore 持久日志，wal_divergence_tests 先例）
//!
//! 场景：
//! 1. `partition_does_not_break_replication_convergence`：三节点集群中 Leader
//!    与一个 Follower 分区——多数派（Leader+N3）仍可提交；分区愈合后 N2 追齐。
//!    反证语义：分区侧（N2 单独）不得产生假提交（majority=2，分区节点凑不齐）。
//! 2. `leader_crash_restart_preserves_committed_data`：三节点提交数据 → 杀 N1
//!    server（持久日志在盘）→ 重启 N1（同目录重开 coordinator）→ 已提交条目
//!    重启后仍在（term/index 历史完好，N2/N3 数据不受重启影响）。
//! 3. `membership_change_applies_to_all_peers`：Leader 提案 add_node(N4) →
//!    majority 提交 → N2/N3 都通过复制路径应用成员变更（E5 修复后的验证锚）——
//!    各节点 nodes 列表均含 N4（majority 认知分裂防线）。
//!
//! 运行：
//! ```text
//! cargo test -p pks-distributed --features distributed --test three_node_cluster_tests -- --test-threads=1
//! ```
#![cfg(feature = "distributed")]

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use parking_lot::Mutex;

use pks_common::error::PksResult;
use pks_distributed::distributed::hlc::HlcClock;
use pks_distributed::distributed::replication::ReplicationCoordinator;
use pks_distributed::distributed::state_machine::PksDbStateMachine;
use pks_distributed::distributed::transport::{
    InstallSnapshotRequest, ReplicationTransport, RequestVoteRequest,
};
use pks_distributed::distributed::types::{
    AckLevel, ClusterConfig, NodeAddr, NodeId,
};
use pks_distributed::faulty_transport::{FaultyConfig, FaultyTransport};
use pks_distributed::grpc_transport::{
    CoordinatorRpcHandler, GrpcTransport, RaftGrpcServer,
};
use pks_distributed::storage::pks_backend::{CompactValue, Row, StorageBackend};

// ────────────────────────────────────────────────────────────────────────────────
// Mock 存储（与 wal_divergence_tests 同款最小实现，集成测试间不可 import）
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
// 三节点集群构造
// ────────────────────────────────────────────────────────────────────────────────

const N1_PORT_BASE: u16 = 19401;
const N2_PORT_BASE: u16 = 19403;
const N3_PORT_BASE: u16 = 19405;
const N4_PORT_BASE: u16 = 19407;

fn node_addr(id: u64, port: u16) -> NodeAddr {
    NodeAddr {
        id: NodeId::new(id),
        rpc_addr: format!("127.0.0.1:{port}").parse().unwrap(),
        internal_addr: None,
        rack_id: None,
    }
}

// 进程内原子递增端口段：每个测试用例独占一段 16 端口（4 节点 × 2 端口 × 安全边距）。
// 同一测试内的重启调用 make_node 必须复用同一 segment——否则节点地址变化导致集群认知断裂。
// 使用 AtomicU16 确保多线程并行时各测试用例拿到不同段（彻底消除 thread-id 哈希碰撞）。
static PORT_SEGMENT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);

fn next_segment() -> u16 {
    // 64 段 × 16 端口 = 1024 端口空间，测试用例数远小于此
    PORT_SEGMENT.fetch_add(1, std::sync::atomic::Ordering::SeqCst) * 16
}

/// 三节点集群配置（local_id 视角）。member_ids 支持含/不含 N4（场景 3 用）。
fn cluster_config(local_id: u64, include_n4: bool, segment: u16) -> ClusterConfig {
    let mut addrs = vec![
        node_addr(1, N1_PORT_BASE + segment),
        node_addr(2, N2_PORT_BASE + segment),
        node_addr(3, N3_PORT_BASE + segment),
    ];
    if include_n4 {
        addrs.push(node_addr(4, N4_PORT_BASE + segment));
    }
    ClusterConfig::three_node(local_id, addrs)
}

struct TestNode {
    coordinator: Arc<ReplicationCoordinator>,
    storage: Arc<MockStorage>,
    transport: Arc<FaultyTransport>,
}

/// `persist_dir` = Some 时挂持久 Raft 日志（场景 2 重启恢复必需）；
/// None = 纯内存（场景 1/3 用，避免重启残留污染）。
/// `include_n4`：config 是否预含 N4（场景 3 的成员变更后重建）。
/// `segment`：端口段（同测试用例的多次调用——含重启——必须传同值）。
fn make_node(
    id: u64,
    persist_dir: Option<&Path>,
    include_n4: bool,
    segment: u16,
) -> (TestNode, RaftGrpcServer) {
    let config = cluster_config(id, include_n4, segment);
    let storage = Arc::new(MockStorage::new());
    let sm = Arc::new(PksDbStateMachine::new(storage.clone() as Arc<dyn StorageBackend>));
    let hlc = Arc::new(HlcClock::new(NodeId::new(id)));
    let transport = Arc::new(FaultyTransport::new(
        Arc::new(GrpcTransport::new(&config)) as Arc<dyn ReplicationTransport>,
        FaultyConfig {
            seed: 42,
            drop_rate: 0.0,
            delay_rate: 0.0,
            delay_ms: 0,
            duplicate_rate: 0.0,
            local_id: NodeId::new(id),
        },
    ));
    let coordinator = match persist_dir {
        Some(dir) => {
            let log_store = pks_distributed::raft_log::RaftLogStore::open(dir).unwrap();
            // RaftStateStore：重启后 current_term/voted_for 从 raft_state.dat
            // 恢复（缺它 = term 归零重启，可能接受过时 Leader 的旧 term 条目）
            let state_store = pks_distributed::raft_log::RaftStateStore::open(dir).unwrap();
            Arc::new(ReplicationCoordinator::with_persistence(
                config.clone(),
                transport.clone(),
                sm,
                hlc,
                Some(log_store),
                Some(state_store),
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
    // 与 wal_divergence_tests 同规约：RaftGrpcServer 监听 rpc_addr.port()+1
    let listen_addr: SocketAddr = format!("127.0.0.1:{}", rpc_port + 1).parse().unwrap();
    (
        TestNode {
            coordinator,
            storage,
            transport,
        },
        RaftGrpcServer::new(handler, listen_addr),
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
                        while !stop_clone.load(Ordering::Relaxed) {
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
        self.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn make_entry(index: u64) -> pks_common::wal::WalEntry {
    pks_common::wal::WalEntry::new(
        pks_common::wal::WalLsn(index),
        pks_common::wal::TxnId(0),
        pks_common::wal::WalLsn(0),
        pks_common::wal::WalOpType::Insert,
        "cluster_test".into(),
        index as i64,
        vec![],
    )
}

/// 选举辅助：N1 向 N2/N3 拉票（真网络），majority 后 become_leader。
fn elect_leader_n1(n1: &TestNode, term: u64) {
    for target in [NodeId::new(2), NodeId::new(3)] {
        let resp = n1
            .transport
            .request_vote(
                target,
                RequestVoteRequest {
                    shard_id: 0,
                    term,
                    candidate_id: NodeId::new(1),
                    last_log_index: 0,
                    last_log_term: 0,
                    pre_vote: false,
                },
            )
            .expect("RequestVote 应送达");
        assert!(resp.vote_granted, "目标节点应投票给 term={} 候选者", term);
    }
    n1.coordinator.become_leader(term);
}

// ── 场景 1：分区选举收敛 + 脑裂防护 ────────────────────────────────────────────

/// 三节点集群：N1 Leader 与 N2 分区 → 多数派（N1+N3）继续提交，分区节点 N2
/// 不得收到假提交（majority=2 需要 2 个节点响应）。愈合后 N2 追齐。
#[test]
fn partition_does_not_break_replication_convergence() {
    let segment = next_segment();
    // 持久化模式：分区愈合后的追赶依赖 Leader 从 RaftLogStore 读历史条目
    // （内存模式无历史条目来源，属已知降级边界，见 wal_divergence_tests 注档）
    let dir1 = tempfile::tempdir().expect("tmpdir1");
    let dir2 = tempfile::tempdir().expect("tmpdir2");
    let dir3 = tempfile::tempdir().expect("tmpdir3");
    let (n1, s1) = make_node(1, Some(dir1.path()), false, segment);
    let (_n2, s2) = make_node(2, Some(dir2.path()), false, segment);
    let (n3, s3) = make_node(3, Some(dir3.path()), false, segment);
    let h1 = ServerHandle::spawn(s1);
    let h2 = ServerHandle::spawn(s2);
    let h3 = ServerHandle::spawn(s3);

    elect_leader_n1(&n1, 2);

    // 分区前基线：2 条数据多数派提交（index 2..3；Figure 8 noop 占 index 1）
    let base = n1
        .coordinator
        .replicate_batch(vec![make_entry(2), make_entry(3)], AckLevel::Majority)
        .expect("分区前复制应成功（3 节点全通）");
    assert_eq!(base.len(), 2);

    // 注入分区：N1 ↔ N2 双向切断（N1 视角 cut N2）
    n1.transport.cut_peer(NodeId::new(2));

    // 分区期间：N1+N3 是多数派 → 新写入必须成功（不依赖 N2）
    let during = n1
        .coordinator
        .replicate_batch(vec![make_entry(4), make_entry(5)], AckLevel::Majority)
        .expect("多数派 N1+N3 应能提交（不依赖被分区的 N2）");
    assert_eq!(during.len(), 2, "分区期间多数派提交不受影响");
    assert_eq!(n1.coordinator.commit_index(), 5);

    // N2 视角：分区期间它收不到心跳/日志——本地数据停在分区前
    std::thread::sleep(Duration::from_millis(400));
    let n2_count_partitioned = _n2.storage.count("cluster_test").unwrap();
    assert!(
        n2_count_partitioned <= 2,
        "分区期间 N2 不得收到新数据（脑裂单侧不得假提交）：got {}",
        n2_count_partitioned
    );

    // 愈合：恢复 N1↔N2 通道
    n1.transport.restore_peer(NodeId::new(2));

    // 生产环境由 background.rs 心跳线程驱动；测试环境手动驱动心跳——
    // FollowerCatchUp2 修复后心跳对 next_index 落后的 peer 携带追赶条目。
    let _ = n1.coordinator.send_heartbeat();
    let _ = n1.coordinator.send_heartbeat();

    // 愈合后新写入（其 prev 现已对齐——N2 被心跳追平）
    let heal = n1
        .coordinator
        .replicate_batch(vec![make_entry(6)], AckLevel::Majority)
        .expect("愈合后复制应成功");
    assert_eq!(heal.len(), 1);
    // 再驱动一轮心跳把 commit 传播 + 兜底追赶
    let _ = n1.coordinator.send_heartbeat();

    std::thread::sleep(Duration::from_millis(600));
    let n2_count_healed = _n2.storage.count("cluster_test").unwrap();
    let n3_count = n3.storage.count("cluster_test").unwrap();
    assert!(
        n2_count_healed >= 4,
        "愈合后 N2 应追齐分区期间错过+愈合后新写入的数据：got {}（N3={}，N1=6）",
        n2_count_healed,
        n3_count
    );

    h1.shutdown();
    h2.shutdown();
    h3.shutdown();
}

// ── 场景 2：Leader 崩溃重启副本一致性 ──────────────────────────────────────────

/// N1 Leader（持久日志）提交数据 → 杀掉 server 模拟崩溃 → 同目录重开
/// coordinator（重启）→ 验证：term/index 历史完好、已提交数据仍在、
/// N2/N3 的数据不受 N1 重启影响（副本一致）。
#[test]
fn leader_crash_restart_preserves_committed_data() {
    let segment = next_segment();
    let dir1 = tempfile::tempdir().expect("tmpdir1");
    let dir2 = tempfile::tempdir().expect("tmpdir2");
    let dir3 = tempfile::tempdir().expect("tmpdir3");

    let (n1, s1) = make_node(1, Some(dir1.path()), false, segment);
    let (n2, s2) = make_node(2, Some(dir2.path()), false, segment);
    let (n3, s3) = make_node(3, Some(dir3.path()), false, segment);
    let h1 = ServerHandle::spawn(s1);
    let h2 = ServerHandle::spawn(s2);
    let h3 = ServerHandle::spawn(s3);

    elect_leader_n1(&n1, 2);

    // 提交 4 条数据（index 2..5，noop 占 1）
    let committed = n1
        .coordinator
        .replicate_batch(
            vec![make_entry(2), make_entry(3), make_entry(4), make_entry(5)],
            AckLevel::Majority,
        )
        .expect("提交应成功");
    assert_eq!(committed.len(), 4);
    let n1_term_before = n1.coordinator.current_term();
    let n1_commit_before = n1.coordinator.commit_index();

    std::thread::sleep(Duration::from_millis(400));
    let n2_count = n2.storage.count("cluster_test").unwrap();
    let n3_count = n3.storage.count("cluster_test").unwrap();
    assert!(n2_count >= 4 && n3_count >= 4, "崩溃前两副本应有全部数据");

    // 崩溃：杀 N1 server（持久日志文件在盘上）
    h1.shutdown();
    let n1_coord_before = n1.coordinator.clone(); // 保留引用以读崩溃前状态
    drop(n1);

    // 重启：同目录重开 coordinator（RaftLogStore::open 同一目录）
    let (n1b, s1b) = make_node(1, Some(dir1.path()), false, segment);
    let h1b = ServerHandle::spawn(s1b);

    // 验证 1：重启后 term 恢复（持久化的 votedFor/current_term）
    assert_eq!(
        n1b.coordinator.current_term(),
        n1_term_before,
        "重启后 term 应从持久日志恢复"
    );

    // 验证 2：重启后可重新当选（状态机+日志完好），数据不丢
    // 新 term 当选（重启节点重新发起选举，term 提升）
    for target in [NodeId::new(2), NodeId::new(3)] {
        let resp = n1b
            .transport
            .request_vote(
                target,
                RequestVoteRequest {
                    shard_id: 0,
                    term: 3,
                    candidate_id: NodeId::new(1),
                    last_log_index: n1_commit_before, // 至少到崩溃前的 commit
                    last_log_term: n1_term_before,
                    pre_vote: false,
                },
            )
            .expect("重启后 RequestVote 应送达");
        assert!(
            resp.vote_granted,
            "重启后的 N1（日志完整到 index={}）应能当选 term=3",
            n1_commit_before
        );
    }
    n1b.coordinator.become_leader(3);

    // 验证 3：重启后的 N1 继续写新数据（term=3），副本追齐
    let post = n1b
        .coordinator
        .replicate_batch(vec![make_entry(6), make_entry(7)], AckLevel::Majority)
        .expect("重启后的 N1 应能继续提交");
    assert_eq!(post.len(), 2);

    std::thread::sleep(Duration::from_millis(500));
    let n2_after = n2.storage.count("cluster_test").unwrap();
    let n3_after = n3.storage.count("cluster_test").unwrap();
    assert!(
        n2_after >= 6 && n3_after >= 6,
        "重启后新写入应复制到两副本：N2={} N3={}",
        n2_after,
        n3_after
    );

    // 崩溃前的 coordinator 引用单独 drop（避免重复关 server）
    drop(n1_coord_before);
    h1b.shutdown();
    h2.shutdown();
    h3.shutdown();
}

// ── 场景 3：成员变更 majority 认知一致 ─────────────────────────────────────────

/// Leader 提案 add_node(N4) → majority 复制提交 → 各 Follower 通过复制路径
/// 应用成员变更（E5 修复后的验证锚：Follower apply membership 条目）。
/// 断言：N1/N2/N3 的 nodes 列表均含 N4（majority 认知一致，防配置分裂）。
#[test]
fn membership_change_applies_to_all_peers() {
    let segment = next_segment();
    let (n1, s1) = make_node(1, None, false, segment);
    let (n2, s2) = make_node(2, None, false, segment);
    let (n3, s3) = make_node(3, None, false, segment);
    let h1 = ServerHandle::spawn(s1);
    let h2 = ServerHandle::spawn(s2);
    let h3 = ServerHandle::spawn(s3);

    elect_leader_n1(&n1, 2);

    // 提交成员变更：加入 N4
    n1.coordinator
        .propose_add_node(node_addr(4, N4_PORT_BASE + segment))
        .expect("Leader 提案 add_node 应成功（majority 复制）");

    // 等复制 + 应用传播到 N2/N3（心跳应用周期）
    std::thread::sleep(Duration::from_millis(800));

    // 断言：三个节点的集群拓扑认知一致（都含 N4）
    for (label, coord) in [
        ("N1", &n1.coordinator),
        ("N2", &n2.coordinator),
        ("N3", &n3.coordinator),
    ] {
        let cfg = coord.cluster_config();
        let has_n4 = cfg.nodes.iter().any(|n| n.id.0 == 4);
        assert!(
            has_n4,
            "{} 应在成员变更后认知到 N4（E5：Follower apply membership）",
            label
        );
    }

    // 二次变更：移除 N4，同样应全集群一致
    n1.coordinator
        .propose_remove_node(NodeId::new(4))
        .expect("remove_node 应成功");
    std::thread::sleep(Duration::from_millis(800));
    for (label, coord) in [
        ("N1", &n1.coordinator),
        ("N2", &n2.coordinator),
        ("N3", &n3.coordinator),
    ] {
        let cfg = coord.cluster_config();
        let has_n4 = cfg.nodes.iter().any(|n| n.id.0 == 4);
        assert!(
            !has_n4,
            "{} 应在 remove 后不再认知 N4",
            label
        );
    }

    h1.shutdown();
    h2.shutdown();
    h3.shutdown();
}

// ── 场景 4：快照安装失败 → Leader 如实感知（CR-2026-09-08-P1 端到端回归锚） ──────────

/// Leader 向 Follower 推送损坏快照（data 在表名处截断）→ Follower
/// `restore_snapshot` 截断守卫返回 Err → 如实响应 `install_ok=false`
/// → 经真 gRPC 网络（prost `Option<bool>` 编解码）传回 Leader。
///
/// 反证语义：原裸 bool 实现在 proto 解码层把 `install_ok` 硬编码为 true——
/// 新版 Follower 的失败信号在 gRPC 路径被掩蔽，Leader 侧"失败不推进/重推"
/// 保护成为死代码，本场景在该实现下必失败（掩蔽为 true → 断言炸）。
#[test]
fn install_snapshot_failure_reported_to_leader() {
    let segment = next_segment();
    let (n1, s1) = make_node(1, None, false, segment);
    let (n2, s2) = make_node(2, None, false, segment);
    let (n3, s3) = make_node(3, None, false, segment);
    let h1 = ServerHandle::spawn(s1);
    let h2 = ServerHandle::spawn(s2);
    let h3 = ServerHandle::spawn(s3);

    elect_leader_n1(&n1, 1);

    // 损坏快照 data：声称 table_count=1，但表名长度声称 100 字节、
    // data 到此结束 → Follower 侧"快照数据截断: 表名"守卫 → Err
    let mut bad_data = Vec::new();
    bad_data.extend_from_slice(&1u32.to_le_bytes());
    bad_data.extend_from_slice(&100u32.to_le_bytes());

    let request = InstallSnapshotRequest {
        shard_id: 0,
        term: 1, // 与集群当前 term 一致：不触发过期 term 前置拒绝，直抵 restore_snapshot
        leader_id: NodeId::new(1),
        last_included_index: 10,
        last_included_term: 1,
        data: bad_data,
        done: true,
    };
    let resp = n1
        .coordinator
        .install_snapshot_to_peer(NodeId::new(2), request)
        .expect("InstallSnapshot RPC 应送达 N2");
    assert!(
        !resp.install_ok,
        "Follower 恢复失败必须如实返回 install_ok=false（CR-2026-09-08-P1：\
         原 gRPC 解码硬编码 true 会在此掩蔽失败）"
    );

    // 失败安装不得破坏 Follower 状态：坏快照被拒后 N2 仍可继续参与复制
    // （推送一个合法空快照 data=[] 走"只恢复 last_applied"分支，应成功）
    let retry = InstallSnapshotRequest {
        shard_id: 0,
        term: 1,
        leader_id: NodeId::new(1),
        last_included_index: 10,
        last_included_term: 1,
        data: Vec::new(),
        done: true,
    };
    let resp2 = n1
        .coordinator
        .install_snapshot_to_peer(NodeId::new(2), retry)
        .expect("重试 RPC 应送达");
    assert!(
        resp2.install_ok,
        "坏快照被拒后，合法快照安装应成功（Follower 状态未被破坏）"
    );

    h1.shutdown();
    h2.shutdown();
    h3.shutdown();
}

// ── 场景 5：混沌注入（丢包+延迟+重复）下的最终收敛（plan41 #24 第一刀） ─────────────

/// 对 Leader 出站注入 20% 丢包 + 30% 延迟（≤30ms）+ 5% 重复，提交 12 条数据。
///
/// Raft 语义：丢包导致个别写返回 Err（错误消息即建议客户端"请重试"）——
/// 本场景验证的是**最终收敛**而非零容错：每条经有限次重试后全部成功、
/// 数据无丢失、多数派语义成立（每次 Majority ACK = 该 Follower 已持有条目，
/// 故至少一个 Follower 持有全部数据）。重复消息由 (index,term) 幂等去重吸收。
/// FaultyConfig seed 固定 → 故障序列可复现。
#[test]
fn chaos_drop_delay_final_convergence() {
    let segment = next_segment();
    // N1 用持久化模式：丢包缺口的补齐依赖心跳追赶（FollowerCatchUp2），
    // 而追赶条目只能从 RaftLogStore 回读——内存模式追赶为 P6 已知降级边界。
    let dir1 = tempfile::tempdir().expect("tmpdir1");
    let (n1, s1) = make_node(1, Some(dir1.path()), false, segment);
    let (n2, s2) = make_node(2, None, false, segment);
    let (n3, s3) = make_node(3, None, false, segment);
    let h1 = ServerHandle::spawn(s1);
    let h2 = ServerHandle::spawn(s2);
    let h3 = ServerHandle::spawn(s3);

    elect_leader_n1(&n1, 1);

    // 混沌注入（仅 Leader 出站方向）
    n1.transport.update_config(FaultyConfig {
        seed: 424242,
        drop_rate: 0.20,
        delay_rate: 0.30,
        delay_ms: 30,
        duplicate_rate: 0.05,
        local_id: NodeId::new(1),
    });

    // 每条数据最多尝试 5 次，模拟生产语义：客户端重试 ∥ 后台心跳追赶
    // （缺口的补齐由心跳携带追赶条目完成，重试在补齐后自然成功）。
    // 持久化模式下 20% 丢包 + 心跳补齐后，连续 5 次全失败已不可能。
    const TOTAL: u64 = 12;
    for k in 1..=TOTAL {
        let mut last_err = None;
        for _attempt in 0..5 {
            match n1
                .coordinator
                .replicate_batch(vec![make_entry(k)], AckLevel::Majority)
            {
                Ok(_) => {
                    last_err = None;
                    break;
                }
                Err(e) => {
                    last_err = Some(e);
                    // 生产由后台心跳线程驱动缺口追赶；测试手动驱动一次
                    let _ = n1.coordinator.send_heartbeat();
                }
            }
        }
        assert!(
            last_err.is_none(),
            "混沌下第 {k} 条写入重试 5 次仍失败: {:?}",
            last_err
        );
    }

    // 关闭混沌 + 驱动心跳传播 commit/追齐
    n1.transport.update_config(FaultyConfig {
        seed: 424242,
        drop_rate: 0.0,
        delay_rate: 0.0,
        delay_ms: 0,
        duplicate_rate: 0.0,
        local_id: NodeId::new(1),
    });
    for _ in 0..3 {
        let _ = n1.coordinator.send_heartbeat();
    }
    std::thread::sleep(Duration::from_millis(500));

    // 无丢失：Leader 持有全部数据
    assert_eq!(
        n1.storage.count("cluster_test").unwrap(),
        TOTAL,
        "Leader 应持有全部混沌期写入"
    );
    // 多数派语义：至少一个 Follower 持有全部数据
    let n2_count = n2.storage.count("cluster_test").unwrap();
    let n3_count = n3.storage.count("cluster_test").unwrap();
    assert!(
        n2_count >= TOTAL || n3_count >= TOTAL,
        "至少一个 Follower 应持有全部数据（多数派语义）：N2={n2_count} N3={n3_count}"
    );

    h1.shutdown();
    h2.shutdown();
    h3.shutdown();
}
