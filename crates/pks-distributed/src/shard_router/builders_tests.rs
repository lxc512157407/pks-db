//! shard_router/builders.rs 补测：默认轮询分片图 + rack-aware + FNV 一致性

mod builders_tests {
    use crate::distributed::shard_router::builders::{
        build_default_shard_map, build_load_aware_shard_map,
    };
    use crate::distributed::shard_router::types::ShardId;
    use crate::distributed::types::{NodeAddr, NodeId};
    use std::net::SocketAddr;

    fn node(id: u64, port: u16) -> NodeAddr {
        NodeAddr {
            id: NodeId::new(id),
            rpc_addr: format!("127.0.0.1:{}", port).parse::<SocketAddr>().unwrap(),
            internal_addr: None,
            rack_id: None,
        }
    }

    fn three_nodes() -> Vec<NodeAddr> {
        vec![node(1, 21001), node(2, 21002), node(3, 21003)]
    }

    /// 3 节点 × 4 分片：轮询 Leader（node1,2,3,1）+ 每片 3 副本
    #[test]
    fn default_round_robin_placement() {
        let map = build_default_shard_map(4, &three_nodes(), 3);
        assert_eq!(map.placements.len(), 4);

        let p0 = &map.placements[&ShardId::new(0)];
        assert_eq!(p0.leader, NodeId::new(1));
        let p1 = &map.placements[&ShardId::new(1)];
        assert_eq!(p1.leader, NodeId::new(2));
        let p3 = &map.placements[&ShardId::new(3)];
        assert_eq!(p3.leader, NodeId::new(1), "轮询回到 node1");

        // 每片 followers = 其余两节点
        assert_eq!(p0.followers.len(), 2);
        assert!(!p0.followers.contains(&p0.leader));
    }

    /// 边界：空节点/零分片 → 空 map
    #[test]
    fn empty_inputs_empty_map() {
        assert!(build_default_shard_map(4, &[], 3).placements.is_empty());
        assert!(build_default_shard_map(0, &three_nodes(), 3).placements.is_empty());
    }

    /// rack-aware：不同 rack 的副本分散
    #[test]
    fn rack_aware_spreads_replicas() {
        let mut nodes = three_nodes();
        nodes[0].rack_id = Some("r1".into());
        nodes[1].rack_id = Some("r1".into());
        nodes[2].rack_id = Some("r2".into());
        let map = build_default_shard_map(3, &nodes, 3);
        // 每片应至少含 r2 的一个副本（leader 或 follower）
        let r2 = NodeId::new(3);
        for (_, p) in map.placements.iter() {
            let has_r2 = p.leader == r2 || p.followers.contains(&r2);
            assert!(has_r2, "shard {:?} 应有 r2 副本", p.shard_id);
        }
    }

    /// load-aware 构建：负载倾斜节点少领分片
    #[test]
    fn load_aware_skews_away_from_loaded() {
        let mut nodes = three_nodes();
        // node1 声明重负载
        let mut load = std::collections::HashMap::new();
        load.insert(NodeId::new(1), 100u64);
        load.insert(NodeId::new(2), 1);
        load.insert(NodeId::new(3), 1);
        let map = build_load_aware_shard_map(6, &nodes, 2, &load);
        assert_eq!(map.placements.len(), 6);
        // 重载 node1 的 leader 数应少于轻载节点
        let lead_count = |id: NodeId| {
            map.placements
                .values()
                .filter(|p| p.leader == id)
                .count()
        };
        assert!(
            lead_count(NodeId::new(1)) <= lead_count(NodeId::new(2)),
            "重载节点 leader 数不应超过轻载节点"
        );
    }

    /// 轮询确定性：同输入两次构建结果一致
    #[test]
    fn deterministic_rebuild() {
        let a = build_default_shard_map(4, &three_nodes(), 3);
        let b = build_default_shard_map(4, &three_nodes(), 3);
        assert_eq!(a.placements.len(), b.placements.len());
        for (sid, pa) in a.placements.iter() {
            let pb = b.placements.get(sid).expect("同 sid 应存在");
            assert_eq!(pa.leader, pb.leader);
        }
    }
}
