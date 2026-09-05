//! shard_router 单元测试（自 shard_router.rs 内嵌 mod tests 平移，第十五拆）。

use super::*;
use crate::distributed::types::{NodeAddr, NodeId};
use std::sync::Arc;

fn make_nodes(count: usize) -> Vec<NodeAddr> {
    (1..=count)
        .map(|i| NodeAddr {
            id: NodeId::new(i as u64),
            rpc_addr: format!("127.0.0.1:{}", 8000 + i).parse().unwrap(),
            internal_addr: None,
            rack_id: None,
        })
        .collect()
}

#[test]
fn rack_aware_replica_placement() {
    // 4 节点跨 2 机架：rack1={1,2}, rack2={3,4}
    // rf=3 时，每个 shard 的 leader + 2 followers 应尽量跨 rack。
    let nodes: Vec<NodeAddr> = vec![
        NodeAddr {
            id: NodeId::new(1),
            rpc_addr: "127.0.0.1:8001".parse().unwrap(),
            internal_addr: None,
            rack_id: Some("rack1".into()),
        },
        NodeAddr {
            id: NodeId::new(2),
            rpc_addr: "127.0.0.1:8002".parse().unwrap(),
            internal_addr: None,
            rack_id: Some("rack1".into()),
        },
        NodeAddr {
            id: NodeId::new(3),
            rpc_addr: "127.0.0.1:8003".parse().unwrap(),
            internal_addr: None,
            rack_id: Some("rack2".into()),
        },
        NodeAddr {
            id: NodeId::new(4),
            rpc_addr: "127.0.0.1:8004".parse().unwrap(),
            internal_addr: None,
            rack_id: Some("rack2".into()),
        },
    ];

    let map = build_default_shard_map(4, &nodes, 3);
    // 每个 shard 的 3 个成员（leader + 2 followers）应至少跨 2 个 rack
    for p in map.placements.values() {
        let mut racks: std::collections::HashSet<&str> = std::collections::HashSet::new();
        let leader_rack = nodes
            .iter()
            .find(|n| n.id == p.leader)
            .and_then(|n| n.rack_id.as_deref());
        if let Some(r) = leader_rack {
            racks.insert(r);
        }
        for fid in &p.followers {
            if let Some(r) = nodes
                .iter()
                .find(|n| &n.id == fid)
                .and_then(|n| n.rack_id.as_deref())
            {
                racks.insert(r);
            }
        }
        assert!(
            racks.len() >= 2,
            "shard {:?} 副本应跨 rack，实际 racks={:?}",
            p.shard_id,
            racks
        );
    }
}

#[test]
fn shard_router_basic_routing() {
    let config = Arc::new(ShardConfig::default());
    let nodes = make_nodes(3);
    let shard_map = build_default_shard_map(4, &nodes, 3);
    let router = ShardRouter::new(config, shard_map, Vec::new());

    let (shard_id, leader) = router.route("users", 42).expect("should route");
    assert!(shard_id.0 < 4, "shard_id out of range");

    let members = router.members_of(shard_id);
    assert!(members.contains(&leader), "leader should be in members");
    assert_eq!(members.len(), 3, "3 replicas per shard");
}

#[test]
fn hash_stability_across_nodes() {
    let config = Arc::new(ShardConfig::default());
    let nodes = make_nodes(3);
    let shard_map = build_default_shard_map(4, &nodes, 3);

    let router1 = ShardRouter::new(config.clone(), shard_map.clone(), Vec::new());
    let router2 = ShardRouter::new(Arc::new(ShardConfig::default()), shard_map, Vec::new());

    let (s1, _) = router1.route("users", 42).unwrap();
    let (s2, _) = router2.route("users", 42).unwrap();
    assert_eq!(s1, s2, "hash must be deterministic across instances");
}

#[test]
fn affinity_group_routing() {
    let config = Arc::new(ShardConfig::default());
    let nodes = make_nodes(3);
    let shard_map = build_default_shard_map(4, &nodes, 3);

    let group = AffinityGroup::new("user_id", vec!["users".into(), "orders".into()]);
    let router = ShardRouter::new(config, shard_map, vec![group]);

    let (u_shard, _) = router.route("users", 42).unwrap();
    let (o_shard, _) = router.route("orders", 42).unwrap();
    // 相同 key → 相同 shard
    assert_eq!(u_shard, o_shard);
}

#[test]
fn default_routing_when_no_affinity() {
    let config = Arc::new(ShardConfig::default());
    let nodes = make_nodes(3);
    let shard_map = build_default_shard_map(4, &nodes, 3);
    let router = ShardRouter::new(config, shard_map, Vec::new());

    let (shard, leader) = router.route("standalone_table", 999).unwrap();
    assert!(shard.0 < 4);
    assert!(nodes.iter().any(|n| n.id == leader));
}

#[test]
fn build_shard_map_round_robin_leaders() {
    let nodes = make_nodes(3);
    let map = build_default_shard_map(6, &nodes, 3);

    let mut shards = map.shard_ids();
    shards.sort();

    // 轮询分配 leader（按 ShardId 顺序验证）
    for (i, shard_id) in shards.iter().enumerate() {
        let placement = map.placements.get(shard_id).unwrap();
        let expected_leader = nodes[i % nodes.len()].id;
        assert_eq!(
            placement.leader, expected_leader,
            "shard {} leader",
            shard_id.0
        );
    }
}

#[test]
fn count_distinct_shards_single() {
    let config = Arc::new(ShardConfig::default());
    let nodes = make_nodes(3);
    let shard_map = build_default_shard_map(4, &nodes, 3);
    let router = ShardRouter::new(config, shard_map, Vec::new());

    // 相同 key → 同一分片（hash 输入相同）
    let ops = vec![
        ("users".into(), 42),
        ("users".into(), 42),
        ("users".into(), 42),
    ];
    assert_eq!(router.count_distinct_shards(&ops), Some(1));
}

#[test]
fn count_distinct_shards_multi() {
    let config = Arc::new(ShardConfig::default());
    let nodes = make_nodes(3);
    let shard_map = build_default_shard_map(4, &nodes, 3);
    let router = ShardRouter::new(config, shard_map, Vec::new());

    // 不同 key 可能同分片也可能不同，测试空操作
    assert_eq!(router.count_distinct_shards(&[]), Some(0));
}

#[test]
fn route_shard_matches_route() {
    let config = Arc::new(ShardConfig::default());
    let nodes = make_nodes(3);
    let shard_map = build_default_shard_map(4, &nodes, 3);
    let router = ShardRouter::new(config, shard_map, Vec::new());

    let (shard1, leader1) = router.route_shard("users", 42).unwrap();
    let (shard2, leader2) = router.route("users", 42).unwrap();
    assert_eq!(shard1, shard2);
    assert_eq!(leader1, leader2);
}

// ─── D6-5：负载感知分片映射测试 ────────────────────────────────────────────

/// D6-5：空 node_loads 退化为 build_default_shard_map。
#[test]
fn d6_load_aware_empty_loads_degrades_to_default() {
    let nodes = make_nodes(3);
    let loads = HashMap::new();
    let map = build_load_aware_shard_map(4, &nodes, 3, &loads);
    let default_map = build_default_shard_map(4, &nodes, 3);
    assert_eq!(map.placements.len(), default_map.placements.len());
    // leader 应完全一致
    for sid in map.placements.keys() {
        assert_eq!(
            map.leader_of(*sid),
            default_map.leader_of(*sid),
            "shard {:?} 的 leader 应一致",
            sid
        );
    }
}

/// D6-5：负载最低的节点优先当 Leader（shard 0 的 leader = 负载最低节点）。
#[test]
fn d6_load_aware_lowest_load_becomes_first_leader() {
    let nodes = make_nodes(3);
    // node 2 负载最低（10），node 1 最高（1000）
    let mut loads = HashMap::new();
    loads.insert(NodeId::new(1), 1000u64);
    loads.insert(NodeId::new(2), 10u64);
    loads.insert(NodeId::new(3), 500u64);

    let map = build_load_aware_shard_map(1, &nodes, 3, &loads);
    // 排序后 node 2 负载最低 → shard 0 的 leader = node 2
    assert_eq!(
        map.leader_of(ShardId::new(0)),
        Some(NodeId::new(2)),
        "最低负载节点应为 shard 0 的 leader"
    );
}

/// D6-5：负载加权后，低负载节点当 leader 的次数更多。
#[test]
fn d6_load_aware_low_load_node_leads_more_shards() {
    let nodes = make_nodes(3);
    let mut loads = HashMap::new();
    loads.insert(NodeId::new(1), 0u64); // 空闲
    loads.insert(NodeId::new(2), 999u64); // 繁忙
    loads.insert(NodeId::new(3), 999u64); // 繁忙

    let map = build_load_aware_shard_map(6, &nodes, 3, &loads);
    let leader_counts: HashMap<NodeId, u32> = {
        let mut counts = HashMap::new();
        for p in map.placements.values() {
            *counts.entry(p.leader).or_insert(0) += 1;
        }
        counts
    };
    // node 1 排序后第一，round-robin 中 shard 0 和 shard 3 的 leader = node 1
    assert!(
        leader_counts.get(&NodeId::new(1)).copied().unwrap_or(0) >= 2,
        "低负载节点应至少当 2 个 shard 的 leader"
    );
}
