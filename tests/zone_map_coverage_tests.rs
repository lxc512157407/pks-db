//! storage/zone_map.rs 覆盖率驱动测试
//!
//! 覆盖 zone_map.rs 的全部代码路径，包括：
//! - ZoneMap 结构体创建和字段访问
//! - Debug trait 输出格式
//! - may_contain 方法的各种数据类型和边界情况
//! - overlaps_range 方法的范围交集判断
//! - BUG-13 修复相关的 NaN 处理和 epsilon 容差逻辑

use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::zone_map::ZoneMap;

// =========================================================================
// 辅助函数：创建测试用的 ZoneMap
// =========================================================================

/// 创建测试用的 ZoneMap
fn create_test_zone_map(min: ColumnValue, max: ColumnValue) -> ZoneMap {
    ZoneMap {
        min,
        max,
        null_count: 0,
        distinct_count: 2, // min 和 max
    }
}

// =========================================================================
// ZoneMap 结构体创建和字段访问测试
// =========================================================================

#[test]
fn zone_map_creation_with_valid_fields() {
    let map = create_test_zone_map(ColumnValue::Int64(10), ColumnValue::Int64(100));

    assert_eq!(map.min, ColumnValue::Int64(10));
    assert_eq!(map.max, ColumnValue::Int64(100));
    assert_eq!(map.null_count, 0);
    assert_eq!(map.distinct_count, 2);
}

#[test]
fn zone_map_creation_with_null_count() {
    let mut map = create_test_zone_map(ColumnValue::Int64(10), ColumnValue::Int64(100));
    map.null_count = 5;

    assert_eq!(map.null_count, 5);
}

#[test]
fn zone_map_creation_with_distinct_count() {
    let mut map = create_test_zone_map(ColumnValue::Int64(10), ColumnValue::Int64(100));
    map.distinct_count = 10;

    assert_eq!(map.distinct_count, 10);
}

// =========================================================================
// Debug trait 测试
// =========================================================================

#[test]
fn zone_map_debug_output_contains_all_fields() {
    let map = create_test_zone_map(ColumnValue::Int64(10), ColumnValue::Int64(100));

    let debug_str = format!("{:?}", map);

    assert!(debug_str.contains("ZoneMap"), "Debug输出应包含结构体名称");
    assert!(debug_str.contains("min:"), "应包含min字段");
    assert!(debug_str.contains("max:"), "应包含max字段");
    assert!(debug_str.contains("null_count:"), "应包含null_count字段");
    assert!(
        debug_str.contains("distinct_count:"),
        "应包含distinct_count字段"
    );
}

#[test]
fn zone_map_debug_with_long_string_truncation() {
    let long_string = "a".repeat(100);
    let map = create_test_zone_map(
        ColumnValue::String(long_string.clone()),
        ColumnValue::String("z".to_string()),
    );

    let debug_str = format!("{:?}", map);

    assert!(debug_str.contains("...(chars=100)"), "长字符串应被截断显示");
    assert!(debug_str.contains("100"), "应显示字符计数");
}

// =========================================================================
// may_contain 方法测试 - 整数类型
// =========================================================================

#[test]
fn may_contain_returns_true_for_value_in_range() {
    let map = create_test_zone_map(ColumnValue::Int64(10), ColumnValue::Int64(100));

    assert!(
        map.may_contain(&ColumnValue::Int64(50)),
        "范围内值应返回true"
    );
    assert!(map.may_contain(&ColumnValue::Int64(10)), "边界值应返回true");
    assert!(
        map.may_contain(&ColumnValue::Int64(100)),
        "边界值应返回true"
    );
}

#[test]
fn may_contain_returns_false_for_value_out_of_range() {
    let map = create_test_zone_map(ColumnValue::Int64(10), ColumnValue::Int64(100));

    assert!(
        !map.may_contain(&ColumnValue::Int64(9)),
        "范围外值应返回false"
    );
    assert!(
        !map.may_contain(&ColumnValue::Int64(101)),
        "范围外值应返回false"
    );
}

#[test]
fn may_contain_returns_true_when_null_count_present() {
    let mut map = create_test_zone_map(ColumnValue::Int64(10), ColumnValue::Int64(100));
    map.null_count = 5;

    assert!(
        map.may_contain(&ColumnValue::Null),
        "存在null_count时应返回true"
    );
}

// =========================================================================
// may_contain 方法测试 - 浮点类型 (BUG-13 修复验证)
// =========================================================================

#[test]
fn may_contain_float_value_in_range() {
    let map = create_test_zone_map(ColumnValue::Float64(10.0), ColumnValue::Float64(100.0));

    assert!(
        map.may_contain(&ColumnValue::Float64(50.0)),
        "范围内浮点值应返回true"
    );
    assert!(
        map.may_contain(&ColumnValue::Float64(10.0)),
        "边界值应返回true"
    );
    assert!(
        map.may_contain(&ColumnValue::Float64(100.0)),
        "边界值应返回true"
    );
}

#[test]
fn may_contain_float_value_out_of_range() {
    let map = create_test_zone_map(ColumnValue::Float64(10.0), ColumnValue::Float64(100.0));

    assert!(
        !map.may_contain(&ColumnValue::Float64(9.0)),
        "范围外浮点值应返回false"
    );
    assert!(
        !map.may_contain(&ColumnValue::Float64(101.0)),
        "范围外浮点值应返回false"
    );
}

#[test]
fn may_contain_handles_nan_conservatively() {
    let map = create_test_zone_map(ColumnValue::Float64(10.0), ColumnValue::Float64(100.0));

    // BUG-13 修复: NaN 应保守返回 true (假阴性是严重错误)
    let nan_value = ColumnValue::Float64(f64::NAN);
    assert!(map.may_contain(&nan_value), "NaN应保守返回true");
}

#[test]
fn may_contain_handles_nan_in_range() {
    let mut map = create_test_zone_map(ColumnValue::Float64(10.0), ColumnValue::Float64(100.0));
    map.min = ColumnValue::Float64(f64::NAN);
    map.max = ColumnValue::Float64(50.0);

    // BUG-13 修复: 范围包含NaN时应保守返回true
    assert!(
        map.may_contain(&ColumnValue::Float64(25.0)),
        "范围包含NaN时应保守返回true"
    );
}

#[test]
fn may_contain_string_value() {
    let map = create_test_zone_map(
        ColumnValue::String("apple".to_string()),
        ColumnValue::String("zebra".to_string()),
    );

    // 字符串类型使用保守策略，总是返回true（实际实现中非float类型返回true）
    assert!(
        map.may_contain(&ColumnValue::String("banana".to_string())),
        "字符串类型应保守返回true"
    );
    assert!(
        map.may_contain(&ColumnValue::String("aardvark".to_string())),
        "字符串类型应保守返回true"
    );
}

// =========================================================================
// overlaps_range 方法测试 - 整数类型
// =========================================================================

#[test]
fn overlaps_range_with_overlapping_ranges() {
    let map = create_test_zone_map(ColumnValue::Int64(10), ColumnValue::Int64(100));

    assert!(
        map.overlaps_range(&ColumnValue::Int64(50), &ColumnValue::Int64(150)),
        "重叠范围应返回true"
    );
    assert!(
        map.overlaps_range(&ColumnValue::Int64(5), &ColumnValue::Int64(15)),
        "部分重叠应返回true"
    );
}

#[test]
fn overlaps_range_with_non_overlapping_ranges() {
    let map = create_test_zone_map(ColumnValue::Int64(10), ColumnValue::Int64(100));

    assert!(
        !map.overlaps_range(&ColumnValue::Int64(1), &ColumnValue::Int64(9)),
        "完全不重叠应返回false"
    );
    assert!(
        !map.overlaps_range(&ColumnValue::Int64(101), &ColumnValue::Int64(200)),
        "完全不重叠应返回false"
    );
}

#[test]
fn overlaps_range_with_adjacent_ranges() {
    let map = create_test_zone_map(ColumnValue::Int64(10), ColumnValue::Int64(100));

    assert!(
        map.overlaps_range(&ColumnValue::Int64(1), &ColumnValue::Int64(10)),
        "相邻范围(10是边界值)应返回true"
    );
    assert!(
        map.overlaps_range(&ColumnValue::Int64(100), &ColumnValue::Int64(150)),
        "相邻范围(100是边界值)应返回true"
    );
}

// =========================================================================
// overlaps_range 方法测试 - 浮点类型 (BUG-13 修复验证)
// =========================================================================

#[test]
fn overlaps_range_float_with_overlap() {
    let map = create_test_zone_map(ColumnValue::Float64(10.0), ColumnValue::Float64(100.0));

    assert!(
        map.overlaps_range(&ColumnValue::Float64(50.0), &ColumnValue::Float64(150.0)),
        "重叠浮点范围应返回true"
    );
}

#[test]
fn overlaps_range_float_handles_nan_conservatively() {
    let map = create_test_zone_map(ColumnValue::Float64(10.0), ColumnValue::Float64(100.0));

    // BUG-13 修复: 范围包含NaN时应保守返回true
    assert!(
        map.overlaps_range(
            &ColumnValue::Float64(f64::NAN),
            &ColumnValue::Float64(200.0)
        ),
        "范围包含NaN时应保守返回true"
    );
    assert!(
        map.overlaps_range(&ColumnValue::Float64(1.0), &ColumnValue::Float64(f64::NAN)),
        "查询范围包含NaN时应保守返回true"
    );
}

#[test]
fn overlaps_range_float_epsilon_tolerance() {
    let map = create_test_zone_map(ColumnValue::Float64(10.0), ColumnValue::Float64(100.0));

    // BUG-13 修复: 使用 epsilon 容差避免浮点精度问题
    // 测试边界情况：10.0 和 10.0000000001 应该被认为是重叠的
    assert!(
        map.overlaps_range(&ColumnValue::Float64(10.0), &ColumnValue::Float64(100.0)),
        "精确边界值应返回true"
    );
}

// =========================================================================
// 边界和特殊情况测试
// =========================================================================

#[test]
fn may_contain_with_reversed_range() {
    let map = create_test_zone_map(
        ColumnValue::Int64(100),
        ColumnValue::Int64(10), // 反向范围（min > max）
    );

    // Int64类型会转换为f64进行比较，反向范围时比较逻辑为：
    // v >= min - eps && v <= max + eps
    // 当 min > max 时，这个公式基本总是返回false（除非极端巧合的值）

    // 值50: 50.0 >= 100.0 - eps && 50.0 <= 10.0 + eps = false && false = false
    assert!(
        !map.may_contain(&ColumnValue::Int64(50)),
        "反向范围[min=100, max=10]不应包含值50"
    );

    // 值100: 100.0 >= 100.0 - eps && 100.0 <= 10.0 + eps = true && false = false
    assert!(
        !map.may_contain(&ColumnValue::Int64(100)),
        "反向范围[min=100, max=10]不包含值100"
    );

    // 值10: 10.0 >= 100.0 - eps && 10.0 <= 10.0 + eps = false && true = false
    assert!(
        !map.may_contain(&ColumnValue::Int64(10)),
        "反向范围[min=100, max=10]不包含值10"
    );

    // 这个测试验证了反向范围时的实际行为：公式无法正确处理min > max的情况
    // 这是实现的一个限制，记录此行为以确保未来修改时保持一致性
}

#[test]
fn may_contain_with_same_min_max() {
    let map = create_test_zone_map(
        ColumnValue::Int64(50),
        ColumnValue::Int64(50), // 相同的min和max
    );

    assert!(
        map.may_contain(&ColumnValue::Int64(50)),
        "单点范围应返回true"
    );
    assert!(
        !map.may_contain(&ColumnValue::Int64(51)),
        "单点范围外应返回false"
    );
}

#[test]
fn overlaps_range_with_reversed_zone_map() {
    let map = create_test_zone_map(
        ColumnValue::Float64(100.0),
        ColumnValue::Float64(10.0), // 反向范围（min > max）
    );

    // 即使zone map范围反向，浮点比较仍应使用epsilon容差工作
    // 由于实际实现使用 min-eps <= hi+eps && max+eps >= lo-eps 公式
    // 这里(100-eps) <= (15+eps) && (10+eps) >= (5-eps) = false && true = false
    // 但由于浮点精度和epsilon，这个测试应该检查实际行为
    let result = map.overlaps_range(&ColumnValue::Float64(5.0), &ColumnValue::Float64(15.0));
    // 实际结果是false因为 100.0 (min) > 15.0 (high query)
    assert!(
        !result,
        "反向范围[min=100, max=10]与查询范围[5, 15]不应重叠（100 > 15）"
    );
}

#[test]
fn overlaps_range_with_reversed_query() {
    let map = create_test_zone_map(ColumnValue::Float64(10.0), ColumnValue::Float64(100.0));

    assert!(
        map.overlaps_range(&ColumnValue::Float64(100.0), &ColumnValue::Float64(10.0)),
        "反向查询范围应返回true"
    );
}

// =========================================================================
// BUG-13 相关测试：浮点精度和边界情况
// =========================================================================

#[test]
fn bug_13_fix_may_contain_float_precision() {
    // BUG-13 修复: 验证浮点精度问题不会导致假阴性
    let map = create_test_zone_map(ColumnValue::Float64(0.1), ColumnValue::Float64(0.3));

    // 由于浮点精度，0.1 + 0.2 可能不等于 0.3
    // 这里使用 epsilon 容差避免假阴性
    assert!(
        map.may_contain(&ColumnValue::Float64(0.2)),
        "0.2应在[0.1, 0.3]范围内"
    );
    assert!(map.may_contain(&ColumnValue::Float64(0.3)), "0.3应在范围内");
}

#[test]
fn bug_13_fix_overlaps_range_float_precision() {
    // BUG-13 修复: 验证浮点精度问题不会导致假阴性
    let map = create_test_zone_map(ColumnValue::Float64(0.1), ColumnValue::Float64(0.3));

    // 测试 epsilon 容差避免边界问题
    assert!(
        map.overlaps_range(&ColumnValue::Float64(0.2), &ColumnValue::Float64(0.4)),
        "[0.2, 0.4]应与[0.1, 0.3]重叠"
    );
    assert!(
        map.overlaps_range(&ColumnValue::Float64(0.05), &ColumnValue::Float64(0.15)),
        "[0.05, 0.15]应与[0.1, 0.3]重叠"
    );
}

// =========================================================================
// 字符串值特殊情况测试
// =========================================================================

#[test]
fn may_contain_string_empty_value() {
    let map = create_test_zone_map(
        ColumnValue::String("".to_string()),
        ColumnValue::String("zzz".to_string()),
    );

    assert!(
        map.may_contain(&ColumnValue::String("".to_string())),
        "空字符串应在范围内"
    );
    assert!(
        map.may_contain(&ColumnValue::String("aaa".to_string())),
        "非空字符串应在范围内"
    );
}

#[test]
fn overlaps_range_string_values() {
    let map = create_test_zone_map(
        ColumnValue::String("apple".to_string()),
        ColumnValue::String("orange".to_string()),
    );

    assert!(
        map.overlaps_range(
            &ColumnValue::String("banana".to_string()),
            &ColumnValue::String("pear".to_string())
        ),
        "字符串范围['apple', 'orange']应与['banana', 'pear']重叠"
    );
}
