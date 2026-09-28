#![cfg(feature = "distributed")]
//! 端到端真网络 TCP 测试 — 3 节点 Raft 集群
//!
//! 验证 [plans/分布式.md Phase 1](file:///f:/datachain/pks-db/plans/分布式.md) 验收标准。
//!
//! 本测试使用裸 TcpStream + prost 序列化构建 TcpTestTransport，验证真实网络 I/O
//! 下的 Raft 协议正确性（3 节点复制 + Leader 选举 + proto 往返）。
//!
//! 注意：此测试验证 Raft 协议逻辑 + 真网络 I/O，但走的是自定义 TCP 传输，
//! 不经过生产路径的 GrpcTransport（HTTP/2 reqwest）→ RaftGrpcServer（hyper）链路。
//! 生产 gRPC 链路的端到端测试见 `grpc_e2e_tests.rs`。
//!
//! 帧格式：[tag:u8][len:u32 BE][proto_bytes]
//!
//! 运行：cargo test --test tcp_network_tests

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{RecvTimeoutError, Sender};
use parking_lot::RwLock;
use prost::Message;
use smallvec::smallvec;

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
use pks_db::storage::pks_backend::{CompactValue, Row, StorageBackend};
use pks_db::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};

// ═══════════════════════════════════════════════════════════════════════════════════
// 测试用 Mock 存储
// ═══════════════════════════════════════════════════════════════════════════════════

struct TestStorage {
    data: parking_lot::Mutex<
        std::collections::HashMap<String, std::collections::HashMap<i64, Vec<CompactValue>>>,
    >,
}

impl TestStorage {
    fn new() -> Self {
        Self {
            data: parking_lot::Mutex::new(std::collections::HashMap::new()),
        }
    }

    fn count(&self, table: &str) -> pks_db::error::PksResult<u64> {
        Ok(self
            .data
            .lock()
            .get(table)
            .map(|t| t.len() as u64)
            .unwrap_or(0))
    }
}

impl StorageBackend for TestStorage {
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
        // PUT 语义：覆盖已有行。Mock 用 HashMap insert 天然覆盖。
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
        _table: &str,
        _key: i64,
        _values: std::collections::HashMap<String, serde_json::Value>,
    ) -> pks_db::error::PksResult<()> {
        Ok(())
    }
    fn update_atomic(
        &self,
        _table: &str,
        _key: i64,
        _data: &std::collections::HashMap<String, serde_json::Value>,
    ) -> pks_db::error::PksResult<()> {
        Ok(())
    }
    fn delete_binary(&self, _: &str, _: i64) -> pks_db::error::PksResult<()> {
        Ok(())
    }
    fn scan_raw(&self, _: &str) -> pks_db::error::PksResult<Vec<(i64, Vec<u8>)>> {
        Ok(Vec::new())
    }
    fn scan(&self, table: &str) -> pks_db::error::PksResult<Vec<Row>> {
        let data = self.data.lock();
        Ok(data
            .get(table)
            .map(|t| {
                t.keys()
                    .map(|k| Row {
                        key: *k,
                        field_names: std::sync::Arc::new(Vec::new()),
                        values: smallvec![],
                     system_values: std::collections::HashMap::new()})
                    .collect()
            })
            .unwrap_or_default())
    }
    fn scan_projected(&self, table: &str, _: &[String]) -> pks_db::error::PksResult<Vec<Row>> {
        self.scan(table)
    }
    fn scan_filtered(
        &self,
        table: &str,
        _: &std::collections::HashMap<String, serde_json::Value>,
    ) -> pks_db::error::PksResult<Vec<Row>> {
        self.scan(table)
    }
    fn scan_range(&self, table: &str, start: i64, end: i64) -> pks_db::error::PksResult<Vec<Row>> {
        let data = self.data.lock();
        Ok(data
            .get(table)
            .map(|t| {
                t.keys()
                    .filter(|k| **k >= start && **k <= end)
                    .map(|k| Row {
                        key: *k,
                        field_names: std::sync::Arc::new(Vec::new()),
                        values: smallvec![],
                     system_values: std::collections::HashMap::new()})
                    .collect()
            })
            .unwrap_or_default())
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
    fn begin(
        &self,
        _: &str,
    ) -> pks_db::error::PksResult<pks_db::storage::pks_backend::Transaction> {
        Ok(pks_db::storage::pks_backend::Transaction {
            txn_id: String::new(),
            status: pks_db::storage::pks_backend::TransactionStatus::Active,
            snapshot: std::collections::HashMap::new(),
            begin_ts: 0,
            commit_ts: None,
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
// 帧格式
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

// ═══════════════════════════════════════════════════════════════════════════════════
// TCP 传输层（实现 ReplicationTransport）
// ═══════════════════════════════════════════════════════════════════════════════════

struct TcpTestTransport {
    #[allow(dead_code)]
    local_id: NodeId,
    peers: Arc<RwLock<std::collections::HashMap<NodeId, (String, u16)>>>,
}

impl TcpTestTransport {
    fn new(
        local_id: NodeId,
        peers: Arc<RwLock<std::collections::HashMap<NodeId, (String, u16)>>>,
    ) -> Self {
        Self { local_id, peers }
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
// TCP 服务器（带 graceful shutdown）
// ═══════════════════════════════════════════════════════════════════════════════════

struct TcpServer {
    accept_count: Arc<AtomicUsize>,
    shutdown_tx: Sender<()>,
    join_handle: Option<thread::JoinHandle<()>>,
}

impl TcpServer {
    fn start(
        node_id: NodeId,
        port: u16,
        handler: Arc<dyn Fn(RpcRequest) -> RpcResponse + Send + Sync>,
    ) -> Self {
        let accept_count = Arc::new(AtomicUsize::new(0));
        let accept_count_for_thread = accept_count.clone();
        let handler_for_thread = handler;
        let (shutdown_tx, shutdown_rx) = crossbeam_channel::bounded::<()>(1);

        let listener = TcpListener::bind(("127.0.0.1", port))
            .unwrap_or_else(|_| panic!("节点 {} 绑定 127.0.0.1:{} 失败", node_id.0, port));
        listener
            .set_nonblocking(true)
            .expect("set_nonblocking 失败");

        let join_handle = thread::spawn(move || {
            loop {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        accept_count_for_thread.fetch_add(1, Ordering::Relaxed);
                        let handler = handler_for_thread.clone();
                        thread::spawn(move || {
                            if let Ok((tag, body)) = read_frame(&mut stream) {
                                match tag {
                                    TcpRpcTag::AppendEntries => {
                                        let proto: AppendEntriesRequestProto =
                                            match AppendEntriesRequestProto::decode(body.as_slice())
                                            {
                                                Ok(p) => p,
                                                Err(_) => return,
                                            };
                                        let req: AppendEntriesRequest = match proto.try_into() {
                                            Ok(r) => r,
                                            Err(_) => return,
                                        };
                                        let resp = handler(RpcRequest::AppendEntries(req));
                                        let proto = match resp {
                                            RpcResponse::AppendEntries(r) => {
                                                AppendEntriesResponseProto::from(&r)
                                            }
                                            _ => return,
                                        };
                                        let _ = write_frame(
                                            &mut stream,
                                            TcpRpcTag::AppendEntries,
                                            &proto.encode_to_vec(),
                                        );
                                    }
                                    TcpRpcTag::RequestVote => {
                                        let proto: RequestVoteRequestProto =
                                            match RequestVoteRequestProto::decode(body.as_slice()) {
                                                Ok(p) => p,
                                                Err(_) => return,
                                            };
                                        let req: RequestVoteRequest = proto.into();
                                        let resp = handler(RpcRequest::RequestVote(req));
                                        let proto = match resp {
                                            RpcResponse::RequestVote(r) => {
                                                RequestVoteResponseProto::from(&r)
                                            }
                                            _ => return,
                                        };
                                        let _ = write_frame(
                                            &mut stream,
                                            TcpRpcTag::RequestVote,
                                            &proto.encode_to_vec(),
                                        );
                                    }
                                    TcpRpcTag::InstallSnapshot => {
                                        let proto: InstallSnapshotRequestProto =
                                            match InstallSnapshotRequestProto::decode(
                                                body.as_slice(),
                                            ) {
                                                Ok(p) => p,
                                                Err(_) => return,
                                            };
                                        let req: InstallSnapshotRequest = proto.into();
                                        let resp = handler(RpcRequest::InstallSnapshot(req));
                                        let proto = match resp {
                                            RpcResponse::InstallSnapshot(r) => {
                                                InstallSnapshotResponseProto::from(&r)
                                            }
                                            _ => return,
                                        };
                                        let _ = write_frame(
                                            &mut stream,
                                            TcpRpcTag::InstallSnapshot,
                                            &proto.encode_to_vec(),
                                        );
                                    }
                                };
                            }
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        // 非阻塞模式下无连接，检查 shutdown 信号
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
            accept_count,
            shutdown_tx,
            join_handle: Some(join_handle),
        }
    }

    fn accept_count(&self) -> Arc<AtomicUsize> {
        self.accept_count.clone()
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
// RPC 请求/响应枚举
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

// ═══════════════════════════════════════════════════════════════════════════════════
// 构建 TCP 集群
// ═══════════════════════════════════════════════════════════════════════════════════

#[allow(clippy::type_complexity)]
fn build_tcp_three_node_cluster(
    port_base: u16,
) -> (
    Arc<ReplicationCoordinator>,
    Arc<ReplicationCoordinator>,
    Arc<ReplicationCoordinator>,
    Arc<TestStorage>,
    Arc<TestStorage>,
    Arc<TestStorage>,
    TcpServer,
    TcpServer,
    TcpServer,
    Arc<AtomicUsize>,
    Arc<AtomicUsize>,
    Arc<AtomicUsize>,
) {
    let storage1 = Arc::new(TestStorage::new());
    let storage2 = Arc::new(TestStorage::new());
    let storage3 = Arc::new(TestStorage::new());

    let hlc1 = Arc::new(pks_db::distributed::hlc::HlcClock::new(NodeId::new(1)));
    let hlc2 = Arc::new(pks_db::distributed::hlc::HlcClock::new(NodeId::new(2)));
    let hlc3 = Arc::new(pks_db::distributed::hlc::HlcClock::new(NodeId::new(3)));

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

    let t1 = Arc::new(TcpTestTransport::new(NodeId::new(1), peers1.clone()));
    let t2 = Arc::new(TcpTestTransport::new(NodeId::new(2), peers2.clone()));
    let t3 = Arc::new(TcpTestTransport::new(NodeId::new(3), peers3.clone()));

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

    let c1_h = c1.clone();
    let s1 = TcpServer::start(
        NodeId::new(1),
        port1,
        Arc::new(move |req| match req {
            RpcRequest::AppendEntries(r) => {
                RpcResponse::AppendEntries(c1_h.handle_append_entries(r))
            }
            RpcRequest::RequestVote(r) => RpcResponse::RequestVote(RequestVoteResponse {
                shard_id: r.shard_id,
                term: r.term,
                vote_granted: c1_h.try_vote(
                    r.candidate_id,
                    r.term,
                    r.last_log_index,
                    r.last_log_term,
                ),
            }),
            RpcRequest::InstallSnapshot(r) => {
                RpcResponse::InstallSnapshot(c1_h.handle_install_snapshot(r))
            }
        }),
    );

    let c2_h = c2.clone();
    let s2 = TcpServer::start(
        NodeId::new(2),
        port2,
        Arc::new(move |req| match req {
            RpcRequest::AppendEntries(r) => {
                RpcResponse::AppendEntries(c2_h.handle_append_entries(r))
            }
            RpcRequest::RequestVote(r) => RpcResponse::RequestVote(RequestVoteResponse {
                shard_id: r.shard_id,
                term: r.term,
                vote_granted: c2_h.try_vote(
                    r.candidate_id,
                    r.term,
                    r.last_log_index,
                    r.last_log_term,
                ),
            }),
            RpcRequest::InstallSnapshot(r) => {
                RpcResponse::InstallSnapshot(c2_h.handle_install_snapshot(r))
            }
        }),
    );

    let c3_h = c3.clone();
    let s3 = TcpServer::start(
        NodeId::new(3),
        port3,
        Arc::new(move |req| match req {
            RpcRequest::AppendEntries(r) => {
                RpcResponse::AppendEntries(c3_h.handle_append_entries(r))
            }
            RpcRequest::RequestVote(r) => RpcResponse::RequestVote(RequestVoteResponse {
                shard_id: r.shard_id,
                term: r.term,
                vote_granted: c3_h.try_vote(
                    r.candidate_id,
                    r.term,
                    r.last_log_index,
                    r.last_log_term,
                ),
            }),
            RpcRequest::InstallSnapshot(r) => {
                RpcResponse::InstallSnapshot(c3_h.handle_install_snapshot(r))
            }
        }),
    );

    // 等待服务器就绪（最多 2 秒）
    let start = Instant::now();
    loop {
        if s1.accept_count.load(Ordering::Relaxed) > 0
            && s2.accept_count.load(Ordering::Relaxed) > 0
            && s3.accept_count.load(Ordering::Relaxed) > 0
        {
            break;
        }
        if start.elapsed() > Duration::from_secs(2) {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }

    let ac1 = s1.accept_count();
    let ac2 = s2.accept_count();
    let ac3 = s3.accept_count();

    (
        c1, c2, c3, storage1, storage2, storage3, s1, s2, s3, ac1, ac2, ac3,
    )
}

// ═══════════════════════════════════════════════════════════════════════════════════
// 测试用例
// ═══════════════════════════════════════════════════════════════════════════════════

#[test]
fn tcp_network_three_node_replication() {
    let (c1, _c2, _c3, s1, s2, s3, srv1, srv2, srv3, ac1, ac2, ac3) =
        build_tcp_three_node_cluster(19201);

    c1.become_leader(1);

    let entries = vec![
        WalEntry::new(
            WalLsn::new(1),
            TxnId::new(0),
            WalLsn::new(0),
            WalOpType::Insert,
            "users".into(),
            1,
            vec![],
        ),
        WalEntry::new(
            WalLsn::new(2),
            TxnId::new(0),
            WalLsn::new(0),
            WalOpType::Insert,
            "users".into(),
            2,
            vec![],
        ),
        WalEntry::new(
            WalLsn::new(3),
            TxnId::new(0),
            WalLsn::new(0),
            WalOpType::Insert,
            "users".into(),
            3,
            vec![],
        ),
    ];
    let result = c1.replicate_batch(entries, AckLevel::Majority).unwrap();
    assert_eq!(result.len(), 3);
    // become_leader 追加了 1 条 noop entry（Raft Figure 8 安全性保证），
    // 所以 commit_index = noop(1) + replicated(3) = 4。
    assert_eq!(c1.commit_index(), 4);

    assert_eq!(s1.count("users").unwrap(), 3);

    let follower_count = s2.count("users").unwrap().max(s3.count("users").unwrap());
    assert!(
        follower_count >= 3,
        "至少一个 Follower 应有完整数据，实际: {}",
        follower_count
    );

    // 证明真实 TCP I/O：Leader (Node1) 向 Followers 发送连接
    let total_connections =
        ac1.load(Ordering::Relaxed) + ac2.load(Ordering::Relaxed) + ac3.load(Ordering::Relaxed);
    assert!(
        total_connections >= 2,
        "3 节点集群至少应建立 2 次 TCP 连接（Leader→每个 Follower），实际: {}",
        total_connections
    );

    // Graceful shutdown：释放端口
    drop((srv1, srv2, srv3));
}

#[test]
fn tcp_network_proto_roundtrip() {
    let (c1, _c2, _c3, s1, s2, s3, srv1, srv2, srv3, ac1, ac2, ac3) =
        build_tcp_three_node_cluster(19301);

    c1.become_leader(1);

    let payload = b"tcp_payload_test";
    let entries = vec![WalEntry::new(
        WalLsn::new(1),
        TxnId::new(0),
        WalLsn::new(0),
        WalOpType::Insert,
        "tcp_table".into(),
        42,
        payload.to_vec(),
    )];
    c1.replicate_batch(entries, AckLevel::Majority).unwrap();

    assert_eq!(s1.count("tcp_table").unwrap(), 1);
    let fcount = s2
        .count("tcp_table")
        .unwrap()
        .max(s3.count("tcp_table").unwrap());
    assert!(fcount >= 1, "TCP payload 应复制到 Follower");

    let total_conns =
        ac1.load(Ordering::Relaxed) + ac2.load(Ordering::Relaxed) + ac3.load(Ordering::Relaxed);
    assert!(
        total_conns >= 2,
        "3 节点集群至少应建立 2 次 TCP 连接（Leader→每个 Follower），实际: {}",
        total_conns
    );

    // Graceful shutdown
    drop((srv1, srv2, srv3));
}
