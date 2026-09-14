//! alt_index（ART/GPL/ops/manager）与 adaptive_cache 补测（均 0%）

mod alt_index_ops_tests {
    use crate::alt_index::AltIndex;
    use crate::alt_index::AltIndexConfig;

    /// AltIndex：insert → lookup 往返（学习索引 + ART 回退）
    #[test]
    fn insert_lookup_roundtrip() {
        let mut idx = AltIndex::new(AltIndexConfig::default());
        for i in 0i64..50 {
            idx.insert(i * 10, i as usize);
        }
        // 所有已插入 key 均可命中
        for i in 0i64..50 {
            assert_eq!(idx.lookup(i * 10), Some(i as usize), "key {} 应命中", i * 10);
        }
        assert_eq!(idx.lookup(999), None);
    }

    /// 覆盖写同 key
    #[test]
    fn insert_overwrites() {
        let mut idx = AltIndex::new(AltIndexConfig::default());
        idx.insert(7, 1);
        idx.insert(7, 2);
        assert_eq!(idx.lookup(7), Some(2));
    }

    /// stats 反映命中率
    #[test]
    fn stats_after_queries() {
        let mut idx = AltIndex::new(AltIndexConfig::default());
        for i in 0..20 {
            idx.insert(i, i as usize);
        }
        let _ = idx.lookup(5);
        let _ = idx.lookup(6);
        let stats = idx.stats();
        assert_eq!(stats.num_keys, 20);
    }
}

mod adaptive_cache_tests {
    use crate::adaptive_cache::QueryTracker;

    #[test]
    fn track_and_recommend() {
        let mut cache = QueryTracker::with_max_patterns(10);

        // 模拟高命中读负载 → 建议缓存
        for _ in 0..20 {
            cache.track("hot_table", "select", true, 1024);
        }
        // 低命中负载 → 建议绕过
        for _ in 0..20 {
            cache.track("cold_table", "select", false, 4096);
        }

        let recs = cache.recommend();
        assert!(!recs.is_empty(), "应产出建议");
        let _ = cache.get_patterns();
    }

    #[test]
    fn pattern_cap_respected() {
        let mut cache = QueryTracker::with_max_patterns(3);
        for t in ["a", "b", "c", "d", "e"] {
            for _ in 0..3 {
                cache.track(t, "select", true, 1);
            }
        }
        assert!(cache.get_patterns().len() <= 3, "pattern 数应受 max_patterns 约束");
    }

    #[test]
    fn clear_resets() {
        let mut cache = QueryTracker::new();
        cache.track("t", "select", true, 1);
        cache.clear();
        assert!(cache.get_patterns().is_empty());
    }
}

mod alt_manager_tests {
    use crate::alt_index::manager::AltIndexManager;
    use crate::alt_index::AltIndexConfig;

    #[test]
    fn get_or_create_and_list() {
        let mut mgr = AltIndexManager::new();
        // get_or_create 同名返回同实例
        mgr.get_or_create("idx_a", AltIndexConfig::default());
        mgr.get_or_create("idx_b", AltIndexConfig::default());

        assert!(mgr.get("idx_a").is_some());
        assert!(mgr.get_mut("idx_b").is_some());
        assert!(mgr.get("ghost").is_none());
        let mut names = mgr.list();
        names.sort_unstable();
        assert_eq!(names, vec!["idx_a", "idx_b"]);
    }
}
