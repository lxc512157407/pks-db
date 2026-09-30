//! RaftGrpcServer + Coordinator/MultiShard RpcHandler（自 mod.rs 1:1 下沉）。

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
use super::dispatch::handle_grpc_request;
use super::transport::RpcHandler;
#[cfg(feature = "crypto-gm")]
use crate::distributed::node_auth::NodeAuthenticator;
use crate::distributed::proto::*;
use crate::distributed::transport::{
    AppendEntriesRequest, AppendEntriesResponse, InstallSnapshotRequest, InstallSnapshotResponse,
    RequestVoteRequest, RequestVoteResponse, TransportError,
};
use crate::distributed::types::{ClusterConfig, NodeId};

/// gRPC Raft Server
///
/// 使用 hyper HTTP/2 server 接收 gRPC 请求，分发到 RpcHandler。
///
/// P3：可选 SM9 节点认证器（验证入站 RPC 的签名）。
///
/// Clone（CR-2026-09-08 控制面 E2E）：handler 是 Arc、地址/认证器是值——
/// 克隆共享同一 handler 集群拓扑，serve() 各自消耗一个句柄（监听同地址的
/// 第二个实例会 bind 失败，克隆仅供装配期转移所有权用）。
#[derive(Clone)]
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
        tracing::info!(addr = %self.listen_addr, "raft grpc server started");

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
                    tracing::warn!(peer = %peer_addr, error = %e, "grpc connection error");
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
                tracing::warn!(error = %e, "appendentries proto decode failed");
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
        // Pre-Vote 分流：预投票探测绝不能走 try_vote（它会推进 term 并罢黜在任
        // Leader）——否则任何节点的 pre-vote 探测都会把在任 Leader 废黜、烧掉
        // 全集群投票权，Pre-Vote 要防的 disruptive server 反被自己制造。
        // 与 ElectionManager::handle_request_vote（election.rs）同语义。
        let granted = if req.pre_vote {
            coord.pre_vote(req.term, req.last_log_index, req.last_log_term)
        } else {
            coord.try_vote(
                req.candidate_id,
                req.term,
                req.last_log_index,
                req.last_log_term,
            )
        };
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
                tracing::warn!(error = %e, "appendentries proto decode failed");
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
        // Pre-Vote 分流同 MultiShardRpcHandler：预投票探测不得触发任期推进。
        let granted = if req.pre_vote {
            self.coordinator
                .pre_vote(req.term, req.last_log_index, req.last_log_term)
        } else {
            self.coordinator.try_vote(
                req.candidate_id,
                req.term,
                req.last_log_index,
                req.last_log_term,
            )
        };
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
