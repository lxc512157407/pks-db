//! storage/zone_map.rs 覆盖率驱动测试
//!
//! 对标源文件：src/storage/zone_map.rs（67 行）。
//! ZoneMap 提供列级 min/max 统计，用于 PAX 列存扫描剪枝。
//!
//! 覆盖分支：
//! - **may_contain**：null 路径(null_count>0+Null) / 数值命中 / 数值未命中 / 非数值保守 true
//! - **overlaps_range**：有交集 / 无交集 / 边界接触 / 非数值保守 true
//! - **debug_column_value**：长字符串截断(>64 chars) / 短 String / 非 String
//! - **Debug trait** / Clone / Serialize / Deserialize

use crate::storage::columnar_store::ColumnValue;
use crate::storage::zone_map::ZoneMap;
use proptest::prelude::*;

// ====================================================================
// 辅助
// ====================================================================

fn zm(min: ColumnValue, max: ColumnValue) -> ZoneMap {
    ZoneMap {
        min,
        max,
        null_count: 0,
        distinct_count: 0,
    }
}

// ====================================================================
// may_contain：null 路径
// ====================================================================

/// null_count > 0 且 value 为 Null → true。
#[test]
fn may_contain_null_with_nulls() {
    let map = ZoneMap {
        min: ColumnValue::I64(0),
        max: ColumnValue::I64(10),
        null_count: 3,
        distinct_count: 5,
    };
    assert!(
        map.may_contain(&ColumnValue::Null),
        "null_count>0 + Null → true"
    );
}

/// null_count = 0 且 value 为 Null → 不走 null 路径，保守 true。
#[test]
fn may_contain_null_without_nulls() {
    let map = zm(ColumnValue::I64(0), ColumnValue::I64(10));
    assert!(map.may_contain(&ColumnValue::Null), "Null 值保守返回 true");
}

// ====================================================================
// may_contain：数值命中/未命中
// ====================================================================

/// Int64 在 [min, max] 范围内 → true。
#[test]
fn may_contain_int_in_range() {
    let map = zm(ColumnValue::I64(10), ColumnValue::I64(100));
    assert!(map.may_contain(&ColumnValue::I64(50)));
}

/// Int64 超出范围（< min）→ false。
#[test]
fn may_contain_int_below_min() {
    let map = zm(ColumnValue::I64(10), ColumnValue::I64(100));
    assert!(!map.may_contain(&ColumnValue::I64(5)));
}

/// Int64 超出范围（> max）→ false。
#[test]
fn may_contain_int_above_max() {
    let map = zm(ColumnValue::I64(10), ColumnValue::I64(100));
    assert!(!map.may_contain(&ColumnValue::I64(200)));
}

/// Int64 恰好等于 min → true（边界）。
#[test]
fn may_contain_int_equals_min() {
    let map = zm(ColumnValue::I64(10), ColumnValue::I64(100));
    assert!(map.may_contain(&ColumnValue::I64(10)));
}

/// Int64 恰好等于 max → true（边界）。
#[test]
fn may_contain_int_equals_max() {
    let map = zm(ColumnValue::I64(10), ColumnValue::I64(100));
    assert!(map.may_contain(&ColumnValue::I64(100)));
}

/// Float64 在范围内 → true。
#[test]
fn may_contain_float_in_range() {
    let map = zm(ColumnValue::F64(1.5), ColumnValue::F64(3.5));
    assert!(map.may_contain(&ColumnValue::F64(2.5)));
}

/// Float64 超出范围 → false。
#[test]
fn may_contain_float_out_of_range() {
    let map = zm(ColumnValue::F64(1.5), ColumnValue::F64(3.5));
    assert!(!map.may_contain(&ColumnValue::F64(4.0)));
}

/// 混合类型：min/max 是 Float64，value 是 Int64 → 比较 f64 值。
#[test]
fn may_contain_mixed_types() {
    let map = zm(ColumnValue::F64(0.0), ColumnValue::F64(10.0));
    assert!(map.may_contain(&ColumnValue::I64(5)));
}

// ====================================================================
// may_contain：非数值保守 true
// ====================================================================

/// String 值（非数值）→ 保守 true。
#[test]
fn may_contain_string_conservative_true() {
    let map = zm(ColumnValue::I64(0), ColumnValue::I64(10));
    assert!(map.may_contain(&ColumnValue::Str("hello".into())));
}

/// Bool 值（非数值）→ 保守 true。
#[test]
fn may_contain_bool_conservative_true() {
    let map = zm(ColumnValue::I64(0), ColumnValue::I64(10));
    assert!(map.may_contain(&ColumnValue::Bool(true)));
}

// ====================================================================
// overlaps_range：有交集/无交集
// ====================================================================

/// 范围完全包含在 [min, max] 内 → true。
#[test]
fn overlaps_range_contained() {
    let map = zm(ColumnValue::I64(10), ColumnValue::I64(100));
    assert!(map.overlaps_range(&ColumnValue::I64(20), &ColumnValue::I64(80)));
}

/// 范围完全在 [min, max] 之外 → false。
#[test]
fn overlaps_range_disjoint() {
    let map = zm(ColumnValue::I64(10), ColumnValue::I64(100));
    assert!(!map.overlaps_range(&ColumnValue::I64(200), &ColumnValue::I64(300)));
}

/// 范围部分重叠 → true。
#[test]
fn overlaps_range_partial() {
    let map = zm(ColumnValue::I64(10), ColumnValue::I64(100));
    assert!(map.overlaps_range(&ColumnValue::I64(50), &ColumnValue::I64(200)));
}

/// 范围恰好接触 max 边界 → true。
#[test]
fn overlaps_range_touches_boundary() {
    let map = zm(ColumnValue::I64(10), ColumnValue::I64(100));
    // [100, 200] 与 [10, 100] 在 100 处接触
    assert!(map.overlaps_range(&ColumnValue::I64(100), &ColumnValue::I64(200)));
}

/// 范围在 min 之前恰好不接触 → false。
#[test]
fn overlaps_range_before_min() {
    let map = zm(ColumnValue::I64(10), ColumnValue::I64(100));
    assert!(!map.overlaps_range(&ColumnValue::I64(0), &ColumnValue::I64(9)));
}

/// 非数值范围 → 保守 true。
#[test]
fn overlaps_range_non_numeric() {
    let map = zm(ColumnValue::I64(10), ColumnValue::I64(100));
    assert!(map.overlaps_range(
        &ColumnValue::Str("a".into()),
        &ColumnValue::Str("z".into())
    ));
}

// ====================================================================
// debug_column_value：长字符串截断
// ====================================================================

/// Debug 输出对长字符串（>64 chars）截断显示。
#[test]
fn debug_truncates_long_string() {
    let map = ZoneMap {
        min: ColumnValue::Str("x".repeat(100)),
        max: ColumnValue::Str("y".repeat(100)),
        null_count: 0,
        distinct_count: 1,
    };
    let debug_str = format!("{:?}", map);
    assert!(debug_str.contains("..."), "长字符串应被截断");
    assert!(debug_str.contains("chars=100"), "应显示总字符数");
}

/// Debug 输出对短字符串不截断。
#[test]
fn debug_short_string_not_truncated() {
    let map = zm(
        ColumnValue::Str("short".into()),
        ColumnValue::Str("also_short".into()),
    );
    let debug_str = format!("{:?}", map);
    assert!(debug_str.contains("short"), "短字符串应完整显示");
    assert!(!debug_str.contains("..."), "短字符串不应截断");
}

/// Debug 输出对非 String 类型正常格式化。
#[test]
fn debug_non_string_types() {
    let map = zm(ColumnValue::I64(42), ColumnValue::F64(1.5));
    let debug_str = format!("{:?}", map);
    assert!(debug_str.contains("42"));
    assert!(debug_str.contains("1.5"));
}

// ====================================================================
// Clone / Serialize / Deserialize
// ====================================================================

/// Clone 产生等价副本。
#[test]
fn clone_is_equal() {
    let map = zm(ColumnValue::I64(10), ColumnValue::I64(100));
    let cloned = map.clone();
    assert_eq!(map.min, cloned.min);
    assert_eq!(map.max, cloned.max);
}

/// Serialize/Deserialize 往返保持一致。
#[test]
fn serde_roundtrip() {
    let map = ZoneMap {
        min: ColumnValue::F64(1.5),
        max: ColumnValue::F64(9.5),
        null_count: 2,
        distinct_count: 7,
    };
    let json = serde_json::to_string(&map).expect("序列化失败");
    let deserialized: ZoneMap = serde_json::from_str(&json).expect("反序列化失败");
    assert_eq!(map.min, deserialized.min);
    assert_eq!(map.max, deserialized.max);
    assert_eq!(map.null_count, deserialized.null_count);
    assert_eq!(map.distinct_count, deserialized.distinct_count);
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// 不变量：may_contain(v) 在 v ∈ [min, max] 时返回 true。
    #[test]
    fn may_contain_in_range_always_true(
        min in -1000i64..0i64,
        max in 1i64..1000i64,
        v in -1000i64..1000i64
    ) {
        let map = zm(ColumnValue::I64(min), ColumnValue::I64(max));
        let result = map.may_contain(&ColumnValue::I64(v));
        if v >= min && v <= max {
            prop_assert!(result, "v={} 在 [{}, {}] 内应返回 true", v, min, max);
        }
    }

    /// 不变量：overlaps_range 在范围完全不相交时返回 false。
    #[test]
    fn overlaps_disjoint_always_false(
        map_min in 100i64..200i64,
        map_max in 201i64..300i64,
        range_lo in 0i64..50i64,
        range_hi in 51i64..99i64
    ) {
        let map = zm(ColumnValue::I64(map_min), ColumnValue::I64(map_max));
        let result = map.overlaps_range(&ColumnValue::I64(range_lo), &ColumnValue::I64(range_hi));
        prop_assert!(!result, "[{},{}] 与 [{},{}] 不应重叠", range_lo, range_hi, map_min, map_max);
    }
}
