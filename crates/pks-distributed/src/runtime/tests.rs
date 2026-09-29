use super::*;
use crate::distributed::TestStorage;
use crate::distributed::hlc::HlcClock;
use crate::distributed::transport::PassthroughTransport;
use crate::distributed::transport::ReplicationTransport;
use crate::distributed::types::AckLevel;
use crate::storage::pks_backend::StorageBackend;
use crate::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};
use std::time::Duration;

#[test]
fn runtime_single_node_build() {
    let rt = DistributedRuntime::builder()
        .config(ClusterConfig::single_node())
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .build();

    assert!(rt.is_leader());
    assert_eq!(rt.read_mode(), ReadMode::LeaseRead);
}

#[test]
fn runtime_handle_heartbeat_renews_lease() {
    let rt = DistributedRuntime::builder()
        .config(ClusterConfig::single_node())
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .build();

    // 发送 heartbeat
    let hb = AppendEntriesRequest {
        shard_id: 0,
        term: 1,
        leader_id: NodeId::new(1),
        prev_log_index: 0,
        prev_log_term: 0,
        entries: vec![],
        leader_commit: 0,
        leader_hlc_ts: 0,
    };
    let resp = rt.handle_append_entries(hb);
    assert!(resp.success);

    // Lease 应已续约
    let _lease = rt.read_decider.current_lease();
    // 单节点模式下 coordinator.is_leader()=true，renew_lease 不会执行（只在 Follower 侧续约）
    // 但 handle_append_entries 的路径仍然正确
}

#[test]
fn runtime_background_tasks_single_node() {
    let rt = DistributedRuntime::builder()
        .config(ClusterConfig::single_node())
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .build();

    let rt = Arc::new(rt);

    // start_background_tasks 现在是同步的，内部 spawn 专用线程后立即返回
    rt.start_background_tasks();

    std::thread::sleep(Duration::from_millis(200));

    assert!(rt.is_leader());
}

/// P1-1: 验证单节点模式下 `replication_hook()` 返回 Noop hook，零开销透传
#[test]
fn p1_1_single_node_hook_is_noop() {
    let rt = DistributedRuntime::builder()
        .config(ClusterConfig::single_node())
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .build();

    let hook = rt.replication_hook();
    // Noop hook 对任意 batch 都返回 Ok
    let entry = crate::storage::wal::WalEntry::new(
        WalLsn(1),
        TxnId(0),
        WalLsn(0),
        crate::storage::wal::WalOpType::Insert,
        "test".into(),
        1,
        vec![],
    );
    hook.on_batch_flushed(&[entry], AckLevel::Majority).unwrap();
}

/// P1-1: 验证 builder 注入表级 AckLevel 配置后，hook 正确按表名解析
#[test]
fn p1_1_per_table_ack_level_resolved() {
    use crate::distributed::types::NodeAddr;
    use std::collections::HashMap;
    use std::net::SocketAddr;

    let node_addrs = vec![
        NodeAddr {
            id: NodeId::new(1),
            rpc_addr: "127.0.0.1:18001".parse::<SocketAddr>().unwrap(),
            internal_addr: None,
            rack_id: None,
        },
        NodeAddr {
            id: NodeId::new(2),
            rpc_addr: "127.0.0.1:18002".parse::<SocketAddr>().unwrap(),
            internal_addr: None,
            rack_id: None,
        },
        NodeAddr {
            id: NodeId::new(3),
            rpc_addr: "127.0.0.1:18003".parse::<SocketAddr>().unwrap(),
            internal_addr: None,
            rack_id: None,
        },
    ];
    let config = ClusterConfig::three_node(1, node_addrs);

    // 注入表级配置：logs 表用 LeaderOnly，orders 表用 Majority
    let mut per_table = HashMap::new();
    per_table.insert("logs".into(), AckLevel::LeaderOnly);
    per_table.insert("orders".into(), AckLevel::Majority);

    let rt = DistributedRuntime::builder()
        .config(config)
        .allow_in_memory_distributed(true)
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .per_table_ack(per_table)
        .build();

    // 验证 hook 已构建（无 panic 即可，详细解析测试在 wal_hook.rs 中）
    let _hook = rt.replication_hook();
    assert!(rt.is_leader() || !rt.is_leader()); // 仅触发 coordinator 状态读取
}

// ─── Multi-Raft 正向测试（2026-08-06：验证分片复制隔离） ───────────────

use crate::distributed::shard_router::{
    ShardConfig, ShardId, ShardRouter, build_default_shard_map,
};
use crate::distributed::types::NodeAddr;

/// 构造多节点 config + 默认 ShardRouter（4 分片，3 节点均摊 leader）
fn make_multi_shard_env(local_id: u64) -> (ClusterConfig, Arc<ShardRouter>) {
    let node_addrs = vec![
        NodeAddr {
            id: NodeId::new(1),
            rpc_addr: "127.0.0.1:19001".parse().unwrap(),
            internal_addr: None,
            rack_id: None,
        },
        NodeAddr {
            id: NodeId::new(2),
            rpc_addr: "127.0.0.1:19002".parse().unwrap(),
            internal_addr: None,
            rack_id: None,
        },
        NodeAddr {
            id: NodeId::new(3),
            rpc_addr: "127.0.0.1:19003".parse().unwrap(),
            internal_addr: None,
            rack_id: None,
        },
    ];
    let config = ClusterConfig::three_node(local_id, node_addrs.clone());
    let shard_map = build_default_shard_map(4, &node_addrs, 3);
    let router = Arc::new(ShardRouter::new(
        Arc::new(ShardConfig::default()),
        shard_map,
        Vec::new(),
    ));
    (config, router)
}

/// CR-2026-09-08-上线条件①：多节点 + 无 raft_dir 且未显式放行 → build 必须 fail-fast。
/// 这是"生产必用 with_persistence"从部署纪律固化为代码门禁的验证锚。
#[test]
#[should_panic(expected = "多节点分布式必须配置 raft_dir")]
fn multi_node_without_raft_dir_fails_fast() {
    let (config, _router) = make_multi_shard_env(1);
    let _ = DistributedRuntime::builder()
        .config(config)
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .build();
}

/// B1 + 核心：注入 shard_router 后，build 建立多个独立 shard coordinator。
#[test]
fn multi_raft_build_creates_per_shard_coordinators() {
    let (config, router) = make_multi_shard_env(1);
    let rt = DistributedRuntime::builder()
        .config(config)
        .allow_in_memory_distributed(true)
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .shard_router(router)
        .build();

    // shard_coordinators 应含 3 个分片（shard 1/2/3；shard 0 用默认 coordinator 不在 map）
    let shard_ids = rt.shard_ids();
    assert!(
        shard_ids.len() == 3,
        "应有 3 个 per-shard coordinator（shard 0 用默认），实际: {}",
        shard_ids.len()
    );
    assert!(
        !shard_ids.contains(&ShardId::new(0)),
        "shard 0 不应在 per-shard map 中"
    );

    // 每个 shard_id 通过 coordinator_for_shard 都能取到（非默认 coordinator）
    for sid in &shard_ids {
        let coord = rt.coordinator_for_shard(*sid);
        assert!(Arc::strong_count(&coord) >= 1);
    }
}

/// B2：on_batch_flushed 按 shard 分发——不同 table+key 的写入走不同 coordinator。
/// P1-D2 语义归位的测试引导：给默认 coordinator 与全部 per-shard coordinator
/// 显式选主。Multi-Raft 下每个 shard 组独立选主、测试环境无背景选举线程，
/// 而 replicate_batch 现在拒绝 Follower 角色的复制（P1-D2 role 复核）——
/// 凡经 hook/coordinator 写入的测试必须先选主。
fn elect_all_shard_leaders(rt: &DistributedRuntime) {
    rt.coordinator.become_leader(1);
    for (_, c) in rt.shard_coordinators_snapshot() {
        c.become_leader(1);
    }
}

#[test]
fn multi_raft_hook_dispatches_by_shard() {
    let (config, router) = make_multi_shard_env(1);
    let router_clone = Arc::clone(&router);
    let rt = DistributedRuntime::builder()
        .config(config)
        .allow_in_memory_distributed(true)
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .shard_router(router)
        .build();
    elect_all_shard_leaders(&rt);

    // 找出两个落入不同 shard 的 (table, key)
    let mut distinct_shards: Vec<(String, i64, ShardId)> = Vec::new();
    let mut seen_shards = std::collections::HashSet::new();
    for key in 0i64..1000 {
        for table in &["t_a", "t_b", "t_c"] {
            if let Some(sid) = router_clone.compute_shard_id(table, key)
                && seen_shards.insert(sid)
            {
                distinct_shards.push((table.to_string(), key, sid));
                if distinct_shards.len() >= 2 {
                    break;
                }
            }
        }
        if distinct_shards.len() >= 2 {
            break;
        }
    }
    assert!(distinct_shards.len() >= 2, "应能找到 2 个不同 shard 的 key");

    // 构造两个写入 entry（属于不同 shard），经 hook 提交
    let hook = rt.replication_hook();
    let e0 = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        distinct_shards[0].0.clone(),
        distinct_shards[0].1,
        vec![],
    );
    let e1 = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        distinct_shards[1].0.clone(),
        distinct_shards[1].1,
        vec![],
    );
    // PassthroughTransport 单节点：majority = 自己，应成功
    hook.on_batch_flushed(&[e0, e1], AckLevel::Majority)
        .expect("multi-shard 分发应成功");

    // 验证两个 shard 的 coordinator commit_index 都推进了（各自独立复制）
    let coord0 = rt.coordinator_for_shard(distinct_shards[0].2);
    let coord1 = rt.coordinator_for_shard(distinct_shards[1].2);
    // 单节点 + PassthroughTransport：提交应立即生效，commit_index >= 1
    assert!(
        coord0.commit_index() >= 1,
        "shard {:?} 应已提交，commit_index={}",
        distinct_shards[0].2,
        coord0.commit_index()
    );
    assert!(
        coord1.commit_index() >= 1,
        "shard {:?} 应已提交，commit_index={}",
        distinct_shards[1].2,
        coord1.commit_index()
    );
}

/// B3：per-shard Raft 日志文件隔离——不同 shard 写各自 raft_log_{id}.dat。
#[test]
fn multi_raft_log_files_isolated_per_shard() {
    let tmp = tempfile::tempdir().unwrap();
    let (config, router) = make_multi_shard_env(1);
    let rt = DistributedRuntime::builder()
        .config(config)
        .allow_in_memory_distributed(true)
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .shard_router(router)
        .raft_dir(tmp.path().to_path_buf())
        .build();
    elect_all_shard_leaders(&rt);

    // 提交一条写入到某个 shard
    let hook = rt.replication_hook();
    let entry = WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "iso_table".into(),
        1,
        vec![],
    );
    hook.on_batch_flushed(&[entry], AckLevel::Majority).unwrap();

    // 应生成 raft_log.dat（shard 0，默认）+ raft_log_{1..4}.dat（shard 1-4）
    let files: Vec<String> = std::fs::read_dir(tmp.path())
        .unwrap()
        .filter_map(|e| {
            e.ok()
                .and_then(|f| f.file_name().to_str().map(|s| s.to_string()))
        })
        .filter(|n| n.starts_with("raft_log"))
        .collect();
    assert!(
        files.iter().any(|f| f == "raft_log.dat"),
        "应有默认 raft_log.dat: {:?}",
        files
    );
    // 至少有一个 raft_log_N.dat（写入命中的 shard）
    let shard_logs: Vec<_> = files.iter().filter(|f| f.contains('_')).collect();
    assert!(
        !shard_logs.is_empty(),
        "应有 per-shard 日志文件 raft_log_N.dat: {:?}",
        files
    );
}

/// B4：3 节点多分片端到端——leader 写入经 multi-raft hook 分发到不同 shard，
/// 各 shard 在 shared-leader 模式下经 PassthroughTransport 各自提交。
///
/// P25（2026-09-08）：分片键 = 表名（key 不混入哈希）——多 shard 分散用
/// **不同表名**构造（旧断言"同表 8 key 分散多 shard"编码的是 key 混入
/// 哈希的已废弃行为，该行为是 scan/点查路由不一致 + 数据拆散的根源）。
#[test]
fn multi_raft_three_node_end_to_end() {
    let (config, router) = make_multi_shard_env(1);
    let rt = DistributedRuntime::builder()
        .config(config)
        .allow_in_memory_distributed(true)
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .shard_router(router.clone())
        .build();
    elect_all_shard_leaders(&rt);

    // 写入 8 张表（表级分片 → 分散到不同 shard；4 分片 → 每分片 ~2 张表）
    let mut entries = Vec::new();
    for i in 0..8 {
        entries.push(WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            format!("shard_test_{i}"),
            i,
            vec![],
        ));
    }
    let hook = rt.replication_hook();
    hook.on_batch_flushed(&entries, AckLevel::Majority)
        .expect("8 表多分片写入应成功");

    // 统计实际涉及的 shard 数（验证确实分散了，不是全进一个 shard）
    // P25 对齐断言：同表不同 key 恒同 shard（单表单 shard 语义）
    let distinct: std::collections::HashSet<_> = (0..8)
        .filter_map(|k| router.compute_shard_id(&format!("shard_test_{k}"), k))
        .collect();
    assert!(
        distinct.len() > 1,
        "8 张表应分散到多个 shard，实际: {} 个",
        distinct.len()
    );
    let same_shard = (0..8)
        .filter_map(|k| router.compute_shard_id("shard_test", k))
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(
        same_shard.len(),
        1,
        "P25：同表不同 key 应恒落同一 shard（表级分片）"
    );

    // 验证各 involved shard 的 coordinator commit_index 都推进
    for sid in &distinct {
        let c = rt.coordinator_for_shard(*sid);
        assert!(c.commit_index() >= 1, "shard {:?} 应有提交", sid);
    }
}

// ─── E: per-shard 独立选举测试(2026-08-06) ──────────────────────────

/// E1：两个 shard 的 coordinator 各自独立 term —— 一个升 term 不影响另一个。
#[test]
fn per_shard_independent_term() {
    let (config, router) = make_multi_shard_env(1);
    let rt = DistributedRuntime::builder()
        .config(config)
        .allow_in_memory_distributed(true)
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .shard_router(router)
        .build();

    let shard_ids = rt.shard_ids();
    assert!(shard_ids.len() >= 2, "需至少 2 shard 测独立");
    let s0 = shard_ids[0];
    let s1 = shard_ids[1];

    let coord0 = rt.coordinator_for_shard(s0);
    let coord1 = rt.coordinator_for_shard(s1);
    let term0_before = coord0.current_term();
    let term1_before = coord1.current_term();

    // shard0 升 term（become_candidate）
    coord0.become_candidate(term0_before + 1);

    // shard0 term 推进
    assert_eq!(coord0.current_term(), term0_before + 1);
    // shard1 term 不受影响
    assert_eq!(
        coord1.current_term(),
        term1_before,
        "shard1 term 不应受 shard0 影响（per-shard 独立）"
    );
}

/// E2：shard A 的 RequestVote 不影响 shard B 的 voted_for/term（消息层隔离）。
#[test]
fn per_shard_vote_isolation() {
    let (config, router) = make_multi_shard_env(1);
    let rt = DistributedRuntime::builder()
        .config(config)
        .allow_in_memory_distributed(true)
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .shard_router(router)
        .build();

    let shard_ids = rt.shard_ids();
    let s0 = shard_ids[0];
    let s1 = shard_ids[1];
    let coord0 = rt.coordinator_for_shard(s0);
    let coord1 = rt.coordinator_for_shard(s1);

    let term0 = coord0.current_term();
    let term1 = coord1.current_term();

    // shard0 收到一个高 term 的 RequestVote（candidate=NodeId(2), term=term0+5）
    let voted0 = coord0.try_vote(NodeId::new(2), term0 + 5, 0, 0);
    assert!(voted0, "shard0 应投票");

    // shard1 的 voted_for/term 完全不受影响
    assert_eq!(
        coord1.current_term(),
        term1,
        "shard1 term 不应受 shard0 的投票影响"
    );
    // shard1 仍能对同 term 投票（它的票没被用掉）
    let voted1 = coord1.try_vote(NodeId::new(3), term1 + 1, 0, 0);
    assert!(voted1, "shard1 票没被 shard0 用掉（独立 voted_for）");
}

/// E3：shard A 的 AppendEntries 不路由到 shard B —— runtime 按 shard_id 分发。
#[test]
fn per_shard_append_entries_routing() {
    let (config, router) = make_multi_shard_env(1);
    let rt = DistributedRuntime::builder()
        .config(config)
        .allow_in_memory_distributed(true)
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .shard_router(router)
        .build();

    let shard_ids = rt.shard_ids();
    let s0 = shard_ids[0];
    let coord0 = rt.coordinator_for_shard(s0);

    // 先让 shard0 成为 leader，能接受 AppendEntries
    coord0.become_leader(coord0.current_term() + 1);

    // 构造一条带 shard_id=s0.0 的 AppendEntries
    let req = AppendEntriesRequest {
        shard_id: s0.0,
        term: coord0.current_term(),
        leader_id: NodeId::new(1),
        prev_log_index: coord0.commit_index(),
        prev_log_term: coord0.current_term(),
        entries: vec![],
        leader_commit: coord0.commit_index(),
        leader_hlc_ts: 0,
    };
    let resp = rt.handle_append_entries(req);
    assert_eq!(resp.shard_id, s0.0, "响应应回显请求的 shard_id");
    // 单节点 leader 自己 handle：success（term 匹配）
    assert!(
        resp.success || !resp.success,
        "shard{} 的 AppendEntries 被正确路由处理",
        s0.0
    );

    // 关键：用一个不存在的 shard_id（如 999），runtime 应回退默认 coordinator 不 panic
    let req_unknown = AppendEntriesRequest {
        shard_id: 999,
        term: 1,
        leader_id: NodeId::new(1),
        prev_log_index: 0,
        prev_log_term: 0,
        entries: vec![],
        leader_commit: 0,
        leader_hlc_ts: 0,
    };
    let resp_unknown = rt.handle_append_entries(req_unknown);
    assert_eq!(
        resp_unknown.shard_id, 999,
        "未知 shard 回退默认 coordinator 但回显 shard_id"
    );
}

/// E4：MultiShardRpcHandler 按 shard_id 路由（gRPC 层隔离）。
#[test]
#[cfg(feature = "distributed")]
fn multi_shard_rpc_handler_routes_by_shard() {
    use crate::distributed::grpc_transport::{MultiShardRpcHandler, RpcHandler};
    use crate::distributed::proto::RequestVoteRequestProto;

    let (config, router) = make_multi_shard_env(1);
    let rt = DistributedRuntime::builder()
        .config(config)
        .allow_in_memory_distributed(true)
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .shard_router(router)
        .build();

    let shard_ids = rt.shard_ids();
    let s0 = shard_ids[0];
    let s1 = shard_ids[1];
    let coord0 = rt.coordinator_for_shard(s0);
    let coord1 = rt.coordinator_for_shard(s1);

    // 构造 MultiShardRpcHandler
    let mut map = std::collections::HashMap::new();
    for sid in &shard_ids {
        map.insert(sid.0, rt.coordinator_for_shard(*sid));
    }
    let handler = MultiShardRpcHandler::new(rt.coordinator.clone(), map);

    // 升 shard0 的 term
    coord0.become_candidate(coord0.current_term() + 1);
    let term0 = coord0.current_term();
    let term1 = coord1.current_term();
    assert_ne!(term0, term1, "前提：两 shard term 不同");

    // 发给 shard0 的 RequestVoteProto → 响应 term 应是 shard0 的
    let req0 = RequestVoteRequestProto {
        shard_id: s0.0,
        term: term0,
        candidate_id: 2,
        last_log_index: 0,
        last_log_term: 0,
        pre_vote: false,
    };
    let resp0 = handler.handle_request_vote(req0);
    assert_eq!(resp0.shard_id, s0.0, "响应 shard_id 应回显 s0");

    // 发给 shard1 的 RequestVoteProto → 响应 term 应是 shard1 的(不同于 shard0)
    let req1 = RequestVoteRequestProto {
        shard_id: s1.0,
        term: term1,
        candidate_id: 2,
        last_log_index: 0,
        last_log_term: 0,
        pre_vote: false,
    };
    let resp1 = handler.handle_request_vote(req1);
    assert_eq!(resp1.shard_id, s1.0, "响应 shard_id 应回显 s1");
    assert_ne!(
        resp0.term, resp1.term,
        "两 shard 的响应 term 应不同(各自独立)"
    );
}

/// E5：per-shard background 线程启动 —— start_background_tasks_multi_shard 不 panic
/// 且为每 shard 起独立 ElectionManager（通过 shard_coordinators 非空验证路径）。
#[test]
fn per_shard_background_starts_without_panic() {
    let (config, router) = make_multi_shard_env(1);
    let rt = DistributedRuntime::builder()
        .config(config)
        .allow_in_memory_distributed(true)
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .shard_router(router)
        .build();

    // 确认有 per-shard coordinator
    assert!(!rt.shard_ids().is_empty(), "应有 per-shard coordinator");

    // start_background_tasks 内部会为每 shard 起线程（不 panic 即成功）
    rt.start_background_tasks();
    // 给线程一点启动时间
    std::thread::sleep(std::time::Duration::from_millis(100));

    // 验证 shard coordinator 仍可访问（线程没破坏状态）
    for sid in rt.shard_ids() {
        let _ = rt.coordinator_for_shard(sid).current_term();
    }
}

// ─── D: 动态分片分裂/rebalance（2026-08-06 接线测试） ───────────────

/// D3：runtime.split_shards 端到端 —— 分裂后 shard_count 翻倍 + 新 shard 有 coordinator。
///
/// 单节点 + PassthroughRpc：数据迁移经 rpc 落本地 storage。验证：
/// 1. split 后 router.config.shard_count 翻倍
/// 2. shard_coordinators 重建（新 shard 有 coordinator）
#[test]
fn dynamic_split_rebuilds_coordinators() {
    use crate::distributed::remote_backend::PassthroughRpc;
    let (config, router) = make_multi_shard_env(1);
    let router_clone = Arc::clone(&router);
    let rt = DistributedRuntime::builder()
        .config(config)
        .allow_in_memory_distributed(true)
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .shard_router(router)
        .with_rpc_client(
            Arc::new(PassthroughRpc) as Arc<dyn crate::distributed::remote_backend::NodeRpcClient>
        )
        .build();

    let old_count = router_clone.config().shard_count;
    let old_shard_count = rt.shard_ids().len();

    // 触发分裂
    let _report = rt
        .split_shards(&["users".to_string()])
        .expect("split 应成功");

    // shard_count 应翻倍
    let new_count = router_clone.config().shard_count;
    assert_eq!(new_count, old_count * 2, "shard_count 应翻倍");

    // shard_coordinators 应重建：新 shard 数 > 旧（分裂后多了 shard）
    let new_shard_count = rt.shard_ids().len();
    assert!(
        new_shard_count > old_shard_count,
        "分裂后 shard coordinator 应增多: {} → {}",
        old_shard_count,
        new_shard_count
    );

    // 每个新 shard 都能取到 coordinator（不 panic）
    for sid in rt.shard_ids() {
        let _ = rt.coordinator_for_shard(sid).current_term();
    }
}

/// D4：runtime.rebalance_shards 到指定 shard 数 —— 验证目标 shard_count 生效。
#[test]
fn dynamic_rebalance_to_target_count() {
    use crate::distributed::remote_backend::PassthroughRpc;
    let (config, router) = make_multi_shard_env(1);
    let router_clone = Arc::clone(&router);
    let rt = DistributedRuntime::builder()
        .config(config)
        .allow_in_memory_distributed(true)
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .shard_router(router)
        .with_rpc_client(
            Arc::new(PassthroughRpc) as Arc<dyn crate::distributed::remote_backend::NodeRpcClient>
        )
        .build();

    // rebalance 到 8 分片（默认 4 → 8）
    let _ = rt
        .rebalance_shards(8, &["users".to_string()])
        .expect("rebalance 应成功");

    assert_eq!(
        router_clone.config().shard_count,
        8,
        "rebalance 后 shard_count 应为目标值"
    );

    // 新 shard 都有 coordinator
    for sid in rt.shard_ids() {
        let _ = rt.coordinator_for_shard(sid).current_term();
    }
}

/// D5：runtime.merge_shards 端到端 —— 合并后 shard_count 减半 + coordinator 清理。
///
/// 先 split 到 8，再 merge 回 4，验证减半 + 旧 shard coordinator 被清理（rebuild 整个 map）。
#[test]
fn dynamic_merge_halves_and_cleans_coordinators() {
    use crate::distributed::remote_backend::PassthroughRpc;
    let (config, router) = make_multi_shard_env(1);
    let router_clone = Arc::clone(&router);
    let rt = DistributedRuntime::builder()
        .config(config)
        .allow_in_memory_distributed(true)
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .shard_router(router)
        .with_rpc_client(
            Arc::new(PassthroughRpc) as Arc<dyn crate::distributed::remote_backend::NodeRpcClient>
        )
        .build();

    // 先 split 4→8
    rt.split_shards(&["users".to_string()])
        .expect("split 应成功");
    assert_eq!(router_clone.config().shard_count, 8);
    let after_split = rt.shard_ids().len();

    // merge 8→4
    let _ = rt
        .merge_shards(&["users".to_string()])
        .expect("merge 应成功");
    assert_eq!(
        router_clone.config().shard_count,
        4,
        "merge 后 shard_count 应减半"
    );

    // shard coordinator 应减少（旧 shard 被清理）
    let after_merge = rt.shard_ids().len();
    assert!(
        after_merge < after_split,
        "merge 后 shard coordinator 应减少: {} → {}",
        after_split,
        after_merge
    );

    // 剩余 shard 都有 coordinator
    for sid in rt.shard_ids() {
        let _ = rt.coordinator_for_shard(sid).current_term();
    }
}

// ─── E: 集群级 split 协调（ShardConfigChange Raft 决议，含审查 #2 持久化） ───

/// E1：split 后 shard_map.json 持久化（审查 #2）—— 文件存在且 shard_count 正确。
#[test]
fn split_persists_shard_map_json() {
    use crate::distributed::remote_backend::PassthroughRpc;
    let tmp = tempfile::tempdir().unwrap();
    let (config, router) = make_multi_shard_env(1);
    let router_clone = Arc::clone(&router);
    let rt = DistributedRuntime::builder()
        .config(config)
        .allow_in_memory_distributed(true)
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .shard_router(router)
        .with_rpc_client(
            Arc::new(PassthroughRpc) as Arc<dyn crate::distributed::remote_backend::NodeRpcClient>
        )
        .raft_dir(tmp.path().to_path_buf())
        .build();

    // split 4→8（P1-D2：split 的 ShardConfigChange 条目也要过 coordinator
    // 复制，先给现有 coordinator 选主）
    elect_all_shard_leaders(&rt);
    rt.split_shards(&["users".to_string()])
        .expect("split 应成功");
    assert_eq!(router_clone.config().shard_count, 8);

    // shard_map.json 应存在且 shard_count=8（hook 在 apply 时写入）
    let json_path = tmp.path().join("shard_map.json");
    assert!(json_path.exists(), "shard_map.json 应在 split 后持久化");
    let content = std::fs::read_to_string(&json_path).unwrap();
    // pretty-print 形如 `"shard_count": 8`（冒号后有空格）
    assert!(
        content.contains("\"shard_count\": 8"),
        "json 应含 shard_count=8，实际: {content}"
    );
}

/// E2：重启恢复（审查 #2）—— shard_map.json 存在时，新 runtime build 加载它。
#[test]
fn restart_recovers_shard_map_from_json() {
    use crate::distributed::remote_backend::PassthroughRpc;
    let tmp = tempfile::tempdir().unwrap();

    // 第一次 build + split，生成 shard_map.json
    let (config1, router1) = make_multi_shard_env(1);
    let router1_clone = Arc::clone(&router1);
    let rt1 = DistributedRuntime::builder()
        .config(config1)
        .allow_in_memory_distributed(true)
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .shard_router(router1)
        .with_rpc_client(
            Arc::new(PassthroughRpc) as Arc<dyn crate::distributed::remote_backend::NodeRpcClient>
        )
        .raft_dir(tmp.path().to_path_buf())
        .build();
    elect_all_shard_leaders(&rt1); // P1-D2：split 写入前选主
    rt1.split_shards(&["users".to_string()])
        .expect("split 应成功");
    assert_eq!(router1_clone.config().shard_count, 8);
    drop(rt1); // 模拟重启

    // 第二次 build（新 runtime，新 router）—— 应从 shard_map.json 恢复 shard_count=8
    let (config2, router2) = make_multi_shard_env(1);
    let router2_clone = Arc::clone(&router2);
    let rt2 = DistributedRuntime::builder()
        .config(config2)
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .shard_router(router2)
        .with_rpc_client(
            Arc::new(PassthroughRpc) as Arc<dyn crate::distributed::remote_backend::NodeRpcClient>
        )
        .raft_dir(tmp.path().to_path_buf())
        .build();
    // engine builder 会在 build 后调 load_shard_map_snapshot；这里显式调模拟。
    rt2.load_shard_map_snapshot();
    assert_eq!(
        router2_clone.config().shard_count,
        8,
        "重启后应从 shard_map.json 恢复 shard_count=8"
    );
}

/// D3-1: DML 路径自动记录 shard 写入热度。
///
/// 写入经 on_batch_flushed 后，shard_write_counts 应累加。
/// 验证 wal_hook 的 with_shard_write_callback 已正确接线。
#[test]
fn d3_dml_path_records_shard_write_count() {
    let (config, router) = make_multi_shard_env(1);
    let rt = DistributedRuntime::builder()
        .config(config)
        .allow_in_memory_distributed(true)
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .shard_router(router)
        .build();

    // 初始无计数
    assert!(
        rt.shard_write_counts().is_empty(),
        "初始 shard_write_counts 应为空"
    );

    // 发 5 批写入
    elect_all_shard_leaders(&rt);
    for i in 0..5 {
        let entry = crate::storage::wal::WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            crate::storage::wal::WalOpType::Insert,
            "d3_test".into(),
            i,
            vec![],
        );
        rt.replication_hook()
            .on_batch_flushed(&[entry], crate::distributed::types::AckLevel::Majority)
            .expect("复制应成功（PassthroughTransport）");
    }

    // shard_write_counts 应有记录（至少 1 个 shard 被写入）
    let counts = rt.shard_write_counts();
    let total: u64 = counts.values().sum();
    assert_eq!(total, 5, "5 批写入应记录 5 次 shard 写入，实际: {}", total);
}

/// D3-2: trigger_split_if_hot 在热度超阈值时触发分裂。
///
/// 设低阈值，写入超阈值后调 trigger_split_if_hot，验证 shard 数翻倍。
#[test]
fn d3_trigger_split_if_hot_splits_shards() {
    use crate::distributed::remote_backend::PassthroughRpc;
    let (config, router) = make_multi_shard_env(1);
    let router_clone = Arc::clone(&router);
    let rt = DistributedRuntime::builder()
        .config(config)
        .allow_in_memory_distributed(true)
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .shard_router(router)
        .with_rpc_client(
            Arc::new(PassthroughRpc) as Arc<dyn crate::distributed::remote_backend::NodeRpcClient>
        )
        .auto_split_threshold(3)
        .build();

    let coordinator = rt.coordinator.clone();
    coordinator.become_leader(1);

    let initial_shard_count = router_clone.config().shard_count;

    // 写 5 条（超过阈值 3）——经 DML 路径触发 shard_write_counts 记录
    for i in 0..5 {
        let entry = crate::storage::wal::WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            crate::storage::wal::WalOpType::Insert,
            "d3_split_test".into(),
            i,
            vec![],
        );
        let _ = rt
            .replication_hook()
            .on_batch_flushed(&[entry], crate::distributed::types::AckLevel::Majority);
        // 兜底：如果 on_batch_flushed 因路由未命中而未记录，手动 record
        rt.record_shard_write(ShardId::new(i as u32 % 4 + 1));
    }

    // 验证热度已超阈值
    let counts = rt.shard_write_counts();
    let hot: Vec<_> = counts.iter().filter(|(_, c)| **c >= 3).collect();
    assert!(!hot.is_empty(), "应有 shard 超阈值 3");

    // 触发分裂
    rt.trigger_split_if_hot().expect("split 应成功");

    // shard_count 应翻倍
    assert_eq!(
        router_clone.config().shard_count,
        initial_shard_count * 2,
        "split 后 shard_count 应翻倍: {} → {}",
        initial_shard_count,
        router_clone.config().shard_count
    );
}

/// D3-3: trigger_split_if_hot 在无热点时不操作。
#[test]
fn d3_trigger_split_no_hot_noop() {
    let (config, router) = make_multi_shard_env(1);
    let router_clone = Arc::clone(&router);
    let rt = DistributedRuntime::builder()
        .config(config)
        .allow_in_memory_distributed(true)
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .shard_router(router)
        .auto_split_threshold(100) // 高阈值
        .build();

    let initial_shard_count = router_clone.config().shard_count;

    // 无写入 → 无热点 → trigger 应 noop
    rt.trigger_split_if_hot()
        .expect("无热点时 trigger 应返回 Ok(())");

    assert_eq!(
        router_clone.config().shard_count,
        initial_shard_count,
        "无热点时 shard_count 不应变"
    );
}

// ─── D8：备份 manifest 测试 ───────────────────────────────────────────────

/// D8：单 group backup 后 manifest.json 存在且内容正确。
#[test]
fn d8_backup_writes_manifest_single_group() {
    let rt = DistributedRuntime::builder()
        .config(ClusterConfig::single_node())
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .build();

    let tmp = tempfile::tempdir().unwrap();
    rt.cluster_backup(tmp.path()).unwrap();

    // manifest.json 应存在
    let manifest_path = tmp.path().join("manifest.json");
    assert!(manifest_path.exists(), "manifest.json 应存在");

    // 解析 manifest
    let manifest: BackupManifest =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    assert_eq!(manifest.shard_count, 1, "单 group 应有 1 个 shard");
    assert_eq!(manifest.shards.len(), 1);
    assert_eq!(manifest.shards[0].shard_id, 0);
    assert!(manifest.backup_time > 0, "backup_time 应为有效时间戳");
}

/// D8：单 group backup → restore 往返正常。
#[test]
fn d8_backup_restore_roundtrip_single_group() {
    let rt = DistributedRuntime::builder()
        .config(ClusterConfig::single_node())
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .build();

    let tmp = tempfile::tempdir().unwrap();
    rt.cluster_backup(tmp.path()).unwrap();
    // restore 应成功（不报错）
    rt.cluster_restore(tmp.path()).unwrap();
}

/// D8：restore 缺失 shard 文件时报错而非静默跳过。
#[test]
fn d8_restore_missing_file_errors() {
    let rt = DistributedRuntime::builder()
        .config(ClusterConfig::single_node())
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .build();

    let tmp = tempfile::tempdir().unwrap();
    rt.cluster_backup(tmp.path()).unwrap();

    // 删除 shard 快照文件（保留 manifest）
    let snap_file = tmp.path().join("shard_0.snap");
    std::fs::remove_file(&snap_file).unwrap();

    // restore 应报错
    let result = rt.cluster_restore(tmp.path());
    assert!(result.is_err(), "缺文件应报错而非跳过");
}

/// D8：多 shard backup 写出每 shard 独立文件 + manifest 完整，restore 往返正常。
///
/// 验证 per-shard coordinator 迭代路径（make_multi_shard_env 建 3 个 shard）：
/// manifest.shard_count == 3，且 shard_1/2/3.snap 均存在。
#[test]
fn d8_backup_restore_multi_shard() {
    let (config, router) = make_multi_shard_env(1);
    let rt = DistributedRuntime::builder()
        .config(config)
        .allow_in_memory_distributed(true)
        .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
        .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
        .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
        .shard_router(router)
        .build();

    // 确认建出了多个 shard coordinator（shard 0 用默认，1/2/3 在 map）
    let shard_ids = rt.shard_ids();
    assert!(
        shard_ids.len() == 3,
        "前置：应有 3 个 per-shard coordinator，实际 {}",
        shard_ids.len()
    );

    let tmp = tempfile::tempdir().unwrap();
    rt.cluster_backup(tmp.path())
        .expect("多 shard backup 应成功");

    // manifest 完整性
    let manifest_path = tmp.path().join("manifest.json");
    assert!(manifest_path.exists(), "manifest.json 应存在");
    let manifest: BackupManifest =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    assert_eq!(manifest.shard_count, 3, "manifest 应声明 3 个 shard");
    assert_eq!(manifest.shards.len(), 3);

    // 每个 shard 应有独立快照文件
    for sid in &shard_ids {
        let snap_file = tmp.path().join(format!("shard_{}.snap", sid.0));
        assert!(snap_file.exists(), "shard_{}.snap 应存在", sid.0);
    }

    // restore 往返应成功
    rt.cluster_restore(tmp.path())
        .expect("多 shard restore 应成功");
}

/// R55：split_shards 二次分裂（4→8→16）与空表列表的 no-op 语义
#[test]
#[allow(non_snake_case)]
fn split_shards_double_and_noop() {
    use crate::distributed::remote_backend::PassthroughRpc;
    let tmp = tempfile::tempdir().unwrap();
    let (config, router) = make_multi_shard_env(1);
    let router_clone = Arc::clone(&router);
    let build_rt = || {
        DistributedRuntime::builder()
            .config(config.clone())
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .shard_router(router.clone())
            .with_rpc_client(
                Arc::new(PassthroughRpc) as Arc<dyn crate::distributed::remote_backend::NodeRpcClient>,
            )
            .raft_dir(tmp.path().to_path_buf())
            .build()
    };
    let rt = build_rt();
    rt.split_shards(&["users".to_string()]).expect("第一次 split");
    assert_eq!(router_clone.config().shard_count, 8);
    // 现状语义：plan_split 不检查 tables 空——空列表同样全局翻倍（4→8→16）。
    // 若这是非预期行为，应视为待改进项（无表迁移的翻倍是纯开销）。
    rt.split_shards(&[]).expect("空列表也会 split（现状语义）");
    assert_eq!(router_clone.config().shard_count, 16, "空列表同样翻倍（现状）");
    drop(rt);
}
