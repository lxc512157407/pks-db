//! filter_optimizer/stats.rs 补测（0%→主路径）
//! FilterStats 比率 + select_strategy 五分支 + estimate_selectivity 启发式

mod filter_stats_tests {
    use crate::columnar_store::ColumnValue;
    use crate::filter_optimizer::conditions::{FilterCondition, FilterGroup};
    use crate::filter_optimizer::context::TableFilterContext;
    use crate::filter_optimizer::stats::{
        estimate_selectivity, select_strategy, FilterStats, FilterStrategy,
    };

    #[test]
    fn pruning_rate_bounds() {
        let s = FilterStats {
            total_blocks: 100,
            final_candidates: 25,
            ..Default::default()
        };
        assert!((s.pruning_rate() - 0.75).abs() < 1e-9);
        // 全剪
        let full = FilterStats {
            total_blocks: 100,
            final_candidates: 0,
            ..Default::default()
        };
        assert!((full.pruning_rate() - 1.0).abs() < 1e-9);
        // 零块防除零
        let zero = FilterStats::default();
        assert_eq!(zero.pruning_rate(), 0.0);
        assert_eq!(zero.aeris_contribution(), 0.0);
    }

    #[test]
    fn aeris_contribution() {
        let s = FilterStats {
            total_blocks: 200,
            after_aeris: 150,
            ..Default::default()
        };
        assert!((s.aeris_contribution() - 0.25).abs() < 1e-9);
    }

    /// 空条件组 → FullScan
    #[test]
    fn strategy_empty_conditions_full_scan() {
        let ctx = TableFilterContext::new(4);
        assert_eq!(
            select_strategy(&FilterGroup::new(), &ctx),
            FilterStrategy::FullScan
        );
    }

    /// 无任何索引元数据 → FullScan；仅 ZoneMap → ZoneMapOnly
    #[test]
    fn strategy_zone_map_only() {
        let mut g = FilterGroup::new();
        g.conditions.push(FilterCondition::Gt {
            field: "v".into(),
            value: ColumnValue::I64(5),
        });
        // 空 ctx（无 zone map）→ FullScan
        let empty = TableFilterContext::new(4);
        assert_eq!(select_strategy(&g, &empty), FilterStrategy::FullScan);

        // 有 zone map → ZoneMapOnly
        let mut ctx = TableFilterContext::new(4);
        let zm = crate::zone_map::ZoneMap {
            min: ColumnValue::I64(0),
            max: ColumnValue::I64(10),
            null_count: 0,
            distinct_count: 10,
        };
        ctx.set_block_zone_map(0, "v", zm);
        assert_eq!(select_strategy(&g, &ctx), FilterStrategy::ZoneMapOnly);
    }

    /// Eq + 有 bloom 的字段 → EqualityOnly
    #[test]
    fn strategy_equality_with_bloom() {
        let mut g = FilterGroup::new();
        g.conditions.push(FilterCondition::Eq {
            field: "id".into(),
            value: ColumnValue::I64(3),
        });
        let mut ctx = TableFilterContext::new(2);
        // FieldBloomFilters::new + insert("id", ...) 建立 id 字段 bloom
        let mut bloom = pks_bitcask::bloom::FieldBloomFilters::new();
        bloom.insert("id", "3", 16);
        ctx.set_block_bloom(0, bloom);
        assert_eq!(select_strategy(&g, &ctx), FilterStrategy::EqualityOnly);
    }

    /// estimate_selectivity：Eq 有 distinct → 1/distinct；无 → 0.1
    #[test]
    fn selectivity_eq() {
        let eq = FilterCondition::Eq {
            field: "f".into(),
            value: ColumnValue::I64(1),
        };
        let zm = crate::zone_map::ZoneMap {
            min: ColumnValue::I64(0),
            max: ColumnValue::I64(9),
            null_count: 0,
            distinct_count: 10,
        };
        assert!((estimate_selectivity(&eq, Some(&zm)) - 0.1).abs() < 1e-9);
        // distinct=0 → 默认 0.1
        let zm0 = crate::zone_map::ZoneMap {
            min: ColumnValue::I64(0),
            max: ColumnValue::I64(9),
            null_count: 0,
            distinct_count: 0,
        };
        assert!((estimate_selectivity(&eq, Some(&zm0)) - 0.1).abs() < 1e-9);
        // 无 zone map → 0.1
        assert!((estimate_selectivity(&eq, None) - 0.1).abs() < 1e-9);
    }

    /// estimate_selectivity：范围条件走区间启发式（非零且 ≤1）
    #[test]
    fn selectivity_range_bounded() {
        let gt = FilterCondition::Gt {
            field: "f".into(),
            value: ColumnValue::I64(5),
        };
        let zm = crate::zone_map::ZoneMap {
            min: ColumnValue::I64(0),
            max: ColumnValue::I64(10),
            null_count: 0,
            distinct_count: 11,
        };
        let sel = estimate_selectivity(&gt, Some(&zm));
        assert!(sel > 0.0 && sel <= 1.0, "范围选择性应在 (0,1]，实际 {}", sel);
    }

    /// estimate_selectivity：Contains 默认 0.3
    #[test]
    fn selectivity_contains_default() {
        let c = FilterCondition::Contains {
            field: "s".into(),
            pattern: "x".into(),
        };
        assert!((estimate_selectivity(&c, None) - 0.3).abs() < 1e-9);
    }
}
