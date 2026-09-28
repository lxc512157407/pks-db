//! utils/filter.rs 补测（5.96%→）：SIMD i64 过滤全算子 + key range 提取 + FilterOp 解析

mod filter_simd_tests {
    use crate::columnar_store::block::ColumnBlock;
    use crate::columnar_store::types::ColumnValue;
    use crate::pax_backend::utils::filter::{
        SimdCmp, column_value_to_f64, extract_key_range, parse_filter_op, simd_cmp_i64,
        simd_filter_i64, simd_filter_i64_eq,
    };

    fn col(vals: &[i64]) -> ColumnBlock {
        let v: Vec<ColumnValue> = vals.iter().map(|&x| ColumnValue::I64(x)).collect();
        ColumnBlock::from_values(v)
    }

    /// 六算子矩阵（标量判定器）
    #[test]
    fn simd_cmp_all_ops() {
        assert!(simd_cmp_i64(5, 5, SimdCmp::Eq));
        assert!(simd_cmp_i64(4, 5, SimdCmp::Ne));
        assert!(simd_cmp_i64(6, 5, SimdCmp::Gt));
        assert!(simd_cmp_i64(5, 5, SimdCmp::Gte));
        assert!(simd_cmp_i64(4, 5, SimdCmp::Lt));
        assert!(simd_cmp_i64(5, 5, SimdCmp::Lte));
        // 反例
        assert!(!simd_cmp_i64(5, 5, SimdCmp::Gt));
        assert!(!simd_cmp_i64(6, 5, SimdCmp::Lt));
    }

    /// 批量过滤与标量一致性（SIMD/标量路径都过）
    #[test]
    fn simd_filter_matches_scalar() {
        let data = [-10, -5, 0, 3, 5, 8, 5, 12, 5, 100];
        let c = col(&data);
        let cases: Vec<(SimdCmp, Vec<usize>)> = vec![
            (SimdCmp::Eq, vec![4, 6, 8]),
            (SimdCmp::Gt, vec![5, 7, 9]),
            (SimdCmp::Gte, vec![4, 5, 6, 7, 8, 9]),
            (SimdCmp::Lt, vec![0, 1, 2, 3]),
            (SimdCmp::Lte, vec![0, 1, 2, 3, 4, 6, 8]),
            (SimdCmp::Ne, vec![0, 1, 2, 3, 5, 7, 9]),
        ];
        for (op, wanted) in &cases {
            let got = simd_filter_i64(&c, 5, *op);
            assert_eq!(&got, wanted, "op 案例不一致");
        }
    }

    #[test]
    fn eq_specialized_matches_generic() {
        let data = [1, 2, 2, 3, 2];
        let c = col(&data);
        assert_eq!(simd_filter_i64_eq(&c, 2), vec![1, 2, 4]);
        assert_eq!(
            simd_filter_i64(&c, 2, SimdCmp::Eq),
            simd_filter_i64_eq(&c, 2),
            "专用与通用等价"
        );
    }

    /// >16 元素跨 SIMD 段（AVX2 8-wide）
    #[test]
    fn large_column_filter() {
        let data: Vec<i64> = (0..100).collect();
        let c = col(&data);
        let gt50 = simd_filter_i64(&c, 50, SimdCmp::Gt);
        assert_eq!(gt50.len(), 49);
        assert_eq!(gt50[0], 51);
        assert_eq!(gt50[48], 99);
    }

    /// extract_key_range：$gt/$lt 组合提取
    #[test]
    fn key_range_extraction() {
        let mut f = std::collections::HashMap::new();
        f.insert("id".to_string(), serde_json::json!({"$gt": 10, "$lt": 20}));
        let (low, high) = extract_key_range(&f);
        // gt/lt 开区间收敛为闭区间整数边界（10 < x < 20 → [11, 19]）
        assert_eq!((low, high), (Some(11), Some(19)));

        // 空过滤器
        let (l, h) = extract_key_range(&std::collections::HashMap::new());
        assert_eq!((l, h), (None, None));
    }

    /// parse_filter_op：合法/非法算子
    #[test]
    fn parse_op_forms() {
        assert!(parse_filter_op(&serde_json::json!({"$gt": 1})).is_some());
        assert!(parse_filter_op(&serde_json::json!({"$in": [1, 2]})).is_some());
        assert!(parse_filter_op(&serde_json::json!({"$unknown": 1})).is_none());
        // 非对象 → None
        // 裸数值 = 等值（Eq 快捷形式）
        assert!(parse_filter_op(&serde_json::json!(5)).is_some());
        assert!(parse_filter_op(&serde_json::json!("str")).is_some());
        // 数组/布尔不识别 → None
        assert!(parse_filter_op(&serde_json::json!([1])).is_none());
    }

    /// column_value_to_f64 数值族
    #[test]
    fn value_to_f64() {
        assert_eq!(column_value_to_f64(&ColumnValue::I64(3)), 3.0);
        assert_eq!(column_value_to_f64(&ColumnValue::F64(2.5)), 2.5);
        assert_eq!(
            column_value_to_f64(&ColumnValue::Null),
            0.0,
            "Null → 0 保守"
        );
    }
}
