//! table/stats.rs（NoopStatsCollector）+ tiered_store/store/stats.rs 补测

mod table_and_tiered_stats_tests {
    use crate::table::{NoopStatsCollector, StatsCollector, TableStats};
    use crate::tiered_store::config::TieredConfig;
    use crate::tiered_store::store::TieredStore;

    /// NoopStatsCollector：计数 + snapshot
    #[test]
    fn noop_collector_counts() {
        let c = NoopStatsCollector::default();
        assert_eq!(c.snapshot(), TableStats::default());
        c.record_read();
        c.record_read();
        c.record_write();
        let s = c.snapshot();
        assert_eq!(s.reads, 2);
        assert_eq!(s.writes, 1);
    }

    /// TableStats Copy/Eq
    #[test]
    fn table_stats_copy_eq() {
        let a = TableStats { reads: 1, writes: 2 };
        let b = a;
        assert_eq!(a, b);
        assert_ne!(a, TableStats::default());
    }

    /// TieredStore stats 三层计数 + reset
    #[test]
    fn tiered_store_stats_lifecycle() {
        let mut store = TieredStore::new(TieredConfig::default());
        let s0 = store.stats();
        assert_eq!(s0.hot_blocks, 0);
        assert_eq!(s0.warm_blocks, 0);
        assert_eq!(s0.cold_blocks, 0);

        // 格式化摘要可读（含层名）
        let summary = store.stats_summary();
        assert!(summary.contains("Hot") && summary.contains("Warm") && summary.contains("Cold"));

        // remove_block 幂等（不存在的块）
        store.remove_block(999);
        // reset 后仍可读
        store.reset_stats();
        let _ = store.stats();
    }
}
