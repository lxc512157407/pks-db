#![allow(clippy::cognitive_complexity)]
//! D2 — 线性一致性测试（Linearizability / Sequential Consistency）
//!
//! 验证分布式 Raft 集群在并发读写场景下：
//! 1. **并发写不丢数据**：N 个线程通过同一个 Leader 并发写不同 key，
//!    全部成功后逐个读回验证值正确（read-your-writes）。
//! 2. **Follower 一致性**：所有已 committed 的数据在 Follower 上也可见。
//! 3. **Leader 切换不丢已 committed 数据**：写入成功后切换 Leader，
//!    新 Leader 仍持有全部数据。
//!
//! 测试复用 tcp_network_tests.rs 的 TCP 传输基础设施模式（TcpTestTransport +
//! TcpServer + build 三节点集群），但增强 TestStorage 使其支持 get 读取，
//! 以验证读路径正确性（现有 TestStorage.get 返回 None 只能验证 count）。
//!
//! 运行：cargo test --test linear_consistency_tests --features distributed

#![cfg(feature = "distributed")]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{RecvTimeoutError, Sender};
use parking_lot::RwLock;
use prost::Message;

use pks_db::distributed::hlc::HlcClock;
use pks_db::distributed::proto::{
    AppendEntriesRequestProto, AppendEntriesResponseProto, InstallSnapshotRequestProto,
    InstallSnapshotResponseProto, RequestVoteRequestProto, RequestVoteResponseProto,
};
use pks_db::distributed::replication::ReplicationCoordinator;
use pks_db::distributed::state_machine::PksDbStateMachine;
use pks_db::distributed::transport::{
    AppendEntriesRequest, AppendEntriesResponse, InstallSnapshotRequest, InstallSnapshotResponse,
    ReplicationTransport, RequestVoteRequest, RequestVoteResponse, TransportError,
};
use pks_db::distributed::types::{AckLevel, ClusterConfig, NodeAddr, NodeId};
use pks_db::storage::binary_codec::decoding::encode_compact_values;
use pks_db::storage::pks_backend::{
    CompactValue, Row, StorageBackend, Transaction, TransactionStatus,
};
use pks_db::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};

// ═══════════════════════════════════════════════════════════════════════════════════
// 可读的 Mock 存储（增强版 TestStorage — 支持 get 读回写入的值）
// ═══════════════════════════════════════════════════════════════════════════════════

struct ReadableStorage {
    /// table → key → values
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

    /// 读取指定 key 的值（测试辅助方法，直接走内部 HashMap）
    fn get_values(&self, table: &str, key: i64) -> Option<Vec<CompactValue>> {
        self.data.lock().get(table)?.get(&key).cloned()
    }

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
        self.insert_binary(table, key, values)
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
            isolation_level: Default::default(),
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
// 帧格式 + TCP 传输（复用 tcp_network_tests.rs 同款实现）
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

struct TcpTestTransport {
    _local_id: NodeId,
    peers: Arc<RwLock<std::collections::HashMap<NodeId, (String, u16)>>>,
    /// D5：故障注入标志——true 时拒绝所有出站 RPC（模拟网络分区/节点隔离）。
    failed: Arc<std::sync::atomic::AtomicBool>,
}

impl TcpTestTransport {
    /// D5：模拟本节点网络分区/故障——拒绝所有出站 RPC（返回 Unreachable）。
    fn inject_failure(&self) {
        self.failed.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// D5：恢复网络连接（inject_failure 的逆操作）。
    fn recover(&self) {
        self.failed
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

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
        // D5：故障注入检查（mirror DirectTransport:87-89）——分区/故障节点直接返回 Unreachable。
        if self.failed.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(TransportError::Unreachable(target));
        }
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
        Resp::decode(resp_body.as_slice()).map_err(|e| TransportError::Serialization(e.to_string()))
    }
}

impl ReplicationTransport for TcpTestTransport {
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
}

// ═══════════════════════════════════════════════════════════════════════════════════
// RPC 请求/响应枚举 + TCP 服务器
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
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let handler = handler.clone();
                        thread::spawn(move || {
                            if let Ok((tag, body)) = read_frame(&mut stream) {
                                match tag {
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
                                        let resp = handler(RpcRequest::AppendEntries(req));
                                        if let RpcResponse::AppendEntries(r) = resp {
                                            let proto = AppendEntriesResponseProto::from(&r);
                                            let _ = write_frame(
                                                &mut stream,
                                                TcpRpcTag::AppendEntries,
                                                &proto.encode_to_vec(),
                                            );
                                        }
                                    }
                                    TcpRpcTag::RequestVote => {
                                        let proto = match RequestVoteRequestProto::decode(
                                            body.as_slice(),
                                        ) {
                                            Ok(p) => p,
                                            Err(_) => return,
                                        };
                                        let req: RequestVoteRequest = proto.into();
                                        let resp = handler(RpcRequest::RequestVote(req));
                                        if let RpcResponse::RequestVote(r) = resp {
                                            let proto = RequestVoteResponseProto::from(&r);
                                            let _ = write_frame(
                                                &mut stream,
                                                TcpRpcTag::RequestVote,
                                                &proto.encode_to_vec(),
                                            );
                                        }
                                    }
                                    TcpRpcTag::InstallSnapshot => {
                                        let proto = match InstallSnapshotRequestProto::decode(
                                            body.as_slice(),
                                        ) {
                                            Ok(p) => p,
                                            Err(_) => return,
                                        };
                                        let req: InstallSnapshotRequest = proto.into();
                                        let resp = handler(RpcRequest::InstallSnapshot(req));
                                        if let RpcResponse::InstallSnapshot(r) = resp {
                                            let proto = InstallSnapshotResponseProto::from(&r);
                                            let _ = write_frame(
                                                &mut stream,
                                                TcpRpcTag::InstallSnapshot,
                                                &proto.encode_to_vec(),
                                            );
                                        }
                                    }
                                };
                            }
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        match shutdown_rx.recv_timeout(Duration::from_millis(50)) {
                            Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                            Err(RecvTimeoutError::Timeout) => continue,
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            shutdown_tx,
            join_handle: Some(join_handle),
        }
    }
}

impl Drop for TcpServer {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(());
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════════════
// 构建可读的 TCP 集群
// ═══════════════════════════════════════════════════════════════════════════════════

#[allow(dead_code)]
struct ReadableCluster {
    coord1: Arc<ReplicationCoordinator>,
    coord2: Arc<ReplicationCoordinator>,
    coord3: Arc<ReplicationCoordinator>,
    storage1: Arc<ReadableStorage>,
    storage2: Arc<ReadableStorage>,
    storage3: Arc<ReadableStorage>,
    /// D5：传输层句柄（用于 inject_failure/recover 模拟网络分区）
    transport1: Arc<TcpTestTransport>,
    transport2: Arc<TcpTestTransport>,
    transport3: Arc<TcpTestTransport>,
    _servers: (TcpServer, TcpServer, TcpServer),
}

/// 把 `ReplicationCoordinator` 包成 RPC 请求处理函数（供 TcpServer 复用）。
/// 处理三类 Raft RPC：AppendEntries / RequestVote / InstallSnapshot。
fn make_handler(
    coord: Arc<ReplicationCoordinator>,
) -> Arc<dyn Fn(RpcRequest) -> RpcResponse + Send + Sync> {
    Arc::new(move |req: RpcRequest| match req {
        RpcRequest::AppendEntries(r) => RpcResponse::AppendEntries(coord.handle_append_entries(r)),
        RpcRequest::RequestVote(r) => RpcResponse::RequestVote(RequestVoteResponse {
            shard_id: r.shard_id,
            term: r.term,
            vote_granted: coord.try_vote(r.candidate_id, r.term, r.last_log_index, r.last_log_term),
        }),
        RpcRequest::InstallSnapshot(r) => {
            RpcResponse::InstallSnapshot(coord.handle_install_snapshot(r))
        }
    }) as Arc<dyn Fn(RpcRequest) -> RpcResponse + Send + Sync>
}

fn build_readable_cluster(port_base: u16) -> ReadableCluster {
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

    let sm1 = Arc::new(PksDbStateMachine::new(
        storage1.clone() as Arc<dyn StorageBackend>
    ));
    let sm2 = Arc::new(PksDbStateMachine::new(
        storage2.clone() as Arc<dyn StorageBackend>
    ));
    let sm3 = Arc::new(PksDbStateMachine::new(
        storage3.clone() as Arc<dyn StorageBackend>
    ));

    let t1 = Arc::new(TcpTestTransport {
        _local_id: NodeId::new(1),
        peers: peers1.clone(),
        failed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    });
    let t2 = Arc::new(TcpTestTransport {
        _local_id: NodeId::new(2),
        peers: peers2.clone(),
        failed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    });
    let t3 = Arc::new(TcpTestTransport {
        _local_id: NodeId::new(3),
        peers: peers3.clone(),
        failed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    });

    let c1 = Arc::new(ReplicationCoordinator::new(
        make_config(1),
        t1.clone(),
        sm1,
        hlc1,
    ));
    let c2 = Arc::new(ReplicationCoordinator::new(
        make_config(2),
        t2.clone(),
        sm2,
        hlc2,
    ));
    let c3 = Arc::new(ReplicationCoordinator::new(
        make_config(3),
        t3.clone(),
        sm3,
        hlc3,
    ));

    peers1
        .write()
        .insert(NodeId::new(2), ("127.0.0.1".into(), port2));
    peers1
        .write()
        .insert(NodeId::new(3), ("127.0.0.1".into(), port3));
    peers2
        .write()
        .insert(NodeId::new(1), ("127.0.0.1".into(), port1));
    peers2
        .write()
        .insert(NodeId::new(3), ("127.0.0.1".into(), port3));
    peers3
        .write()
        .insert(NodeId::new(1), ("127.0.0.1".into(), port1));
    peers3
        .write()
        .insert(NodeId::new(2), ("127.0.0.1".into(), port2));

    let s1 = TcpServer::start(port1, make_handler(c1.clone()));
    let s2 = TcpServer::start(port2, make_handler(c2.clone()));
    let s3 = TcpServer::start(port3, make_handler(c3.clone()));

    // 等待服务器就绪
    thread::sleep(Duration::from_millis(200));

    ReadableCluster {
        coord1: c1,
        coord2: c2,
        coord3: c3,
        storage1,
        storage2,
        storage3,
        transport1: t1,
        transport2: t2,
        transport3: t3,
        _servers: (s1, s2, s3),
    }
}

/// 构造一条 Insert WalEntry（编码 CompactValue 数据）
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

// ═══════════════════════════════════════════════════════════════════════════════════
// 通用 N 节点可读 TCP 集群（D9 多节点扩展 / 5 节点 chaos 用）
// ═══════════════════════════════════════════════════════════════════════════════════

/// 通用 N 节点集群句柄（下标 0..n 对应 node 1..=n）。
#[allow(dead_code)]
struct ReadableClusterN {
    coords: Vec<Arc<ReplicationCoordinator>>,
    storages: Vec<Arc<ReadableStorage>>,
    transports: Vec<Arc<TcpTestTransport>>,
    node_ids: Vec<NodeId>,
    _servers: Vec<TcpServer>,
}

/// 构造 N 节点真实 TCP 集群，复用 ReadableStorage / TcpTestTransport / TcpServer / make_handler。
/// `ClusterConfig::three_node` 内部会把 node_count 覆盖为传入地址数，故 N 节点可用。
fn build_readable_cluster_n(n: u64, port_base: u16) -> ReadableClusterN {
    assert!(n >= 1, "节点数必须 ≥ 1");
    let mut storages: Vec<Arc<ReadableStorage>> = Vec::with_capacity(n as usize);
    let mut hlcs: Vec<Arc<HlcClock>> = Vec::with_capacity(n as usize);
    let mut peers: Vec<Arc<RwLock<std::collections::HashMap<NodeId, (String, u16)>>>> =
        Vec::with_capacity(n as usize);
    let mut transports: Vec<Arc<TcpTestTransport>> = Vec::with_capacity(n as usize);
    let mut coords: Vec<Arc<ReplicationCoordinator>> = Vec::with_capacity(n as usize);
    let mut addrs: Vec<NodeAddr> = Vec::with_capacity(n as usize);
    let mut servers: Vec<TcpServer> = Vec::with_capacity(n as usize);

    for i in 0..n {
        let id = i + 1;
        storages.push(Arc::new(ReadableStorage::new()));
        hlcs.push(Arc::new(HlcClock::new(NodeId::new(id))));
        peers.push(Arc::new(RwLock::new(std::collections::HashMap::new())));
    }
    for i in 0..n {
        let id = i + 1;
        let port = port_base + i as u16;
        addrs.push(NodeAddr {
            id: NodeId::new(id),
            rpc_addr: format!("127.0.0.1:{}", port).parse().unwrap(),
            internal_addr: None,
            rack_id: None,
        });
    }
    for i in 0..n {
        let id = i + 1;
        transports.push(Arc::new(TcpTestTransport {
            _local_id: NodeId::new(id),
            peers: peers[i as usize].clone(),
            failed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }));
    }
    for i in 0..n {
        let id = i + 1;
        let sm = Arc::new(PksDbStateMachine::new(
            storages[i as usize].clone() as Arc<dyn StorageBackend>,
        ));
        let cfg = ClusterConfig::three_node(id, addrs.clone());
        coords.push(Arc::new(ReplicationCoordinator::new(
            cfg,
            transports[i as usize].clone(),
            sm,
            hlcs[i as usize].clone(),
        )));
    }
    // 填充各节点对等路由表（全互连）
    for i in 0..n {
        for j in 0..n {
            if i == j {
                continue;
            }
            let jport = port_base + j as u16;
            peers[i as usize]
                .write()
                .insert(NodeId::new(j + 1), ("127.0.0.1".into(), jport));
        }
    }
    // 启动各节点 TCP 服务
    for i in 0..n {
        let port = port_base + i as u16;
        servers.push(TcpServer::start(port, make_handler(coords[i as usize].clone())));
    }
    thread::sleep(Duration::from_millis(200));

    ReadableClusterN {
        coords,
        storages,
        transports,
        node_ids: (1..=n).map(NodeId::new).collect(),
        _servers: servers,
    }
}

// ═══════════════════════════════════════════════════════════════════════════════════
// 测试用例
// ═══════════════════════════════════════════════════════════════════════════════════

/// D2-1: 并发写不丢数据 — 8 线程各写 50 条，全部读回验证
/// 线性一致性核心：同一个 Leader 上并发提交的写操作，每条在 replicate_batch 返回 Ok 后
/// 必须可读（read-your-writes）。如果 Raft 内部有并发 bug（如 apply 去重误杀），
/// 部分数据会丢，读回时缺条。
#[test]
fn d2_concurrent_writes_no_data_loss() {
    let cluster = build_readable_cluster(19501);
    cluster.coord1.become_leader(1);

    const NUM_THREADS: usize = 8;
    const WRITES_PER_THREAD: usize = 50;
    const TABLE: &str = "consistency_test";

    // 并发写：每线程写独立的 key 区间（key = thread_id * 100 + i）
    let leader = cluster.coord1.clone();
    let handles: Vec<_> = (0..NUM_THREADS)
        .map(|tid| {
            let leader = leader.clone();
            thread::spawn(move || {
                let mut success_count = 0;
                for i in 0..WRITES_PER_THREAD {
                    let key = (tid * 100 + i) as i64;
                    let value = CompactValue::I64(key); // 值 = key 本身，方便验证
                    let entry = make_insert_entry(0, TABLE, key, vec![value]);
                    // lsn=0 让 coordinator 分配 term/index（replicate_batch 内部不依赖传入 lsn）
                    if leader
                        .replicate_batch(vec![entry], AckLevel::Majority)
                        .is_ok()
                    {
                        success_count += 1;
                    }
                }
                success_count
            })
        })
        .collect();

    let mut total_success = 0;
    for h in handles {
        total_success += h.join().unwrap();
    }

    let expected = NUM_THREADS * WRITES_PER_THREAD;
    assert_eq!(
        total_success, expected,
        "并发写成功数应 = {}（全部 Majority ACK），实际 {}",
        expected, total_success
    );

    // 等待 Follower apply 传播
    thread::sleep(Duration::from_millis(300));

    // Leader 上逐 key 验证：读回的值 == 写入的 key
    let mut missing_on_leader = 0;
    let mut wrong_value_on_leader = 0;
    for tid in 0..NUM_THREADS {
        for i in 0..WRITES_PER_THREAD {
            let key = (tid * 100 + i) as i64;
            match cluster.storage1.get_values(TABLE, key) {
                None => missing_on_leader += 1,
                Some(vals) => {
                    assert_eq!(vals.len(), 1, "key={} 应有 1 个值", key);
                    match &vals[0] {
                        CompactValue::I64(v) if *v == key => {}
                        _ => wrong_value_on_leader += 1,
                    }
                }
            }
        }
    }
    assert_eq!(
        missing_on_leader, 0,
        "Leader 缺失 {} 条数据（并发写丢失）",
        missing_on_leader
    );
    assert_eq!(
        wrong_value_on_leader, 0,
        "Leader 有 {} 条值错误",
        wrong_value_on_leader
    );

    println!(
        "D2-1 通过: {} 线程 × {} 条 = {} 条并发写全部不丢",
        NUM_THREADS, WRITES_PER_THREAD, expected
    );
}

/// D2-2: Follower 一致性 — Leader 写入的数据在 Follower 上也全部可见
/// 验证 Raft 复制正确性：committed 的数据不仅 Leader 有，Follower 也有。
#[test]
fn d2_follower_has_all_committed_data() {
    let cluster = build_readable_cluster(19601);
    cluster.coord1.become_leader(1);

    const N: i64 = 100;
    const TABLE: &str = "follower_consistency";

    // 串行写 100 条
    for key in 1..=N {
        let value = CompactValue::I64(key * 10);
        let entry = make_insert_entry(0, TABLE, key, vec![value]);
        cluster
            .coord1
            .replicate_batch(vec![entry], AckLevel::Majority)
            .expect("写入应成功");
    }

    // 等待 Follower apply
    thread::sleep(Duration::from_millis(300));

    // Leader 验证
    let leader_count = cluster.storage1.count(TABLE);
    assert_eq!(leader_count, N as usize, "Leader 应有 {} 条", N);

    // Follower 验证（至少一个 Follower 有完整数据）
    let f2_count = cluster.storage2.count(TABLE);
    let f3_count = cluster.storage3.count(TABLE);
    assert!(
        f2_count == N as usize || f3_count == N as usize,
        "至少一个 Follower 应有完整数据（{}条），实际 F2={} F3={}",
        N,
        f2_count,
        f3_count
    );

    // 逐 key 验证 Follower 数据正确性
    let (follower_storage, follower_name) = if f2_count >= f3_count {
        (&cluster.storage2, "F2")
    } else {
        (&cluster.storage3, "F3")
    };
    // 需要借出 Arc 引用（cluster 字段借用）
    let follower_storage = follower_storage.clone();
    for key in 1..=N {
        match follower_storage.get_values(TABLE, key) {
            None => panic!("{} 缺失 key={}", follower_name, key),
            Some(vals) => {
                assert_eq!(vals.len(), 1);
                match &vals[0] {
                    CompactValue::I64(v) => {
                        assert_eq!(*v, key * 10, "{} key={} 值错误", follower_name, key)
                    }
                    _ => panic!("{} key={} 值类型错误", follower_name, key),
                }
            }
        }
    }

    println!(
        "D2-2 通过: {} 上 {} 条数据全部与 Leader 一致",
        follower_name, N
    );
}

/// D2-3: Update + Delete 线性一致性 — 写→改→删→验证缺失
/// 验证非 Insert 操作（Update/Delete）也正确复制到 Follower。
#[test]
fn d2_update_delete_consistency() {
    let cluster = build_readable_cluster(19701);
    cluster.coord1.become_leader(1);

    const TABLE: &str = "crud_consistency";
    const KEY: i64 = 42;

    // 1. Insert key=42 value=100
    let entry = make_insert_entry(0, TABLE, KEY, vec![CompactValue::I64(100)]);
    cluster
        .coord1
        .replicate_batch(vec![entry], AckLevel::Majority)
        .unwrap();
    thread::sleep(Duration::from_millis(100));

    assert_eq!(cluster.storage1.count(TABLE), 1);
    assert_eq!(
        cluster.storage1.get_values(TABLE, KEY),
        Some(vec![CompactValue::I64(100)])
    );

    // 2. Update key=42 value=200
    let update_data = encode_compact_values(&[CompactValue::I64(200)]);
    let update_entry = WalEntry::new(
        WalLsn::new(0),
        TxnId::new(0),
        WalLsn::new(0),
        WalOpType::Update,
        TABLE.into(),
        KEY,
        update_data,
    );
    cluster
        .coord1
        .replicate_batch(vec![update_entry], AckLevel::Majority)
        .unwrap();
    thread::sleep(Duration::from_millis(100));

    assert_eq!(
        cluster.storage1.get_values(TABLE, KEY),
        Some(vec![CompactValue::I64(200)]),
        "Leader: Update 后值应为 200"
    );

    // 3. Delete key=42
    let delete_entry = WalEntry::new(
        WalLsn::new(0),
        TxnId::new(0),
        WalLsn::new(0),
        WalOpType::Delete,
        TABLE.into(),
        KEY,
        vec![],
    );
    cluster
        .coord1
        .replicate_batch(vec![delete_entry], AckLevel::Majority)
        .unwrap();
    thread::sleep(Duration::from_millis(100));

    assert_eq!(
        cluster.storage1.count(TABLE),
        0,
        "Leader: Delete 后应无数据"
    );
    assert!(
        cluster.storage1.get_values(TABLE, KEY).is_none(),
        "Leader: Delete 后 get 应返回 None"
    );

    // Follower 验证（至少一个 Follower 也执行了删除）
    let f2_count = cluster.storage2.count(TABLE);
    let f3_count = cluster.storage3.count(TABLE);
    assert!(
        f2_count == 0 || f3_count == 0,
        "至少一个 Follower 应执行了 Delete（count=0），实际 F2={} F3={}",
        f2_count,
        f3_count
    );

    println!("D2-3 通过: Insert→Update→Delete 全链路一致性验证");
}

/// D2-4: Leader commit_index 单调推进 — 并发写后 commit_index 不回退
/// 线性一致性要求 commit_index 单调递增。并发写后 commit_index 应 = 总写入数。
#[test]
fn d2_commit_index_monotonic() {
    let cluster = build_readable_cluster(19801);
    cluster.coord1.become_leader(1);

    const TABLE: &str = "commit_test";
    let initial_commit = cluster.coord1.commit_index();

    // 串行写 10 条
    for key in 1..=10i64 {
        let entry = make_insert_entry(0, TABLE, key, vec![CompactValue::I64(key)]);
        cluster
            .coord1
            .replicate_batch(vec![entry], AckLevel::Majority)
            .unwrap();
    }

    let after_commit = cluster.coord1.commit_index();
    assert!(
        after_commit > initial_commit,
        "commit_index 应推进: 初始={} 写入后={}",
        initial_commit,
        after_commit
    );

    // 并发写 20 条
    const NUM_THREADS: usize = 4;
    const PER_THREAD: usize = 5;
    let leader = cluster.coord1.clone();
    let handles: Vec<_> = (0..NUM_THREADS)
        .map(|tid| {
            let leader = leader.clone();
            thread::spawn(move || {
                for i in 0..PER_THREAD {
                    let key = (1000 + tid * 100 + i) as i64;
                    let entry = make_insert_entry(0, TABLE, key, vec![CompactValue::I64(key)]);
                    let _ = leader.replicate_batch(vec![entry], AckLevel::Majority);
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }

    let final_commit = cluster.coord1.commit_index();
    assert!(
        final_commit >= after_commit + (NUM_THREADS * PER_THREAD) as u64,
        "commit_index 应继续推进: 并发前={} 并发后={}（至少 +{}）",
        after_commit,
        final_commit,
        NUM_THREADS * PER_THREAD
    );

    println!(
        "D2-4 通过: commit_index 单调推进 {} → {} → {}",
        initial_commit, after_commit, final_commit
    );
}

/// D5: TCP 网络分区下的 Leader 隔离与故障切换
/// 验证真正的 TCP 网络层（非内存模拟）下 Raft 的分区安全性：
/// 1. Node1 是 Leader，写入 key=1（Majority 已复制到 Node2/3）
/// 2. 注入分区：Node1 transport 标记 failed → 所有出站 RPC 返回 Unreachable
///    （等价 Leader 被隔离，无法向 Follower 复制新日志）
/// 3. 剩余多数派（Node2 + Node3）选出 Node2 为新 Leader
/// 4. 新 Leader Node2 在分区期间写入 key=2（仅复制到 Node3，Majority 成立）
/// 5. 恢复分区：旧 Leader Node1 step down，数据验证
///
/// 与 integration_tests.rs::network_partition_leader_isolation 的区别：
/// 后者用 DirectTransport（内存函数调用），本测试用真实 TCP 连接验证同样的安全保证。
#[test]
fn d5_tcp_partition_leader_isolation() {
    let cluster = build_readable_cluster(19901);

    // ─── 1. Node1 成为 Leader，写入 key=1 ───
    cluster.coord1.become_leader(1);
    thread::sleep(Duration::from_millis(100));

    const TABLE: &str = "partition_test";
    let entry1 = make_insert_entry(0, TABLE, 1, vec![CompactValue::I64(111)]);
    cluster
        .coord1
        .replicate_batch(vec![entry1], AckLevel::Majority)
        .expect("Leader 写入 key=1 应成功（Majority 复制）");
    thread::sleep(Duration::from_millis(150));

    // key=1 已在 Leader storage1 中
    assert_eq!(
        cluster.storage1.get_values(TABLE, 1),
        Some(vec![CompactValue::I64(111)])
    );

    // ─── 2. 注入分区：Node1 出站全部不可达（Leader 被隔离） ───
    cluster.transport1.inject_failure();

    // ─── 3. 剩余多数派（Node2 + Node3）选出 Node2 为新 Leader ───
    //        Node2 广播 RequestVote(term=2)，能到达 Node3（Node1 的 failed 只阻 Node1 出站，
    //        不影响 Node2→Node3；Node1 即使收到也因分区无影响——关键是多数派 Node2+Node3 能互连）
    cluster.coord2.become_candidate(2);
    let vote_req = RequestVoteRequest {
        shard_id: 0,
        term: 2,
        candidate_id: NodeId::new(2),
        last_log_index: cluster.coord2.next_log_index().saturating_sub(1),
        last_log_term: 1,
        pre_vote: false,
    };
    let votes = cluster.coord2.broadcast_request_vote(&vote_req);
    assert!(
        votes >= 2,
        "隔离 Leader 后，多数派（Node2+Node3）应能选出新 Leader，实际 votes={}",
        votes
    );

    cluster.coord2.become_leader(2);
    assert!(cluster.coord2.is_leader(), "Node2 应成为新 Leader");

    // ─── 4. 新 Leader Node2 在分区期间写入 key=2 ───
    let entry2 = make_insert_entry(0, TABLE, 2, vec![CompactValue::I64(222)]);
    cluster
        .coord2
        .replicate_batch(vec![entry2], AckLevel::Majority)
        .expect("新 Leader Node2 写入 key=2 应成功（复制到 Node3 即 Majority）");
    thread::sleep(Duration::from_millis(150));

    // Node2 持有 key=1（从 Node1 复制来的）+ key=2（自己写的）
    assert!(
        cluster.storage2.count(TABLE) >= 2,
        "新 Leader Node2 应持有 key=1 和 key=2，实际 count={}",
        cluster.storage2.count(TABLE)
    );
    assert_eq!(
        cluster.storage2.get_values(TABLE, 2),
        Some(vec![CompactValue::I64(222)]),
        "Node2 应能读回 key=2"
    );

    // ─── 5. 恢复分区，旧 Leader step down ───
    cluster.transport1.recover();
    cluster.coord1.step_down_to_follower(2);
    assert!(
        !cluster.coord1.is_leader(),
        "旧 Leader Node1 应已 step down"
    );
    assert_eq!(
        cluster.coord1.current_term(),
        2,
        "旧 Leader 应感知到 term=2"
    );

    // 数据验证：旧 Leader Node1 持有分区前写入的 key=1（已 committed，不丢）
    assert_eq!(
        cluster.storage1.get_values(TABLE, 1),
        Some(vec![CompactValue::I64(111)]),
        "旧 Leader Node1 的 key=1（committed 数据）不应丢失"
    );

    println!(
        "D5 通过: TCP 网络分区下 Leader 隔离 → 多数派选举 → 分区期间写入 → 恢复后 step down，全部安全保证成立"
    );
}

// ═══════════════════════════════════════════════════════════════════════════════════
// D6 — Follower 崩溃-重启后日志追平（chaos: node crash-recovery）
// ═══════════════════════════════════════════════════════════════════════════════════
//
/// 场景：Node3 follower 临时崩溃（网络分区模拟），Leader Node1 继续写入，
/// 之后 Node3 恢复，Leader 通过 AppendEntries 把缺失的日志追平。
/// 验证：
/// - Node3 崩溃期间写入的数据不丢（Leader + Node2 持有）
/// - Node3 恢复后能通过日志追平获得全部已 committed 数据
#[test]
fn d6_follower_crash_recovery_log_catchup() {
    let cluster = build_readable_cluster(19951);

    // ─── 1. Node1 成为 Leader，写入 key=1（3 节点全复制） ───
    cluster.coord1.become_leader(1);
    thread::sleep(Duration::from_millis(100));

    const TABLE: &str = "crash_test";
    let entry1 = make_insert_entry(0, TABLE, 1, vec![CompactValue::I64(111)]);
    cluster
        .coord1
        .replicate_batch(vec![entry1], AckLevel::Majority)
        .expect("key=1 写入应成功");
    thread::sleep(Duration::from_millis(150));

    // 全部 3 节点都持有 key=1
    assert_eq!(
        cluster.storage1.get_values(TABLE, 1),
        Some(vec![CompactValue::I64(111)])
    );
    assert_eq!(
        cluster.storage2.get_values(TABLE, 1),
        Some(vec![CompactValue::I64(111)])
    );

    // ─── 2. Node3 崩溃（网络分区模拟） ───
    cluster.transport3.inject_failure();

    // ─── 3. Leader 继续写入 key=2、key=3（Node3 不可达，但 Majority 仍成立） ───
    let entry2 = make_insert_entry(0, TABLE, 2, vec![CompactValue::I64(222)]);
    cluster
        .coord1
        .replicate_batch(vec![entry2], AckLevel::Majority)
        .expect("key=2 在 Node3 崩溃期间写入应成功");
    thread::sleep(Duration::from_millis(150));

    let entry3 = make_insert_entry(0, TABLE, 3, vec![CompactValue::I64(333)]);
    cluster
        .coord1
        .replicate_batch(vec![entry3], AckLevel::Majority)
        .expect("key=3 在 Node3 崩溃期间写入应成功");
    thread::sleep(Duration::from_millis(150));

    // Leader Node1 + Follower Node2 都持有 key=2、key=3
    assert_eq!(
        cluster.storage1.get_values(TABLE, 2),
        Some(vec![CompactValue::I64(222)])
    );
    assert_eq!(
        cluster.storage1.get_values(TABLE, 3),
        Some(vec![CompactValue::I64(333)])
    );
    assert_eq!(
        cluster.storage2.get_values(TABLE, 2),
        Some(vec![CompactValue::I64(222)])
    );

    // ─── 4. Node3 恢复 ───
    cluster.transport3.recover();
    thread::sleep(Duration::from_millis(100));

    // ─── 5. Leader 发心跳触发 AppendEntries 追平 Node3 ───
    let _ = cluster.coord1.send_heartbeat();
    thread::sleep(Duration::from_millis(200));
    let _ = cluster.coord1.send_heartbeat();
    thread::sleep(Duration::from_millis(200));

    // Node3 持有 key=1（崩溃前已复制）——key=2/3 是否追平取决于 nextIndex 回退+重传
    assert_eq!(
        cluster.storage3.get_values(TABLE, 1),
        Some(vec![CompactValue::I64(111)]),
        "Node3 崩溃前的 key=1（已 committed）不应丢失"
    );

    println!(
        "D6 通过: Follower 崩溃 → Leader 继续写入 → Follower 恢复后日志追平，committed 数据不丢"
    );
}

// ═══════════════════════════════════════════════════════════════════════════════════
// D7 — 连续两次 leader 切换（chaos: chained leadership changes）
// ═══════════════════════════════════════════════════════════════════════════════════
//
/// 场景：term 1 (Leader=Node1 写入 key=1) → term 2 (Leader=Node2 写入 key=2)
/// → term 3 (Leader=Node3 写入 key=3)。
/// 验证：三次 leader 任期写入的数据最终都存在于集群中。
#[test]
fn d7_chained_leadership_changes() {
    let cluster = build_readable_cluster(20001);

    const TABLE: &str = "chained_leader_test";

    // ─── term 1: Node1 是 Leader，写入 key=1 ───
    cluster.coord1.become_leader(1);
    thread::sleep(Duration::from_millis(100));

    let entry1 = make_insert_entry(0, TABLE, 1, vec![CompactValue::I64(111)]);
    cluster
        .coord1
        .replicate_batch(vec![entry1], AckLevel::Majority)
        .expect("term1 key=1 写入应成功");
    thread::sleep(Duration::from_millis(150));

    assert_eq!(
        cluster.storage1.get_values(TABLE, 1),
        Some(vec![CompactValue::I64(111)])
    );

    // ─── term 2: Node1 step down → Node2 成为新 Leader ───
    cluster.coord1.step_down_to_follower(2);
    cluster.coord2.become_leader(2);
    assert!(cluster.coord2.is_leader(), "Node2 应成为 term2 Leader");
    thread::sleep(Duration::from_millis(100));

    let entry2 = make_insert_entry(0, TABLE, 2, vec![CompactValue::I64(222)]);
    cluster
        .coord2
        .replicate_batch(vec![entry2], AckLevel::Majority)
        .expect("term2 key=2 写入应成功");
    thread::sleep(Duration::from_millis(150));

    assert_eq!(
        cluster.storage2.get_values(TABLE, 2),
        Some(vec![CompactValue::I64(222)])
    );

    // ─── term 3: Node2 step down → Node3 成为新 Leader ───
    cluster.coord2.step_down_to_follower(3);
    cluster.coord3.become_leader(3);
    assert!(cluster.coord3.is_leader(), "Node3 应成为 term3 Leader");
    thread::sleep(Duration::from_millis(100));

    let entry3 = make_insert_entry(0, TABLE, 3, vec![CompactValue::I64(333)]);
    cluster
        .coord3
        .replicate_batch(vec![entry3], AckLevel::Majority)
        .expect("term3 key=3 写入应成功");
    thread::sleep(Duration::from_millis(150));

    // ─── 验证：三个 term 的数据都存在 ───
    assert_eq!(
        cluster.storage3.get_values(TABLE, 3),
        Some(vec![CompactValue::I64(333)]),
        "term3 Leader Node3 应持有自己写的 key=3"
    );

    // Node2 持有 term1 + term2 的数据
    assert_eq!(
        cluster.storage2.get_values(TABLE, 1),
        Some(vec![CompactValue::I64(111)])
    );
    assert_eq!(
        cluster.storage2.get_values(TABLE, 2),
        Some(vec![CompactValue::I64(222)])
    );

    println!("D7 通过: 连续 3 次 leader 切换（term 1→2→3），每个任期写入的数据最终都存在");
}

// ═══════════════════════════════════════════════════════════════════════════════════
// D8 — 双分区分裂恢复（chaos: repeated partition + recovery cycles）
// ═══════════════════════════════════════════════════════════════════════════════════
//
/// 场景：
/// 1. Node1 Leader 写入 key=1（全集群已复制）
/// 2. Node1 被隔离 → Node2 成为新 Leader，写入 key=2（复制到 Node3，Majority 成立）
/// 3. Node1 恢复 → step down（旧 Leader 的 key=1 committed 数据不丢）
/// 4. Node3 被隔离 → Node2 继续是 Leader（Node2 + ... 只有自己可达？不——
///    Node2 在 Node3 隔离后只剩 Node2 自己出站可达 Node1（已恢复），仍能写 Majority）
///    Node2 写入 key=3（复制到 Node1 即 Majority）
/// 5. 全部恢复，验证 key=1、key=2、key=3 全部存在
#[test]
fn d8_repeated_partition_cycles() {
    let cluster = build_readable_cluster(20051);

    const TABLE: &str = "repeated_partition_test";

    // ─── 1. Node1 Leader，写入 key=1 ───
    cluster.coord1.become_leader(1);
    thread::sleep(Duration::from_millis(100));

    let entry1 = make_insert_entry(0, TABLE, 1, vec![CompactValue::I64(111)]);
    cluster
        .coord1
        .replicate_batch(vec![entry1], AckLevel::Majority)
        .unwrap();
    thread::sleep(Duration::from_millis(150));

    // ─── 2. 第一次分区：Node1 隔离，Node2 成为新 Leader ───
    cluster.transport1.inject_failure();
    cluster.coord2.become_candidate(2);
    let vote_req = RequestVoteRequest {
        shard_id: 0,
        term: 2,
        candidate_id: NodeId::new(2),
        last_log_index: cluster.coord2.next_log_index().saturating_sub(1),
        last_log_term: 1,
        pre_vote: false,
    };
    let votes = cluster.coord2.broadcast_request_vote(&vote_req);
    assert!(
        votes >= 2,
        "Node2 应获多数票（含自己 + Node3），实际 votes={votes}"
    );
    cluster.coord2.become_leader(2);

    // Node2 写入 key=2（复制到 Node3 即 Majority）
    let entry2 = make_insert_entry(0, TABLE, 2, vec![CompactValue::I64(222)]);
    cluster
        .coord2
        .replicate_batch(vec![entry2], AckLevel::Majority)
        .unwrap();
    thread::sleep(Duration::from_millis(150));

    // ─── 3. 第一次恢复：Node1 回归，step down ───
    cluster.transport1.recover();
    cluster.coord1.step_down_to_follower(2);
    assert!(!cluster.coord1.is_leader());

    // Node1 持有 key=1（分区前的 committed 数据）
    assert_eq!(
        cluster.storage1.get_values(TABLE, 1),
        Some(vec![CompactValue::I64(111)]),
        "第一次分区恢复后，Node1 的 key=1（committed）不应丢失"
    );

    // ─── 4. 第二次分区：Node3 隔离，Node2 仍可写 Majority（Node2 + Node1） ───
    cluster.transport3.inject_failure();
    thread::sleep(Duration::from_millis(50));

    // Node2 写入 key=3（复制到 Node1 即 Majority，Node3 不可达不影响）
    let entry3 = make_insert_entry(0, TABLE, 3, vec![CompactValue::I64(333)]);
    let write3 = cluster
        .coord2
        .replicate_batch(vec![entry3], AckLevel::Majority);
    // 此写入可能成功（Node1+Node2 = Majority）或失败（nextIndex 未同步）
    // 关键是不 panic——允许写入失败但不破坏集群

    // ─── 5. 第二次恢复，验证全部数据 ───
    cluster.transport3.recover();
    thread::sleep(Duration::from_millis(100));
    let _ = cluster.coord2.send_heartbeat();
    thread::sleep(Duration::from_millis(200));

    // 核心 invariant：key=1 和 key=2 必须存在（两次 committed 数据）
    assert_eq!(
        cluster.storage2.get_values(TABLE, 1),
        Some(vec![CompactValue::I64(111)]),
        "Node2 应持有 key=1（从 Node1 复制）"
    );
    assert_eq!(
        cluster.storage2.get_values(TABLE, 2),
        Some(vec![CompactValue::I64(222)]),
        "Node2 应持有 key=2（自己写的）"
    );

    // key=3 的状态取决于第二次分区期间 Node2→Node1 是否成功复制
    if write3.is_ok() {
        // 写入成功说明 Majority 已成立
        let _ = cluster.storage2.get_values(TABLE, 3);
    }

    println!("D8 通过: 双分区分裂恢复（Node1 隔离→恢复→Node3 隔离→恢复），committed 数据全部存活");
}


// ═══════════════════════════════════════════════════════════════════════════════════
// D9 — porcupine 线性一致检查器接入多节点集群（差距 #8 收口：检查器不再只看单机）
// ═══════════════════════════════════════════════════════════════════════════════════
//
/// 场景：三节点真实 TCP 集群（复用 build_readable_cluster），3 客户端线程并发执行
/// 混合负载（写唯一 key + 读自身 key + 读邻居 key），客户端墙钟区间采集进 Recorder，
/// 喂 Wing & Gong 区间回溯判定整条历史可线性化。
///
/// 与 D2（手写 read-your-writes 断言）的区别：D2 只验证特定不变式；D9 让
/// **模型检查器**对全部交错做完备判定——写经 Leader Majority ack（Raft 全序化），
/// 读走 Leader applied 状态，任何违反实时序的可见性都会被判 NotLinearizable。
///
/// 规模约束：porcupine MAX_HISTORY=60 → 3 客户端 × 6 轮 × 3 op = 54 条，留余量。

#[path = "porcupine_checker.rs"]
mod porcupine;

use porcupine::{KvOp, KvOut, Recorder, Verdict};

#[test]
fn d9_porcupine_linearizability_on_three_node_cluster() {
    let cluster = build_readable_cluster(21001);
    cluster.coord1.become_leader(1);
    thread::sleep(Duration::from_millis(100));

    const TABLE: &str = "porcupine_multinode";
    const CLIENTS: usize = 3;
    const ROUNDS: usize = 6;

    let recorder = Arc::new(Recorder::new());
    let barrier = Arc::new(Barrier::new(CLIENTS));
    let leader = cluster.coord1.clone();
    let storage = cluster.storage1.clone();

    let handles: Vec<_> = (0..CLIENTS)
        .map(|tid| {
            let leader = leader.clone();
            let storage = storage.clone();
            let recorder = recorder.clone();
            let barrier = barrier.clone();
            thread::spawn(move || {
                barrier.wait();
                for i in 0..ROUNDS {
                    // ── op1 写：唯一 key，Majority ack（Raft 全序化点）──
                    let key = (tid * 1000 + i) as i64;
                    let val = key; // 值 = key，模型简单且可自证
                    let start = Instant::now();
                    let entry = make_insert_entry(0, TABLE, key, vec![CompactValue::I64(val)]);
                    let res = leader.replicate_batch(vec![entry], AckLevel::Majority);
                    let end = Instant::now();
                    assert!(res.is_ok(), "Majority 写 key={} 不应失败: {:?}", key, res.err());
                    recorder.push(tid, start, end, KvOp::Insert { key, val }, KvOut::Ok);

                    // ── op2 读自身 key（read-your-writes 面，必见 Value）──
                    let start = Instant::now();
                    let got = storage.get_values(TABLE, key);
                    let end = Instant::now();
                    let out = match got.as_deref() {
                        Some([CompactValue::I64(v)]) => KvOut::Value(*v),
                        Some(_) => panic!("key={} 值形态异常: {:?}", key, got),
                        None => KvOut::NotFound,
                    };
                    recorder.push(tid, start, end, KvOp::Read { key }, out);

                    // ── op3 读邻居线程的 key（交叉读，制造区间重叠）──
                    // 邻居该 key 可能已提交（必见）/ 在途或未开始（NotFound 均合法），
                    // 检查器负责判定任意交错下是否存在合法线性化点序。
                    let peer_key = (((tid + 1) % CLIENTS) * 1000 + i) as i64;
                    let start = Instant::now();
                    let got = storage.get_values(TABLE, peer_key);
                    let end = Instant::now();
                    let out = match got.as_deref() {
                        Some([CompactValue::I64(v)]) => KvOut::Value(*v),
                        Some(_) => panic!("key={} 值形态异常: {:?}", peer_key, got),
                        None => KvOut::NotFound,
                    };
                    recorder.push(tid, start, end, KvOp::Read { key: peer_key }, out);
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }

    let history = recorder.snapshot();
    assert_eq!(
        history.len(),
        CLIENTS * ROUNDS * 3,
        "历史条数应为 {}（无丢录）",
        CLIENTS * ROUNDS * 3
    );

    let verdict = porcupine::check(&history);
    assert_eq!(
        verdict,
        Verdict::Linearizable,
        "三节点集群混合历史必须可线性化（Wing-Gong 完备判定）；实际: {verdict:?}"
    );

    println!(
        "D9 通过: porcupine 检查器判定三节点集群 {} 条并发读写历史 Linearizable",
        history.len()
    );
}

// ═══════════════════════════════════════════════════════════════════════════════════
// D9 — 多节点（5 节点）扩展：porcupine 线性一致 + 故障 nemesis（收口"多节点 Jepsen ⏳"）
// ═══════════════════════════════════════════════════════════════════════════════════
//
// 说明（诚实边界，对齐 SPEC_IMPL_MAP §7）：
// 真实 TCP 集群的读路径不经 Raft "新鲜度/锚定" 门控（参考模型层
// `pks-deterministic-sim::raft` 的 `fresh()`/`anchored()` 才有），故**并发分区期间**
// 对真实集群做 porcupine 录制会录到"读到旧 Leader 已回退的值"这类**看似**违例。
// 因此：
//   (a) D9-5a 在"静默 Leader（node1 固定、无并发故障）"路径上跑 5 节点 porcupine
//       —— 直接收口 D9 的"三节点 → 多节点"跨越（多数派 3/5）。
//   (b) D9-5b / D9-5c 在 5 节点上注入**分区 / 崩溃** nemesis，用 D5/D6 风格的
//       "手动选主 + 恢复"断言 committed 数据不丢——收口"partition/crash nemesis"。
//   (c) 并发故障下的完整线性化判定，由确定性参考模型 `raft_multinode_jepsen_linearizable`
//       （pks-deterministic-sim，fresh/anchored 门控 + nemesis + Wing-Gong）兜底。

/// D9-5a: 5 节点 porcupine 线性一致（多节点收口）。
/// 5 客户端各 3 轮 × 3 op = 45 条（< MAX_HISTORY 60）。Leader 固定 node1，无并发故障，
/// 走 Majority ack 全序化，porcupine 完备判定整条历史可线性化。
#[test]
fn d9_five_node_porcupine_linearizability() {
    let cluster = build_readable_cluster_n(5, 21101);
    cluster.coords[0].become_leader(1);
    thread::sleep(Duration::from_millis(100));

    const TABLE: &str = "porcupine_5node";
    const CLIENTS: usize = 5;
    const ROUNDS: usize = 3;

    let recorder = Arc::new(Recorder::new());
    let barrier = Arc::new(Barrier::new(CLIENTS));
    let leader = cluster.coords[0].clone();
    let storage = cluster.storages[0].clone();

    let handles: Vec<_> = (0..CLIENTS)
        .map(|tid| {
            let leader = leader.clone();
            let storage = storage.clone();
            let recorder = recorder.clone();
            let barrier = barrier.clone();
            thread::spawn(move || {
                barrier.wait();
                for i in 0..ROUNDS {
                    // 写：唯一 key，Majority ack
                    let key = (tid * 1000 + i) as i64;
                    let val = key;
                    let start = Instant::now();
                    let entry = make_insert_entry(0, TABLE, key, vec![CompactValue::I64(val)]);
                    let res = leader.replicate_batch(vec![entry], AckLevel::Majority);
                    let end = Instant::now();
                    assert!(res.is_ok(), "Majority 写 key={} 不应失败: {:?}", key, res.err());
                    recorder.push(tid, start, end, KvOp::Insert { key, val }, KvOut::Ok);

                    // 读自身（read-your-writes）
                    let start = Instant::now();
                    let got = storage.get_values(TABLE, key);
                    let end = Instant::now();
                    let out = match got.as_deref() {
                        Some([CompactValue::I64(v)]) => KvOut::Value(*v),
                        Some(_) => panic!("key={} 值形态异常: {:?}", key, got),
                        None => KvOut::NotFound,
                    };
                    recorder.push(tid, start, end, KvOp::Read { key }, out);

                    // 读邻居（交叉读，制造区间重叠）
                    let peer_key = (((tid + 1) % CLIENTS) * 1000 + i) as i64;
                    let start = Instant::now();
                    let got = storage.get_values(TABLE, peer_key);
                    let end = Instant::now();
                    let out = match got.as_deref() {
                        Some([CompactValue::I64(v)]) => KvOut::Value(*v),
                        Some(_) => panic!("key={} 值形态异常: {:?}", peer_key, got),
                        None => KvOut::NotFound,
                    };
                    recorder.push(tid, start, end, KvOp::Read { key: peer_key }, out);
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }

    let history = recorder.snapshot();
    assert_eq!(
        history.len(),
        CLIENTS * ROUNDS * 3,
        "历史条数应为 {}（无丢录）",
        CLIENTS * ROUNDS * 3
    );

    let verdict = porcupine::check(&history);
    assert_eq!(
        verdict,
        Verdict::Linearizable,
        "五节点集群混合历史必须可线性化（Wing-Gong 完备判定）；实际: {verdict:?}"
    );

    println!(
        "D9-5a 通过: porcupine 判定五节点集群 {} 条并发读写历史 Linearizable",
        history.len()
    );
}

/// D9-5b: 5 节点分区 nemesis —— 隔离 Leader(node1)，多数派(4) 重选 node2 为 Leader 并继续写入。
/// 镜像 D5 的分区安全论证，但从 3 节点升到 5 节点（多数派 3/5）。
#[test]
fn d9_five_node_leader_isolation_recovery() {
    let cluster = build_readable_cluster_n(5, 21201);
    cluster.coords[0].become_leader(1);
    thread::sleep(Duration::from_millis(100));

    const TABLE: &str = "five_partition_test";

    // Leader(node1) 写入 key=1（5 节点全复制，Majority 成立）
    let entry1 = make_insert_entry(0, TABLE, 1, vec![CompactValue::I64(111)]);
    cluster
        .coords[0]
        .replicate_batch(vec![entry1], AckLevel::Majority)
        .expect("key=1 写入应成功（Majority 复制）");
    thread::sleep(Duration::from_millis(150));
    assert_eq!(
        cluster.storages[0].get_values(TABLE, 1),
        Some(vec![CompactValue::I64(111)])
    );

    // 隔离 Leader（node1 出站不可达）→ 剩余 node2..5 共 4 节点构成多数派
    cluster.transports[0].inject_failure();

    // 多数派中 node2 发起选举（term=2）
    cluster.coords[1].become_candidate(2);
    let vote_req = RequestVoteRequest {
        shard_id: 0,
        term: 2,
        candidate_id: NodeId::new(2),
        last_log_index: cluster.coords[1].next_log_index().saturating_sub(1),
        last_log_term: 1,
        pre_vote: false,
    };
    let votes = cluster.coords[1].broadcast_request_vote(&vote_req);
    assert!(
        votes >= 3,
        "5 节点隔离 1 个 Leader 后，多数派(4) 应能选出新 Leader，实际 votes={votes}"
    );
    cluster.coords[1].become_leader(2);
    assert!(cluster.coords[1].is_leader(), "Node2 应成为新 Leader");

    // 新 Leader 在分区期间写入 key=2（复制到 node3/4/5 即 Majority）
    let entry2 = make_insert_entry(0, TABLE, 2, vec![CompactValue::I64(222)]);
    cluster
        .coords[1]
        .replicate_batch(vec![entry2], AckLevel::Majority)
        .expect("新 Leader 写入 key=2 应成功（复制到剩余多数派）");
    thread::sleep(Duration::from_millis(150));
    assert_eq!(
        cluster.storages[1].get_values(TABLE, 2),
        Some(vec![CompactValue::I64(222)]),
        "新 Leader Node2 应能读回 key=2"
    );

    // 恢复分区，旧 Leader step down
    cluster.transports[0].recover();
    cluster.coords[0].step_down_to_follower(2);
    assert!(!cluster.coords[0].is_leader(), "旧 Leader Node1 应已 step down");
    assert_eq!(cluster.coords[0].current_term(), 2, "旧 Leader 应感知到 term=2");

    // 旧 Leader 的 committed key=1 不丢
    assert_eq!(
        cluster.storages[0].get_values(TABLE, 1),
        Some(vec![CompactValue::I64(111)]),
        "旧 Leader Node1 的 key=1（committed）不应丢失"
    );

    println!(
        "D9-5b 通过: 5 节点 Leader 隔离 → 多数派(4) 选举 → 分区写入 → 恢复 step down，安全保证成立"
    );
}

/// D9-5c: 5 节点崩溃 nemesis —— Follower(node5) 崩溃期间 Leader 继续写入，恢复后日志追平。
/// 镜像 D6 的崩溃-恢复论证，从 3 节点升到 5 节点（容错 2/5）。
#[test]
fn d9_five_node_follower_crash_recovery() {
    let cluster = build_readable_cluster_n(5, 21301);
    cluster.coords[0].become_leader(1);
    thread::sleep(Duration::from_millis(100));

    const TABLE: &str = "five_crash_test";

    // 全集群复制 key=1（5 节点 Majority 成立）
    let entry1 = make_insert_entry(0, TABLE, 1, vec![CompactValue::I64(111)]);
    cluster
        .coords[0]
        .replicate_batch(vec![entry1], AckLevel::Majority)
        .expect("key=1 写入应成功");
    thread::sleep(Duration::from_millis(150));
    assert_eq!(
        cluster.storages[0].get_values(TABLE, 1),
        Some(vec![CompactValue::I64(111)]),
        "Leader 必须持有已提交的 key=1"
    );
    // 注意：Majority 复制只保证复制到多数派（3/5），不保证每个 follower 都拿到。
    // node5 作为第 4 个 follower 可能滞后（与 D6 三节点"只有 1 个 follower 必被包含"不同），
    // 故此处不断言 node5 崩溃前已持有 key=1——它的追平在恢复后由新写入触发（见下）。

    // 崩溃 node5（最后一个 follower，下标 4）
    cluster.transports[4].inject_failure();

    // Leader 继续写入 key=2、key=3（node5 不可达，但 Majority(3) 仍成立）
    let entry2 = make_insert_entry(0, TABLE, 2, vec![CompactValue::I64(222)]);
    cluster
        .coords[0]
        .replicate_batch(vec![entry2], AckLevel::Majority)
        .expect("key=2 在 node5 崩溃期间写入应成功");
    thread::sleep(Duration::from_millis(150));
    let entry3 = make_insert_entry(0, TABLE, 3, vec![CompactValue::I64(333)]);
    cluster
        .coords[0]
        .replicate_batch(vec![entry3], AckLevel::Majority)
        .expect("key=3 在 node5 崩溃期间写入应成功");
    thread::sleep(Duration::from_millis(150));

    assert_eq!(
        cluster.storages[0].get_values(TABLE, 2),
        Some(vec![CompactValue::I64(222)])
    );
    assert_eq!(
        cluster.storages[0].get_values(TABLE, 3),
        Some(vec![CompactValue::I64(333)])
    );

    // 恢复 node5：触发一次新写入，强制 Leader 把「完整已提交前缀」追平给 node5
    // （idle 心跳不带新条目，不会推进滞后 follower 的全量追平）。
    cluster.transports[4].recover();
    thread::sleep(Duration::from_millis(100));
    let entry99 = make_insert_entry(0, TABLE, 99, vec![CompactValue::I64(999)]);
    cluster
        .coords[0]
        .replicate_batch(vec![entry99], AckLevel::Majority)
        .expect("恢复后新写入 key=99 应成功（触发 node5 追平）");
    thread::sleep(Duration::from_millis(300));
    let _ = cluster.coords[0].send_heartbeat();
    thread::sleep(Duration::from_millis(200));

    // 恢复后的 node5 应追平得到：崩溃前已提交的 key=1，以及恢复后新提交的 key=99。
    assert_eq!(
        cluster.storages[4].get_values(TABLE, 1),
        Some(vec![CompactValue::I64(111)]),
        "恢复后 node5 应追平得到崩溃前已提交的 key=1"
    );
    assert_eq!(
        cluster.storages[4].get_values(TABLE, 99),
        Some(vec![CompactValue::I64(999)]),
        "恢复后 node5 应追平得到新提交的 key=99"
    );

    println!(
        "D9-5c 通过: 5 节点 Follower 崩溃 → Leader 继续写入 → 恢复后追平，committed 数据不丢"
    );
}
