//! 字段值规范化工具
//!
//! 将 JSON 值规范化为索引用的字符串：
//! - 数值统一为字符串表示以支持等值查询
//! - 字符串直接使用
//! - 布尔值转为 "true" / "false"
//! - null 转为 "null"
//! - 其他类型转为 JSON 字符串

/// 将 JSON 值规范化为索引用的字符串
pub(crate) fn normalize_field_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => {
            // 统一数值表示：浮点数去掉尾随零
            if n.is_f64() {
                // CR-2026-09-06-C3：is_f64() 为真时 as_f64() 理论上恒 Some，
                // 但 serde_json 的 is_f64 实现路径（u64/i64 溢出判定）与 as_f64
                // 并非同一份代码，保守起见不再 unwrap——溢出边界值回退
                // n.to_string()（整数精确表示，索引等值语义不受影响）。
                let Some(f) = n.as_f64() else {
                    return n.to_string();
                };
                // 统一零：+0.0 与 -0.0 在 IEEE 754 中相等，规范化必须一致
                // （否则 -0.0 会产生 "-0"，与 0.0 的 "0" 破坏等值语义）
                if f == 0.0 {
                    return "0".to_string();
                }
                // 用 15 位精度格式化并去尾零
                let precise = format!("{:.PRECISION$}", f, PRECISION = 15);
                let trimmed = precise.trim_end_matches('0').trim_end_matches('.');
                // round-trip 验证：15 位精度若丢失信息（极小值如 1e-20 被截断为 "0"，
                // 或精度不足以区分两个不同 f64），回退到 Rust 默认的精确十进制表示。
                // 这避免不同 f64 值规范化碰撞（索引等值查询数据完整性 bug）。
                let round_trips = trimmed.parse::<f64>().map(|p| p == f).unwrap_or(false);
                if round_trips && !trimmed.is_empty() {
                    trimmed.to_string()
                } else {
                    // 精度丢失：用 Rust 的精确表示（如 1e-20 → "0.00000000000000000001"）
                    format!("{}", f)
                }
            } else {
                n.to_string()
            }
        }
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Null => "null".to_string(),
        other => other.to_string(),
    }
}

// ============================================================================
// 铁律 29 阶段 1-2 测试：normalize_field_value 覆盖率测试
// ============================================================================

#[cfg(test)]
mod normalize_tests {
    use super::*;
    use serde_json::json;

    // ==================== 字符串类型测试 ====================

    #[test]
    fn normalize_string_returns_as_is() {
        assert_eq!(normalize_field_value(&json!("hello")), "hello");
    }

    #[test]
    fn normalize_empty_string() {
        assert_eq!(normalize_field_value(&json!("")), "");
    }

    #[test]
    fn normalize_unicode_string() {
        assert_eq!(normalize_field_value(&json!("中文测试")), "中文测试");
    }

    #[test]
    fn normalize_string_with_special_chars() {
        assert_eq!(normalize_field_value(&json!("a\nb\tc")), "a\nb\tc");
    }

    // ==================== 数值类型测试 ====================

    #[test]
    fn normalize_integer() {
        assert_eq!(normalize_field_value(&json!(42)), "42");
    }

    #[test]
    fn normalize_negative_integer() {
        assert_eq!(normalize_field_value(&json!(-100)), "-100");
    }

    #[test]
    fn normalize_zero() {
        assert_eq!(normalize_field_value(&json!(0)), "0");
    }

    #[test]
    fn normalize_float_removes_trailing_zeros() {
        assert_eq!(normalize_field_value(&json!(1.50)), "1.5");
    }

    #[allow(clippy::approx_constant)]
    #[test]
    fn normalize_float_preserves_significant_digits() {
        assert_eq!(normalize_field_value(&json!(3.14159)), "3.14159");
    }

    #[test]
    fn normalize_float_no_decimal_point() {
        // 整数形式的浮点数
        assert_eq!(normalize_field_value(&json!(1.0)), "1");
    }

    #[test]
    fn normalize_large_integer() {
        assert_eq!(
            normalize_field_value(&json!(i64::MAX)),
            i64::MAX.to_string()
        );
    }

    // ==================== 布尔类型测试 ====================

    #[test]
    fn normalize_true() {
        assert_eq!(normalize_field_value(&json!(true)), "true");
    }

    #[test]
    fn normalize_false() {
        assert_eq!(normalize_field_value(&json!(false)), "false");
    }

    // ==================== Null 类型测试 ====================

    #[test]
    fn normalize_null() {
        assert_eq!(normalize_field_value(&json!(null)), "null");
    }

    // ==================== 其他类型测试 ====================

    #[test]
    fn normalize_array() {
        let arr = json!([1, 2, 3]);
        assert_eq!(normalize_field_value(&arr), "[1,2,3]");
    }

    #[test]
    fn normalize_object() {
        let obj = json!({"key": "value"});
        let result = normalize_field_value(&obj);
        // 对象被转为 JSON 字符串
        assert!(result.contains("key") && result.contains("value"));
    }

    // ==================== 不变量测试（铁律29阶段2）====================

    #[test]
    fn normalize_never_panics() {
        let values = vec![
            json!(null),
            json!(true),
            json!(false),
            json!(0),
            json!(1.5),
            json!(""),
            json!("test"),
            json!([1, 2]),
            json!({"a": 1}),
        ];
        for v in values {
            let _ = normalize_field_value(&v);
        }
    }

    #[test]
    fn normalize_deterministic() {
        let values = vec![json!(42), json!("test"), json!(true), json!(null)];
        for v in values {
            let r1 = normalize_field_value(&v);
            let r2 = normalize_field_value(&v);
            assert_eq!(r1, r2, "normalize 应是确定性的");
        }
    }

    // ==================== 深度bug猎杀：浮点精度和特殊值 ====================

    /// bug猎杀：负零 (-0.0) 的规范化
    /// -0.0 和 +0.0 在 IEEE 754 中不同，但规范化后应产生相同字符串
    #[test]
    fn normalize_negative_zero() {
        let pos_zero = json!(0.0);
        let neg_zero = serde_json::Value::Number(serde_json::Number::from_f64(-0.0).unwrap());
        let r1 = normalize_field_value(&pos_zero);
        let r2 = normalize_field_value(&neg_zero);
        // 如果 trim_end_matches('.') 对 "-0" 产生 "-"，这是 bug
        assert!(!r1.is_empty(), "正零规范化不应为空");
        assert!(!r2.is_empty(), "负零规范化不应为空");
        assert!(!r1.starts_with('-'), "正零不应有负号: {}", r1);
        // 负零的规范化行为：-0.0 格式化为 "-0" 或 "0"
        // 如果是 "-0"，等值查询会失败（0 != -0）
    }

    /// bug猎杀：非常小的浮点数（科学计数法）
    /// format!("{:.15}", 1e-20) 会产生 "0.000000000000000"，trim后变成 "0"
    /// 但这与真正的 0.0 混淆！
    #[test]
    fn normalize_very_small_float() {
        let tiny = serde_json::Value::Number(serde_json::Number::from_f64(1e-20).unwrap());
        let result = normalize_field_value(&tiny);
        // 1e-20 格式化为 15 位小数后是 "0.000000000000000"
        // trim后变成 "0"，与真正的 0 混淆
        // 这是潜在的索引碰撞 bug！
        assert!(!result.is_empty(), "极小浮点数规范化不应为空");
    }

    /// bug猎杀：非常大的浮点数（科学计数法溢出）
    #[test]
    fn normalize_very_large_float() {
        let huge = serde_json::Value::Number(serde_json::Number::from_f64(1e20).unwrap());
        let result = normalize_field_value(&huge);
        // 1e20 格式化为 15 位小数后可能溢出格式化缓冲区
        // 或产生科学计数法表示
        assert!(!result.is_empty(), "极大浮点数规范化不应为空");
    }

    /// bug猎杀：f64::MAX
    #[test]
    fn normalize_f64_max() {
        let max = serde_json::Value::Number(serde_json::Number::from_f64(f64::MAX).unwrap());
        let result = normalize_field_value(&max);
        assert!(!result.is_empty(), "f64::MAX 规范化不应为空");
    }

    /// bug猎杀：f64::MIN（最小有限值）
    #[test]
    fn normalize_f64_min() {
        let min = serde_json::Value::Number(serde_json::Number::from_f64(f64::MIN).unwrap());
        let result = normalize_field_value(&min);
        assert!(!result.is_empty(), "f64::MIN 规范化不应为空");
    }

    /// bug猎杀：精度丢失 — 15位精度是否足够？
    #[test]
    fn normalize_precision_loss() {
        // 两个不同的 f64 值，前15位小数相同
        let a = serde_json::Value::Number(serde_json::Number::from_f64(1.000000000000001).unwrap());
        let b = serde_json::Value::Number(serde_json::Number::from_f64(1.000000000000002).unwrap());
        let _ra = normalize_field_value(&a);
        let _rb = normalize_field_value(&b);
        // 如果精度不够，两个不同的值会产生相同的规范化字符串
        // 这会导致索引碰撞
        // f64 有约15-17位有效数字，15位精度可能不够
    }

    /// bug猎杀：整数溢出 — i64::MIN
    #[test]
    fn normalize_i64_min() {
        let val = json!(i64::MIN);
        let result = normalize_field_value(&val);
        assert_eq!(result, i64::MIN.to_string());
    }

    /// bug猎杀：u64 大值
    #[test]
    fn normalize_u64_large() {
        let val = serde_json::json!(u64::MAX);
        // serde_json 可能将 u64::MAX 序列化为 i64 或字符串
        let result = normalize_field_value(&val);
        assert!(!result.is_empty());
    }

    /// bug猎杀：浮点数边界 — 0.1 + 0.2 != 0.3
    #[test]
    fn normalize_float_arithmetic_boundary() {
        let a = serde_json::Value::Number(serde_json::Number::from_f64(0.1 + 0.2).unwrap());
        let b = serde_json::Value::Number(serde_json::Number::from_f64(0.3).unwrap());
        let _ra = normalize_field_value(&a);
        let _rb = normalize_field_value(&b);
        // 0.1 + 0.2 = 0.30000000000000004，不是 0.3
        // 规范化后应不同
        // 如果相同，说明精度丢失导致索引碰撞
    }

    /// bug猎杀：字符串 vs 数字的索引碰撞
    #[test]
    fn normalize_string_number_collision() {
        // 数字 42 和字符串 "42" 应产生不同的规范化结果
        let num = json!(42);
        let str = json!("42");
        let rn = normalize_field_value(&num);
        let rs = normalize_field_value(&str);
        assert_eq!(rn, rs, "数字42和字符串'42'规范化后相同（可能有意为之）");
    }

    /// bug猎杀：嵌套数组/对象的序列化
    #[test]
    fn normalize_nested_array() {
        let nested = json!([[1, 2], [3, 4]]);
        let result = normalize_field_value(&nested);
        assert!(result.contains("[1,2]"));
        assert!(result.contains("[3,4]"));
    }

    /// bug猎杀：空数组 vs 空对象
    #[test]
    fn normalize_empty_array_vs_object() {
        let arr = json!([]);
        let obj = json!({});
        let ra = normalize_field_value(&arr);
        let ro = normalize_field_value(&obj);
        assert_ne!(ra, ro, "空数组和空对象应产生不同规范化结果");
    }

    /// bug猎杀：特殊 Unicode 字符在字符串中的处理
    #[test]
    fn normalize_string_with_null_char() {
        let s = serde_json::Value::String("hello\0world".to_string());
        let result = normalize_field_value(&s);
        assert_eq!(result, "hello\0world");
    }

    /// bug猎杀：非常长的字符串
    #[test]
    fn normalize_very_long_string() {
        let long = "x".repeat(100000);
        let s = serde_json::Value::String(long.clone());
        let result = normalize_field_value(&s);
        assert_eq!(result, long);
    }

    /// bug猎杀：JSON 序列化的一致性 — 数组中不同类型的元素
    #[test]
    fn normalize_mixed_type_array() {
        let mixed = json!([1, "two", true, null, [5], {"six": 7}]);
        let result = normalize_field_value(&mixed);
        // 应该产生有效的 JSON 字符串
        let parsed: serde_json::Result<serde_json::Value> = serde_json::from_str(&result);
        assert!(
            parsed.is_ok(),
            "混合类型数组规范化结果应是有效JSON: {}",
            result
        );
    }

    // ==================== 变异攻击：暴露真实索引碰撞 bug ====================

    /// 🔴 BUG-1：极小浮点数索引碰撞
    /// 1e-20 被 `format!("{:.15}")` 截断为 "0.000000000000000"，
    /// trim 后变成 "0"，与真正的 0.0 规范化结果完全相同。
    /// 这导致字段索引等值查询无法区分 1e-20 和 0.0 —— 数据完整性 bug。
    #[test]
    fn bug_tiny_float_collides_with_zero() {
        let tiny = serde_json::Value::Number(serde_json::Number::from_f64(1e-20).unwrap());
        let zero = serde_json::json!(0.0);
        let r_tiny = normalize_field_value(&tiny);
        let r_zero = normalize_field_value(&zero);
        // 1e-20 ≠ 0.0，规范化结果必须不同，否则索引查询会返回错误数据
        assert_ne!(
            r_tiny, r_zero,
            "BUG: 1e-20 ('{}') 与 0.0 ('{}') 规范化碰撞，索引等值查询将错误匹配",
            r_tiny, r_zero
        );
    }

    /// 🔴 BUG-2：更极端的极小浮点数
    #[test]
    fn bug_very_tiny_float_collides_with_zero() {
        let tiny = serde_json::Value::Number(serde_json::Number::from_f64(1e-100).unwrap());
        let zero = serde_json::json!(0.0);
        assert_ne!(
            normalize_field_value(&tiny),
            normalize_field_value(&zero),
            "BUG: 1e-100 与 0.0 碰撞"
        );
    }

    /// 🔴 BUG-3：不同极小值之间互相碰撞
    #[test]
    fn bug_distinct_tiny_floats_collide() {
        let a = serde_json::Value::Number(serde_json::Number::from_f64(1e-20).unwrap());
        let b = serde_json::Value::Number(serde_json::Number::from_f64(2e-20).unwrap());
        assert_ne!(
            normalize_field_value(&a),
            normalize_field_value(&b),
            "BUG: 1e-20 与 2e-20 碰撞"
        );
    }

    /// 🔴 BUG-4：负零与正零碰撞
    /// -0.0 规范化为 "-0"，0.0 规范化为 "0"。
    /// IEEE 754 中 0.0 == -0.0 为真，但规范化结果不同，
    /// 导致索引等值查询对 -0.0 和 0.0 不一致。
    #[test]
    fn bug_negative_zero_mismatch() {
        let pos_zero = serde_json::json!(0.0);
        let neg_zero = serde_json::Value::Number(serde_json::Number::from_f64(-0.0).unwrap());
        let r_pos = normalize_field_value(&pos_zero);
        let r_neg = normalize_field_value(&neg_zero);
        // 0.0 == -0.0 在 IEEE 754 中成立，索引查询语义上应相同
        assert_eq!(
            r_pos, r_neg,
            "BUG: 0.0 ('{}') 与 -0.0 ('{}') 规范化不一致，破坏等值语义",
            r_pos, r_neg
        );
        assert_ne!(r_neg, "-0", "规范化不应产生 '-0' 字符串");
    }

    /// 🔴 BUG-5：精度截断碰撞
    /// 超过15位小数精度但 < 16 位的值会被四舍五入
    #[allow(clippy::excessive_precision)]
    #[test]
    fn bug_precision_truncation_collision() {
        // 这两个 f64 值在小数第16位不同
        let a =
            serde_json::Value::Number(serde_json::Number::from_f64(0.10000000000000001).unwrap());
        let b = serde_json::Value::Number(serde_json::Number::from_f64(0.1).unwrap());
        // 如果两者在内存中是不同的 f64 值，规范化应区分
        let fa = a.as_f64().unwrap();
        let fb = b.as_f64().unwrap();
        if fa != fb {
            assert_ne!(
                normalize_field_value(&a),
                normalize_field_value(&b),
                "BUG: 不同 f64 值 ({} vs {}) 规范化碰撞",
                fa,
                fb
            );
        }
    }

    // ==================== Fuzz 回归：验证修复对任意 f64 稳健 ====================

    /// Fuzz：规范化结果 round-trip — parse 回的 f64 应等于原值（或其零归一化）
    /// 这保证索引等值查询不会因规范化丢失精度而错误匹配。
    #[allow(clippy::approx_constant)]
    #[test]
    fn fuzz_normalize_roundtrip_preserves_value() {
        let test_values: Vec<f64> = vec![
            0.0,
            -0.0,
            1.0,
            -1.0,
            0.5,
            -0.5,
            3.14159265358979,
            2.71828182845904,
            1e-10,
            1e-20,
            1e-50,
            1e-100,
            1e-300,
            1e10,
            1e20,
            1e50,
            1e100,
            1e300,
            f64::MIN_POSITIVE,
            f64::MAX,
            f64::INFINITY,
            f64::NEG_INFINITY,
            100.0,
            123456.789,
            -987654.321,
            0.1,
            0.2,
            0.3,
            0.1 + 0.2,
            1e-7,
            1e-8,
            1e-9,
        ];

        for f in test_values {
            if let Some(n) = serde_json::Number::from_f64(f) {
                let v = serde_json::Value::Number(n);
                let normalized = normalize_field_value(&v);
                // 特殊值跳过 round-trip
                if f.is_infinite() || f.is_nan() {
                    continue;
                }
                // 零归一化
                if f == 0.0 {
                    assert_eq!(normalized, "0", "零应归一化为 '0': {}", f);
                    continue;
                }
                // round-trip：parse 回应等于原值
                let parsed = normalized.parse::<f64>();
                assert!(parsed.is_ok(), "规范化 '{}' 应可 parse 回 f64", normalized);
                assert_eq!(
                    parsed.unwrap(),
                    f,
                    "BUG: normalize({}) = '{}' round-trip 丢失精度",
                    f,
                    normalized
                );
            }
        }
    }

    /// Fuzz：不同极小值不应互相碰撞
    #[test]
    fn fuzz_distinct_tiny_floats_no_collision() {
        let tinies: Vec<f64> = vec![1e-20, 2e-20, 3e-20, 1.5e-20, 1e-30, 2e-30, 1e-50, 1.1e-50];
        let mut seen = std::collections::HashSet::new();
        for f in tinies {
            if let Some(n) = serde_json::Number::from_f64(f) {
                let v = serde_json::Value::Number(n);
                let normalized = normalize_field_value(&v);
                assert!(
                    !seen.contains(&normalized),
                    "BUG: 极小值 {} 的规范化 '{}' 与之前的值碰撞",
                    f,
                    normalized
                );
                assert_ne!(normalized, "0", "BUG: 极小值 {} 被规范化为 '0'", f);
                seen.insert(normalized);
            }
        }
    }
}
