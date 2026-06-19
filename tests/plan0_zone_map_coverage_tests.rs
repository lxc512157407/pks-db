//! Plan 0 / Plan 3 补测试 — zone_map.rs 覆盖率修复
//!
//! 目标：将 src/storage/zone_map.rs 从 0% 覆盖率提升到 100%（核心模块 ≥99% 门禁）。
//!
//! 覆盖矩阵（zone_map.rs 两个方法的所有分支）：
//!
//! may_contain:
//!   A1: null_count>0 + value=Null → true
//!   A2: 数值在 [min,max] 内 → true
//!   A3: 数值 < min → false
//!   A4: 数值 > max → false
//!   A5: value == min（边界）→ true
//!   A6: value == max（边界）→ true
//!   A7: 非数值类型（String）→ true（保守）
//!   A8: max 非数值但 min 是数值（混型）→ true（保守）
//!
//! overlaps_range:
//!   B1: 范围有交集 → true
//!   B2: 范围无交集（zone 在 range 上方）→ false
//!   B3: 范围无交集（zone 在 range 下方）→ false
//!   B4: 相邻边界 → true
//!   B5: 非数值 low/high → true（保守）
//!   B6: low/high 数值但 zone min/max 非数值 → true（保守）

use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::ZoneMap;

/// 构造数值型 ZoneMap 的辅助函数
fn numeric_zone(min: i64, max: i64) -> ZoneMap {
    ZoneMap {
        min: ColumnValue::Int64(min),
        max: ColumnValue::Int64(max),
        null_count: 0,
        distinct_count: (max - min + 1) as usize,
    }
}

// ============ 字段访问 ============

#[test]
fn zone_map_fields_accessible() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(20),
        null_count: 3,
        distinct_count: 11,
    };
    assert!(matches!(zm.min, ColumnValue::Int64(10)));
    assert!(matches!(zm.max, ColumnValue::Int64(20)));
    assert_eq!(zm.null_count, 3);
    assert_eq!(zm.distinct_count, 11);
}

// ============ may_contain 分支覆盖 ============

/// A1: null_count>0 且 value=Null → true
#[test]
fn may_contain_null_value_when_null_count_positive() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(0),
        max: ColumnValue::Int64(0),
        null_count: 5,
        distinct_count: 1,
    };
    assert!(zm.may_contain(&ColumnValue::Null));
}

/// A2: 数值在 [min, max] 内 → true
#[test]
fn may_contain_value_within_range() {
    let zm = numeric_zone(10, 20);
    assert!(zm.may_contain(&ColumnValue::Int64(15)));
}

/// A3: 数值 < min → false
#[test]
fn may_contain_value_below_range() {
    let zm = numeric_zone(10, 20);
    assert!(!zm.may_contain(&ColumnValue::Int64(5)));
}

/// A4: 数值 > max → false
#[test]
fn may_contain_value_above_range() {
    let zm = numeric_zone(10, 20);
    assert!(!zm.may_contain(&ColumnValue::Int64(25)));
}

/// A5: value == min（下边界）→ true
#[test]
fn may_contain_value_at_min_boundary() {
    let zm = numeric_zone(10, 20);
    assert!(zm.may_contain(&ColumnValue::Int64(10)));
}

/// A6: value == max（上边界）→ true
#[test]
fn may_contain_value_at_max_boundary() {
    let zm = numeric_zone(10, 20);
    assert!(zm.may_contain(&ColumnValue::Int64(20)));
}

/// A7: 非数值类型（String）→ true（保守估计）
#[test]
fn may_contain_non_numeric_value_returns_true() {
    let zm = numeric_zone(10, 20);
    assert!(zm.may_contain(&ColumnValue::String("hello".into())));
}

/// A8: max 非数值但 min 是数值（混型 ZoneMap）→ true（保守）
/// 覆盖 `if let Some(max) = self.max.as_f64()` 为 None 的分支
#[test]
fn may_contain_mixed_type_max_returns_true() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::String("foo".into()), // max 非 f64
        null_count: 0,
        distinct_count: 1,
    };
    assert!(zm.may_contain(&ColumnValue::Int64(15)));
}

/// 补充：null_count=0 且 value=Null → 不走 null 分支，Null.as_f64()=None → 保守 true
#[test]
fn may_contain_null_value_when_null_count_zero() {
    let zm = numeric_zone(10, 20);
    assert!(zm.may_contain(&ColumnValue::Null));
}

/// 补充：Float64 类型值（覆盖 as_f64 的 Float64 分支）
#[test]
fn may_contain_float64_value() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(1.5),
        max: ColumnValue::Float64(3.5),
        null_count: 0,
        distinct_count: 3,
    };
    assert!(zm.may_contain(&ColumnValue::Float64(2.0)));
    assert!(!zm.may_contain(&ColumnValue::Float64(4.0)));
}

// ============ overlaps_range 分支覆盖 ============

/// B1: 范围有交集 → true
#[test]
fn overlaps_range_intersecting() {
    let zm = numeric_zone(10, 20);
    assert!(zm.overlaps_range(&ColumnValue::Int64(15), &ColumnValue::Int64(25)));
}

/// B1b: 完全包含 → true
#[test]
fn overlaps_range_fully_contained() {
    let zm = numeric_zone(10, 20);
    assert!(zm.overlaps_range(&ColumnValue::Int64(5), &ColumnValue::Int64(25)));
}

/// B2: 范围无交集（zone 在 range 上方）→ false
#[test]
fn overlaps_range_zone_above_query() {
    let zm = numeric_zone(30, 40);
    assert!(!zm.overlaps_range(&ColumnValue::Int64(10), &ColumnValue::Int64(20)));
}

/// B3: 范围无交集（zone 在 range 下方）→ false
#[test]
fn overlaps_range_zone_below_query() {
    let zm = numeric_zone(1, 5);
    assert!(!zm.overlaps_range(&ColumnValue::Int64(10), &ColumnValue::Int64(20)));
}

/// B4: 相邻边界（zone.max == query.low）→ true
#[test]
fn overlaps_range_touching_boundary() {
    let zm = numeric_zone(10, 20);
    assert!(zm.overlaps_range(&ColumnValue::Int64(20), &ColumnValue::Int64(30)));
}

/// B5: 非数值 low/high → true（保守）
#[test]
fn overlaps_range_non_numeric_returns_true() {
    let zm = numeric_zone(10, 20);
    assert!(zm.overlaps_range(
        &ColumnValue::String("a".into()),
        &ColumnValue::String("z".into())
    ));
}

/// B6: low/high 数值但 zone min/max 非数值 → true（保守）
/// 覆盖 `if let (Some(min), Some(max))` 为 None 的分支
#[test]
fn overlaps_range_zone_non_numeric_returns_true() {
    let zm = ZoneMap {
        min: ColumnValue::String("a".into()),
        max: ColumnValue::String("z".into()),
        null_count: 0,
        distinct_count: 26,
    };
    assert!(zm.overlaps_range(&ColumnValue::Int64(10), &ColumnValue::Int64(20)));
}

/// B7: 仅 low 是数值，high 非 f64 → 走保守 true（let 元组匹配失败）
#[test]
fn overlaps_range_partial_numeric_returns_true() {
    let zm = numeric_zone(10, 20);
    assert!(zm.overlaps_range(
        &ColumnValue::Int64(10),
        &ColumnValue::String("z".into())
    ));
}

// ============ 序列化（serde derive） ============

/// 序列化/反序列化往返：验证 ZoneMap 可 serde
#[test]
fn zone_map_serde_roundtrip() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(-1.5),
        max: ColumnValue::Float64(99.5),
        null_count: 7,
        distinct_count: 42,
    };
    let json = serde_json::to_string(&zm).expect("序列化应成功");
    let decoded: ZoneMap = serde_json::from_str(&json).expect("反序列化应成功");
    assert_eq!(decoded.null_count, 7);
    assert_eq!(decoded.distinct_count, 42);
    assert!(matches!(decoded.min, ColumnValue::Float64(v) if (v - (-1.5)).abs() < f64::EPSILON));
    assert!(matches!(decoded.max, ColumnValue::Float64(v) if (v - 99.5).abs() < f64::EPSILON));
}

/// 序列化含 Null 值的 ZoneMap
#[test]
fn zone_map_serde_with_null_extremes() {
    let zm = ZoneMap {
        min: ColumnValue::Null,
        max: ColumnValue::Null,
        null_count: 100,
        distinct_count: 0,
    };
    let json = serde_json::to_string(&zm).expect("序列化 Null 应成功");
    let decoded: ZoneMap = serde_json::from_str(&json).expect("反序列化应成功");
    assert_eq!(decoded.null_count, 100);
}
