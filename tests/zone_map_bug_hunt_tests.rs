//! zone_map bug 猎杀测试

use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::zone_map::ZoneMap;

/// BUG: 浮点边界值比较
#[test]
fn bug_float_boundary_comparison() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(0.1 + 0.2),  // 0.30000000000000004
        max: ColumnValue::Float64(0.3),          // 0.3
        null_count: 0,
        distinct_count: 2,
    };

    // 0.3 应该在范围内
    assert!(zm.may_contain(&ColumnValue::Float64(0.3)));
}

/// BUG: 整数边界溢出
#[test]
fn bug_int_boundary_overflow() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(i64::MIN),
        max: ColumnValue::Int64(i64::MAX),
        null_count: 0,
        distinct_count: 2,
    };

    // i64::MAX 应该在范围内
    assert!(zm.may_contain(&ColumnValue::Int64(i64::MAX)));
    assert!(zm.may_contain(&ColumnValue::Int64(i64::MIN)));
}

/// BUG: overlaps_range 边界相等
#[test]
fn bug_overlaps_range_equal_boundaries() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(10),
        null_count: 0,
        distinct_count: 1,
    };

    // 边界相等时应该重叠
    assert!(zm.overlaps_range(&ColumnValue::Int64(10), &ColumnValue::Int64(10)));
    assert!(zm.overlaps_range(&ColumnValue::Int64(5), &ColumnValue::Int64(15)));
    assert!(!zm.overlaps_range(&ColumnValue::Int64(11), &ColumnValue::Int64(20)));
}

/// BUG: may_contain 与 overlaps_range 一致性
#[test]
fn bug_consistency_may_contain_overlaps() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 91,
    };

    // 如果 may_contain(v) = true，则 overlaps_range(v, v) 应该 = true
    let value = ColumnValue::Int64(50);
    if zm.may_contain(&value) {
        assert!(zm.overlaps_range(&value, &value));
    }
}
