//! columnar_store/block/mod.rs 补测（基线 39.13%）
//! 覆盖：Building 生命周期（push/finalize/is_full）、auto_encode、zone_map、
//! get/scan_range/filter/set、Decimal 值。

mod block_tests {
    use crate::columnar_store::block::ColumnBlock;
    use crate::columnar_store::types::{ColumnValue, Encoding};

    fn i64_vals(n: i64) -> Vec<ColumnValue> {
        (0..n).map(ColumnValue::I64).collect()
    }

    #[test]
    fn building_lifecycle_push_finalize() {
        let mut block = ColumnBlock::new();
        assert!(!block.is_full());
        for i in 0..10 {
            block.push(ColumnValue::I64(i));
        }
        assert!(!block.is_finalized());
        block.finalize();
        assert!(block.is_finalized());
        assert_eq!(block.row_count, 10);
        // finalize 幂等
        block.finalize();
        assert_eq!(block.row_count, 10);
    }

    #[test]
    fn from_values_and_get() {
        let block = ColumnBlock::from_slice(&i64_vals(5));
        assert_eq!(block.get(0), Some(ColumnValue::I64(0)));
        assert_eq!(block.get(4), Some(ColumnValue::I64(4)));
        assert_eq!(block.get(5), None, "越界返回 None");
    }

    #[test]
    fn null_bitmap_tracking() {
        let mut block = ColumnBlock::new();
        block.push(ColumnValue::I64(1));
        block.push(ColumnValue::Null);
        block.push(ColumnValue::I64(3));
        block.finalize();
        // get 对 null 行返回 None 或 Null（语义由实现定），非空行必须正确
        assert_eq!(block.get(0), Some(ColumnValue::I64(1)));
        assert_eq!(block.get(2), Some(ColumnValue::I64(3)));
    }

    #[test]
    fn auto_encode_and_zone_map() {
        let mut block = ColumnBlock::from_slice(&i64_vals(10));
        block.compute_zone_map();
        block.auto_encode();
        // 编码后 get 仍正确（编码透明）
        assert_eq!(block.get(7), Some(ColumnValue::I64(7)));
        block.compute_zone_map_and_encode();
        assert_eq!(block.get(9), Some(ColumnValue::I64(9)));
    }

    #[test]
    fn scan_range_offsets() {
        let block = ColumnBlock::from_slice(&i64_vals(6));
        let rows = block.scan_range(2, 5);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0], (2, ColumnValue::I64(2)));
        assert_eq!(rows[2], (4, ColumnValue::I64(4)));
    }

    #[test]
    fn filter_returns_matching_indices() {
        let block = ColumnBlock::from_slice(&i64_vals(10));
        let hits = block.filter(|cv| matches!(cv, ColumnValue::I64(v) if v % 3 == 0));
        assert_eq!(hits, vec![0, 3, 6, 9]);
    }

    #[test]
    fn set_updates_value() {
        let mut block = ColumnBlock::from_slice(&i64_vals(3));
        block.set(1, ColumnValue::I64(999));
        assert_eq!(block.get(1), Some(ColumnValue::I64(999)));
    }

    /// Decimal 值块（Decimal128 typed 路径）
    #[test]
    fn decimal_block_roundtrip() {
        let values: Vec<ColumnValue> = (0..3)
            .map(|i| ColumnValue::Decimal128(i as i128 * 100, 2))
            .collect();
        let block = ColumnBlock::from_slice(&values);
        assert_eq!(block.get(1), Some(ColumnValue::Decimal128(100, 2)));
    }
}
