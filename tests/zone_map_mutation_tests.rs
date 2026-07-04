//! zone_map 变异测试

use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::zone_map::ZoneMap;

/// 变异：min == max（单值范围）
#[test]
fn mutation_single_value_range() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(42),
        max: ColumnValue::Int64(42),
        null_count: 0,
        distinct_count: 1,
    };

    assert!(zm.may_contain(&ColumnValue::Int64(42)));
    assert!(!zm.may_contain(&ColumnValue::Int64(41)));
    assert!(!zm.may_contain(&ColumnValue::Int64(43)));
}

/// 变异：负数范围
#[test]
fn mutation_negative_range() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(-100),
        max: ColumnValue::Int64(-10),
        null_count: 0,
        distinct_count: 91,
    };

    assert!(zm.may_contain(&ColumnValue::Int64(-50)));
    assert!(!zm.may_contain(&ColumnValue::Int64(-200)));
    assert!(!zm.may_contain(&ColumnValue::Int64(0)));
}

/// 变异：跨零范围
#[test]
fn mutation_cross_zero_range() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(-10),
        max: ColumnValue::Int64(10),
        null_count: 0,
        distinct_count: 21,
    };

    assert!(zm.may_contain(&ColumnValue::Int64(0)));
    assert!(zm.may_contain(&ColumnValue::Int64(-10)));
    assert!(zm.may_contain(&ColumnValue::Int64(10)));
}

/// 变异：浮点精度边界
#[test]
fn mutation_float_precision() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(0.1),
        max: ColumnValue::Float64(0.3),
        null_count: 0,
        distinct_count: 10,
    };

    // 0.1 + 0.2 = 0.30000000000000004，应仍在范围内
    assert!(zm.may_contain(&ColumnValue::Float64(0.1 + 0.2)));
}

/// 变异：NaN 在范围内
#[test]
fn mutation_nan_in_range() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(0.0),
        max: ColumnValue::Float64(100.0),
        null_count: 0,
        distinct_count: 100,
    };

    // NaN 应保守返回 true
    assert!(zm.may_contain(&ColumnValue::Float64(f64::NAN)));
}

/// 变异：null_count > 0 时查询 null
#[test]
fn mutation_null_with_null_count() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(0),
        max: ColumnValue::Int64(100),
        null_count: 5,
        distinct_count: 100,
    };

    assert!(zm.may_contain(&ColumnValue::Null));
}

/// 变异：overlaps_range 边界相等
#[test]
fn mutation_overlaps_equal_boundaries() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(20),
        null_count: 0,
        distinct_count: 11,
    };

    // 边界接触应返回 true
    assert!(zm.overlaps_range(&ColumnValue::Int64(20), &ColumnValue::Int64(30)));
    assert!(zm.overlaps_range(&ColumnValue::Int64(5), &ColumnValue::Int64(10)));
}

/// 变异：overlaps_range 完全包含
#[test]
fn mutation_overlaps_fully_contained() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(20),
        null_count: 0,
        distinct_count: 11,
    };

    assert!(zm.overlaps_range(&ColumnValue::Int64(5), &ColumnValue::Int64(25)));
    assert!(zm.overlaps_range(&ColumnValue::Int64(12), &ColumnValue::Int64(18)));
}

/// 变异：overlaps_range 无交集
#[test]
fn mutation_overlaps_no_intersection() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(20),
        null_count: 0,
        distinct_count: 11,
    };

    assert!(!zm.overlaps_range(&ColumnValue::Int64(30), &ColumnValue::Int64(40)));
    assert!(!zm.overlaps_range(&ColumnValue::Int64(0), &ColumnValue::Int64(5)));
}
