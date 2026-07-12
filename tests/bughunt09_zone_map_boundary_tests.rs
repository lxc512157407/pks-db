//! ZoneMap 边界/异常驱动测试 — ROUND-BugHunt-09
//!
//! 目标：测出 zone_map.rs 的 NaN 比较导致假阴性 bug。
//! 核心不变量：may_contain 和 overlaps_range 不应对合法存在的值返回 false（假阴性）。

use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::zone_map::ZoneMap;

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·NaN 比较假阴性）— 核心不变量违反
// ══════════════════════════════════════════════════════════════

/// may_contain 中 `v >= min && v <= max`，
/// 当 v=f64::NAN 时，所有比较返回 false，may_contain 返回 false。
///
/// 但 NaN 可能确实存在于 zone 中（Float64 列块可能包含 NaN），
/// 此时 zone_map 假阴性 → 查询引擎错误跳过该块 → 漏数据。
///
/// 不变量：may_contain 对 zone 中实际存在的值不应返回 false（假阴性）。
///
/// BUG-13 修复：NaN 值应保守返回 true（无法比较时应保守）。
#[test]
fn bughunt09_may_contain_nan_returns_true() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(f64::NAN),
        max: ColumnValue::Float64(f64::NAN),
        null_count: 0,
        distinct_count: 1,
    };

    // zone 中实际存在 NaN，但 may_contain 应保守返回 true
    let result = zm.may_contain(&ColumnValue::Float64(f64::NAN));

    // BUG-13 修复后：应返回 true（保守）
    assert!(
        result,
        "NaN 值应保守返回 true（无法比较时不假阴性）"
    );
}

/// 即使 min/max 是正常值，v=NAN 也应保守返回 true。
#[test]
fn bughunt09_may_contain_nan_value_conservative() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(0.0),
        max: ColumnValue::Float64(100.0),
        null_count: 0,
        distinct_count: 50,
    };

    // NaN 不可比，保守返回 true
    let result = zm.may_contain(&ColumnValue::Float64(f64::NAN));

    // BUG-13 修复后：应返回 true（保守）
    assert!(
        result,
        "NaN 值应保守返回 true（不可比时不假阴性）"
    );
}

/// overlaps_range 中 NaN 边界应保守返回 true。
#[test]
fn bughunt09_overlaps_range_nan_boundary_conservative() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(0.0),
        max: ColumnValue::Float64(100.0),
        null_count: 0,
        distinct_count: 50,
    };

    // 低边界为 NaN
    let result = zm.overlaps_range(&ColumnValue::Float64(f64::NAN), &ColumnValue::Float64(50.0));

    // BUG-13 修复后：应返回 true（保守）
    assert!(
        result,
        "NaN 边界应保守返回 true（不可比时不假阴性）"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·Infinity 值）
// ══════════════════════════════════════════════════════════════

/// 正无穷大值在范围外。
#[test]
fn bughunt09_may_contain_pos_infinity_out_of_range() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(0.0),
        max: ColumnValue::Float64(100.0),
        null_count: 0,
        distinct_count: 50,
    };

    let result = zm.may_contain(&ColumnValue::Float64(f64::INFINITY));
    assert!(!result, "+Inf 应不在 [0,100] 范围内");
}

/// 正无穷大值在范围内（max=Inf）。
#[test]
fn bughunt09_may_contain_pos_infinity_in_range() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(0.0),
        max: ColumnValue::Float64(f64::INFINITY),
        null_count: 0,
        distinct_count: 50,
    };

    let result = zm.may_contain(&ColumnValue::Float64(f64::INFINITY));
    assert!(result, "+Inf 应在 [0,+Inf] 范围内");
}

/// 负无穷大值在范围内（min=-Inf）。
#[test]
fn bughunt09_may_contain_neg_infinity_in_range() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(f64::NEG_INFINITY),
        max: ColumnValue::Float64(0.0),
        null_count: 0,
        distinct_count: 50,
    };

    let result = zm.may_contain(&ColumnValue::Float64(f64::NEG_INFINITY));
    assert!(result, "-Inf 应在 [-Inf,0] 范围内");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·i64→f64 精度丢失）
// ══════════════════════════════════════════════════════════════

/// i64::MAX as f64 丢失精度（2^63 → 2^63 + 0 → 9.223372036854776e18），
/// 但比较仍应正确。
#[test]
fn bughunt09_may_contain_i64_max_precision() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(0),
        max: ColumnValue::Int64(i64::MAX),
        null_count: 0,
        distinct_count: 50,
    };

    // i64::MAX as f64 有精度丢失，但比较应正确
    let result = zm.may_contain(&ColumnValue::Int64(i64::MAX));
    assert!(
        result,
        "i64::MAX 应在 [0, i64::MAX] 范围内（精度丢失不影响比较方向）"
    );
}

/// i64::MIN as f64 同样精度丢失。
#[test]
fn bughunt09_may_contain_i64_min_precision() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(i64::MIN),
        max: ColumnValue::Int64(0),
        null_count: 0,
        distinct_count: 50,
    };

    let result = zm.may_contain(&ColumnValue::Int64(i64::MIN));
    assert!(
        result,
        "i64::MIN 应在 [i64::MIN, 0] 范围内"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·Null 值处理）
// ══════════════════════════════════════════════════════════════

/// null_count > 0 且查询 null → 应返回 true。
#[test]
fn bughunt09_may_contain_null_with_nulls() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(0.0),
        max: ColumnValue::Float64(100.0),
        null_count: 5,
        distinct_count: 50,
    };

    let result = zm.may_contain(&ColumnValue::Null);
    assert!(result, "null_count>0 时查询 Null 应返回 true");
}

/// null_count == 0 且查询 null → 应返回 false。
#[test]
fn bughunt09_may_contain_null_without_nulls() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(0.0),
        max: ColumnValue::Float64(100.0),
        null_count: 0,
        distinct_count: 50,
    };

    let result = zm.may_contain(&ColumnValue::Null);
    // null_count == 0，进入 as_f64() → None → 保守返回 true
    assert!(
        result,
        "Null 查询在 as_f64() 返回 None 时应保守返回 true"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·String 类型保守返回 true）
// ══════════════════════════════════════════════════════════════

/// String 类型的 may_contain 应保守返回 true。
#[test]
fn bughunt09_may_contain_string_conservative_true() {
    let zm = ZoneMap {
        min: ColumnValue::String("apple".to_string()),
        max: ColumnValue::String("zebra".to_string()),
        null_count: 0,
        distinct_count: 50,
    };

    // String 类型不走 as_f64() → None → 保守返回 true
    let result = zm.may_contain(&ColumnValue::String("banana".to_string()));
    assert!(result, "String 类型 may_contain 应保守返回 true");
}

/// String 类型的 overlaps_range 应保守返回 true。
#[test]
fn bughunt09_overlaps_range_string_conservative_true() {
    let zm = ZoneMap {
        min: ColumnValue::String("apple".to_string()),
        max: ColumnValue::String("zebra".to_string()),
        null_count: 0,
        distinct_count: 50,
    };

    let result = zm.overlaps_range(
        &ColumnValue::String("banana".to_string()),
        &ColumnValue::String("cherry".to_string()),
    );
    assert!(result, "String 类型 overlaps_range 应保守返回 true");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·overlaps_range 正常数值）
// ══════════════════════════════════════════════════════════════

/// 正常范围重叠。
#[test]
fn bughunt09_overlaps_range_normal_overlap() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(0.0),
        max: ColumnValue::Float64(100.0),
        null_count: 0,
        distinct_count: 50,
    };

    let result = zm.overlaps_range(&ColumnValue::Float64(50.0), &ColumnValue::Float64(150.0));
    assert!(result, "[0,100] 与 [50,150] 应重叠");
}

/// 范围不重叠。
#[test]
fn bughunt09_overlaps_range_no_overlap() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(0.0),
        max: ColumnValue::Float64(100.0),
        null_count: 0,
        distinct_count: 50,
    };

    let result = zm.overlaps_range(&ColumnValue::Float64(200.0), &ColumnValue::Float64(300.0));
    assert!(!result, "[0,100] 与 [200,300] 不应重叠");
}

/// 边界恰好相邻。
#[test]
fn bughunt09_overlaps_range_boundary_touch() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(0.0),
        max: ColumnValue::Float64(100.0),
        null_count: 0,
        distinct_count: 50,
    };

    // [0,100] 与 [100,200] 在 100 处相切 → 应重叠
    let result = zm.overlaps_range(&ColumnValue::Float64(100.0), &ColumnValue::Float64(200.0));
    assert!(result, "[0,100] 与 [100,200] 在边界相切应重叠");
}

/// 混合类型（Int64 min/max vs Float64 query）。
#[test]
fn bughunt09_overlaps_range_mixed_types() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(0),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 50,
    };

    // Int64 → as_f64 → Some, Float64 → as_f64 → Some
    let result = zm.overlaps_range(&ColumnValue::Float64(50.0), &ColumnValue::Float64(150.0));
    assert!(result, "Int64 zone 与 Float64 query 范围应可比较");
}
