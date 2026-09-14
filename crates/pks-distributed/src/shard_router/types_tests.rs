//! shard_router/types.rs 补测：ShardId/策略/配置/亲和组/放置

mod shard_types_tests {
    use crate::distributed::shard_router::types::{
        AffinityGroup, ShardConfig, ShardId, ShardMap, ShardPlacement, ShardStrategy,
    };
    use crate::distributed::types::NodeId;

    #[test]
    fn shard_id_display_and_ord() {
        let a = ShardId::new(1);
        let b = ShardId::new(2);
        assert_eq!(format!("{}", a), "shard-1");
        assert!(a < b);
        assert_eq!(a, ShardId::new(1));
    }

    #[test]
    fn shard_config_defaults() {
        let c = ShardConfig::default();
        assert_eq!(c.shard_count, 4);
        assert_eq!(c.shard_key, "id");
        assert_eq!(c.strategy, ShardStrategy::Hash);
        assert_eq!(c.replication_factor, 3);
    }

    /// 策略枚举两态
    #[test]
    fn strategy_variants() {
        assert_ne!(ShardStrategy::Hash, ShardStrategy::Range);
        assert_eq!(ShardStrategy::default(), ShardStrategy::Hash);
    }

    /// AffinityGroup：shard_key + 组内表
    #[test]
    fn affinity_group_construction() {
        let g = AffinityGroup::new(
            "user_id",
            vec!["orders".into(), "cart".into()],
        );
        assert_eq!(g.shard_key, "user_id");
        assert_eq!(g.tables.len(), 2);
    }

    /// ShardPlacement::new + followers 不含 leader 语义由构造方保证
    #[test]
    fn placement_construction() {
        let p = ShardPlacement::new(
            ShardId::new(0),
            NodeId::new(1),
            vec![NodeId::new(2), NodeId::new(3)],
        );
        assert_eq!(p.shard_id, ShardId::new(0));
        assert_eq!(p.leader, NodeId::new(1));
        assert_eq!(p.followers.len(), 2);
        assert!(!p.followers.contains(&p.leader));
    }

    /// ShardMap 空/放置插入
    #[test]
    fn shard_map_basic() {
        let mut m = ShardMap::new();
        assert!(m.placements.is_empty());
        let p = ShardPlacement::new(ShardId::new(5), NodeId::new(1), vec![]);
        m.placements.insert(ShardId::new(5), p);
        assert!(m.placements.contains_key(&ShardId::new(5)));
    }

    /// serde：ShardConfig/ShardPlacement/ShardMap 往返（DashBoard/持久化需求）
    #[test]
    fn serde_roundtrip() {
        let cfg = ShardConfig::default();
        let json = serde_json::to_string(&cfg).unwrap();
        let back: ShardConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back.shard_count, 4);

        let p = ShardPlacement::new(ShardId::new(2), NodeId::new(1), vec![NodeId::new(3)]);
        let json = serde_json::to_string(&p).unwrap();
        let back: ShardPlacement = serde_json::from_str(&json).unwrap();
        assert_eq!(back.shard_id, ShardId::new(2));
        assert_eq!(back.followers, vec![NodeId::new(3)]);
    }
}
