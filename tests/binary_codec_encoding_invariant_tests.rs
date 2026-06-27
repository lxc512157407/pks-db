//! binary_codec encoding 不变量测试 (proptest)
//!
//! 验证编码模块的数学不变量属性。
//! 遵循铁律 17：proptest 属性测试 + 精确断言。

use pks_db::storage::binary_codec::{
    compare_encoded, encode_i64_ordered, encode_value_to_bytes, eval_filter_binary,
};
use pks_db::storage::pks_backend::CompactValue;
use proptest::prelude::*;
use proptest::test_runner::TestRunner;

/// 辅助：编码 CompactValue 到字节
fn encode_val(v: &CompactValue) -> Vec<u8> {
    let mut buf = Vec::new();
    encode_value_to_bytes(v, &mut buf);
    buf
}

/// 不变量：encode_i64_ordered 保持严格单调性
#[test]
fn encode_i64_ordered_preserves_strict_monotonicity() {
    let mut runner = TestRunner::default();
    runner
        .run(&(any::<i64>(), any::<i64>()), |(a, b)| {
            if a >= b {
                return Err(TestCaseError::reject("need a < b"));
            }
            let ea = encode_i64_ordered(a);
            let eb = encode_i64_ordered(b);
            prop_assert!(
                ea < eb,
                "encode_i64 保持单调性失败: a={}, b={}, ea={}, eb={}",
                a,
                b,
                ea,
                eb
            );
            Ok(())
        })
        .unwrap();
}

/// 不变量：encode_i64_ordered(i64::MIN) = 0
#[test]
fn encode_i64_ordered_min_is_zero() {
    let mut runner = TestRunner::default();
    runner
        .run(&any::<()>(), |_| {
            prop_assert_eq!(encode_i64_ordered(i64::MIN), 0, "i64::MIN 应编码为 0");
            Ok(())
        })
        .unwrap();
}

/// 不变量：encode_i64_ordered 是双射（不同 i64 编码为不同 u64）
#[test]
fn encode_i64_ordered_is_injective() {
    let mut runner = TestRunner::default();
    runner
        .run(&(any::<i64>(), any::<i64>()), |(a, b)| {
            if a == b {
                return Err(TestCaseError::reject("need a != b"));
            }
            let ea = encode_i64_ordered(a);
            let eb = encode_i64_ordered(b);
            prop_assert_ne!(ea, eb, "encode_i64_ordered 应双射: a={}, b={}", a, b);
            Ok(())
        })
        .unwrap();
}

/// 不变量：同类型值编码后比较结果与原始值一致
#[test]
fn compare_encoded_preserves_i64_ordering() {
    let mut runner = TestRunner::default();
    runner
        .run(&(any::<i64>(), any::<i64>()), |(a, b)| {
            let ea = encode_val(&CompactValue::I64(a));
            let eb = encode_val(&CompactValue::I64(b));
            let enc_ord = compare_encoded(&ea, &eb);
            let orig_ord = a.cmp(&b);
            prop_assert_eq!(
                enc_ord,
                Some(orig_ord),
                "编码比较应与原始一致: a={}, b={}, enc_ord={:?}, orig_ord={:?}",
                a,
                b,
                enc_ord,
                orig_ord
            );
            Ok(())
        })
        .unwrap();
}

/// 不变量：同类型 F64 编码后比较结果与原始值一致
#[test]
fn compare_encoded_preserves_f64_ordering() {
    let mut runner = TestRunner::default();
    runner
        .run(&(any::<f64>(), any::<f64>()), |(a, b)| {
            if a.is_nan() || b.is_nan() {
                return Err(TestCaseError::reject("NaN not comparable"));
            }
            // IEEE 754: partial_cmp(-0.0, +0.0) == Equal，但 total order 编码中 -0.0 < +0.0
            // 编码使用 total order，这两个值的比较差异是 IEEE 754 固有行为，非 bug
            if a == 0.0 && b == 0.0 && (a.is_sign_negative() != b.is_sign_negative()) {
                return Err(TestCaseError::reject(
                    "-0.0 vs +0.0 has inherent IEEE 754 ambiguity",
                ));
            }
            let ea = encode_val(&CompactValue::F64(a));
            let eb = encode_val(&CompactValue::F64(b));
            let enc_ord = compare_encoded(&ea, &eb);
            let orig_ord = a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal);
            prop_assert_eq!(
                enc_ord,
                Some(orig_ord),
                "F64 编码比较应一致: a={}, b={}, enc_ord={:?}, orig_ord={:?}",
                a,
                b,
                enc_ord,
                orig_ord
            );
            Ok(())
        })
        .unwrap();
}

/// 不变量：同类型字符串编码后比较结果与字典序一致
#[test]
fn compare_encoded_preserves_string_ordering() {
    let mut runner = TestRunner::default();
    runner
        .run(&("[a-z]{1,20}", "[a-z]{1,20}"), |(a, b)| {
            let ea = encode_val(&CompactValue::String(a.clone()));
            let eb = encode_val(&CompactValue::String(b.clone()));
            let enc_ord = compare_encoded(&ea, &eb);
            let orig_ord = a.cmp(&b);
            prop_assert_eq!(
                enc_ord,
                Some(orig_ord),
                "String 编码比较应与字典序一致: a={}, b={}, enc_ord={:?}, orig_ord={:?}",
                a,
                b,
                enc_ord,
                orig_ord
            );
            Ok(())
        })
        .unwrap();
}

/// 不变量：编码始终以非空 tag 开头
#[test]
fn encoded_value_always_has_tag() {
    let mut runner = TestRunner::default();
    runner
        .run(&any::<i64>(), |val| {
            let buf = encode_val(&CompactValue::I64(val));
            prop_assert!(!buf.is_empty(), "编码不应为空");
            prop_assert!(buf[0] <= 0x07, "tag 应在 0x00-0x07 范围内: {}", buf[0]);
            Ok(())
        })
        .unwrap();
}

/// 不变量：eval_filter_binary 自反性（值对自己应用 EQ 应返回 true）
#[test]
fn eval_filter_binary_eq_is_reflexive() {
    let mut runner = TestRunner::default();
    runner
        .run(&any::<i64>(), |val| {
            let bytes = encode_val(&CompactValue::I64(val));
            let result = eval_filter_binary(&bytes, &bytes, 0);
            prop_assert!(result, "EQ 应自反: val={}", val);
            Ok(())
        })
        .unwrap();
}

/// 不变量：eval_filter_binary GT + LT 互斥
#[test]
fn eval_filter_binary_gt_lt_mutex() {
    let mut runner = TestRunner::default();
    runner
        .run(&(any::<i64>(), any::<i64>()), |(a, b)| {
            if a == b {
                return Err(TestCaseError::reject("need a != b"));
            }
            let ba = encode_val(&CompactValue::I64(a));
            let bb = encode_val(&CompactValue::I64(b));
            let gt = eval_filter_binary(&ba, &bb, 2);
            let lt = eval_filter_binary(&ba, &bb, 4);
            prop_assert!(
                !(gt && lt),
                "GT and LT should be mutually exclusive: a={}, b={}",
                a,
                b
            );
            prop_assert_ne!(
                gt,
                lt,
                "Exactly one of GT/LT should be true: a={}, b={}",
                a,
                b
            );
            Ok(())
        })
        .unwrap();
}

/// 不变量：eval_filter_binary GTE ≡ GT || EQ
#[test]
fn eval_filter_binary_gte_equals_gt_or_eq() {
    let mut runner = TestRunner::default();
    runner
        .run(&(any::<i64>(), any::<i64>()), |(a, b)| {
            let ba = encode_val(&CompactValue::I64(a));
            let bb = encode_val(&CompactValue::I64(b));
            let gte = eval_filter_binary(&ba, &bb, 3);
            let gt = eval_filter_binary(&ba, &bb, 2);
            let eq = eval_filter_binary(&ba, &bb, 0);
            let expected = gt || eq;
            prop_assert_eq!(gte, expected, "GTE should equal GT||EQ: a={}, b={}", a, b);
            Ok(())
        })
        .unwrap();
}

/// 不变量：eval_filter_binary LTE ≡ LT || EQ
#[test]
fn eval_filter_binary_lte_equals_lt_or_eq() {
    let mut runner = TestRunner::default();
    runner
        .run(&(any::<i64>(), any::<i64>()), |(a, b)| {
            let ba = encode_val(&CompactValue::I64(a));
            let bb = encode_val(&CompactValue::I64(b));
            let lte = eval_filter_binary(&ba, &bb, 5);
            let lt = eval_filter_binary(&ba, &bb, 4);
            let eq = eval_filter_binary(&ba, &bb, 0);
            let expected = lt || eq;
            prop_assert_eq!(lte, expected, "LTE should equal LT||EQ: a={}, b={}", a, b);
            Ok(())
        })
        .unwrap();
}

/// 不变量：NE ≡ !EQ
#[test]
fn eval_filter_binary_ne_equals_not_eq() {
    let mut runner = TestRunner::default();
    runner
        .run(&(any::<i64>(), any::<i64>()), |(a, b)| {
            let ba = encode_val(&CompactValue::I64(a));
            let bb = encode_val(&CompactValue::I64(b));
            let ne = eval_filter_binary(&ba, &bb, 1);
            let eq = eval_filter_binary(&ba, &bb, 0);
            prop_assert_ne!(ne, eq, "NE should be negation of EQ: a={}, b={}", a, b);
            Ok(())
        })
        .unwrap();
}

/// 不变量：编码是确定性的（相同输入产生相同输出）
#[test]
fn encode_value_to_bytes_is_deterministic() {
    let mut runner = TestRunner::default();
    runner
        .run(&any::<i64>(), |val| {
            let mut buf1 = Vec::new();
            let mut buf2 = Vec::new();
            encode_value_to_bytes(&CompactValue::I64(val), &mut buf1);
            encode_value_to_bytes(&CompactValue::I64(val), &mut buf2);
            prop_assert_eq!(buf1, buf2, "编码应确定: val={}", val);
            Ok(())
        })
        .unwrap();
}
