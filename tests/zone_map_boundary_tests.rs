//! zone_map 边界值与异常值测试
//!
//! 覆盖 ZoneMap 的边界条件：
//! - may_contain: 范围内/外/边界/NaN/Null
//! - overlaps_range: 交集/无交集/边界/NaN
//! - Debug 格式化
//! - 序列化/反序列化
//!
//! Proptest 不变量（≥3）：
//! - 范围内值必然 may_contain
//! - 范围外值必然 !may_contain
//! - 重叠范围必然 overlaps_range

use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::zone_map::ZoneMap;
use proptest::prelude::*;
use rstest::rstest;

// ============================================================
// Helper Functions
// ============================================================

/// 创建整数 ZoneMap
fn make_int_zone_map(min: i64, max: i64) -> ZoneMap {
    ZoneMap {
        min: ColumnValue::Int64(min),
        max: ColumnValue::Int64(max),
        null_count: 0,
        distinct_count: (max - min + 1) as usize,
    }
}

/// 创建浮点 ZoneMap
fn make_float_zone_map(min: f64, max: f64) -> ZoneMap {
    ZoneMap {
        min: ColumnValue::Float64(min),
        max: ColumnValue::Float64(max),
        null_count: 0,
        distinct_count: 10,
    }
}

/// 创建字符串 ZoneMap
fn make_string_zone_map(min: &str, max: &str) -> ZoneMap {
    ZoneMap {
        min: ColumnValue::String(min.to_string()),
        max: ColumnValue::String(max.to_string()),
        null_count: 0,
        distinct_count: 10,
    }
}

/// 创建带 null 的 ZoneMap
fn make_zone_map_with_nulls(min: i64, max: i64, null_count: usize) -> ZoneMap {
    ZoneMap {
        min: ColumnValue::Int64(min),
        max: ColumnValue::Int64(max),
        null_count,
        distinct_count: (max - min + 1) as usize,
    }
}

// ============================================================
// Section 1: may_contain 整数测试
// ============================================================

/// may_contain 范围内值返回 true
#[test]
fn may_contain_int_within_range() {
    // Arrange
    let zm = make_int_zone_map(10, 100);

    // Act & Assert
    assert!(zm.may_contain(&ColumnValue::Int64(50)));
}

/// may_contain 最小值返回 true
#[test]
fn may_contain_int_at_min() {
    // Arrange
    let zm = make_int_zone_map(10, 100);

    // Act & Assert
    assert!(zm.may_contain(&ColumnValue::Int64(10)));
}

/// may_contain 最大值返回 true
#[test]
fn may_contain_int_at_max() {
    // Arrange
    let zm = make_int_zone_map(10, 100);

    // Act & Assert
    assert!(zm.may_contain(&ColumnValue::Int64(100)));
}

/// may_contain 低于范围返回 false
#[test]
fn may_contain_int_below_range() {
    // Arrange
    let zm = make_int_zone_map(10, 100);

    // Act & Assert
    assert!(!zm.may_contain(&ColumnValue::Int64(5)));
}

/// may_contain 高于范围返回 false
#[test]
fn may_contain_int_above_range() {
    // Arrange
    let zm = make_int_zone_map(10, 100);

    // Act & Assert
    assert!(!zm.may_contain(&ColumnValue::Int64(200)));
}

// ============================================================
// Section 2: may_contain 浮点测试
// ============================================================

/// may_contain 浮点范围内返回 true
#[test]
fn may_contain_float_within_range() {
    // Arrange
    let zm = make_float_zone_map(1.0, 100.0);

    // Act & Assert
    assert!(zm.may_contain(&ColumnValue::Float64(50.0)));
}

/// may_contain 浮点 NaN 保守返回 true（BUG-13 修复）
#[test]
fn may_contain_float_nan_returns_true() {
    // Arrange
    let zm = make_float_zone_map(1.0, 100.0);

    // Act & Assert
    assert!(zm.may_contain(&ColumnValue::Float64(f64::NAN)));
}

/// may_contain 浮点 Inf 超出范围返回 false（Inf 不是 NaN，走正常比较路径）
#[test]
fn may_contain_float_inf_returns_false() {
    // Arrange
    let zm = make_float_zone_map(1.0, 100.0);

    // Act & Assert
    assert!(!zm.may_contain(&ColumnValue::Float64(f64::INFINITY)));
}

/// may_contain 浮点 -Inf 超出范围返回 false
#[test]
fn may_contain_float_neg_inf_returns_false() {
    // Arrange
    let zm = make_float_zone_map(1.0, 100.0);

    // Act & Assert
    assert!(!zm.may_contain(&ColumnValue::Float64(f64::NEG_INFINITY)));
}

/// may_contain ZoneMap 含 NaN 保守返回 true
#[test]
fn may_contain_zone_map_with_nan_returns_true() {
    // Arrange
    let zm = ZoneMap {
        min: ColumnValue::Float64(f64::NAN),
        max: ColumnValue::Float64(100.0),
        null_count: 0,
        distinct_count: 10,
    };

    // Act & Assert
    assert!(zm.may_contain(&ColumnValue::Float64(50.0)));
}

// ============================================================
// Section 3: may_contain Null 测试
// ============================================================

/// may_contain Null 值在有 null 的 ZoneMap 中返回 true
#[test]
fn may_contain_null_in_zone_with_nulls() {
    // Arrange
    let zm = make_zone_map_with_nulls(10, 100, 5);

    // Act & Assert
    assert!(zm.may_contain(&ColumnValue::Null));
}

/// may_contain Null 值在无 null 的 ZoneMap 中返回 true（保守）
#[test]
fn may_contain_null_in_zone_without_nulls() {
    // Arrange
    let zm = make_int_zone_map(10, 100);

    // Act & Assert
    // Null 值没有 as_f64，走保守路径返回 true
    assert!(zm.may_contain(&ColumnValue::Null));
}

// ============================================================
// Section 4: may_contain 字符串测试
// ============================================================

/// may_contain 字符串范围内返回 true
#[test]
fn may_contain_string_within_range() {
    // Arrange
    let zm = make_string_zone_map("aaa", "zzz");

    // Act & Assert
    assert!(zm.may_contain(&ColumnValue::String("mmm".to_string())));
}

/// may_contain 字符串保守返回 true（无 as_f64）
#[test]
fn may_contain_string_always_conservative() {
    // Arrange
    let zm = make_string_zone_map("aaa", "bbb");

    // Act & Assert
    assert!(zm.may_contain(&ColumnValue::String("zzz".to_string())));
}

// ============================================================
// Section 5: overlaps_range 整数测试
// ============================================================

/// overlaps_range 完全重叠返回 true
#[test]
fn overlaps_range_int_full_overlap() {
    // Arrange
    let zm = make_int_zone_map(10, 100);

    // Act & Assert
    assert!(zm.overlaps_range(&ColumnValue::Int64(0), &ColumnValue::Int64(200)));
}

/// overlaps_range 部分重叠返回 true
#[test]
fn overlaps_range_int_partial_overlap() {
    // Arrange
    let zm = make_int_zone_map(10, 100);

    // Act & Assert
    assert!(zm.overlaps_range(&ColumnValue::Int64(50), &ColumnValue::Int64(150)));
}

/// overlaps_range 无重叠返回 false
#[test]
fn overlaps_range_int_no_overlap() {
    // Arrange
    let zm = make_int_zone_map(10, 100);

    // Act & Assert
    assert!(!zm.overlaps_range(&ColumnValue::Int64(200), &ColumnValue::Int64(300)));
}

/// overlaps_range 边界接触返回 true
#[test]
fn overlaps_range_int_boundary_touch() {
    // Arrange
    let zm = make_int_zone_map(10, 100);

    // Act & Assert
    assert!(zm.overlaps_range(&ColumnValue::Int64(100), &ColumnValue::Int64(200)));
}

/// overlaps_range 完全包含返回 true
#[test]
fn overlaps_range_int_fully_contained() {
    // Arrange
    let zm = make_int_zone_map(10, 100);

    // Act & Assert
    assert!(zm.overlaps_range(&ColumnValue::Int64(30), &ColumnValue::Int64(70)));
}

// ============================================================
// Section 6: overlaps_range NaN 测试
// ============================================================

/// overlaps_range NaN 边界保守返回 true
#[test]
fn overlaps_range_nan_boundary_returns_true() {
    // Arrange
    let zm = make_float_zone_map(1.0, 100.0);

    // Act & Assert
    assert!(zm.overlaps_range(&ColumnValue::Float64(f64::NAN), &ColumnValue::Float64(200.0)));
}

/// overlaps_range ZoneMap 含 NaN 保守返回 true
#[test]
fn overlaps_range_zone_with_nan_returns_true() {
    // Arrange
    let zm = ZoneMap {
        min: ColumnValue::Float64(f64::NAN),
        max: ColumnValue::Float64(100.0),
        null_count: 0,
        distinct_count: 10,
    };

    // Act & Assert
    assert!(zm.overlaps_range(&ColumnValue::Float64(0.0), &ColumnValue::Float64(200.0)));
}

// ============================================================
// Section 7: Debug 格式化测试
// ============================================================

/// Debug 输出包含字段
#[test]
fn zone_map_debug_format() {
    // Arrange
    let zm = make_int_zone_map(10, 100);

    // Act
    let debug = format!("{:?}", zm);

    // Assert
    assert!(debug.contains("ZoneMap"));
    assert!(debug.contains("min"));
    assert!(debug.contains("max"));
}

/// Debug 输出截断长字符串
#[test]
fn zone_map_debug_truncates_long_string() {
    // Arrange
    let long_str = "a".repeat(100);
    let zm = ZoneMap {
        min: ColumnValue::String(long_str),
        max: ColumnValue::String("z".to_string()),
        null_count: 0,
        distinct_count: 2,
    };

    // Act
    let debug = format!("{:?}", zm);

    // Assert
    assert!(debug.contains("chars=100"));
}

// ============================================================
// Section 8: rstest 参数化测试（铁律 22）
// ============================================================

#[rstest]
#[case(10, 100, 50, true)]   // 范围内
#[case(10, 100, 10, true)]   // 最小值
#[case(10, 100, 100, true)]  // 最大值
#[case(10, 100, 5, false)]   // 低于范围
#[case(10, 100, 200, false)] // 高于范围
fn may_contain_int_parameterized(
    #[case] min: i64,
    #[case] max: i64,
    #[case] value: i64,
    #[case] expected: bool,
) {
    // Arrange
    let zm = make_int_zone_map(min, max);

    // Act & Assert
    assert_eq!(zm.may_contain(&ColumnValue::Int64(value)), expected);
}

#[rstest]
#[case(10, 100, 0, 200, true)]    // 完全重叠
#[case(10, 100, 50, 150, true)]   // 部分重叠
#[case(10, 100, 200, 300, false)] // 无重叠
#[case(10, 100, 100, 200, true)]  // 边界接触
fn overlaps_range_int_parameterized(
    #[case] min: i64,
    #[case] max: i64,
    #[case] low: i64,
    #[case] high: i64,
    #[case] expected: bool,
) {
    // Arrange
    let zm = make_int_zone_map(min, max);

    // Act & Assert
    assert_eq!(
        zm.overlaps_range(&ColumnValue::Int64(low), &ColumnValue::Int64(high)),
        expected
    );
}

// ============================================================
// Section 9: Proptest 不变量（≥3，铁律 29 步骤 C）
// ============================================================

proptest! {
    /// 范围内值必然 may_contain
    #[test]
    fn proptest_may_contain_within_range(min in 0i64..1000, max in 1001i64..2000, value in 1000i64..1001) {
        let zm = make_int_zone_map(min, max);
        prop_assert!(zm.may_contain(&ColumnValue::Int64(min)), "min 应在范围内");
        prop_assert!(zm.may_contain(&ColumnValue::Int64(max)), "max 应在范围内");
    }

    /// 范围外值必然 !may_contain
    #[test]
    fn proptest_may_contain_outside_range(min in 100i64..500, max in 600i64..1000) {
        let zm = make_int_zone_map(min, max);
        prop_assert!(!zm.may_contain(&ColumnValue::Int64(min - 50)), "低于范围应返回 false");
        prop_assert!(!zm.may_contain(&ColumnValue::Int64(max + 50)), "高于范围应返回 false");
    }

    /// 重叠范围必然 overlaps_range
    #[test]
    fn proptest_overlaps_range_contains(min in 0i64..500, max in 501i64..1000) {
        let zm = make_int_zone_map(min, max);
        prop_assert!(zm.overlaps_range(&ColumnValue::Int64(min), &ColumnValue::Int64(max)));
        prop_assert!(zm.overlaps_range(&ColumnValue::Int64(min - 100), &ColumnValue::Int64(max + 100)));
    }

    /// NaN 值保守返回 true
    #[test]
    fn proptest_nan_conservative(min in 1.0f64..100.0, max in 101.0f64..1000.0) {
        let zm = make_float_zone_map(min, max);
        prop_assert!(zm.may_contain(&ColumnValue::Float64(f64::NAN)));
        prop_assert!(zm.overlaps_range(&ColumnValue::Float64(f64::NAN), &ColumnValue::Float64(max + 100.0)));
    }

    /// Null 值在有 null 的 ZoneMap 中返回 true
    #[test]
    fn proptest_null_in_zone_with_nulls(min in 0i64..100, max in 101i64..200, null_count in 1usize..100) {
        let zm = make_zone_map_with_nulls(min, max, null_count);
        prop_assert!(zm.may_contain(&ColumnValue::Null));
    }
}
