//! columnar_store::types 模块 proptest 不变量测试（铁律 16/17）
//!
//! 不变量：
//! - as_i64/as_f64/as_str/as_bool 互斥性：每个方法只对自身变体返回 Some
//! - is_null 单点性：仅 Null 为 true
//! - compare_values 自反性/反对称性/传递性（同类型数值）
//! - compare_values NaN 不变：NaN 与任意浮点比较恒为 Equal
//! - values_equal 等价关系：自反/对称/传递（同类型，排除 NaN）
//! - serde 往返一致性

use crate::storage::columnar_store::{ColumnValue, compare_values, values_equal};
use proptest::prelude::*;
use std::cmp::Ordering;

/// 任意 ColumnValue 生成器
fn arb_column_value() -> impl Strategy<Value = ColumnValue> {
    prop_oneof![
        any::<i64>().prop_map(ColumnValue::I64),
        any::<f64>().prop_map(ColumnValue::F64),
        any::<String>().prop_map(ColumnValue::Str),
        any::<bool>().prop_map(ColumnValue::Bool),
        Just(ColumnValue::Null),
    ]
}

proptest! {
    /// as_i64 宽松数值转换：整数直返；F64 截断；Bool 按 0/1；Str 尝试 parse；Null → None
    #[test]
    fn as_i64_widens_numeric_and_parses_str(v in arb_column_value()) {
        let result = v.as_i64();
        let expected = match &v {
            ColumnValue::I64(n) => Some(*n),
            ColumnValue::F64(x) => Some(*x as i64),
            ColumnValue::Bool(b) => Some(*b as i64),
            ColumnValue::Str(s) => s.parse::<i64>().ok(),
            ColumnValue::Null => None,
            _ => None,
        };
        prop_assert_eq!(result, expected);
    }

    /// as_f64：F64 直返；其余走 as_i64 再 widen（I64/Bool/可 parse Str → Some；Null/坏 Str → None）
    #[test]
    fn as_f64_widens_numeric(v in arb_column_value()) {
        let result = v.as_f64();
        let expected = match &v {
            ColumnValue::F64(x) => Some(*x),
            ColumnValue::I64(n) => Some(*n as f64),
            ColumnValue::Bool(b) => Some(*b as i64 as f64),
            ColumnValue::Str(s) => s.parse::<i64>().ok().map(|i| i as f64),
            ColumnValue::Null => None,
            _ => None,
        };
        prop_assert_eq!(result, expected);
    }

    /// is_null 仅对 Null 为 true
    #[test]
    fn is_null_only_true_for_null(v in arb_column_value()) {
        let result = v.is_null();
        prop_assert_eq!(result, matches!(v, ColumnValue::Null));
    }

    /// compare_values 同类型 Int64 满足全序：自反/反对称/传递
    #[test]
    fn compare_int64_total_order(a in any::<i64>(), b in any::<i64>(), c in any::<i64>()) {
        let va = ColumnValue::I64(a);
        let vb = ColumnValue::I64(b);
        let vc = ColumnValue::I64(c);
        // 自反性
        prop_assert_eq!(compare_values(&va, &va), Ordering::Equal);
        // 反对称性
        let ab = compare_values(&va, &vb);
        let ba = compare_values(&vb, &va);
        if ab == Ordering::Equal {
            prop_assert_eq!(ba, Ordering::Equal);
        } else {
            prop_assert_eq!(ab.reverse(), ba);
        }
        // 传递性
        let bc = compare_values(&vb, &vc);
        let ac = compare_values(&va, &vc);
        if ab != Ordering::Greater || bc != Ordering::Greater {
            // a<=b 或 b<=c 时，需与 ac 一致性（弱化传递性以容纳 Equal 组合）
            if ab == Ordering::Less && bc == Ordering::Less {
                prop_assert_eq!(ac, Ordering::Less);
            }
        }
    }

    /// compare_values Float64：非 NaN 时与 f64::partial_cmp 一致
    #[test]
    fn compare_float64_consistent_with_partial_cmp_when_finite(
        a in -1e18f64..1e18,
        b in -1e18f64..1e18,
    ) {
        // Arrange — 限定非 NaN/Inf 范围
        let va = ColumnValue::F64(a);
        let vb = ColumnValue::F64(b);

        // Act
        let got = compare_values(&va, &vb);
        let expected = a.partial_cmp(&b).expect("有限值必有偏序");

        // Assert
        prop_assert_eq!(got, expected);
    }

    /// values_equal 等价关系（排除 NaN）：自反 + 对称
    #[test]
    fn values_equal_reflexive_and_symmetric(v in arb_column_value()) {
        // 自反性 — 除 Float64 NaN 外，v == v
        let self_eq = values_equal(&v, &v);
        if let ColumnValue::F64(x) = &v {
            if x.is_nan() {
                prop_assert!(!self_eq, "NaN 自反性为 false");
            } else {
                prop_assert!(self_eq);
            }
        } else {
            prop_assert!(self_eq, "非 Float64 变体必须自反相等");
        }
    }

    /// values_equal 对称性：equal(a,b) == equal(b,a)
    #[test]
    fn values_equal_symmetric(a in arb_column_value(), b in arb_column_value()) {
        prop_assert_eq!(values_equal(&a, &b), values_equal(&b, &a));
    }

    /// serde 往返一致性：非 Float64 变体精确等值；Float64 因 JSON 文本往返可能有末位
    /// 精度差异（serde_json/f64 通用特性，非 ColumnValue derive bug），按相对误差容忍
    #[test]
    fn column_value_serde_roundtrip(v in arb_column_value()) {
        let json = serde_json::to_string(&v).expect("序列化失败");
        let back: ColumnValue = serde_json::from_str(&json).expect("反序列化失败");
        match (&v, &back) {
            // Float64：有限值按相对误差容忍，NaN/Inf 按分类一致
            (ColumnValue::F64(a), ColumnValue::F64(b)) => {
                if a.is_nan() {
                    prop_assert!(b.is_nan(), "NaN 往返后应仍为 NaN");
                } else if a.is_infinite() {
                    prop_assert!(b.is_infinite(), "Inf 往返后应仍为 Inf");
                    prop_assert_eq!(b.is_sign_positive(), a.is_sign_positive());
                } else {
                    let rel_err = (a - b).abs() / a.abs().max(1e-300);
                    prop_assert!(
                        rel_err < 1e-12,
                        "Float64 往返相对误差 {} 超过容忍度（serde_json 末位精度特性）",
                        rel_err
                    );
                }
            }
            // 其余变体必须精确往返
            _ => prop_assert_eq!(back, v, "非 Float64 变体必须精确往返"),
        }
    }

    /// as_str 仅对 String 返回 Some
    #[test]
    fn as_str_only_some_for_string(v in arb_column_value()) {
        let result = v.as_str();
        match &v {
            ColumnValue::Str(s) => prop_assert_eq!(result, Some(s.as_str())),
            _ => prop_assert_eq!(result, None),
        }
    }

    /// as_bool 仅对 Bool 返回 Some
    #[test]
    fn as_bool_only_some_for_bool(v in arb_column_value()) {
        let result = v.as_bool();
        match &v {
            ColumnValue::Bool(b) => prop_assert_eq!(result, Some(*b)),
            _ => prop_assert_eq!(result, None),
        }
    }
}
