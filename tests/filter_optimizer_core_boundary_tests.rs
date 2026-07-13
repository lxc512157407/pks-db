use pks_db::storage::bloom::FieldBloomFilters;
use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::filter_optimizer::{
    FilterCondition, FilterGroup, FilterStats, FilterStrategy, TableFilterContext,
    estimate_selectivity, filter_rows, order_by_selectivity, select_strategy,
};
use pks_db::storage::zone_map::ZoneMap;
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};

fn zm(min: i64, max: i64, distinct_count: usize) -> ZoneMap {
    ZoneMap {
        min: ColumnValue::Int64(min),
        max: ColumnValue::Int64(max),
        null_count: 0,
        distinct_count,
    }
}

fn row(pairs: &[(&str, ColumnValue)]) -> HashMap<String, ColumnValue> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect()
}

#[test]
fn numeric_range_does_not_panic_on_i64_boundaries() {
    let cases = [
        FilterCondition::Gt {
            field: "x".into(),
            value: ColumnValue::Int64(i64::MAX),
        },
        FilterCondition::Lt {
            field: "x".into(),
            value: ColumnValue::Int64(i64::MIN),
        },
        FilterCondition::Gte {
            field: "x".into(),
            value: ColumnValue::Int64(i64::MIN),
        },
        FilterCondition::Lte {
            field: "x".into(),
            value: ColumnValue::Int64(i64::MAX),
        },
    ];

    for cond in cases {
        let result = catch_unwind(AssertUnwindSafe(|| cond.numeric_range()));
        assert!(
            result.is_ok(),
            "numeric_range must not overflow-panic for {cond:?}"
        );
    }
}

#[test]
fn numeric_range_for_impossible_open_extreme_is_empty_not_wrapped() {
    let gt_max = FilterCondition::Gt {
        field: "x".into(),
        value: ColumnValue::Int64(i64::MAX),
    };
    let lt_min = FilterCondition::Lt {
        field: "x".into(),
        value: ColumnValue::Int64(i64::MIN),
    };

    assert_eq!(gt_max.numeric_range(), None);
    assert_eq!(lt_min.numeric_range(), None);
}

#[test]
fn numeric_range_float_boundaries_use_ceil_and_floor_semantics() {
    let gt = FilterCondition::Gt {
        field: "x".into(),
        value: ColumnValue::Float64(1.2),
    };
    let gte = FilterCondition::Gte {
        field: "x".into(),
        value: ColumnValue::Float64(1.2),
    };
    let lt = FilterCondition::Lt {
        field: "x".into(),
        value: ColumnValue::Float64(1.8),
    };
    let lte = FilterCondition::Lte {
        field: "x".into(),
        value: ColumnValue::Float64(1.8),
    };

    assert_eq!(gt.numeric_range(), Some((2, i64::MAX)));
    assert_eq!(gte.numeric_range(), Some((2, i64::MAX)));
    assert_eq!(lt.numeric_range(), Some((i64::MIN, 1)));
    assert_eq!(lte.numeric_range(), Some((i64::MIN, 1)));
}

#[test]
fn numeric_range_rejects_reversed_between_bounds() {
    let cond = FilterCondition::Between {
        field: "x".into(),
        low: ColumnValue::Int64(10),
        high: ColumnValue::Int64(1),
    };

    assert_eq!(cond.numeric_range(), None);
}

#[test]
fn estimate_selectivity_reversed_between_is_zero() {
    let cond = FilterCondition::Between {
        field: "x".into(),
        low: ColumnValue::Int64(90),
        high: ColumnValue::Int64(10),
    };
    let zone = zm(0, 100, 100);

    assert_eq!(estimate_selectivity(&cond, Some(&zone)), 0.0);
}

#[test]
fn order_by_selectivity_uses_matching_zone_map_from_any_block() {
    let conditions = vec![
        FilterCondition::Contains {
            field: "name".into(),
            pattern: "a".into(),
        },
        FilterCondition::Eq {
            field: "user_id".into(),
            value: ColumnValue::Int64(42),
        },
    ];
    let mut ctx = TableFilterContext::new(2);
    ctx.set_block_zone_map(1, "user_id", zm(0, 1_000, 1_000));

    assert_eq!(order_by_selectivity(&conditions, &ctx), vec![1, 0]);
}

#[test]
fn filter_rows_empty_condition_group_keeps_all_rows_as_and_identity() {
    let rows = vec![
        row(&[("id", ColumnValue::Int64(1))]),
        row(&[("id", ColumnValue::Int64(2))]),
    ];

    assert_eq!(filter_rows(&rows, &FilterGroup::new()), vec![0, 1]);
}

#[test]
fn select_strategy_detects_bloom_on_non_first_block() {
    let mut ctx = TableFilterContext::new(3);
    let mut bloom = FieldBloomFilters::new();
    bloom.insert("status", "active", 10);
    ctx.set_block_bloom(2, bloom);

    let group = FilterGroup::eq("status", ColumnValue::String("active".into()));

    assert_eq!(select_strategy(&group, &ctx), FilterStrategy::EqualityOnly);
}

#[test]
fn filter_stats_pruning_rate_can_not_go_negative_or_above_one() {
    let over_counted = FilterStats {
        total_blocks: 10,
        final_candidates: 20,
        ..Default::default()
    };
    let normal = FilterStats {
        total_blocks: 10,
        final_candidates: 3,
        ..Default::default()
    };

    assert_eq!(over_counted.pruning_rate(), 0.0);
    assert_eq!(normal.pruning_rate(), 0.7);
}
