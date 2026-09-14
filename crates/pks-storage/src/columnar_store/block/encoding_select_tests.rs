//! encoding_select.rs SIMD 聚合函数补测（pub(super)，需挂在 block 模块内测）
//! 覆盖：nullmask 求和/极值、bitmask 打包、SIMD 快路径与标量慢路径一致性

mod encoding_select_tests {
    use crate::columnar_store::block::encoding_select::{
        extrema_f64, extrema_i64, pack_null_bitmap_to_bitmask, sum_f64_with_nullmask,
        sum_i64_with_nullmask,
    };

    #[test]
    fn bitmask_pack_basic() {
        // 65 个 bool → 2 个 u64 word；第 0、64 位置 null
        let bm: Vec<bool> = (0..65)
            .map(|i| i == 0 || i == 64)
            .collect();
        let mask = pack_null_bitmap_to_bitmask(&bm);
        assert_eq!(mask.len(), 2);
        assert_eq!(mask[0], 1u64); // bit 0
        assert_eq!(mask[1], 1u64); // bit 64-64=0
    }

    #[test]
    fn bitmask_pack_empty() {
        assert!(pack_null_bitmap_to_bitmask(&[]).is_empty());
    }

    #[test]
    fn sum_f64_no_nulls_fast_path() {
        let vals: Vec<f64> = (0..100).map(|i| i as f64 * 0.5).collect();
        let bm = vec![false; 100];
        let sum = sum_f64_with_nullmask(&vals, &bm);
        let expect: f64 = vals.iter().sum();
        assert!((sum - expect).abs() < 1e-9);
    }

    #[test]
    fn sum_f64_with_nulls() {
        let vals: Vec<f64> = (1..=10).map(|i| i as f64).collect();
        // null 掉 3、5、8（索引 2、4、7）
        let bm: Vec<bool> = (0..10)
            .map(|i| i == 2 || i == 4 || i == 7)
            .collect();
        let sum = sum_f64_with_nullmask(&vals, &bm);
        assert!((sum - (1.0 + 2.0 + 4.0 + 6.0 + 7.0 + 9.0 + 10.0)).abs() < 1e-9);
    }

    #[test]
    fn sum_i64_with_nulls_no_overflow() {
        let vals: Vec<i64> = vec![i64::MAX / 2, i64::MAX / 2, 1];
        let bm = vec![false, false, true];
        let sum = sum_i64_with_nullmask(&vals, &bm);
        // i64::MAX/2 = 9223372036854775803，两倍 = ...806（807 舍位）
        assert_eq!(sum, i64::MAX / 2 * 2);
    }

    #[test]
    fn extrema_f64_min_max() {
        let vals: Vec<f64> = vec![3.5, -1.2, 7.8, 0.0, -9.9];
        let bm = vec![false; 5];
        let min = extrema_f64(&vals, &bm, &|a, b| a < b).unwrap();
        let max = extrema_f64(&vals, &bm, &|a, b| a > b).unwrap();
        assert!((min - -9.9).abs() < 1e-9);
        assert!((max - 7.8).abs() < 1e-9);
    }

    #[test]
    fn extrema_f64_null_excluded() {
        let vals: Vec<f64> = vec![1.0, 100.0, 2.0]; // 100 是 null
        let bm = vec![false, true, false];
        let max = extrema_f64(&vals, &bm, &|a, b| a > b).unwrap();
        assert!((max - 2.0).abs() < 1e-9, "null 的 100 应被排除");
    }

    #[test]
    fn extrema_i64_all_null_is_none() {
        let vals: Vec<i64> = vec![1, 2, 3];
        let bm = vec![true; 3];
        assert!(extrema_i64(&vals, &bm, &|a, b| a < b).is_none());
    }

    #[test]
    fn extrema_i64_basic() {
        let vals: Vec<i64> = vec![5, -3, 12, 0];
        let bm = vec![false; 4];
        assert_eq!(extrema_i64(&vals, &bm, &|a, b| a < b), Some(-3));
        assert_eq!(extrema_i64(&vals, &bm, &|a, b| a > b), Some(12));
    }

    /// 空 slice：extrema None、sum 0
    #[test]
    fn empty_inputs() {
        let bm: Vec<bool> = vec![];
        assert!(extrema_f64(&[], &bm, &|a: f64, b: f64| a < b).is_none());
        assert_eq!(sum_i64_with_nullmask(&[], &bm), 0);
        assert!((sum_f64_with_nullmask(&[], &bm)).abs() < 1e-9);
    }

    /// 长度 > 64 跨 word 边界的 null 过滤（65+ 元素）
    #[test]
    fn cross_word_boundary_nulls() {
        let vals: Vec<i64> = (0..130).map(|i| i as i64).collect();
        let bm: Vec<bool> = (0..130).map(|i| i == 63 || i == 64 || i == 129).collect();
        let sum = sum_i64_with_nullmask(&vals, &bm);
        let total: i64 = (0..130).sum();
        let excluded = 63 + 64 + 129;
        assert_eq!(sum, total - excluded);
    }
}
