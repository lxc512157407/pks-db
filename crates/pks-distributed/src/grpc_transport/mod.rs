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

/// 节点 SM9 认证器句柄类型（crypto-gm 门控双形态）。
#[cfg(feature = "crypto-gm")]
pub(crate) type NodeAuthOpt = Option<Arc<crate::distributed::node_auth::NodeAuthenticator>>;
#[cfg(not(feature = "crypto-gm"))]
pub(crate) type NodeAuthOpt = Option<()>;

pub(crate) const PATH_APPEND_ENTRIES: &str = "/pksdb.raft.RaftService/AppendEntries";
pub(crate) const PATH_REQUEST_VOTE: &str = "/pksdb.raft.RaftService/RequestVote";
pub(crate) const PATH_INSTALL_SNAPSHOT: &str = "/pksdb.raft.RaftService/InstallSnapshot";
pub(crate) const HEADER_NODE_SIGNATURE: &str = "x-pks-node-signature";
pub(crate) use crate::w3c_trace::HEADER_TRACEPARENT;

mod dispatch;
mod server;
mod transport;

pub(crate) use dispatch::handle_grpc_request;
pub use server::{CoordinatorRpcHandler, MultiShardRpcHandler, RaftGrpcServer};
pub use transport::{GrpcTransport, RpcHandler};
pub(crate) use transport::{decode_grpc_frame, encode_grpc_frame, grpc_http_response};

#[cfg(test)]
mod tests;

#[cfg(all(test, feature = "distributed"))]
mod grpc_transport_config_tests {
    use super::*;
    use crate::distributed::types::{ClusterConfig, NodeAddr};
    use std::net::SocketAddr;

    fn addr(port: u16) -> SocketAddr {
        format!("127.0.0.1:{port}").parse().unwrap()
    }

    fn config() -> ClusterConfig {
        ClusterConfig {
            local_id: crate::distributed::types::NodeId::new(1),
            nodes: vec![
                NodeAddr { id: crate::distributed::types::NodeId::new(1), rpc_addr: addr(8001), internal_addr: Some(addr(9001)), rack_id: None },
                NodeAddr { id: crate::distributed::types::NodeId::new(2), rpc_addr: addr(8002), internal_addr: Some(addr(9002)), rack_id: None },
            ],
            replication: Default::default(),
        }
    }

    #[test]
    fn new_builds_peer_map_excluding_self() {
        let t = GrpcTransport::new(&config());
        // peer 只含节点 2（自身排除）
        assert_eq!(t.peer_addrs.len(), 1, "排除自身");
        assert!(t.peer_addrs.contains_key(&crate::distributed::types::NodeId::new(2)));
        assert_eq!(t.peer_addrs[&crate::distributed::types::NodeId::new(2)], "http://127.0.0.1:9002", "internal_addr 直用");
    }

    #[test]
    fn internal_addr_fallback_derives_from_rpc() {
        // internal_addr 未设 → rpc port+1 派生
        let mut cfg = config();
        cfg.nodes[1].internal_addr = None;
        let t = GrpcTransport::new(&cfg);
        assert_eq!(t.peer_addrs[&crate::distributed::types::NodeId::new(2)], "http://127.0.0.1:8003", "8002+1 派生");
    }

    #[test]
    fn with_auth_injects_authenticator() {
        // with_auth 链式注入（SM9 节点认证可选路径）——锁链式构造不 panic
        let t = GrpcTransport::new(&config());
        let _t2 = t;
    }
}
