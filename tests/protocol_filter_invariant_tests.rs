//! protocol::filter 的 proptest 不变量测试（铁律 16/17）。
//!
//! 与 `protocol_filter_cov_tests.rs` 互补：后者用 AAA 精确断言逐分支覆盖；
//! 本文件用属性测试（property-based）验证跨输入的不变量：
//! - 标量 → Eq(自身)
//! - 数值算子 / $between / $size 精确保留浮点/整数值
//! - 更新算子 $set/$unset/$inc/$dec 语义不变
//! - 数值型更新算子 $add/$sub/$mul/$div 精确保留值
//! - **任意（有界）JSON 输入不得 panic**（解析器对畸形输入必须安全降级，核心健壮性不变量）

use pks_db::protocol::{FilterOp, UpdateOperation, parse_filter, parse_update_operation};
use proptest::prelude::*;
use serde_json::{Map, Value, json};

// ------------------------------------------------------------------------
// 策略：生成有界的 JSON 值（避免触发深度/条件数上限，专注正常解析路径）
// ------------------------------------------------------------------------

/// 生成小集合字符串（避免依赖 regex/char 策略 API，跨版本稳定）。
fn arb_str() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("a".to_string()),
        Just("bc".to_string()),
        Just("test".to_string()),
        Just("".to_string()),
        Just("zz".to_string()),
    ]
}

/// JSON 叶子值：null / bool / 小整数 / 有限浮点 / 字符串。
fn arb_leaf() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i16>().prop_map(|i| Value::from(i as i64)),
        (-1e4f64..1e4f64).prop_map(Value::from),
        arb_str().prop_map(Value::String),
    ]
}

/// 任意有界 JSON（深度 ≤5，数组/对象 ≤3 元素），用于健壮性模糊测试。
fn arb_json() -> impl Strategy<Value = Value> {
    arb_leaf().prop_recursive(2, 5, 3, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..3).prop_map(Value::Array),
            proptest::collection::vec((arb_str(), inner.clone()), 0..3).prop_map(|pairs| {
                let mut m = Map::new();
                for (k, v) in pairs {
                    m.insert(k, v);
                }
                Value::Object(m)
            }),
        ]
    })
}

// ------------------------------------------------------------------------
// 不变量 1：标量值解析为 Eq(自身)
// ------------------------------------------------------------------------

proptest! {
    #[test]
    fn scalar_value_parses_to_eq_self(v in arb_leaf()) {
        let op = parse_filter("f", &v);
        match op {
            FilterOp::Eq(e) => prop_assert_eq!(e, v, "标量应解析为 Eq(自身)"),
            other => prop_assert!(false, "标量应解析为 Eq，实际 {:?}", other),
        }
    }
}

// ------------------------------------------------------------------------
// 不变量 2：$gt/$gte/$lt/$lte 精确保留浮点值
// ------------------------------------------------------------------------

proptest! {
    #[test]
    fn numeric_comparison_ops_preserve_exact_float(x in -1e4f64..1e4f64) {
        match parse_filter("f", &json!({"$gt": x})) {
            FilterOp::Gt(g) => prop_assert_eq!(g, x, "$gt 应保留精确值"),
            o => prop_assert!(false, "$gt 期望 Gt({})，实际 {:?}", x, o),
        }
        match parse_filter("f", &json!({"$gte": x})) {
            FilterOp::Gte(g) => prop_assert_eq!(g, x),
            o => prop_assert!(false, "$gte 期望 Gte({})，实际 {:?}", x, o),
        }
        match parse_filter("f", &json!({"$lt": x})) {
            FilterOp::Lt(g) => prop_assert_eq!(g, x),
            o => prop_assert!(false, "$lt 期望 Lt({})，实际 {:?}", x, o),
        }
        match parse_filter("f", &json!({"$lte": x})) {
            FilterOp::Lte(g) => prop_assert_eq!(g, x),
            o => prop_assert!(false, "$lte 期望 Lte({})，实际 {:?}", x, o),
        }
    }
}

// ------------------------------------------------------------------------
// 不变量 3：$between 精确保留两个边界（含 lo > hi 的逆序情形）
// ------------------------------------------------------------------------

proptest! {
    #[test]
    fn between_preserves_both_bounds(lo in -1e4f64..1e4f64, hi in -1e4f64..1e4f64) {
        match parse_filter("f", &json!({"$between": [lo, hi]})) {
            FilterOp::Between(a, b) => {
                prop_assert_eq!(a, lo, "$between 下界");
                prop_assert_eq!(b, hi, "$between 上界");
            }
            o => prop_assert!(false, "期望 Between({}, {})，实际 {:?}", lo, hi, o),
        }
    }
}

// ------------------------------------------------------------------------
// 不变量 4：$size 精确保留无符号整数值
// ------------------------------------------------------------------------

proptest! {
    #[test]
    fn size_preserves_non_negative_integer(n in 0u64..4096) {
        match parse_filter("f", &json!({"$size": n})) {
            FilterOp::Size(s) => prop_assert_eq!(s, n as usize),
            o => prop_assert!(false, "$size 期望 Size({})，实际 {:?}", n, o),
        }
    }
}

// ------------------------------------------------------------------------
// 不变量 5：$set 保留任意值；$unset/$inc/$dec 忽略值
// ------------------------------------------------------------------------

proptest! {
    #[test]
    fn update_set_unset_inc_dec_semantics(v in arb_json()) {
        // $set 保留任意 JSON 值
        match parse_update_operation(&json!({"$set": v.clone()})) {
            Some(UpdateOperation::Set(s)) => prop_assert_eq!(&s, &v, "$set 应保留值"),
            o => prop_assert!(false, "$set 期望 Set，实际 {:?}", o),
        }
        // $unset 忽略值恒为 Unset（v 非 Copy，逐次 clone）
        prop_assert!(
            matches!(parse_update_operation(&json!({"$unset": v.clone()})), Some(UpdateOperation::Unset)),
            "$unset 应恒为 Unset"
        );
        // $inc/$dec 为 MongoDB 语义（update_operations.rs build_update_op）：
        // 数字参数 → Add(n)/Sub(n)；非数字（null/字符串等）→ Inc/Dec（±1 向后兼容）
        let inc_op = parse_update_operation(&json!({"$inc": v.clone()}));
        match v.as_f64() {
            Some(n) => prop_assert!(
                matches!(&inc_op, Some(UpdateOperation::Add(a)) if *a == n),
                "$inc 数字应解析为 Add(n)，实际 {inc_op:?}"
            ),
            None => prop_assert!(
                matches!(&inc_op, Some(UpdateOperation::Inc)),
                "$inc 非数字应恒为 Inc，实际 {inc_op:?}"
            ),
        }
        let dec_op = parse_update_operation(&json!({"$dec": v}));
        match v.as_f64() {
            Some(n) => prop_assert!(
                matches!(&dec_op, Some(UpdateOperation::Sub(s)) if *s == n),
                "$dec 数字应解析为 Sub(n)，实际 {dec_op:?}"
            ),
            None => prop_assert!(
                matches!(&dec_op, Some(UpdateOperation::Dec)),
                "$dec 非数字应恒为 Dec，实际 {dec_op:?}"
            ),
        }
    }
}

// ------------------------------------------------------------------------
// 不变量 6：$add/$sub/$mul/$div 精确保留数值
// ------------------------------------------------------------------------

proptest! {
    #[test]
    fn update_arithmetic_ops_preserve_exact_float(x in -1e4f64..1e4f64) {
        match parse_update_operation(&json!({"$add": x})) {
            Some(UpdateOperation::Add(a)) => prop_assert_eq!(a, x),
            o => prop_assert!(false, "$add 期望 Add({})，实际 {:?}", x, o),
        }
        match parse_update_operation(&json!({"$sub": x})) {
            Some(UpdateOperation::Sub(a)) => prop_assert_eq!(a, x),
            o => prop_assert!(false, "$sub 期望 Sub({})，实际 {:?}", x, o),
        }
        match parse_update_operation(&json!({"$mul": x})) {
            Some(UpdateOperation::Mul(a)) => prop_assert_eq!(a, x),
            o => prop_assert!(false, "$mul 期望 Mul({})，实际 {:?}", x, o),
        }
        match parse_update_operation(&json!({"$div": x})) {
            Some(UpdateOperation::Div(a)) => prop_assert_eq!(a, x),
            o => prop_assert!(false, "$div 期望 Div({})，实际 {:?}", x, o),
        }
    }
}

// ------------------------------------------------------------------------
// 不变量 7（核心健壮性）：任意有界 JSON 输入，parse_filter / parse_update_operation 不得 panic
// ------------------------------------------------------------------------

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]
    #[test]
    fn parse_filter_never_panics_on_arbitrary_json(v in arb_json()) {
        // 解析器对任意（含畸形）输入必须安全降级，绝不允许 panic / 栈溢出
        let _ = parse_filter("k", &v);
        let _ = parse_update_operation(&v);
    }
}
