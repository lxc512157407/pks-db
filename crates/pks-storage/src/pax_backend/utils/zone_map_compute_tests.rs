//! pax_backend/utils/zone_map.rs 补测（0%→compute_zone_map 主路径）
//! 已有 mod tests 覆盖 $in 过滤器（5 个），此处补 compute_zone_map 的
//! min/max/null/distinct/mixed_family 计算语义。

mod compute_zone_map_tests {
    use crate::pax_backend::utils::zone_map::compute_zone_map;
    use pks_common::column_value::ColumnValue;

    #[test]
    fn i64_min_max() {
        let data: Vec<ColumnValue> = vec![5, -3, 12, 0].into_iter().map(ColumnValue::I64).collect();
        let zm = compute_zone_map(&data);
        assert_eq!(zm.min, ColumnValue::I64(-3));
        assert_eq!(zm.max, ColumnValue::I64(12));
        assert_eq!(zm.null_count, 0);
        assert_eq!(zm.distinct_count, 4);
    }

    #[test]
    fn nulls_counted_excluded() {
        let data = vec![
            ColumnValue::I64(1),
            ColumnValue::Null,
            ColumnValue::I64(9),
            ColumnValue::Null,
        ];
        let zm = compute_zone_map(&data);
        assert_eq!(zm.null_count, 2);
        assert_eq!(zm.min, ColumnValue::I64(1));
        assert_eq!(zm.max, ColumnValue::I64(9));
    }

    /// 重复值：distinct_count 去重
    #[test]
    fn distinct_dedup() {
        let data: Vec<ColumnValue> = vec![7, 7, 7, 8].into_iter().map(ColumnValue::I64).collect();
        let zm = compute_zone_map(&data);
        assert_eq!(zm.distinct_count, 2);
    }

    /// Str 字典序 min/max
    #[test]
    fn str_lexicographic() {
        let data: Vec<ColumnValue> = ["delta", "alpha", "charlie", "bravo"]
            .into_iter()
            .map(|s| ColumnValue::Str(s.into()))
            .collect();
        let zm = compute_zone_map(&data);
        assert_eq!(zm.min, ColumnValue::Str("alpha".into()));
        assert_eq!(zm.max, ColumnValue::Str("delta".into()));
    }

    /// mixed_family（I64+F64 混合）→ Null/Null 保守 zone + 全 distinct
    #[test]
    fn mixed_family_nulls_zone() {
        let data = vec![ColumnValue::I64(1), ColumnValue::F64(2.5)];
        let zm = compute_zone_map(&data);
        assert!(zm.min.is_null(), "混合家族 zone 应为 Null 保守");
        assert!(zm.max.is_null());
    }

    /// 全 null 数据
    #[test]
    fn all_null() {
        let data = vec![ColumnValue::Null; 3];
        let zm = compute_zone_map(&data);
        assert_eq!(zm.null_count, 3);
        assert_eq!(zm.distinct_count, 0);
    }

    /// 空数据
    #[test]
    fn empty_data() {
        let zm = compute_zone_map(&[]);
        assert_eq!(zm.null_count, 0);
        assert_eq!(zm.distinct_count, 0);
    }

    /// F64 min/max（含负数）
    #[test]
    fn f64_min_max() {
        let data: Vec<ColumnValue> = vec![-1.5, 3.75, 0.0].into_iter().map(ColumnValue::F64).collect();
        let zm = compute_zone_map(&data);
        assert_eq!(zm.min, ColumnValue::F64(-1.5));
        assert_eq!(zm.max, ColumnValue::F64(3.75));
    }
    /// Str + I64 混家族 → 保守 Null zone
    #[test]
    fn str_i64_mixed_nulls_zone() {
        let data = vec![
            ColumnValue::Str("a".into()),
            ColumnValue::I64(1),
        ];
        let zm = compute_zone_map(&data);
        assert!(zm.min.is_null() && zm.max.is_null(), "Str+I64 混族保守");
        assert_eq!(zm.distinct_count, 2, "distinct 仍全量计");
    }

    /// Bool 同族：min/max 同值
    #[test]
    fn bool_family_zone() {
        let data = vec![
            ColumnValue::Bool(true),
            ColumnValue::Bool(false),
            ColumnValue::Bool(true),
        ];
        let zm = compute_zone_map(&data);
        // Bool 落默认分支（min/max 首值保留）——调用安全 + distinct 2
        assert_eq!(zm.distinct_count, 2);
        assert!(!zm.min.is_null(), "同族不应 Null");
}

}
