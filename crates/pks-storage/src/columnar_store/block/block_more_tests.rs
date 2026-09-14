//! columnar_store/block/mod.rs 补测（47%→）：zone map/编码/filter/set/聚合族

mod block_more_tests {
    use crate::columnar_store::block::ColumnBlock;
    use crate::columnar_store::types::ColumnValue;

    fn col_i64(vals: &[i64]) -> ColumnBlock {
        let v: Vec<ColumnValue> = vals.iter().map(|&x| ColumnValue::I64(x)).collect();
        ColumnBlock::from_values(v)
    }

    #[test]
    fn zone_map_compute() {
        let mut c = col_i64(&[5, -3, 12, 0]);
        c.compute_zone_map();
        let zm = c.zone_map.as_ref().expect("应生成 zone map");
        assert_eq!(zm.min, ColumnValue::I64(-3));
        assert_eq!(zm.max, ColumnValue::I64(12));
    }

    #[test]
    fn auto_encode_and_recompute() {
        let mut c = col_i64(&[1, 2, 3, 4]);
        c.compute_zone_map_and_encode();
        assert!(c.zone_map.is_some());
        // 幂等重调
        c.compute_zone_map_and_encode();
    }

    /// filter：谓词行号
    #[test]
    fn filter_predicate_rows() {
        let c = col_i64(&[1, 5, 2, 8, 3]);
        let hit = c.filter(|v| matches!(v, ColumnValue::I64(x) if *x > 3));
        assert_eq!(hit, vec![1, 3]);
    }

    /// set：原地改值
    #[test]
    fn set_in_place() {
        let mut c = col_i64(&[1, 2, 3]);
        c.set(1, ColumnValue::I64(20));
        assert_eq!(c.get(1), Some(ColumnValue::I64(20)));
        // 越界 no-op/安全
        c.set(99, ColumnValue::I64(0));
    }

    /// 聚合族：count_non_null/sum/min/max
    #[test]
    fn aggregates() {
        let c = col_i64(&[1, 2, 3]);
        assert_eq!(c.count_non_null(), 3);
        assert_eq!(c.sum_numeric(), 6.0);
        assert_eq!(c.min_value(), Some(ColumnValue::I64(1)));
        assert_eq!(c.max_value(), Some(ColumnValue::I64(3)));
    }

    /// 含 Null 的聚合：count 排除、sum 跳过
    #[test]
    fn aggregates_with_null() {
        let v = vec![
            ColumnValue::I64(1),
            ColumnValue::Null,
            ColumnValue::I64(3),
        ];
        let c = ColumnBlock::from_values(v);
        assert_eq!(c.count_non_null(), 2);
        assert_eq!(c.sum_numeric(), 4.0);
    }

    /// 空块聚合：min/max None、sum 0
    #[test]
    fn aggregates_empty() {
        let c = ColumnBlock::from_values(vec![]);
        assert_eq!(c.count_non_null(), 0);
        assert_eq!(c.sum_numeric(), 0.0);
        assert!(c.min_value().is_none());
        assert!(c.max_value().is_none());
    }
}
