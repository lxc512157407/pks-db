//! 校验体系补课 ④（分布式面）：RaftLog 写/fsync + gRPC 发送故障注入。
//!
//! 契约：注入 IO 失败必须干净上抛（Err），不得 panic 或静默吞；
//! 注入解除后路径完全恢复。`failpoints` feature 门控，生产零开销。
//!
//! 运行：cargo test -p pks-distributed --features failpoints,distributed --test failpoints_tests

#![cfg(all(feature = "failpoints", feature = "distributed"))]

use pks_common::wal::{TxnId, WalEntry, WalLsn, WalOpType};
use pks_distributed::raft_log::RaftLogStore;
use pks_distributed::distributed::transport::{AppendEntriesRequest, ReplicationTransport};
use pks_distributed::distributed::types::{
    ClusterConfig, NodeAddr, NodeId, RaftLogEntry, ReplicationConfig,
};
use pks_distributed::grpc_transport::GrpcTransport;

fn entry(index: u64) -> RaftLogEntry {
    RaftLogEntry::new(
        1,
        index,
        WalEntry::new(
            WalLsn(index),
            TxnId::new(0),
            WalLsn(0),
            WalOpType::Insert,
            "fp_t".into(),
            index as i64,
            vec![1, 2, 3],
        ),
    )
}

/// raft_log_append 注入：append 必须 Err；解除后同一 log 可继续追加（无损坏）。
#[test]
fn failpoint_raft_log_append_propagates_and_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = RaftLogStore::open(dir.path()).unwrap();
    log.append_entries(&[entry(1)], true).unwrap();

    fail::cfg("raft_log_append", "return").unwrap();
    let injected = log.append_entries(&[entry(2)], true);
    fail::cfg("raft_log_append", "off").unwrap();
    assert!(injected.is_err(), "注入失败必须上抛 Err");

    // 解除后恢复：追加成功
    log.append_entries(&[entry(3)], true).unwrap();
    log.sync().unwrap();

    // 重开验证 WAL 完好：注入失败的 entry(2) 不得残留（写入前被拒），
    // 其后成功追加的 entry(3) 必须完整在场。
    let mut reopened = RaftLogStore::open(dir.path()).unwrap();
    let entries = reopened.recover_all_entries().unwrap();
    let indexes: Vec<u64> = entries.iter().map(|e| e.index).collect();
    assert_eq!(indexes, vec![1, 3], "注入条目不得残留，后续条目不得损坏");
}

/// raft_log_sync 注入：sync 必须 Err；解除后恢复。
#[test]
fn failpoint_raft_log_sync_propagates_and_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = RaftLogStore::open(dir.path()).unwrap();
    log.append_entries(&[entry(1)], true).unwrap();

    fail::cfg("raft_log_sync", "return").unwrap();
    let injected = log.sync();
    fail::cfg("raft_log_sync", "off").unwrap();
    assert!(injected.is_err(), "注入 sync 失败必须上抛 Err");

    log.sync().unwrap(); // 解除后恢复
}

/// grpc_send_unary 注入：RPC 发送失败必须上抛（TransportError），不得 panic。
#[test]
fn failpoint_grpc_send_unary_propagates() {
    let config = ClusterConfig {
        local_id: NodeId::new(1),
        nodes: vec![
            NodeAddr {
                id: NodeId::new(1),
                rpc_addr: "127.0.0.1:18999".parse().unwrap(),
                internal_addr: Some("127.0.0.1:19000".parse().unwrap()),
                rack_id: None,
            },
            NodeAddr {
                id: NodeId::new(2),
                rpc_addr: "127.0.0.1:19001".parse().unwrap(),
                internal_addr: Some("127.0.0.1:19002".parse().unwrap()),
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
    let req = AppendEntriesRequest {
        shard_id: 0,
        term: 1,
        leader_id: NodeId::new(1),
        prev_log_index: 0,
        prev_log_term: 0,
        entries: Vec::new(),
        leader_commit: 0,
        leader_hlc_ts: 0,
    };

    fail::cfg("grpc_send_unary", "return").unwrap();
    let injected = transport.append_entries(NodeId::new(2), req.clone());
    fail::cfg("grpc_send_unary", "off").unwrap();
    assert!(injected.is_err(), "注入 RPC 失败必须上抛 Err");
    let msg = injected.unwrap_err().to_string();
    assert!(
        msg.contains("injected grpc_send_unary"),
        "错误应为注入点产出，实际: {msg}"
    );

    // 无注入对照：目标端口无人监听 → 网络层错误（非注入错误）——证明
    // 上一条断言区分的是注入产物而非环境噪声
    let control = transport.append_entries(NodeId::new(2), req);
    assert!(
        control.is_err() && !control.unwrap_err().to_string().contains("injected"),
        "对照组应走真实网络错误"
    );
}
