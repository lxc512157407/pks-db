//! gRPC 端到端测试 — 验证生产路径 RaftGrpcServer + GrpcTransport 链路真通
//!
//! 这是验证门的关键测试：之前所有分布式测试要么用 PassthroughTransport（内存直连），
//! 要么用自定义 TcpTestTransport（绕过 gRPC 栈）。本测试走**真正的生产路径**：
//!
//! Leader: GrpcTransport::append_entries (HTTP/2 reqwest blocking)
//!   → Follower: RaftGrpcServer (hyper HTTP/2) → CoordinatorRpcHandler
//!   → ReplicationCoordinator::handle_append_entries
//!
//! 证明 🔴-NEW 断点（RaftGrpcServer 从未启动）已修复。
//!
//! 运行：cargo test --test grpc_e2e_tests

#![cfg(feature = "distributed")]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use pks_db::distributed::grpc_transport::{CoordinatorRpcHandler, GrpcTransport, RaftGrpcServer};
use pks_db::distributed::replication::ReplicationCoordinator;
use pks_db::distributed::state_machine::PksDbStateMachine;
use pks_db::distributed::transport::{AppendEntriesRequest, ReplicationTransport};
use pks_db::distributed::types::{ClusterConfig, NodeAddr, NodeId, ReplicationConfig};
use pks_db::distributed::hlc::HlcClock;
use pks_db::storage::pks_backend::StorageBackend;

/// 找一个空闲端口（bind 后立即释放，有 TOCTOU 风险但测试场景够用）
fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

/// 构造一个 ReplicationCoordinator（Follower 角色），用内存 PaxBackend 做 storage
fn make_coordinator(config: ClusterConfig) -> Arc<ReplicationCoordinator> {
    let transport = Arc::new(GrpcTransport::new(&config))
        as Arc<dyn ReplicationTransport>;
    let storage: Arc<dyn StorageBackend> =
        Arc::new(pks_db::storage::pax_backend::PaxBackend::new());
    let sm = Arc::new(PksDbStateMachine::new(storage));
    let hlc = Arc::new(HlcClock::new(config.local_id));
    Arc::new(ReplicationCoordinator::new(config, transport, sm, hlc))
}

/// 启动 RaftGrpcServer（专用线程，立即返回）
fn start_raft_server(coordinator: Arc<ReplicationCoordinator>, addr: SocketAddr) {
    let handler = Arc::new(CoordinatorRpcHandler::new(coordinator));
    std::thread::Builder::new()
        .name("test-raft-grpc".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let server = RaftGrpcServer::new(handler, addr);
                server.serve().await.unwrap();
            });
        })
        .unwrap();
    // 等 server bind 完成（hyper bind 是异步的，给 100ms 缓冲）
    std::thread::sleep(Duration::from_millis(100));
}

/// 🟢 验证门：Leader 通过 GrpcTransport 发 AppendEntries，
/// Follower 的 RaftGrpcServer 收到并正确处理。
///
/// 这证明 🔴-NEW 断点（RaftGrpcServer 从未启动）已修复。
#[test]
fn grpc_append_entries_reaches_follower() {
    let port = free_port();
    let follower_addr: SocketAddr = format!("127.0.0.1:{}", port).parse().unwrap();
    let internal_addr: SocketAddr = format!("127.0.0.1:{}", port).parse().unwrap();

    // 构造 2 节点集群配置
    let follower_node = NodeAddr {
        id: NodeId::new(2),
        rpc_addr: follower_addr,
        internal_addr: Some(internal_addr),
    };
    let config = ClusterConfig {
        local_id: NodeId::new(1), // Leader = node 1
        nodes: vec![
            NodeAddr {
                id: NodeId::new(1),
                rpc_addr: "127.0.0.1:18999".parse().unwrap(),
                internal_addr: Some("127.0.0.1:19000".parse().unwrap()),
            },
            follower_node,
        ],
        replication: ReplicationConfig {
            node_count: 2,
            single_node: false,
            ..Default::default()
        },
    };

    // Follower coordinator（收到 AppendEntries 的节点）
    let follower_config = ClusterConfig {
        local_id: NodeId::new(2),
        nodes: config.nodes.clone(),
        replication: config.replication.clone(),
    };
    let follower_coord = make_coordinator(follower_config);

    // 启动 Follower 的 Raft gRPC 服务端
    start_raft_server(follower_coord.clone(), internal_addr);

    // Leader 的 transport（GrpcTransport）
    let leader_transport = GrpcTransport::new(&config);

    // 发送 AppendEntries（term=1，空 entries = heartbeat）
    let request = AppendEntriesRequest {
        shard_id: 0,
        term: 1,
        leader_id: NodeId::new(1),
        prev_log_index: 0,
        prev_log_term: 0,
        entries: Vec::new(),
        leader_commit: 0,
        leader_hlc_ts: 0,
    };
    let response = leader_transport
        .append_entries(NodeId::new(2), request)
        .expect("AppendEntries 应通过 gRPC 到达 Follower");

    // Follower 应返回 success=true（空 entries heartbeat 总是成功）
    assert!(
        response.success,
        "Follower 应成功处理 AppendEntries（response: {:?}）",
        response
    );
    assert_eq!(response.term, 1, "Follower 应回 term=1");
}

/// 🟢 验证门：RequestVote 通过 gRPC 到达 Follower
#[test]
fn grpc_request_vote_reaches_follower() {
    use pks_db::distributed::transport::RequestVoteRequest;

    let port = free_port();
    let follower_addr: SocketAddr = format!("127.0.0.1:{}", port).parse().unwrap();
    let internal_addr: SocketAddr = follower_addr;

    let config = ClusterConfig {
        local_id: NodeId::new(1),
        nodes: vec![
            NodeAddr {
                id: NodeId::new(1),
                rpc_addr: "127.0.0.1:18997".parse().unwrap(),
                internal_addr: Some("127.0.0.1:18998".parse().unwrap()),
            },
            NodeAddr {
                id: NodeId::new(2),
                rpc_addr: follower_addr,
                internal_addr: Some(internal_addr),
            },
        ],
        replication: ReplicationConfig {
            node_count: 2,
            single_node: false,
            ..Default::default()
        },
    };

    let follower_config = ClusterConfig {
        local_id: NodeId::new(2),
        nodes: config.nodes.clone(),
        replication: config.replication.clone(),
    };
    let follower_coord = make_coordinator(follower_config);
    start_raft_server(follower_coord, internal_addr);

    let leader_transport = GrpcTransport::new(&config);

    let request = RequestVoteRequest {
        shard_id: 0,
        term: 5,
        candidate_id: NodeId::new(1),
        last_log_index: 0,
        last_log_term: 0,
    };

    let response = leader_transport
        .request_vote(NodeId::new(2), request)
        .expect("RequestVote 应通过 gRPC 到达 Follower");

    // term=5 > follower 的初始 term=0，应被接受
    assert_eq!(response.term, 5, "Follower 应更新到 term=5");
    assert!(
        response.vote_granted,
        "Follower 应投票给 candidate（term 更高）"
    );
}

/// 🟢 连接不存在的节点应返回错误（而非永久阻塞）
#[test]
fn grpc_unreachable_node_returns_error() {
    let config = ClusterConfig {
        local_id: NodeId::new(1),
        nodes: vec![
            NodeAddr {
                id: NodeId::new(1),
                rpc_addr: "127.0.0.1:18995".parse().unwrap(),
                internal_addr: Some("127.0.0.1:18996".parse().unwrap()),
            },
            // 端口 1（特权端口，通常无服务监听）
            NodeAddr {
                id: NodeId::new(2),
                rpc_addr: "127.0.0.1:18993".parse().unwrap(),
                internal_addr: Some("127.0.0.1:18994".parse().unwrap()),
            },
        ],
        replication: ReplicationConfig {
            node_count: 2,
            single_node: false,
            ..Default::default()
        },
    };

    let transport = GrpcTransport::new(&config);

    let request = AppendEntriesRequest {
        shard_id: 0,
        term: 1,
        leader_id: NodeId::new(1),
        prev_log_index: 0,
        prev_log_term: 0,
        entries: Vec::new(),
        leader_commit: 0,
        leader_hlc_ts: 0,
    };

    // 发送到不存在的节点 → 应在超时内返回 Err（不永久阻塞）
    let result = transport.append_entries(NodeId::new(2), request);
    assert!(
        result.is_err(),
        "连接不存在的节点应返回错误，实际: {:?}",
        result
    );
}
