//! gRPC 传输层 — 节点间 Raft 复制的网络实现
//!
//! 遵循 [plans/分布式.md §4.2](file:///f:/datachain/pks-db/plans/分布式.md)。
//!
//! ## 设计决策
//!
//! **不使用 tonic-build**（避免 protoc 二进制依赖），而是：
//! - **prost** 纯 Rust 定义消息（`proto.rs`）
//! - **hyper** HTTP/2 传输（已是现有依赖，`http-server` feature）
//! - gRPC 帧格式：`[压缩标志(1B)] [消息长度(4B BE)] [消息体]`
//!
//! 这是最简单的可行方案：gRPC 本质就是 HTTP/2 + protobuf + 5字节帧头。

#![cfg(feature = "distributed")]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use prost::Message as ProstMessage;

#[cfg(feature = "crypto-gm")]
use crate::distributed::node_auth::NodeAuthenticator;
use crate::distributed::proto::*;
use crate::distributed::transport::{
    AppendEntriesRequest, AppendEntriesResponse, InstallSnapshotRequest, InstallSnapshotResponse,
    RequestVoteRequest, RequestVoteResponse, TransportError,
};
use crate::distributed::types::{ClusterConfig, NodeId};

/// 节点 SM9 认证器句柄类型。
///
/// crypto-gm 启用 = `Option<Arc<NodeAuthenticator>>`；关闭 = `Option<()>`（恒 None，
/// 节点间签名验证/签名路径整体不编译）。None 语义两种情况一致。
#[cfg(feature = "crypto-gm")]
type NodeAuthOpt = Option<Arc<NodeAuthenticator>>;
#[cfg(not(feature = "crypto-gm"))]
type NodeAuthOpt = Option<()>;

// gRPC 路径常量
const PATH_APPEND_ENTRIES: &str = "/pksdb.raft.RaftService/AppendEntries";
const PATH_REQUEST_VOTE: &str = "/pksdb.raft.RaftService/RequestVote";
const PATH_INSTALL_SNAPSHOT: &str = "/pksdb.raft.RaftService/InstallSnapshot";

// gRPC 节点认证 header（P3：SM9 签名）
const HEADER_NODE_SIGNATURE: &str = "x-pks-node-signature";

// P5：W3C Trace Context 传播
use crate::distributed::w3c_trace::{self, HEADER_TRACEPARENT};

// ── gRPC 帧编解码 ───────────────────────────────────────────────────────────────

/// 编码 gRPC 帧：`[压缩标志(1B, 0=无压缩)] [长度(4B, BE)] [消息体]`
fn encode_grpc_frame(body: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(5 + body.len());
    frame.push(0u8); // 无压缩
    frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
    frame.extend_from_slice(body);
    frame
}

/// 解码 gRPC 帧：返回消息体
fn decode_grpc_frame(frame: &[u8]) -> Result<&[u8], TransportError> {
    if frame.len() < 5 {
        return Err(TransportError::Other("gRPC 帧过短 (< 5 字节)".into()));
    }
    let compressed = frame[0] != 0;
    if compressed {
        return Err(TransportError::Other("gRPC 压缩不支持".into()));
    }
    let msg_len = u32::from_be_bytes([frame[1], frame[2], frame[3], frame[4]]) as usize;
    if frame.len() < 5 + msg_len {
        return Err(TransportError::Other("gRPC 帧长度不匹配".into()));
    }
    Ok(&frame[5..5 + msg_len])
}

// ── RPC Handler trait ──────────────────────────────────────────────────────────

/// 入站 RPC 处理器
///
/// gRPC server 收到 RPC 后调用对应方法。
pub trait RpcHandler: Send + Sync {
    fn handle_append_entries(&self, req: AppendEntriesRequestProto) -> AppendEntriesResponseProto;
    fn handle_request_vote(&self, req: RequestVoteRequestProto) -> RequestVoteResponseProto;
    fn handle_install_snapshot(
        &self,
        req: InstallSnapshotRequestProto,
    ) -> InstallSnapshotResponseProto;
}

// ── GrpcTransport（客户端） ─────────────────────────────────────────────────────

/// gRPC 传输层客户端
///
/// 实现 `ReplicationTransport` trait，通过 HTTP/2 连接与 peer 节点通信。
/// 使用 `reqwest`（已有依赖）发送 HTTP/2 + protobuf 请求。
///
/// P3：可选 SM9 节点签名认证（通过 `with_auth()` 注入）。
pub struct GrpcTransport {
    #[allow(dead_code)] // 签名/路由预留（P3 节点签名接线待用）
    local_id: NodeId,
    /// peer 地址 map
    peer_addrs: HashMap<NodeId, String>,
    /// HTTP 客户端（HTTP/2）
    client: reqwest::blocking::Client,
    /// RPC 超时
    #[allow(dead_code)] // client 构建时已固化超时；字段保留作配置镜像
    timeout: Duration,
    /// P3：节点 SM9 认证器（None = 禁用节点签名，兼容现有单测）
    node_auth: NodeAuthOpt,
}

impl GrpcTransport {
    pub fn new(config: &ClusterConfig) -> Self {
        // 客户端连接 peer 的 internal_addr（Raft gRPC 端口 = rpc_addr.port + 1），
        // 与 RaftGrpcServer bind 的端口对称。
        let peer_addrs: HashMap<NodeId, String> = config
            .nodes
            .iter()
            .filter(|n| n.id != config.local_id)
            .map(|n| {
                let addr = n.internal_addr.unwrap_or_else(|| {
                    // fallback：internal_addr 未设置时从 rpc_addr 派生
                    std::net::SocketAddr::new(
                        n.rpc_addr.ip(),
                        n.rpc_addr
                            .port()
                            .checked_add(1)
                            .unwrap_or(n.rpc_addr.port()),
                    )
                });
                (n.id, format!("http://{}", addr))
            })
            .collect();

        let client = reqwest::blocking::Client::builder()
            .http2_prior_knowledge()
            // 节点间 Raft 通信直连 peer（localhost/内网），必须绕过系统代理：
            // 本机代理软件会劫持 127.0.0.1 流量且常不支持 h2 prior-knowledge，
            // 导致 grpc e2e 在开着代理的机器上假失败。
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .expect("gRPC HTTP/2 client 构建失败");

        Self {
            local_id: config.local_id,
            peer_addrs,
            client,
            timeout: Duration::from_secs(5),
            node_auth: None,
        }
    }

    /// P3：注入 SM9 节点认证器（启用节点间签名验证）
    #[cfg(feature = "crypto-gm")]
    pub fn with_auth(mut self, auth: Arc<NodeAuthenticator>) -> Self {
        self.node_auth = Some(auth);
        self
    }

    /// 发送 gRPC unary 请求
    fn send_unary<Req, Resp>(
        &self,
        target: NodeId,
        path: &str,
        request: &Req,
    ) -> Result<Resp, TransportError>
    where
        Req: ProstMessage,
        Resp: ProstMessage + Default,
    {
        // 故障注入（failpoints feature）：2PC/Raft RPC 发送失败必须干净
        // 上抛（调用方重试/熔断），不得 panic。
        #[cfg(feature = "failpoints")]
        fail::fail_point!("grpc_send_unary", |_| {
            Err(TransportError::Other(format!(
                "injected grpc_send_unary failure for node {}",
                target.0
            )))
        });
        let addr = self
            .peer_addrs
            .get(&target)
            .ok_or(TransportError::Unreachable(target))?;

        let url = format!("{}{}", addr, path);

        // 编码请求
        let body_bytes = request.encode_to_vec();
        let frame = encode_grpc_frame(&body_bytes);

        // P3：SM9 签名（将 proto bytes 作为签名 body）
        let mut request_builder = self
            .client
            .post(&url)
            .header("content-type", "application/grpc")
            .header("te", "trailers");
        #[cfg(feature = "crypto-gm")]
        if let Some(auth) = &self.node_auth {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            let signed = auth
                .sign_message(body_bytes.clone(), now_ms)
                .map_err(|e| TransportError::Other(format!("node message signing failed: {}", e)))?;
            let sig_bytes = postcard::to_allocvec(&signed)
                .map_err(|e| TransportError::Other(format!("node message serialization failed: {}", e)))?;
            request_builder = request_builder.header(
                HEADER_NODE_SIGNATURE,
                base64::Engine::encode(&base64::engine::general_purpose::STANDARD, sig_bytes),
            );
        }

        // P5：W3C traceparent 注入——若有活跃上下文（入站 RPC 或显式根 span 建立），
        // 将 traceparent header 写入出站请求，实现跨节点链路传播。
        if let Some(tp) = w3c_trace::current_outbound_traceparent() {
            request_builder = request_builder.header(HEADER_TRACEPARENT, tp);
        }

        // 发送 HTTP/2 POST
        let response = request_builder
            .body(frame)
            .send()
            .map_err(|e| TransportError::Other(format!("gRPC request failed: {}", e)))?;

        let status = response.status();
        let resp_body = response
            .bytes()
            .map_err(|e| TransportError::Other(format!("response read failed: {}", e)))?;

        if !status.is_success() {
            return Err(TransportError::Other(format!(
                "gRPC 返回错误状态: {} body={}",
                status,
                String::from_utf8_lossy(&resp_body)
            )));
        }

        // 解码 gRPC 帧
        let msg_body = decode_grpc_frame(&resp_body)?;
        let resp = Resp::decode(msg_body)
            .map_err(|e| TransportError::Other(format!("protobuf decoding failed: {}", e)))?;

        Ok(resp)
    }
}

impl crate::distributed::transport::ReplicationTransport for GrpcTransport {
    fn append_entries(
        &self,
        target: NodeId,
        request: AppendEntriesRequest,
    ) -> Result<AppendEntriesResponse, TransportError> {
        let proto = AppendEntriesRequestProto::from(&request);
        let resp: AppendEntriesResponseProto =
            self.send_unary(target, PATH_APPEND_ENTRIES, &proto)?;
        Ok(resp.into())
    }

    fn request_vote(
        &self,
        target: NodeId,
        request: RequestVoteRequest,
    ) -> Result<RequestVoteResponse, TransportError> {
        let proto = RequestVoteRequestProto::from(&request);
        let resp: RequestVoteResponseProto = self.send_unary(target, PATH_REQUEST_VOTE, &proto)?;
        Ok(resp.into())
    }

    fn install_snapshot(
        &self,
        target: NodeId,
        request: InstallSnapshotRequest,
    ) -> Result<InstallSnapshotResponse, TransportError> {
        let proto = InstallSnapshotRequestProto::from(&request);
        let resp: InstallSnapshotResponseProto =
            self.send_unary(target, PATH_INSTALL_SNAPSHOT, &proto)?;
        Ok(resp.into())
    }
}

// ── gRPC Server（基于 hyper） ────────────────────────────────────────────────────

/// gRPC Raft Server
///
/// 使用 hyper HTTP/2 server 接收 gRPC 请求，分发到 RpcHandler。
///
/// P3：可选 SM9 节点认证器（验证入站 RPC 的签名）。
pub struct RaftGrpcServer {
    handler: Arc<dyn RpcHandler>,
    listen_addr: SocketAddr,
    /// P3：节点 SM9 认证器（None = 禁用节点签名验证）
    node_auth: NodeAuthOpt,
}

impl RaftGrpcServer {
    pub fn new(handler: Arc<dyn RpcHandler>, listen_addr: SocketAddr) -> Self {
        Self {
            handler,
            listen_addr,
            node_auth: None,
        }
    }

    /// P3：注入 SM9 节点认证器（验证入站 RPC 的节点签名）
    #[cfg(feature = "crypto-gm")]
    pub fn with_node_auth(mut self, auth: Arc<NodeAuthenticator>) -> Self {
        self.node_auth = Some(auth);
        self
    }

    /// 启动 gRPC server（阻塞，应在 tokio::spawn 中运行）
    ///
    /// P3：若 `node_auth` 存在，每个入站连接在路由到 handler 前先验签。
    pub async fn serve(self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        use hyper::Request;
        use hyper::body::Incoming;
        use hyper::server::conn::http2;
        use hyper::service::service_fn;
        use hyper_util::rt::TokioExecutor;
        use hyper_util::rt::TokioIo;
        use tokio::net::TcpListener;

        let listener = TcpListener::bind(self.listen_addr).await?;
        tracing::info!(addr = %self.listen_addr, "Raft gRPC server 启动");

        let handler = self.handler.clone();
        let node_auth = self.node_auth.clone();

        loop {
            let (stream, peer_addr) = listener.accept().await?;
            let handler = handler.clone();
            let node_auth = node_auth.clone();

            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let handler = handler.clone();
                let svc = service_fn(move |req: Request<Incoming>| {
                    let handler = handler.clone();
                    let auth = node_auth.clone();
                    async move { handle_grpc_request(handler, auth, req).await }
                });

                if let Err(e) = http2::Builder::new(TokioExecutor::default())
                    .serve_connection(io, svc)
                    .await
                    && !e.to_string().contains("connection closed")
                {
                    tracing::warn!(peer = %peer_addr, error = %e, "gRPC 连接错误");
                }
            });
        }
    }
}

// ── CoordinatorRpcHandler：把入站 gRPC RPC 接到 ReplicationCoordinator ──────────────

/// Raft 协调器的 gRPC 入站适配器。
///
/// 实现 `RpcHandler`，将 proto 请求解码为 transport 层类型，
/// 转发给 `ReplicationCoordinator` 的入站方法（`handle_append_entries` 等），
/// 再将响应编码回 proto。
///
/// 所有方法都是 `&self`（coordinator 内部用 `parking_lot::Mutex` 同步），
/// 因此 `Arc<ReplicationCoordinator>` 可直接共享，无需外部锁。
pub struct CoordinatorRpcHandler {
    coordinator: Arc<crate::distributed::replication::ReplicationCoordinator>,
}

impl CoordinatorRpcHandler {
    pub fn new(coordinator: Arc<crate::distributed::replication::ReplicationCoordinator>) -> Self {
        Self { coordinator }
    }
}

/// Multi-Raft RPC handler：按消息的 shard_id 路由到对应 coordinator。
///
/// 持有 shard_id → coordinator 映射 + 一个默认 coordinator（shard 0/未知 shard 回退）。
/// 用于 per-shard 独立选举：每个 shard 的 AppendEntries/RequestVote/InstallSnapshot
/// 各路由到自己的 coordinator，互不串扰。
pub struct MultiShardRpcHandler {
    default_coordinator: Arc<crate::distributed::replication::ReplicationCoordinator>,
    shard_coordinators: std::collections::HashMap<
        u32,
        Arc<crate::distributed::replication::ReplicationCoordinator>,
    >,
}

impl MultiShardRpcHandler {
    pub fn new(
        default_coordinator: Arc<crate::distributed::replication::ReplicationCoordinator>,
        shard_coordinators: std::collections::HashMap<
            u32,
            Arc<crate::distributed::replication::ReplicationCoordinator>,
        >,
    ) -> Self {
        Self {
            default_coordinator,
            shard_coordinators,
        }
    }

    fn coord_for(
        &self,
        shard_id: u32,
    ) -> &Arc<crate::distributed::replication::ReplicationCoordinator> {
        self.shard_coordinators
            .get(&shard_id)
            .unwrap_or(&self.default_coordinator)
    }
}

impl RpcHandler for MultiShardRpcHandler {
    fn handle_append_entries(&self, req: AppendEntriesRequestProto) -> AppendEntriesResponseProto {
        match AppendEntriesRequest::try_from(req) {
            Ok(req) => {
                let coord = self.coord_for(req.shard_id);
                let resp = coord.handle_append_entries(req);
                AppendEntriesResponseProto::from(&resp)
            }
            Err(e) => {
                tracing::warn!(error = %e, "AppendEntries proto→transport 解码失败");
                AppendEntriesResponseProto {
                    shard_id: self.default_coordinator.shard_id().0,
                    term: self.default_coordinator.current_term(),
                    success: false,
                    match_index: 0,
                }
            }
        }
    }

    fn handle_request_vote(&self, req: RequestVoteRequestProto) -> RequestVoteResponseProto {
        let req: RequestVoteRequest = req.into();
        let coord = self.coord_for(req.shard_id);
        let granted = coord.try_vote(
            req.candidate_id,
            req.term,
            req.last_log_index,
            req.last_log_term,
        );
        let term = coord.current_term();
        RequestVoteResponseProto {
            shard_id: req.shard_id,
            term,
            vote_granted: granted,
        }
    }

    fn handle_install_snapshot(
        &self,
        req: InstallSnapshotRequestProto,
    ) -> InstallSnapshotResponseProto {
        let req: InstallSnapshotRequest = req.into();
        let coord = self.coord_for(req.shard_id);
        let resp = coord.handle_install_snapshot(req);
        InstallSnapshotResponseProto::from(&resp)
    }
}

impl RpcHandler for CoordinatorRpcHandler {
    fn handle_append_entries(&self, req: AppendEntriesRequestProto) -> AppendEntriesResponseProto {
        // AppendEntries 的 proto→transport 转换是 fallible（TryFrom，Error=String）
        match AppendEntriesRequest::try_from(req) {
            Ok(req) => {
                let resp = self.coordinator.handle_append_entries(req);
                AppendEntriesResponseProto::from(&resp)
            }
            Err(e) => {
                // 不静默产生全零请求：返回 success=false 让 Leader 重试
                tracing::warn!(error = %e, "AppendEntries proto→transport 解码失败");
                AppendEntriesResponseProto {
                    shard_id: self.coordinator.shard_id().0,
                    term: self.coordinator.current_term(),
                    success: false,
                    match_index: 0,
                }
            }
        }
    }

    fn handle_request_vote(&self, req: RequestVoteRequestProto) -> RequestVoteResponseProto {
        let req: RequestVoteRequest = req.into();
        // ⚠️ 已知简化：try_vote 只检查 term + voted_for，不检查 Raft §5.4.1
        // Election Restriction（候选者 last_log_index/last_log_term 不能比投票者旧）。
        // 出站 broadcast_request_vote 也不检查（两端对称）。
        // Election Restriction 已在 try_vote 实现（last_log_index/term 比较）
        let granted = self.coordinator.try_vote(
            req.candidate_id,
            req.term,
            req.last_log_index,
            req.last_log_term,
        );
        let term = self.coordinator.current_term();
        RequestVoteResponseProto {
            shard_id: self.coordinator.shard_id().0,
            term,
            vote_granted: granted,
        }
    }

    fn handle_install_snapshot(
        &self,
        req: InstallSnapshotRequestProto,
    ) -> InstallSnapshotResponseProto {
        let req: InstallSnapshotRequest = req.into();
        let resp = self.coordinator.handle_install_snapshot(req);
        InstallSnapshotResponseProto::from(&resp)
    }
}

/// 处理 gRPC 请求
async fn handle_grpc_request(
    handler: Arc<dyn RpcHandler>,
    node_auth: NodeAuthOpt,
    req: hyper::Request<hyper::body::Incoming>,
) -> Result<hyper::Response<http_body_util::Full<hyper::body::Bytes>>, hyper::Error> {
    use http_body_util::{BodyExt, Full};
    use hyper::{Response, StatusCode};

    let path = req.uri().path().to_string();

    // P3：SM9 节点签名 header 必须在 req.collect()（消费 body 所有权）之前取出，
    // 否则 req 被 move 后无法再读 headers。
    #[cfg(feature = "crypto-gm")]
    let node_sig_header: Option<hyper::header::HeaderValue> = node_auth
        .as_ref()
        .and_then(|_| req.headers().get(HEADER_NODE_SIGNATURE).cloned());
    #[cfg(not(feature = "crypto-gm"))]
    let _ = &node_auth;

    // P5：W3C traceparent 提取（同样必须在 req.collect() 之前），建立入站追踪上下文。
    // guard 在本函数作用域内存活，drop 时自动恢复线程上下文。
    let traceparent_header: Option<String> = req
        .headers()
        .get(HEADER_TRACEPARENT)
        .and_then(|hv| hv.to_str().ok())
        .map(|s| s.to_string());
    let _trace_guard =
        w3c_trace::enter_trace_context(traceparent_header.as_deref(), &format!("rpc.in.{}", path));

    // 收集请求体
    let body_bytes = match req.collect().await {
        Ok(collected) => collected.to_bytes().to_vec(),
        Err(e) => {
            return Ok(Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .body(Full::new(hyper::body::Bytes::from(format!(
                    "body read error: {}",
                    e
                ))))
                .unwrap());
        }
    };

    // 解码 gRPC 帧
    let msg_body = match decode_grpc_frame(&body_bytes) {
        Ok(b) => b,
        Err(e) => {
            return Ok(Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .body(Full::new(hyper::body::Bytes::from(format!("{}", e))))
                .unwrap());
        }
    };

    // P3：SM9 节点签名验证（在路由到 handler 之前验签）
    #[cfg(feature = "crypto-gm")]
    if let Some(auth) = node_auth.as_ref() {
        match node_sig_header.as_ref() {
            Some(header_val) => {
                let sig_bytes = match base64::Engine::decode(
                    &base64::engine::general_purpose::STANDARD,
                    header_val.to_str().unwrap_or_default(),
                ) {
                    Ok(b) => b,
                    Err(e) => {
                        return Ok(Response::builder()
                            .status(StatusCode::UNAUTHORIZED)
                            .body(Full::new(hyper::body::Bytes::from(format!(
                                "base64 解码失败: {}",
                                e
                            ))))
                            .unwrap());
                    }
                };
                let signed: crate::auth::sm9_node::SignedNodeMessage =
                    match postcard::from_bytes(&sig_bytes) {
                        Ok(m) => m,
                        Err(e) => {
                            return Ok(Response::builder()
                                .status(StatusCode::UNAUTHORIZED)
                                .body(Full::new(hyper::body::Bytes::from(format!(
                                    "SignedNodeMessage 反序列化失败: {}",
                                    e
                                ))))
                                .unwrap());
                        }
                    };
                if let Err(e) = auth.verify_message(&signed) {
                    tracing::warn!(error = %e, "gRPC 节点签名验证失败");
                    return Ok(Response::builder()
                        .status(StatusCode::FORBIDDEN)
                        .body(Full::new(hyper::body::Bytes::from(format!(
                            "节点签名验证失败: {}",
                            e
                        ))))
                        .unwrap());
                }
            }
            None => {
                // 🟠-3 修复（batch 07 审计）：若配置 allow_legacy_unsigned=true，
                // 允许未签名对端直连（滚动升级兼容）。升级完成后应恢复 false。
                if auth.allow_legacy_unsigned() {
                    tracing::debug!(
                        "gRPC 请求缺少节点签名 header，但 allow_legacy_unsigned=true，放行"
                    );
                } else {
                    tracing::warn!("gRPC 请求缺少节点签名 header");
                    return Ok(Response::builder()
                        .status(StatusCode::UNAUTHORIZED)
                        .body(Full::new(hyper::body::Bytes::from("缺少节点签名")))
                        .unwrap());
                }
            }
        }
    }

    // 路由到对应 handler
    let response_frame = match path.as_str() {
        PATH_APPEND_ENTRIES => {
            let proto = match AppendEntriesRequestProto::decode(msg_body) {
                Ok(p) => p,
                Err(e) => {
                    return Ok(Response::builder()
                        .status(StatusCode::BAD_REQUEST)
                        .body(Full::new(hyper::body::Bytes::from(format!(
                            "decode error: {}",
                            e
                        ))))
                        .unwrap());
                }
            };
            let resp = handler.handle_append_entries(proto);
            encode_grpc_frame(&resp.encode_to_vec())
        }
        PATH_REQUEST_VOTE => {
            let proto = match RequestVoteRequestProto::decode(msg_body) {
                Ok(p) => p,
                Err(e) => {
                    return Ok(Response::builder()
                        .status(StatusCode::BAD_REQUEST)
                        .body(Full::new(hyper::body::Bytes::from(format!(
                            "decode error: {}",
                            e
                        ))))
                        .unwrap());
                }
            };
            let resp = handler.handle_request_vote(proto);
            encode_grpc_frame(&resp.encode_to_vec())
        }
        PATH_INSTALL_SNAPSHOT => {
            let proto = match InstallSnapshotRequestProto::decode(msg_body) {
                Ok(p) => p,
                Err(e) => {
                    return Ok(Response::builder()
                        .status(StatusCode::BAD_REQUEST)
                        .body(Full::new(hyper::body::Bytes::from(format!(
                            "decode error: {}",
                            e
                        ))))
                        .unwrap());
                }
            };
            let resp = handler.handle_install_snapshot(proto);
            encode_grpc_frame(&resp.encode_to_vec())
        }
        _ => {
            return Ok(Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(Full::new(hyper::body::Bytes::from(format!(
                    "unknown gRPC path: {}",
                    path
                ))))
                .unwrap());
        }
    };

    Ok(Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/grpc")
        .body(Full::new(hyper::body::Bytes::from(response_frame)))
        .unwrap())
}

// ── 测试 ────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distributed::types::NodeAddr;

    #[test]
    fn grpc_frame_roundtrip() {
        let data = b"hello world";
        let frame = encode_grpc_frame(data);
        let decoded = decode_grpc_frame(&frame).unwrap();
        assert_eq!(decoded, data);
    }

    #[test]
    fn grpc_frame_empty() {
        let frame = encode_grpc_frame(b"");
        let decoded = decode_grpc_frame(&frame).unwrap();
        assert!(decoded.is_empty());
    }

    #[test]
    fn grpc_frame_short() {
        assert!(decode_grpc_frame(&[]).is_err());
        assert!(decode_grpc_frame(&[0, 0, 0, 0]).is_err());
    }

    #[test]
    fn grpc_transport_creation() {
        let config = ClusterConfig::three_node(
            1,
            vec![
                NodeAddr {
                    id: NodeId::new(1),
                    rpc_addr: "127.0.0.1:18001".parse().unwrap(),
                    internal_addr: None,
                    rack_id: None,
                },
                NodeAddr {
                    id: NodeId::new(2),
                    rpc_addr: "127.0.0.1:18002".parse().unwrap(),
                    internal_addr: None,
                    rack_id: None,
                },
            ],
        );
        let transport = GrpcTransport::new(&config);

        assert_eq!(transport.peer_addrs.len(), 1);
        assert!(transport.peer_addrs.contains_key(&NodeId::new(2)));
    }

    #[test]
    fn grpc_path_constants() {
        assert_eq!(PATH_APPEND_ENTRIES, "/pksdb.raft.RaftService/AppendEntries");
        assert_eq!(PATH_REQUEST_VOTE, "/pksdb.raft.RaftService/RequestVote");
        assert_eq!(
            PATH_INSTALL_SNAPSHOT,
            "/pksdb.raft.RaftService/InstallSnapshot"
        );
    }
}
