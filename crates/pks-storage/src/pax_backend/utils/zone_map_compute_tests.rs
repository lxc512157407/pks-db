//! pax_backend/utils/zone_map.rs 补测（0%→compute_zone_map 主路径）
//! 已有 mod tests 覆盖 $in 过滤器（5 个），此处补 compute_zone_map 的
//! min/max/null/distinct/mixed_family 计算语义。

mod compute_zone_map_tests {
    use crate::pax_backend::utils::zone_map::compute_zone_map;
    use pks_common::column_value::ColumnValue;

    #[test]
    fn i64_min_max() {
        let data: Vec<ColumnValue> = vec![5, -3, 12, 0]
            .into_iter()
            .map(ColumnValue::I64)
            .collect();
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
        let data: Vec<ColumnValue> = vec![-1.5, 3.75, 0.0]
            .into_iter()
            .map(ColumnValue::F64)
            .collect();
        let zm = compute_zone_map(&data);
        assert_eq!(zm.min, ColumnValue::F64(-1.5));
        assert_eq!(zm.max, ColumnValue::F64(3.75));
    }
    /// Str + I64 混家族 → 保守 Null zone
    #[test]
    fn str_i64_mixed_nulls_zone() {
        let data = vec![ColumnValue::Str("a".into()), ColumnValue::I64(1)];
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

#[cfg(test)]
mod dec_zone_scale_roundtrip_tests {
    use crate::columnar_store::block::ColumnBlock;
    use crate::columnar_store::types::{ColumnValue, TypedColumn};
    use crate::pax_backend::pax_blocks::PaxBlock;
    use crate::pax_backend::utils::pax_io_v5::write_pax_block_v5;

    /// BATCH-15 九期回归锚：DEC128 zone map 的 scale 往返。
    /// 根因：16B zone 序列化只装 i128（cv_to_16b 丢 scale / z16_to_cv 硬 0），
    /// 读侧 zone 语义 scale=0 × hint scale=2 → rescale 100 倍错位 →
    /// Q6 全表误剪 + SUM 值静默错误（TPC-H SF=2 数据集实测）。修复 =
    /// parse_zone_map_v5 从帧内自描述 scale 回填（fixed/forbp 数据区前置）。
    #[test]
    fn dec128_zone_scale_survives_roundtrip() {
        // 构造 DEC128 列：值 1.00..50.00（unscaled 100..5000, scale=2）
        let vals: Vec<i128> = (1..=50).map(|x| x * 100).collect();
        let mut col = ColumnBlock::default();
        col.data = TypedColumn::Decimal128(std::sync::Arc::new(vals), 2);
        col.null_bitmap = vec![false; 50];
        col.row_count = 50;
        col.compute_zone_map();
        let zm = col.zone_map.as_ref().unwrap();
        assert!(
            matches!(
                (&zm.min, &zm.max),
                (
                    ColumnValue::Decimal128(100, 2),
                    ColumnValue::Decimal128(5000, 2)
                )
            ),
            "内存 zone 应带 scale=2: {:?}",
            (&zm.min, &zm.max)
        );

        // 落盘再读回：zone scale 必须存活（修复前读回 scale=0）
        let mut block = PaxBlock::new(1);
        block.row_count = 50;
        block.keys = (0..50).collect();
        block.deleted = vec![false; 50];
        block.columns[0] = col;
        let mut buf = Vec::new();
        write_pax_block_v5(&mut buf, &block).unwrap();
        let (rb, _) =
            crate::pax_backend::utils::pax_io_v5::read_pax_block_v5_from_slice(&buf, 1, None)
                .unwrap();
        let rzm = rb.columns[0].zone_map.as_ref().expect("zone 应存在");
        assert!(
            matches!(
                (&rzm.min, &rzm.max),
                (
                    ColumnValue::Decimal128(100, 2),
                    ColumnValue::Decimal128(5000, 2)
                )
            ),
            "往返后 zone scale 丢失（修复失效）: {:?}",
            (&rzm.min, &rzm.max)
        );
    }
}
