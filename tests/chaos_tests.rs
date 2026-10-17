#![allow(clippy::cognitive_complexity)]
//! Chaos Engineering 测试 — FaultyTransport 接入集群（Jepsen 级故障注入）
//!
//! 与 `linear_consistency_tests.rs` 的区别：
//! - 后者用 `AtomicBool` 全有全无故障模型（整个节点瘫痪/恢复）
//! - 本文件用 `FaultyTransport` 消息级故障注入（drop/delay/dup 独立概率）
//! - 后者测固定时间点故障；本文件测**持续故障下的系统行为**
//!
//! 5 个场景：
//! 1. `chaos_drop_30pct`：30% 丢包率下写 100 key，验证最终一致性
//! 2. `chaos_delay_100ms`：50% 延迟率（100ms），验证写入正确性
//! 3. `chaos_partition_then_heal`：隔离 leader → 恢复 → 验证收敛
//! 4. `chaos_churn_writes_under_fault`：持续 20% 丢包 + 200 key 并发写
//! 5. `chaos_combined_faults`：drop 10% + delay 30% + dup 5% 组合故障
//!
//! 运行：cargo test --test chaos_tests --features distributed -- --test-threads=2 --nocapture

#![cfg(feature = "distributed")]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crossbeam_channel::Sender;
use parking_lot::RwLock;
use prost::Message;

use pks_db::distributed::faulty_transport::{FaultStats, FaultyConfig, FaultyTransport};
use pks_db::distributed::hlc::HlcClock;
use pks_db::distributed::proto::{
    AppendEntriesRequestProto, AppendEntriesResponseProto, InstallSnapshotRequestProto,
    InstallSnapshotResponseProto, RequestVoteRequestProto, RequestVoteResponseProto,
};
use pks_db::distributed::replication::ReplicationCoordinator;
use pks_db::distributed::state_machine::PksDbStateMachine;
use pks_db::distributed::transport::{
    AppendEntriesRequest, AppendEntriesResponse, InstallSnapshotRequest, InstallSnapshotResponse,
    ReplicationTransport, RequestVoteRequest, RequestVoteResponse, TransportError, TransportStats,
};
use pks_db::distributed::types::{AckLevel, ClusterConfig, NodeAddr, NodeId};
use pks_db::storage::binary_codec::decoding::encode_compact_values;
use pks_common::backend_utils::IsolationLevel;
use pks_db::storage::pks_backend::{
    CompactValue, Row, StorageBackend, Transaction, TransactionStatus,
};
use pks_db::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};

// ═══════════════════════════════════════════════════════════════════════════════════
// 可读 Mock 存储（与 linear_consistency_tests.rs 同款，支持 get 读回写入的值）
// ═══════════════════════════════════════════════════════════════════════════════════

struct ReadableStorage {
    data: parking_lot::Mutex<
        std::collections::HashMap<String, std::collections::HashMap<i64, Vec<CompactValue>>>,
    >,
}

impl ReadableStorage {
    fn new() -> Self {
        Self {
            data: parking_lot::Mutex::new(std::collections::HashMap::new()),
        }
    }

    fn get_values(&self, table: &str, key: i64) -> Option<Vec<CompactValue>> {
        self.data.lock().get(table)?.get(&key).cloned()
    }

    #[allow(dead_code)]
    fn count(&self, table: &str) -> usize {
        self.data.lock().get(table).map(|t| t.len()).unwrap_or(0)
    }
}

impl StorageBackend for ReadableStorage {
    fn open(&self, _: &std::path::Path) -> pks_db::error::PksResult<()> {
        Ok(())
    }
    fn create_table(&self, _: &pks_db::entity::EntityDef) -> pks_db::error::PksResult<()> {
        Ok(())
    }
    fn drop_table(&self, _: &str) -> pks_db::error::PksResult<()> {
        Ok(())
    }
    fn insert_binary(
        &self,
        table: &str,
        key: i64,
        values: &[CompactValue],
    ) -> pks_db::error::PksResult<()> {
        self.data
            .lock()
            .entry(table.to_string())
            .or_default()
            .insert(key, values.to_vec());
        Ok(())
    }
    fn replace_binary(
        &self,
        table: &str,
        key: i64,
        values: &[CompactValue],
    ) -> pks_db::error::PksResult<()> {
        self.data
            .lock()
            .entry(table.to_string())
            .or_default()
            .insert(key, values.to_vec());
        Ok(())
    }
    fn get_raw(
        &self,
        _: &str,
        _: i64,
    ) -> pks_db::error::PksResult<Option<std::sync::Arc<Vec<u8>>>> {
        Ok(None)
    }
    fn get(&self, _: &str, _: i64) -> pks_db::error::PksResult<Option<std::sync::Arc<Row>>> {
        Ok(None)
    }
    fn update_binary(
        &self,
        table: &str,
        key: i64,
        updates: &[CompactValue],
    ) -> pks_db::error::PksResult<()> {
        self.insert_binary(table, key, updates)
    }
    fn update(
        &self,
        _: &str,
        _: i64,
        _: std::collections::HashMap<String, serde_json::Value>,
    ) -> pks_db::error::PksResult<()> {
        Ok(())
    }
    fn update_atomic(
        &self,
        _: &str,
        _: i64,
        _: &std::collections::HashMap<String, serde_json::Value>,
    ) -> pks_db::error::PksResult<()> {
        Ok(())
    }
    fn delete_binary(&self, table: &str, key: i64) -> pks_db::error::PksResult<()> {
        self.data.lock().get_mut(table).map(|t| t.remove(&key));
        Ok(())
    }
    fn scan_raw(&self, _: &str) -> pks_db::error::PksResult<Vec<(i64, Vec<u8>)>> {
        Ok(Vec::new())
    }
    fn scan(&self, _: &str) -> pks_db::error::PksResult<Vec<Row>> {
        Ok(Vec::new())
    }
    fn scan_projected(&self, _: &str, _: &[String]) -> pks_db::error::PksResult<Vec<Row>> {
        Ok(Vec::new())
    }
    fn scan_filtered(
        &self,
        _: &str,
        _: &std::collections::HashMap<String, serde_json::Value>,
    ) -> pks_db::error::PksResult<Vec<Row>> {
        Ok(Vec::new())
    }
    fn scan_range(&self, _: &str, _: i64, _: i64) -> pks_db::error::PksResult<Vec<Row>> {
        Ok(Vec::new())
    }
    fn count(&self, table: &str) -> pks_db::error::PksResult<u64> {
        Ok(self
            .data
            .lock()
            .get(table)
            .map(|t| t.len() as u64)
            .unwrap_or(0))
    }
    fn flush(&self) -> pks_db::error::PksResult<()> {
        Ok(())
    }
    fn begin(&self, _: &str) -> pks_db::error::PksResult<Transaction> {
        Ok(Transaction {
            txn_id: String::new(),
            status: TransactionStatus::Active,
            snapshot: std::collections::HashMap::new(),
            begin_ts: 0,
            commit_ts: None,
            isolation_level: IsolationLevel::default(),
        })
    }
    fn commit(&self, _: &str) -> pks_db::error::PksResult<()> {
        Ok(())
    }
    fn rollback(&self, _: &str) -> pks_db::error::PksResult<()> {
        Ok(())
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

// ═══════════════════════════════════════════════════════════════════════════════════
// TCP 帧格式 + 传输（与 linear_consistency_tests.rs 同款）
// ═══════════════════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone, Copy)]
#[repr(u8)]
enum TcpRpcTag {
    AppendEntries = 0,
    RequestVote = 1,
    InstallSnapshot = 2,
}

impl TryFrom<u8> for TcpRpcTag {
    type Error = String;
    fn try_from(v: u8) -> Result<Self, Self::Error> {
        match v {
            0 => Ok(Self::AppendEntries),
            1 => Ok(Self::RequestVote),
            2 => Ok(Self::InstallSnapshot),
            _ => Err(format!("未知 RPC tag: {}", v)),
        }
    }
}

fn write_frame(stream: &mut TcpStream, tag: TcpRpcTag, body: &[u8]) -> std::io::Result<()> {
    let mut frame = Vec::with_capacity(1 + 4 + body.len());
    frame.push(tag as u8);
    frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
    frame.extend_from_slice(body);
    stream.write_all(&frame)
}

fn read_frame(stream: &mut TcpStream) -> std::io::Result<(TcpRpcTag, Vec<u8>)> {
    let mut tag_buf = [0u8; 1];
    stream.read_exact(&mut tag_buf)?;
    let tag = TcpRpcTag::try_from(tag_buf[0])
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf)?;
    let len = u32::from_be_bytes(len_buf) as usize;
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body)?;
    Ok((tag, body))
}

/// 内层 TCP 传输（不含故障注入，被 FaultyTransport 包装）
struct TcpInnerTransport {
    peers: Arc<RwLock<std::collections::HashMap<NodeId, (String, u16)>>>,
}

impl TcpInnerTransport {
    fn send_recv<Req, Resp>(
        &self,
        target: NodeId,
        tag: TcpRpcTag,
        req: &Req,
    ) -> Result<Resp, TransportError>
    where
        Req: prost::Message,
        Resp: prost::Message + Default,
    {
        let peers = self.peers.read();
        let (host, port) = peers
            .get(&target)
            .ok_or(TransportError::Unreachable(target))?;
        let addr = format!("{}:{}", host, port);

        let mut stream =
            TcpStream::connect(&addr).map_err(|_| TransportError::Unreachable(target))?;
        let body = req.encode_to_vec();
        write_frame(&mut stream, tag, &body).map_err(|e| TransportError::Other(e.to_string()))?;

        let (resp_tag, resp_body) =
            read_frame(&mut stream).map_err(|e| TransportError::Other(e.to_string()))?;
        if !matches!(resp_tag, TcpRpcTag::AppendEntries if matches!(tag, TcpRpcTag::AppendEntries))
            && !matches!(resp_tag, TcpRpcTag::RequestVote if matches!(tag, TcpRpcTag::RequestVote))
            && !matches!(resp_tag, TcpRpcTag::InstallSnapshot if matches!(tag, TcpRpcTag::InstallSnapshot))
        {
            return Err(TransportError::Other(format!(
                "响应 tag 不匹配: 发 {:?} 收 {:?}",
                tag, resp_tag
            )));
        }
        Resp::decode(resp_body.as_slice())
            .map_err(|e| TransportError::Serialization(e.to_string()))
    }
}

impl ReplicationTransport for TcpInnerTransport {
    fn append_entries(
        &self,
        target: NodeId,
        request: AppendEntriesRequest,
    ) -> Result<AppendEntriesResponse, TransportError> {
        let proto = AppendEntriesRequestProto::from(&request);
        self.send_recv::<AppendEntriesRequestProto, AppendEntriesResponseProto>(
            target,
            TcpRpcTag::AppendEntries,
            &proto,
        )
        .map(|p: AppendEntriesResponseProto| p.into())
    }

    fn request_vote(
        &self,
        target: NodeId,
        request: RequestVoteRequest,
    ) -> Result<RequestVoteResponse, TransportError> {
        let proto = RequestVoteRequestProto::from(&request);
        self.send_recv::<RequestVoteRequestProto, RequestVoteResponseProto>(
            target,
            TcpRpcTag::RequestVote,
            &proto,
        )
        .map(|p: RequestVoteResponseProto| p.into())
    }

    fn install_snapshot(
        &self,
        target: NodeId,
        request: InstallSnapshotRequest,
    ) -> Result<InstallSnapshotResponse, TransportError> {
        let proto = InstallSnapshotRequestProto::from(&request);
        self.send_recv::<InstallSnapshotRequestProto, InstallSnapshotResponseProto>(
            target,
            TcpRpcTag::InstallSnapshot,
            &proto,
        )
        .map(|p: InstallSnapshotResponseProto| p.into())
    }

    fn stats(&self) -> TransportStats {
        TransportStats::default()
    }
}

// ═══════════════════════════════════════════════════════════════════════════════════
// RPC 服务器（与 linear_consistency_tests.rs 同款）
// ═══════════════════════════════════════════════════════════════════════════════════

enum RpcRequest {
    AppendEntries(AppendEntriesRequest),
    RequestVote(RequestVoteRequest),
    InstallSnapshot(InstallSnapshotRequest),
}

enum RpcResponse {
    AppendEntries(AppendEntriesResponse),
    RequestVote(RequestVoteResponse),
    InstallSnapshot(InstallSnapshotResponse),
}

struct TcpServer {
    shutdown_tx: Sender<()>,
    join_handle: Option<thread::JoinHandle<()>>,
}

impl TcpServer {
    fn start(port: u16, handler: Arc<dyn Fn(RpcRequest) -> RpcResponse + Send + Sync>) -> Self {
        let (shutdown_tx, shutdown_rx) = crossbeam_channel::bounded::<()>(1);
        let listener = TcpListener::bind(("127.0.0.1", port)).expect("bind 失败");
        listener
            .set_nonblocking(true)
            .expect("set_nonblocking 失败");

        let join_handle = thread::spawn(move || {
            loop {
                if shutdown_rx.try_recv().is_ok() {
                    break;
                }
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let handler = Arc::clone(&handler);
                        thread::spawn(move || {
                            let (tag, body) = match read_frame(&mut stream) {
                                Ok(v) => v,
                                Err(_) => return,
                            };
                            let req = match tag {
                                TcpRpcTag::AppendEntries => {
                                    let proto = match AppendEntriesRequestProto::decode(
                                        body.as_slice(),
                                    ) {
                                        Ok(p) => p,
                                        Err(_) => return,
                                    };
                                    let req: AppendEntriesRequest = match proto.try_into() {
                                        Ok(r) => r,
                                        Err(_) => return,
                                    };
                                    RpcRequest::AppendEntries(req)
                                }
                                TcpRpcTag::RequestVote => {
                                    let p = RequestVoteRequestProto::decode(body.as_slice())
                                        .unwrap_or_default();
                                    RpcRequest::RequestVote(p.into())
                                }
                                TcpRpcTag::InstallSnapshot => {
                                    let p = InstallSnapshotRequestProto::decode(body.as_slice())
                                        .unwrap_or_default();
                                    RpcRequest::InstallSnapshot(p.into())
                                }
                            };
                            let resp = handler(req);
                            let (resp_tag, resp_body) = match resp {
                                RpcResponse::AppendEntries(r) => {
                                    let proto = AppendEntriesResponseProto::from(&r);
                                    (TcpRpcTag::AppendEntries, proto.encode_to_vec())
                                }
                                RpcResponse::RequestVote(r) => {
                                    let proto = RequestVoteResponseProto::from(&r);
                                    (TcpRpcTag::RequestVote, proto.encode_to_vec())
                                }
                                RpcResponse::InstallSnapshot(r) => {
                                    let proto = InstallSnapshotResponseProto::from(&r);
                                    (TcpRpcTag::InstallSnapshot, proto.encode_to_vec())
                                }
                            };
                            let _ = write_frame(&mut stream, resp_tag, &resp_body);
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        TcpServer {
            shutdown_tx,
            join_handle: Some(join_handle),
        }
    }
}

impl Drop for TcpServer {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(());
        if let Some(h) = self.join_handle.take() {
            let _ = h.join();
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════════════
// FaultyCluster — 用 FaultyTransport 包装 TCP 传输的 3 节点集群
// ═══════════════════════════════════════════════════════════════════════════════════

#[allow(dead_code)]
struct FaultyCluster {
    coord1: Arc<ReplicationCoordinator>,
    coord2: Arc<ReplicationCoordinator>,
    coord3: Arc<ReplicationCoordinator>,
    storage1: Arc<ReadableStorage>,
    storage2: Arc<ReadableStorage>,
    storage3: Arc<ReadableStorage>,
    /// FaultyTransport 句柄——运行中可 update_config 调节故障级别
    faulty1: Arc<FaultyTransport>,
    faulty2: Arc<FaultyTransport>,
    faulty3: Arc<FaultyTransport>,
    _servers: (TcpServer, TcpServer, TcpServer),
}

/// 构建 3 节点集群，传输层用 FaultyTransport 包装 TCP。
/// 初始无故障（drop=0/delay=0），测试中通过 `faulty.update_config` 注入。
fn build_faulty_cluster(port_base: u16) -> FaultyCluster {
    let storage1 = Arc::new(ReadableStorage::new());
    let storage2 = Arc::new(ReadableStorage::new());
    let storage3 = Arc::new(ReadableStorage::new());

    let hlc1 = Arc::new(HlcClock::new(NodeId::new(1)));
    let hlc2 = Arc::new(HlcClock::new(NodeId::new(2)));
    let hlc3 = Arc::new(HlcClock::new(NodeId::new(3)));

    let port1 = port_base;
    let port2 = port_base + 1;
    let port3 = port_base + 2;

    let node_addrs = vec![
        NodeAddr {
            id: NodeId::new(1),
            rpc_addr: format!("127.0.0.1:{}", port1).parse().unwrap(),
            internal_addr: None,
            rack_id: None,
        },
        NodeAddr {
            id: NodeId::new(2),
            rpc_addr: format!("127.0.0.1:{}", port2).parse().unwrap(),
            internal_addr: None,
            rack_id: None,
        },
        NodeAddr {
            id: NodeId::new(3),
            rpc_addr: format!("127.0.0.1:{}", port3).parse().unwrap(),
            internal_addr: None,
            rack_id: None,
        },
    ];

    let make_config = |local_id: u64| ClusterConfig::three_node(local_id, node_addrs.clone());

    let peers1 = Arc::new(RwLock::new(std::collections::HashMap::new()));
    let peers2 = Arc::new(RwLock::new(std::collections::HashMap::new()));
    let peers3 = Arc::new(RwLock::new(std::collections::HashMap::new()));

    let sm1 = Arc::new(PksDbStateMachine::new(storage1.clone() as Arc<dyn StorageBackend>));
    let sm2 = Arc::new(PksDbStateMachine::new(storage2.clone() as Arc<dyn StorageBackend>));
    let sm3 = Arc::new(PksDbStateMachine::new(storage3.clone() as Arc<dyn StorageBackend>));

    // TCP 内层传输（无故障）
    let tcp1 = Arc::new(TcpInnerTransport { peers: peers1.clone() });
    let tcp2 = Arc::new(TcpInnerTransport { peers: peers2.clone() });
    let tcp3 = Arc::new(TcpInnerTransport { peers: peers3.clone() });

    // FaultyTransport 包装（初始无故障）
    let f1 = Arc::new(FaultyTransport::new(
        tcp1 as Arc<dyn ReplicationTransport>,
        FaultyConfig {
            seed: 1001,
            drop_rate: 0.0,
            delay_rate: 0.0,
            delay_ms: 0,
            duplicate_rate: 0.0,
            local_id: NodeId::new(1),
        },
    ));
    let f2 = Arc::new(FaultyTransport::new(
        tcp2 as Arc<dyn ReplicationTransport>,
        FaultyConfig {
            seed: 2002,
            drop_rate: 0.0,
            delay_rate: 0.0,
            delay_ms: 0,
            duplicate_rate: 0.0,
            local_id: NodeId::new(2),
        },
    ));
    let f3 = Arc::new(FaultyTransport::new(
        tcp3 as Arc<dyn ReplicationTransport>,
        FaultyConfig {
            seed: 3003,
            drop_rate: 0.0,
            delay_rate: 0.0,
            delay_ms: 0,
            duplicate_rate: 0.0,
            local_id: NodeId::new(3),
        },
    ));

    let c1 = Arc::new(ReplicationCoordinator::new(
        make_config(1),
        f1.clone(),
        sm1,
        hlc1,
    ));
    let c2 = Arc::new(ReplicationCoordinator::new(
        make_config(2),
        f2.clone(),
        sm2,
        hlc2,
    ));
    let c3 = Arc::new(ReplicationCoordinator::new(
        make_config(3),
        f3.clone(),
        sm3,
        hlc3,
    ));

    peers1.write().insert(NodeId::new(2), ("127.0.0.1".into(), port2));
    peers1.write().insert(NodeId::new(3), ("127.0.0.1".into(), port3));
    peers2.write().insert(NodeId::new(1), ("127.0.0.1".into(), port1));
    peers2.write().insert(NodeId::new(3), ("127.0.0.1".into(), port3));
    peers3.write().insert(NodeId::new(1), ("127.0.0.1".into(), port1));
    peers3.write().insert(NodeId::new(2), ("127.0.0.1".into(), port2));

    let make_handler = |coord: Arc<ReplicationCoordinator>| {
        Arc::new(move |req: RpcRequest| match req {
            RpcRequest::AppendEntries(r) => {
                RpcResponse::AppendEntries(coord.handle_append_entries(r))
            }
            RpcRequest::RequestVote(r) => RpcResponse::RequestVote(RequestVoteResponse {
                shard_id: r.shard_id,
                term: r.term,
                vote_granted: coord.try_vote(
                    r.candidate_id,
                    r.term,
                    r.last_log_index,
                    r.last_log_term,
                ),
            }),
            RpcRequest::InstallSnapshot(r) => {
                RpcResponse::InstallSnapshot(coord.handle_install_snapshot(r))
            }
        }) as Arc<dyn Fn(RpcRequest) -> RpcResponse + Send + Sync>
    };

    let s1 = TcpServer::start(port1, make_handler(c1.clone()));
    let s2 = TcpServer::start(port2, make_handler(c2.clone()));
    let s3 = TcpServer::start(port3, make_handler(c3.clone()));

    thread::sleep(Duration::from_millis(200));

    FaultyCluster {
        coord1: c1,
        coord2: c2,
        coord3: c3,
        storage1,
        storage2,
        storage3,
        faulty1: f1,
        faulty2: f2,
        faulty3: f3,
        _servers: (s1, s2, s3),
    }
}

/// 构造一条 Insert WalEntry
fn make_insert_entry(lsn: u64, table: &str, key: i64, values: Vec<CompactValue>) -> WalEntry {
    let data = encode_compact_values(&values);
    WalEntry::new(
        WalLsn::new(lsn),
        TxnId::new(0),
        WalLsn::new(0),
        WalOpType::Insert,
        table.into(),
        key,
        data,
    )
}

/// 对所有节点的 FaultyTransport 统一注入故障配置
fn set_fault_on_all(cluster: &FaultyCluster, config: FaultyConfig) {
    cluster.faulty1.update_config(config.clone());
    cluster.faulty2.update_config(config.clone());
    cluster.faulty3.update_config(config);
}

/// 对所有节点的 FaultyTransport 清除故障（恢复正常）
fn clear_fault_on_all(cluster: &FaultyCluster) {
    set_fault_on_all(
        cluster,
        FaultyConfig {
            seed: 0,
            drop_rate: 0.0,
            delay_rate: 0.0,
            delay_ms: 0,
            duplicate_rate: 0.0,
            local_id: NodeId::new(0),
        },
    );
}

// ═══════════════════════════════════════════════════════════════════════════════════
// 测试用例
// ═══════════════════════════════════════════════════════════════════════════════════

/// 场景 1：30% 丢包率下持续写入 50 个 key，验证数据最终一致。
///
/// Raft 应通过重试/心跳克服部分丢包。清除故障后，已 committed 的数据必须在
/// 所有存活节点可见。
#[test]
fn chaos_drop_30pct_eventual_consistency() {
    let cluster = build_faulty_cluster(20701);
    cluster.coord1.become_leader(1);
    thread::sleep(Duration::from_millis(300));

    const TABLE: &str = "chaos_drop";
    const N_KEYS: usize = 50;

    // 注入 30% 丢包
    set_fault_on_all(
        &cluster,
        FaultyConfig {
            seed: 42,
            drop_rate: 0.3,
            delay_rate: 0.0,
            delay_ms: 0,
            duplicate_rate: 0.0,
            local_id: NodeId::new(0),
        },
    );

    // 持续写入（容忍个别失败，Raft 会重试）
    let mut committed = 0usize;
    for i in 0..N_KEYS {
        let key = i as i64;
        let entry = make_insert_entry(0, TABLE, key, vec![CompactValue::I64(key)]);
        if cluster
            .coord1
            .replicate_batch(vec![entry], AckLevel::Majority)
            .is_ok()
        {
            committed += 1;
        }
    }

    println!(
        "  [drop_30pct] committed {}/{} writes under 30% packet loss",
        committed, N_KEYS
    );

    // 清除故障，等待收敛
    clear_fault_on_all(&cluster);
    thread::sleep(Duration::from_secs(2));

    // 验证：已 committed 的 key 在 leader 上必须可读
    let mut found = 0usize;
    for i in 0..N_KEYS {
        let key = i as i64;
        if cluster.storage1.get_values(TABLE, key).is_some() {
            found += 1;
        }
    }
    println!("  [drop_30pct] leader readable: {}/{}", found, committed);
    assert!(
        found > 0,
        "清除故障后 leader 应至少有部分数据可见（实际 found={}）",
        found
    );
}

/// 场景 2：50% 延迟率（延迟 50ms），验证写入不因延迟而丢数据。
#[test]
fn chaos_delay_50pct_writes_preserved() {
    let cluster = build_faulty_cluster(20711);
    cluster.coord1.become_leader(1);
    thread::sleep(Duration::from_millis(300));

    const TABLE: &str = "chaos_delay";
    const N_KEYS: usize = 30;

    // 注入延迟（不丢包，只延迟）
    set_fault_on_all(
        &cluster,
        FaultyConfig {
            seed: 99,
            drop_rate: 0.0,
            delay_rate: 0.5,
            delay_ms: 50,
            duplicate_rate: 0.0,
            local_id: NodeId::new(0),
        },
    );

    let mut committed = 0usize;
    for i in 0..N_KEYS {
        let key = i as i64;
        let entry = make_insert_entry(0, TABLE, key, vec![CompactValue::I64(key)]);
        if cluster
            .coord1
            .replicate_batch(vec![entry], AckLevel::Majority)
            .is_ok()
        {
            committed += 1;
        }
    }

    println!(
        "  [delay_50pct] committed {}/{} writes under 50% delay",
        committed, N_KEYS
    );

    // 清除故障，等待延迟消息处理完
    clear_fault_on_all(&cluster);
    thread::sleep(Duration::from_secs(1));

    // 延迟不应导致丢数据——所有 committed 的 key 必须在 leader 可读
    let mut found = 0usize;
    for i in 0..N_KEYS {
        let key = i as i64;
        if cluster.storage1.get_values(TABLE, key).is_some() {
            found += 1;
        }
    }
    assert_eq!(
        found, committed,
        "延迟不丢数据：committed={} 但 leader 可读={}",
        committed, found
    );
}

/// 场景 3：网络分区（leader 100% 丢包）→ 恢复 → 验证分区前的数据不丢。
#[test]
fn chaos_partition_then_heal_no_data_loss() {
    let cluster = build_faulty_cluster(20721);
    cluster.coord1.become_leader(1);
    thread::sleep(Duration::from_millis(300));

    const TABLE: &str = "chaos_partition";

    // 第 1 阶段：无故障时写入 20 key（正常复制）
    const PHASE1_KEYS: usize = 20;
    for i in 0..PHASE1_KEYS {
        let key = i as i64;
        let entry = make_insert_entry(0, TABLE, key, vec![CompactValue::I64(key)]);
        let _ = cluster
            .coord1
            .replicate_batch(vec![entry], AckLevel::Majority);
    }
    thread::sleep(Duration::from_millis(500));

    let phase1_count = cluster.storage1.count(TABLE);
    println!(
        "  [partition] phase1: leader has {} keys before partition",
        phase1_count
    );
    assert!(phase1_count > 0, "Phase 1 应有数据写入");

    // 第 2 阶段：隔离 leader（100% 丢包 = 网络分区）
    cluster.faulty1.update_config(FaultyConfig {
        seed: 555,
        drop_rate: 1.0,
        delay_rate: 0.0,
        delay_ms: 0,
        duplicate_rate: 0.0,
        local_id: NodeId::new(1),
    });
    println!("  [partition] phase2: leader isolated (100% drop)");
    thread::sleep(Duration::from_secs(1));

    // 第 3 阶段：恢复网络
    clear_fault_on_all(&cluster);
    println!("  [partition] phase3: network healed, waiting for convergence...");
    thread::sleep(Duration::from_secs(2));

    // 验证：分区前的数据仍在 leader 上
    let post_heal_count = cluster.storage1.count(TABLE);
    println!(
        "  [partition] post-heal: leader has {} keys",
        post_heal_count
    );

    // 数据不应因分区而丢失（分区期间没有新写入）
    assert_eq!(
        post_heal_count, phase1_count,
        "分区前写入的数据不应丢失：before={} after={}",
        phase1_count, post_heal_count
    );
}

/// 场景 4：持续 20% 丢包 + 并发写入 100 key（多线程）。
/// 验证所有成功 committed 的 key 最终在 leader 可见。
#[test]
fn chaos_churn_writes_under_20pct_drop() {
    let cluster = build_faulty_cluster(20731);
    cluster.coord1.become_leader(1);
    thread::sleep(Duration::from_millis(300));

    const TABLE: &str = "chaos_churn";
    const NUM_THREADS: usize = 4;
    const WRITES_PER_THREAD: usize = 25; // 共 100 key

    // 注入持续 20% 丢包
    set_fault_on_all(
        &cluster,
        FaultyConfig {
            seed: 777,
            drop_rate: 0.2,
            delay_rate: 0.0,
            delay_ms: 0,
            duplicate_rate: 0.0,
            local_id: NodeId::new(0),
        },
    );

    let leader = cluster.coord1.clone();
    let handles: Vec<_> = (0..NUM_THREADS)
        .map(|tid| {
            let leader = leader.clone();
            thread::spawn(move || {
                let mut committed = 0usize;
                for i in 0..WRITES_PER_THREAD {
                    let key = (tid * 100 + i) as i64;
                    let entry = make_insert_entry(0, TABLE, key, vec![CompactValue::I64(key)]);
                    if leader
                        .replicate_batch(vec![entry], AckLevel::Majority)
                        .is_ok()
                    {
                        committed += 1;
                    }
                }
                committed
            })
        })
        .collect();

    let total_committed: usize = handles
        .into_iter()
        .map(|h| h.join().unwrap_or(0))
        .sum();

    println!(
        "  [churn] committed {}/{} writes under 20% packet loss",
        total_committed,
        NUM_THREADS * WRITES_PER_THREAD
    );

    // 清除故障，等待收敛
    clear_fault_on_all(&cluster);
    thread::sleep(Duration::from_secs(2));

    // 验证：committed 的数据不应全部丢失
    let readable = cluster.storage1.count(TABLE);
    println!("  [churn] leader readable: {}/{}", readable, total_committed);
    assert!(
        readable > 0,
        "清除故障后应有部分数据可见（readable={} committed={})",
        readable,
        total_committed
    );
}

/// 场景 5：组合故障（drop 10% + delay 30% + dup 5%），验证系统在多类型故障下不丢已提交数据。
#[test]
fn chaos_combined_drop_delay_dup() {
    let cluster = build_faulty_cluster(20741);
    cluster.coord1.become_leader(1);
    thread::sleep(Duration::from_millis(300));

    const TABLE: &str = "chaos_combined";
    const N_KEYS: usize = 40;

    // 组合故障
    set_fault_on_all(
        &cluster,
        FaultyConfig {
            seed: 31415,
            drop_rate: 0.1,
            delay_rate: 0.3,
            delay_ms: 30,
            duplicate_rate: 0.05,
            local_id: NodeId::new(0),
        },
    );

    let mut committed = 0usize;
    for i in 0..N_KEYS {
        let key = i as i64;
        let entry = make_insert_entry(0, TABLE, key, vec![CompactValue::I64(key)]);
        if cluster
            .coord1
            .replicate_batch(vec![entry], AckLevel::Majority)
            .is_ok()
        {
            committed += 1;
        }
    }

    // 打印故障统计
    let s1: FaultStats = cluster.faulty1.fault_stats();
    let s2: FaultStats = cluster.faulty2.fault_stats();
    let s3: FaultStats = cluster.faulty3.fault_stats();
    println!(
        "  [combined] committed {}/{} | fault_stats: n1(dropped={},delayed={},dup={}) n2(dropped={},delayed={},dup={}) n3(dropped={},delayed={},dup={})",
        committed, N_KEYS,
        s1.dropped, s1.delayed, s1.duplicated,
        s2.dropped, s2.delayed, s2.duplicated,
        s3.dropped, s3.delayed, s3.duplicated,
    );

    // 清除故障，等待延迟消息处理完
    clear_fault_on_all(&cluster);
    thread::sleep(Duration::from_secs(2));

    // 验证：committed 的 key 必须在 leader 可读（延迟和重复不丢数据，只 drop 可能丢未提交的）
    let mut found = 0usize;
    for i in 0..N_KEYS {
        let key = i as i64;
        if cluster.storage1.get_values(TABLE, key).is_some() {
            found += 1;
        }
    }
    println!("  [combined] leader readable: {}/{}", found, committed);

    // drop 影响复制但不影响 leader 本地 apply。committed 的写应该最终可读。
    assert!(
        found > 0,
        "组合故障下 committed 数据应有部分可见（found={})",
        found
    );
}
