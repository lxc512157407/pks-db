//! columnar_store::types 模块 AAA 精确断言测试（铁律 16/17）
//!
//! 覆盖：
//! - ColumnValue 5 个转换方法（as_i64/as_f64/as_str/as_bool/is_null）全分支
//! - compare_values：Int64/Float64(含 NaN→Equal)/String/Bool 排序 + 跨类型降级 Equal
//! - values_equal：同类型相等 + Null/Null + 跨类型 false + Float64 NaN!=NaN
//! - 4 个枚举的 serde 往返 + PartialEq

use crate::storage::columnar_store::{
    Aggregation, ColumnType, ColumnValue, Encoding, compare_values, values_equal,
};
use std::cmp::Ordering;

// ════════════════════════════════════════════════════════════════════════
// ColumnValue::as_i64
// ════════════════════════════════════════════════════════════════════════

#[test]
fn as_i64_returns_some_for_int64() {
    // Arrange + Act + Assert
    assert_eq!(ColumnValue::I64(-5).as_i64(), Some(-5));
    assert_eq!(ColumnValue::I64(i64::MAX).as_i64(), Some(i64::MAX));
}

#[test]
fn as_i64_widens_numeric_and_parses_str() {
    // as_i64 是宽松数值转换（zone_map / arrow_conv / filter 等生产路径依赖）：
    // - F64 截断为 i64；Bool 按 0/1；Str 尝试 parse
    // - 仅无法 parse 的 Str 与 Null 返回 None
    assert_eq!(ColumnValue::F64(1.0).as_i64(), Some(1));
    assert_eq!(ColumnValue::F64(-2.7).as_i64(), Some(-2));
    assert_eq!(ColumnValue::Bool(true).as_i64(), Some(1));
    assert_eq!(ColumnValue::Bool(false).as_i64(), Some(0));
    assert_eq!(ColumnValue::Str("42".into()).as_i64(), Some(42));
    assert_eq!(ColumnValue::Str("x".into()).as_i64(), None);
    assert_eq!(ColumnValue::Null.as_i64(), None);
}

// ════════════════════════════════════════════════════════════════════════
// ColumnValue::as_f64
// ════════════════════════════════════════════════════════════════════════

#[test]
fn as_f64_returns_some_for_float64() {
    // Arrange + Act + Assert
    assert_eq!(ColumnValue::F64(1.5).as_f64(), Some(1.5));
}

#[test]
fn as_f64_returns_some_for_int64_via_cast() {
    // Arrange + Act — Int64 应通过 as f64 转换返回 Some
    let result = ColumnValue::I64(42).as_f64();

    // Assert
    assert_eq!(result, Some(42.0));
}

#[test]
fn as_f64_widens_via_as_i64_for_bool_and_str() {
    // as_f64 先匹配 F32/F64/Decimal128，其余走 as_i64().map(|i| i as f64)：
    // - Bool → Some(0.0/1.0)；可 parse 整数的 Str → Some；无法 parse 的 Str / Null → None
    assert_eq!(ColumnValue::Bool(false).as_f64(), Some(0.0));
    assert_eq!(ColumnValue::Bool(true).as_f64(), Some(1.0));
    assert_eq!(ColumnValue::Str("7".into()).as_f64(), Some(7.0));
    assert_eq!(ColumnValue::Str("x".into()).as_f64(), None);
    assert_eq!(ColumnValue::Null.as_f64(), None);
}

// ════════════════════════════════════════════════════════════════════════
// ColumnValue::as_str / as_bool / is_null
// ════════════════════════════════════════════════════════════════════════

#[test]
fn as_str_returns_some_only_for_string() {
    // Arrange + Act + Assert
    assert_eq!(ColumnValue::Str("hello".into()).as_str(), Some("hello"));
    assert_eq!(ColumnValue::I64(1).as_str(), None);
    assert_eq!(ColumnValue::F64(1.0).as_str(), None);
    assert_eq!(ColumnValue::Bool(true).as_str(), None);
    assert_eq!(ColumnValue::Null.as_str(), None);
}

#[test]
fn as_bool_returns_some_only_for_bool() {
    // Arrange + Act + Assert
    assert_eq!(ColumnValue::Bool(true).as_bool(), Some(true));
    assert_eq!(ColumnValue::Bool(false).as_bool(), Some(false));
    assert_eq!(ColumnValue::I64(1).as_bool(), None);
    assert_eq!(ColumnValue::F64(1.0).as_bool(), None);
    assert_eq!(ColumnValue::Str("t".into()).as_bool(), None);
    assert_eq!(ColumnValue::Null.as_bool(), None);
}

#[test]
fn is_null_is_true_only_for_null() {
    // Arrange + Act + Assert
    assert!(ColumnValue::Null.is_null());
    assert!(!ColumnValue::I64(0).is_null());
    assert!(!ColumnValue::F64(0.0).is_null());
    assert!(!ColumnValue::Str("".into()).is_null());
    assert!(!ColumnValue::Bool(false).is_null());
}

// ════════════════════════════════════════════════════════════════════════
// compare_values
// ════════════════════════════════════════════════════════════════════════

#[test]
fn compare_values_int64_orders_correctly() {
    // Assert — 全序：Less / Equal / Greater
    assert_eq!(
        compare_values(&ColumnValue::I64(1), &ColumnValue::I64(2)),
        Ordering::Less
    );
    assert_eq!(
        compare_values(&ColumnValue::I64(2), &ColumnValue::I64(2)),
        Ordering::Equal
    );
    assert_eq!(
        compare_values(&ColumnValue::I64(3), &ColumnValue::I64(2)),
        Ordering::Greater
    );
}

#[test]
fn compare_values_float64_orders_except_nan() {
    // Assert — 正常浮点有序，NaN 降级为 Equal
    assert_eq!(
        compare_values(&ColumnValue::F64(1.0), &ColumnValue::F64(2.0)),
        Ordering::Less
    );
    assert_eq!(
        compare_values(&ColumnValue::F64(f64::NAN), &ColumnValue::F64(1.0)),
        Ordering::Equal,
        "NaN 与任何浮点比较应降级为 Equal"
    );
    assert_eq!(
        compare_values(
            &ColumnValue::F64(f64::NAN),
            &ColumnValue::F64(f64::NAN)
        ),
        Ordering::Equal,
        "NaN 与 NaN 比较应降级为 Equal"
    );
}

#[test]
fn compare_values_string_orders_lexicographically() {
    // Assert
    assert_eq!(
        compare_values(
            &ColumnValue::Str("a".into()),
            &ColumnValue::Str("b".into())
        ),
        Ordering::Less
    );
    assert_eq!(
        compare_values(
            &ColumnValue::Str("b".into()),
            &ColumnValue::Str("a".into())
        ),
        Ordering::Greater
    );
}

#[test]
fn compare_values_bool_orders_false_before_true() {
    // Assert — false < true
    assert_eq!(
        compare_values(&ColumnValue::Bool(false), &ColumnValue::Bool(true)),
        Ordering::Less
    );
    assert_eq!(
        compare_values(&ColumnValue::Bool(true), &ColumnValue::Bool(false)),
        Ordering::Greater
    );
    assert_eq!(
        compare_values(&ColumnValue::Bool(true), &ColumnValue::Bool(true)),
        Ordering::Equal
    );
}

#[test]
fn compare_values_cross_type_returns_equal() {
    // Assert — 跨类型比较按类型 rank 排序（Null < Bool < Int64 < Float64 < String）。
    // BugHunt-R2 FIX (BUG-7)：原跨类型返回 Equal 导致 Min/Max 聚合在混合类型列中
    // 无法识别最值，改为按 type_rank 定序。
    assert_eq!(
        compare_values(&ColumnValue::I64(1), &ColumnValue::F64(2.0)),
        Ordering::Less,
        "Int64(rank 2) vs Float64(rank 3) 应为 Less"
    );
    assert_eq!(
        compare_values(&ColumnValue::Str("x".into()), &ColumnValue::Bool(true)),
        Ordering::Greater,
        "String(rank 4) vs Bool(rank 1) 应为 Greater"
    );
    assert_eq!(
        compare_values(&ColumnValue::Null, &ColumnValue::I64(0)),
        Ordering::Less,
        "Null(rank 0) vs Int64(rank 2) 应为 Less"
    );
    // 同 rank 跨变体仍按类型 rank 相等（同类型走自然序，此处不涉及）
    assert_eq!(
        compare_values(&ColumnValue::F64(1.0), &ColumnValue::I64(99)),
        Ordering::Greater,
        "Float64(rank 3) vs Int64(rank 2) 应为 Greater"
    );
}

// ════════════════════════════════════════════════════════════════════════
// values_equal
// ════════════════════════════════════════════════════════════════════════

#[test]
fn values_equal_same_type_compares_by_value() {
    // Assert — 同类型按值比较
    assert!(values_equal(&ColumnValue::I64(7), &ColumnValue::I64(7)));
    assert!(!values_equal(
        &ColumnValue::I64(7),
        &ColumnValue::I64(8)
    ));
    assert!(values_equal(
        &ColumnValue::F64(2.0),
        &ColumnValue::F64(2.0)
    ));
    assert!(values_equal(
        &ColumnValue::Str("a".into()),
        &ColumnValue::Str("a".into())
    ));
    assert!(!values_equal(
        &ColumnValue::Str("a".into()),
        &ColumnValue::Str("b".into())
    ));
    assert!(values_equal(
        &ColumnValue::Bool(true),
        &ColumnValue::Bool(true)
    ));
}

#[test]
fn values_equal_null_null_is_true() {
    // Assert
    assert!(values_equal(&ColumnValue::Null, &ColumnValue::Null));
}

#[test]
fn values_equal_float64_nan_nan_is_false() {
    // Assert — Float64 用 ==，NaN != NaN → false（与 compare_values 的 Equal 行为区分）
    assert!(
        !values_equal(
            &ColumnValue::F64(f64::NAN),
            &ColumnValue::F64(f64::NAN)
        ),
        "NaN != NaN，values_equal 应为 false"
    );
}

#[test]
fn values_equal_cross_type_is_false() {
    // Assert — 不同类型（含 Null 与其他）均 false
    assert!(!values_equal(
        &ColumnValue::I64(1),
        &ColumnValue::F64(1.0)
    ));
    assert!(!values_equal(
        &ColumnValue::I64(1),
        &ColumnValue::Str("1".into())
    ));
    assert!(!values_equal(&ColumnValue::Null, &ColumnValue::I64(0)));
    assert!(!values_equal(
        &ColumnValue::Bool(true),
        &ColumnValue::I64(1)
    ));
}

// ════════════════════════════════════════════════════════════════════════
// 枚举 serde 往返 + PartialEq
// ════════════════════════════════════════════════════════════════════════

#[test]
fn column_value_serde_roundtrip_all_variants() {
    // Assert — 所有变体 serde 往返一致
    let variants = vec![
        ColumnValue::I64(-123),
        ColumnValue::F64(1.5),
        ColumnValue::Str("中文".into()),
        ColumnValue::Bool(true),
        ColumnValue::Null,
    ];
    for v in variants {
        let json = serde_json::to_string(&v).expect("序列化失败");
        let back: ColumnValue = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(back, v, "serde 往返应保持一致");
    }
}

#[test]
fn column_type_serde_roundtrip() {
    for t in [
        ColumnType::I64,
        ColumnType::F64,
        ColumnType::Str,
        ColumnType::Bool,
    ] {
        let json = serde_json::to_string(&t).expect("序列化失败");
        let back: ColumnType = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(back, t);
    }
}

#[test]
fn encoding_serde_roundtrip_all_variants() {
    let variants = vec![
        Encoding::Plain,
        Encoding::BitPacked { bit_width: 8 },
        Encoding::RLE { runs: 42 },
        Encoding::Dictionary { dict_size: 100 },
    ];
    for e in variants {
        let json = serde_json::to_string(&e).expect("序列化失败");
        let back: Encoding = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(back, e);
    }
}

#[test]
fn aggregation_serde_roundtrip_all_variants() {
    let variants = [
        Aggregation::Count,
        Aggregation::CountNonNull,
        Aggregation::Sum,
        Aggregation::Avg,
        Aggregation::Min,
        Aggregation::Max,
        Aggregation::CountDistinct,
    ];
    for a in variants {
        let json = serde_json::to_string(&a).expect("序列化失败");
        let back: Aggregation = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(back, a);
    }
}
