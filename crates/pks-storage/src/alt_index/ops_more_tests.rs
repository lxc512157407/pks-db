//! alt_index/index/ops.rs 补测：remove/segments/stats/边界

mod alt_ops_more_tests {
    use crate::alt_index::index::{AltIndex, AltIndexConfig};

    fn idx_n(n: i64) -> AltIndex {
        let mut ix = AltIndex::new(AltIndexConfig::default());
        for i in 0..n {
            ix.insert(i, i as usize * 10);
        }
        ix
    }

    #[test]
    fn remove_semantics() {
        let mut ix = idx_n(10);
        assert!(ix.remove(5), "存在 key 删除 true");
        assert_eq!(ix.lookup(5), None, "删后查不到");
        assert!(!ix.remove(5), "重复删 false");
        assert!(!ix.remove(999), "不存在的 key false");
    }

    #[test]
    fn segments_and_stats() {
        let mut ix = idx_n(30);
        ix.build();
        let segs = ix.segments();
        assert!(!segs.is_empty(), "build 后应有段");
        let st = ix.stats();
        assert_eq!(st.num_keys, 30);
        assert_eq!(st.num_segments, segs.len());
    }

    /// range_query 边界：start > end → 空
    #[test]
    fn range_query_invalid_range() {
        let mut ix = idx_n(20);
        let r = ix.range_query(10, 5);
        assert!(r.is_empty(), "start > end 应空");
        // 精确单点区间
        let one = ix.range_query(7, 7);
        assert_eq!(one.len(), 1, "闭区间含端点");
    }

    /// len/is_empty 生命周期
    #[test]
    fn len_lifecycle() {
        let mut ix = AltIndex::new(AltIndexConfig::default());
        assert!(ix.is_empty());
        ix.insert(1, 1);
        assert_eq!(ix.len(), 1);
        ix.remove(1);
        assert!(ix.is_empty());
    }
}
