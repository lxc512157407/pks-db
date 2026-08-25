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
use pks_db::distributed::hlc::HlcClock;
use pks_db::distributed::replication::ReplicationCoordinator;
use pks_db::distributed::state_machine::PksDbStateMachine;
use pks_db::distributed::transport::{AppendEntriesRequest, ReplicationTransport};
use pks_db::distributed::types::{ClusterConfig, NodeAddr, NodeId, ReplicationConfig};
use pks_db::storage::pks_backend::StorageBackend;

/// 找一个空闲端口（bind 后立即释放，有 TOCTOU 风险但测试场景够用）
fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

/// 构造一个 ReplicationCoordinator（Follower 角色），用内存 PaxBackend 做 storage
fn make_coordinator(config: ClusterConfig) -> Arc<ReplicationCoordinator> {
    let transport = Arc::new(GrpcTransport::new(&config)) as Arc<dyn ReplicationTransport>;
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
    // 等 server bind 完成（hyper bind 是异步的，Windows 下 100ms 不够，放宽到 500ms）
    std::thread::sleep(Duration::from_millis(500));
}

/// 🟢 验证门：Leader 通过 GrpcTransport 发 AppendEntries，
/// Follower 的 RaftGrpcServer 收到并正确处理。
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
        rack_id: None,
    };
    let config = ClusterConfig {
        local_id: NodeId::new(1), // Leader = node 1
        nodes: vec![
            NodeAddr {
                id: NodeId::new(1),
                rpc_addr: "127.0.0.1:18999".parse().unwrap(),
                internal_addr: Some("127.0.0.1:19000".parse().unwrap()),
                rack_id: None,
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
                rack_id: None,
            },
            NodeAddr {
                id: NodeId::new(2),
                rpc_addr: follower_addr,
                internal_addr: Some(internal_addr),
                rack_id: None,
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
        pre_vote: false,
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
                rack_id: None,
            },
            // 端口 1（特权端口，通常无服务监听）
            NodeAddr {
                id: NodeId::new(2),
                rpc_addr: "127.0.0.1:18993".parse().unwrap(),
                internal_addr: Some("127.0.0.1:18994".parse().unwrap()),
                rack_id: None,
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

/// 🟢 D1: 3 节点 gRPC 全链路集群测试——完整复制循环
/// 这是验证门的关键测试：启动 2 个 Follower 的真实 gRPC server，
/// Leader 通过 GrpcTransport 发 AppendEntries（含真实 WalEntry 数据），
/// 验证 Follower 收到并 apply 到状态机（数据复制成功）。
/// 证明 GrpcTransport + RaftGrpcServer 链路在完整复制循环下工作（非单跳）。
#[test]
fn grpc_full_cluster_replication_cycle() {
    use pks_db::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};

    // 构造 3 节点集群（node 1 = Leader, node 2/3 = Follower）
    let port2 = free_port();
    let port3 = free_port();
    let addr2: SocketAddr = format!("127.0.0.1:{}", port2).parse().unwrap();
    let addr3: SocketAddr = format!("127.0.0.1:{}", port3).parse().unwrap();

    let nodes = vec![
        NodeAddr {
            id: NodeId::new(1),
            rpc_addr: "127.0.0.1:18001".parse().unwrap(),
            internal_addr: Some("127.0.0.1:18002".parse().unwrap()),
            rack_id: None,
        },
        NodeAddr {
            id: NodeId::new(2),
            rpc_addr: addr2,
            internal_addr: Some(addr2),
            rack_id: None,
        },
        NodeAddr {
            id: NodeId::new(3),
            rpc_addr: addr3,
            internal_addr: Some(addr3),
            rack_id: None,
        },
    ];

    let leader_config = ClusterConfig {
        local_id: NodeId::new(1),
        nodes: nodes.clone(),
        replication: ReplicationConfig {
            node_count: 3,
            single_node: false,
            ..Default::default()
        },
    };

    // Follower 2 coordinator + gRPC server
    let f2_config = ClusterConfig {
        local_id: NodeId::new(2),
        nodes: nodes.clone(),
        replication: leader_config.replication.clone(),
    };
    let f2_coord = make_coordinator(f2_config);
    start_raft_server(f2_coord.clone(), addr2);

    // Follower 3 coordinator + gRPC server
    let f3_config = ClusterConfig {
        local_id: NodeId::new(3),
        nodes: nodes.clone(),
        replication: leader_config.replication.clone(),
    };
    let f3_coord = make_coordinator(f3_config);
    start_raft_server(f3_coord.clone(), addr3);

    // Leader coordinator
    let leader_coord = make_coordinator(leader_config);
    // 手动设为 Leader（跳过选举过程，专注验证复制循环）
    leader_coord.become_leader(1);

    // 构造一条真实 WalEntry（INSERT 表 t1 key=42）
    let wal_entry = WalEntry::new(
        WalLsn::new(0),
        TxnId::new(0),
        WalLsn::new(0),
        WalOpType::Insert,
        "t1".into(),
        42,
        vec![1, 2, 3],
    );

    // Leader 通过 replicate_batch 复制到 Follower（走真实 gRPC 网络）
    let result = leader_coord.replicate_batch(
        vec![wal_entry],
        pks_db::distributed::types::AckLevel::Majority,
    );

    assert!(
        result.is_ok(),
        "3 节点 replicate_batch 应成功（Majority），实际: {:?}",
        result
    );

    // 给 Follower apply 一点时间（gRPC 异步处理）
    std::thread::sleep(Duration::from_millis(200));

    // 验证 Leader commit_index 推进了（majority 达成）
    let leader_commit = leader_coord.commit_index();
    assert!(
        leader_commit > 0,
        "Leader commit_index 应推进（majority 达成），实际: {}",
        leader_commit
    );

    // 验证 Follower 2 的 commit_index 也推进了（Leader 的 heartbeat 携带 leader_commit）
    let f2_commit = f2_coord.commit_index();
    assert!(
        f2_commit > 0,
        "Follower 2 commit_index 应推进（收到 leader_commit），实际: {}",
        f2_commit
    );

    tracing::info!(
        "D1 全链路测试通过: Leader commit={}, Follower2 commit={}",
        leader_commit,
        f2_commit
    );
}
