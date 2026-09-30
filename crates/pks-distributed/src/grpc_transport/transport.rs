//! GrpcTransport 客户端 + ReplicationTransport 实现（自 mod.rs 1:1 下沉）。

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

use super::NodeAuthOpt;
#[cfg(feature = "crypto-gm")]
use crate::distributed::node_auth::NodeAuthenticator;
use crate::distributed::proto::*;
use crate::distributed::transport::{
    AppendEntriesRequest, AppendEntriesResponse, InstallSnapshotRequest, InstallSnapshotResponse,
    RequestVoteRequest, RequestVoteResponse, TransportError,
};
use crate::distributed::types::{ClusterConfig, NodeId};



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

/// CR-2026-09-06-UnwrapSweep：gRPC HTTP 层错误响应构造 helper。
///
/// 原本 11 处 `Response::builder()...body(...).unwrap()`——hyper builder 的
/// body Err 仅在非法 status/header 时出现，此处 status 全部为标准常量，
/// 静态不可失败；但每处裸 unwrap 都是独立 panic 面与重复样板。收敛到
/// 单点（内部 expect 带语义，防御性处理未来改动引入的非法配置）。
pub(crate) fn grpc_http_response(
    status: hyper::StatusCode,
    content_type: Option<&str>,
    body: impl Into<hyper::body::Bytes>,
) -> hyper::Response<http_body_util::Full<hyper::body::Bytes>> {
    let mut builder = hyper::Response::builder().status(status);
    if let Some(ct) = content_type {
        builder = builder.header("content-type", ct);
    }
    builder
        .body(http_body_util::Full::new(body.into()))
        .expect("标准状态码 + Full body 构建静态不可失败")
}

pub(crate) fn encode_grpc_frame(body: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(5 + body.len());
    frame.push(0u8); // 无压缩
    frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
    frame.extend_from_slice(body);
    frame
}

/// 解码 gRPC 帧：返回消息体
pub(crate) fn decode_grpc_frame(frame: &[u8]) -> Result<&[u8], TransportError> {
    if frame.len() < 5 {
        return Err(TransportError::Other(pks_common::i18n::msg(
            "gRPC frame too short (< 5 bytes)",
            &[],
        )));
    }
    let compressed = frame[0] != 0;
    if compressed {
        return Err(TransportError::Other(pks_common::i18n::msg(
            "gRPC compression not supported",
            &[],
        )));
    }
    let msg_len = u32::from_be_bytes([frame[1], frame[2], frame[3], frame[4]]) as usize;
    if frame.len() < 5 + msg_len {
        return Err(TransportError::Other(pks_common::i18n::msg(
            "gRPC frame length mismatch",
            &[],
        )));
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
    pub(crate) peer_addrs: HashMap<NodeId, String>,
    /// HTTP 客户端（HTTP/2）
    client: reqwest::blocking::Client,
    /// RPC 超时
    #[allow(dead_code)] // client 构建时已固化超时；字段保留作配置镜像
    timeout: Duration,
    /// P3：节点 SM9 认证器（None = 禁用节点签名，兼容现有单测）
    pub(crate) node_auth: NodeAuthOpt,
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
            // CR-2026-09-08-P17：补 connect_timeout——只设总 timeout 时，对
            // **未监听**端口的连接建立在 Windows 上默认 ~21s（SYN 重试），选举
            // 广播串行卡住选举线程数十秒（背景选举被拖死、term 飙升重选风暴）。
            // Raft 心跳/拉票语义要求快速失败：500ms 连接（内网直连足够）+
            // 5s 总超时（正常请求含处理时间）。
            .connect_timeout(Duration::from_millis(500))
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
            return Err(TransportError::Other(pks_common::i18n::msg(
                "gRPC returned error status: {0} body={1}",
                &[&status.to_string(), &String::from_utf8_lossy(&resp_body)],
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
        use std::sync::atomic::{AtomicU32, Ordering};
        static AE_SEND: AtomicU32 = AtomicU32::new(0);
        let __dbg = AE_SEND.fetch_add(1, Ordering::Relaxed) < 6;
        let proto = AppendEntriesRequestProto::from(&request);
        let result: Result<AppendEntriesResponseProto, TransportError> =
            self.send_unary(target, PATH_APPEND_ENTRIES, &proto);
        let resp: AppendEntriesResponseProto = result?;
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
