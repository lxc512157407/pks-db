//! aeris_filter.rs 补测（基线 5.14%）
//! AerisFilter：build/add_block/query_range/query_point/惰性重训。

mod aeris_tests {
    use crate::aeris_filter::AerisFilter;

    /// build 直接构造：单调递增块
    #[test]
    fn build_and_query_range() {
        // 4 块：[0,99],[100,199],[200,299],[300,399]
        let f = AerisFilter::build(
            vec![0, 100, 200, 300],
            vec![99, 199, 299, 399],
        );
        assert_eq!(f.num_blocks(), 4);

        let mut hits = f.query_range(150, 250);
        hits.sort_unstable();
        assert!(hits.contains(&1) && hits.contains(&2), "应命中块 1,2：{:?}", hits);
        assert!(!hits.contains(&0) && !hits.contains(&3));
    }

    /// query_point：点查命中所在块
    #[test]
    fn query_point_hits_block() {
        let f = AerisFilter::build(vec![0, 100, 200, 300], vec![99, 199, 299, 399]);
        let hits = f.query_point(250);
        assert!(hits.contains(&2), "key 250 应命中块 2：{:?}", hits);
    }

    /// 空过滤器查询不 panic
    #[test]
    fn empty_filter_queries() {
        let f = AerisFilter::new();
        assert!(f.query_range(0, 1000).is_empty());
        assert!(f.query_point(1).is_empty());
        assert_eq!(f.num_blocks(), 0);
    }

    /// add_block O(1) 置脏 + 首查惰性重训
    #[test]
    fn add_block_then_query() {
        let mut f = AerisFilter::new();
        f.add_block(0, 99);
        f.add_block(100, 199);
        f.add_block(200, 299);

        assert_eq!(f.num_blocks(), 3);
        let hits = f.query_range(50, 250);
        assert!(hits.contains(&0) && hits.contains(&1) && hits.contains(&2));
    }

    /// 重叠块（min/max 区间交叠）也能返回
    #[test]
    fn overlapping_blocks_reported() {
        let f = AerisFilter::build(
            vec![0, 50, 100],
            vec![120, 160, 200], // 块间区间重叠
        );
        let hits = f.query_range(60, 140);
        assert!(!hits.is_empty(), "重叠块区间查询应命中至少一块");
    }
}
