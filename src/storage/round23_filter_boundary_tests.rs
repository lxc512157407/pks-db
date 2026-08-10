//! ROUND-23: Protocol Filter 深度边界与安全测试
//!
//! 目标：发现真实 bug，重点关注：
//! 1. 递归深度限制（MAX_FILTER_DEPTH = 32）是否有效
//! 2. 总条件数限制（MAX_TOTAL_CONDITIONS = 10_000）是否有效
//! 3. 降级逻辑是否安全（Eq(Null)降级）
//! 4. 特殊FilterOp边界（Like, Regex, Between, In, Nin等）
//! 5. 数值边界（f64::INFINITY, NaN, 超大值）
//! 6. 字符串注入（SQL注入、正则注入）
//! 7. 空值/异常值处理
//!
//! 铁律 29：阶段 2 边界+异常测试

use crate::protocol::filter::{FilterOp, parse_filter};
use std::sync::Arc;
use serde_json::{Value, json};

#[test]
fn debug_filter_parsing() {
    println!("\n=== 调试过滤器解析 ===");

    // 测试1: 简单的 $and
    let filter1 = json!({ "$and": [{"key": "value"}] });
    let result1 = parse_filter("test", &filter1);
    println!("简单 $and: {:?}", std::mem::discriminant(&result1));
    if let FilterOp::And(conds) = &result1 {
        println!("  -> And with {} conditions", conds.len());
    } else {
        println!("  -> Not And! {:?}", result1);
    }

    // 测试2: 宽而浅
    let mut conditions = Vec::new();
    for i in 0..5 {
        conditions.push(json!({ "key": i }));
    }
    let filter2 = json!({ "$and": conditions });
    println!("\n宽而浅 (5条件):");
    println!("  Filter: {}", filter2);
    let result2 = parse_filter("test", &filter2);
    println!("  Result type: {:?}", std::mem::discriminant(&result2));
    if let FilterOp::And(conds) = &result2 {
        println!("  -> And with {} conditions", conds.len());
    } else {
        println!("  -> Not And! {:?}", result2);
    }
}

// ============================================================
// Section 1: 递归深度边界测试
// ============================================================

#[test]
fn test_filter_max_depth_exact() {
    // 构造刚好32层深度的嵌套过滤器
    let mut filter = json!({});
    for i in 0..32 {
        filter = json!({ format!("key{}", i): { "$and": [filter] } });
    }

    // 这应该被接受（刚好在限制内）
    let result = parse_filter("test", &filter);
    // 不应该panic，降级或接受都可以
    match &result {
        FilterOp::And(_) | FilterOp::Or(_) | FilterOp::Nor(_) => {
            // 正常解析
        }
        FilterOp::Eq(Value::Null) => {
            // 降级也可以接受
        }
        _ => {
            // 其他结果也OK，只要不panic
        }
    }
}

#[test]
fn test_filter_max_depth_exceeded() {
    // 构造33层深度的嵌套过滤器（超过限制）
    let mut filter = json!({});
    for i in 0..33 {
        filter = json!({ format!("key{}", i): { "$and": [filter] } });
    }

    let result = parse_filter("test", &filter);
    // 应该降级为 Eq(Null)
    match &result {
        FilterOp::Eq(Value::Null) => {
            // 降级正确
        }
        _ => {
            panic!("超过深度限制应该降级为 Eq(Null)");
        }
    }
}

#[test]
fn test_filter_very_deep_nesting() {
    // 构造100层深度的嵌套过滤器
    let mut filter = json!({});
    for i in 0..100 {
        filter = json!({ format!("key{}", i): { "$and": [filter] } });
    }

    let result = parse_filter("test", &filter);
    // 应该降级为 Eq(Null)
    match &result {
        FilterOp::Eq(Value::Null) => {
            // 降级正确
        }
        _ => {
            panic!("极深度嵌套应该降级为 Eq(Null)");
        }
    }
}

#[test]
fn test_filter_wide_shallow() {
    // 构造宽而浅的过滤器（大量条件但深度小）
    let mut conditions = Vec::new();
    for i in 0..100 {
        conditions.push(json!({ format!("key{}", i): i }));
    }

    let filter = json!({ "$and": conditions });
    let result = parse_filter("test", &filter);
    // 100个条件在10000限制内，应该正常解析
    match &result {
        FilterOp::And(conds) => {
            assert_eq!(conds.len(), 100, "应该解析100个条件");
        }
        _ => {
            panic!("宽而浅的过滤器应该正常解析");
        }
    }
}

// ============================================================
// Section 2: 条件数限制边界测试
// ============================================================

#[test]
fn test_filter_max_conditions_exact() {
    // 构造刚好10000个条件的过滤器
    let mut conditions = Vec::new();
    for i in 0..10000 {
        conditions.push(json!({ "key": i }));
    }

    let filter = json!({ "$and": conditions });
    let result = parse_filter("test", &filter);
    // 刚好在限制内，应该正常解析或降级
    match &result {
        FilterOp::And(conds) => {
            assert!(conds.len() <= 10000, "条件数应该在限制内");
        }
        FilterOp::Eq(Value::Null) => {
            // 降级也可以接受
        }
        _ => {}
    }
}

#[test]
fn test_filter_max_conditions_exceeded() {
    // 构造10001个条件的过滤器（超过限制）
    let mut conditions = Vec::new();
    for i in 0..10001 {
        conditions.push(json!({ "key": i }));
    }

    let filter = json!({ "$and": conditions });
    let result = parse_filter("test", &filter);
    // 应该降级为 Eq(Null)
    match &result {
        FilterOp::Eq(Value::Null) => {
            // 降级正确
        }
        _ => {
            panic!("超过条件数限制应该降级为 Eq(Null)");
        }
    }
}

#[test]
fn test_filter_very_wide() {
    // 构造20000个条件的过滤器
    let mut conditions = Vec::new();
    for i in 0..20000 {
        conditions.push(json!({ "key": i }));
    }

    let filter = json!({ "$and": conditions });
    let result = parse_filter("test", &filter);
    // 应该降级为 Eq(Null)
    match &result {
        FilterOp::Eq(Value::Null) => {
            // 降级正确
        }
        _ => {
            panic!("极大条件数应该降级为 Eq(Null)");
        }
    }
}

// ============================================================
// Section 3: 空值/异常值测试
// ============================================================

#[test]
fn test_filter_empty_value() {
    // 空对象
    let result = parse_filter("key", &json!({}));
    match &result {
        FilterOp::Eq(val) => {
            assert_eq!(val, &json!({}), "空对象应该被Eq包装");
        }
        _ => {}
    }
}

#[test]
fn test_filter_null_value() {
    // null值
    let result = parse_filter("key", &Value::Null);
    match &result {
        FilterOp::Eq(Value::Null) => {
            // null值应该被接受
        }
        _ => {
            panic!("null值应该被接受");
        }
    }
}

#[test]
fn test_filter_bool_true() {
    let result = parse_filter("key", &json!(true));
    match &result {
        FilterOp::Eq(Value::Bool(true)) => {
            // 正确
        }
        _ => {
            panic!("true应该被解析为Eq(true)");
        }
    }
}

#[test]
fn test_filter_bool_false() {
    let result = parse_filter("key", &json!(false));
    match &result {
        FilterOp::Eq(Value::Bool(false)) => {
            // 正确
        }
        _ => {
            panic!("false应该被解析为Eq(false)");
        }
    }
}

#[test]
fn test_filter_zero() {
    let result = parse_filter("key", &json!(0));
    match &result {
        FilterOp::Eq(Value::Number(n)) => {
            assert_eq!(n.as_i64(), Some(0), "0应该被正确解析");
        }
        _ => {}
    }
}

#[test]
fn test_filter_negative_number() {
    let result = parse_filter("key", &json!(-123));
    match &result {
        FilterOp::Eq(Value::Number(n)) => {
            assert_eq!(n.as_i64(), Some(-123), "负数应该被正确解析");
        }
        _ => {}
    }
}

// ============================================================
// Section 4: 数值边界测试（INFINITY, NaN）
// ============================================================

#[test]
fn test_filter_positive_infinity() {
    let result = parse_filter("key", &json!(f64::INFINITY));
    match &result {
        FilterOp::Eq(Value::Number(n)) => {
            assert!(n.is_f64(), "INFINITY应该保持为Number");
            if let Some(f) = n.as_f64() {
                assert!(f.is_infinite(), "应该是INFINITY");
            }
        }
        _ => {
            panic!("INFINITY应该被保留");
        }
    }
}

#[test]
fn test_filter_negative_infinity() {
    let result = parse_filter("key", &json!(f64::NEG_INFINITY));
    match &result {
        FilterOp::Eq(Value::Number(n)) => {
            assert!(n.is_f64(), "NEG_INFINITY应该保持为Number");
            if let Some(f) = n.as_f64() {
                assert!(
                    f.is_infinite() && f.is_sign_negative(),
                    "应该是NEG_INFINITY"
                );
            }
        }
        _ => {
            panic!("NEG_INFINITY应该被保留");
        }
    }
}

#[test]
fn test_filter_nan() {
    let result = parse_filter("key", &json!(f64::NAN));
    match &result {
        FilterOp::Eq(Value::Number(n)) => {
            assert!(n.is_f64(), "NaN应该保持为Number");
            if let Some(f) = n.as_f64() {
                assert!(f.is_nan(), "应该是NaN");
            }
        }
        _ => {
            panic!("NaN应该被保留");
        }
    }
}

#[test]
fn test_filter_very_large_number() {
    let result = parse_filter("key", &json!(1e308));
    match &result {
        FilterOp::Eq(Value::Number(n)) => {
            assert!(n.is_f64(), "大数字应该保持为Number");
        }
        _ => {
            panic!("大数字应该被保留");
        }
    }
}

#[test]
fn test_filter_very_small_number() {
    let result = parse_filter("key", &json!(-1e308));
    match &result {
        FilterOp::Eq(Value::Number(n)) => {
            assert!(n.is_f64(), "小数字应该保持为Number");
        }
        _ => {
            panic!("小数字应该被保留");
        }
    }
}

// ============================================================
// Section 5: 特殊FilterOp边界测试
// ============================================================

#[test]
fn test_filter_like_empty_pattern() {
    let result = parse_filter("key", &json!({"$like": ""}));
    match &result {
        FilterOp::Like(pattern) => {
            assert_eq!(pattern, "", "空Like模式应该被接受");
        }
        _ => {
            panic!("空Like模式应该被接受");
        }
    }
}

#[test]
fn test_filter_like_very_long_pattern() {
    let long_pattern = "a".repeat(1_000_000);
    let result = parse_filter("key", &json!({ "$like": long_pattern }));
    match &result {
        FilterOp::Like(pattern) => {
            assert_eq!(pattern.len(), 1_000_000, "超长Like模式应该被保留");
        }
        _ => {
            panic!("超长Like模式应该被保留");
        }
    }
}

#[test]
fn test_filter_like_special_chars() {
    let special_patterns = vec![
        "%", "_", "\\", "%_%", "%%", "\\%", "\\_", "\n", "\r", "\t", "\0",
    ];

    for pattern in special_patterns {
        let result = parse_filter("key", &json!({ "$like": pattern }));
        match &result {
            FilterOp::Like(_) => {
                // 应该被接受
            }
            _ => {
                panic!("特殊字符Like模式 '{}' 应该被接受", pattern);
            }
        }
    }
}

#[test]
fn test_filter_regex_empty_pattern() {
    let result = parse_filter("key", &json!({ "$regex": "" }));
    match &result {
        FilterOp::Regex(pattern) => {
            assert_eq!(pattern, "", "空Regex模式应该被接受");
        }
        _ => {
            panic!("空Regex模式应该被接受");
        }
    }
}

#[test]
fn test_filter_regex_very_long_pattern() {
    let long_pattern = "a".repeat(1_000_000);
    let result = parse_filter("key", &json!({ "$regex": long_pattern }));
    match &result {
        FilterOp::Regex(pattern) => {
            assert_eq!(pattern.len(), 1_000_000, "超长Regex模式应该被保留");
        }
        _ => {
            panic!("超长Regex模式应该被保留");
        }
    }
}

#[test]
fn test_filter_regex_special_chars() {
    let regex_patterns = vec![
        ".*", ".+", "^", "$", "\\d", "\\w", "\\s", "[a-z]", "(abc)", "a|b", "a*", "a+", "a?",
        "a{3}",
    ];

    for pattern in regex_patterns {
        let result = parse_filter("key", &json!({ "$regex": pattern }));
        match &result {
            FilterOp::Regex(_) => {
                // 应该被接受
            }
            _ => {
                panic!("正则模式 '{}' 应该被接受", pattern);
            }
        }
    }
}

#[test]
fn test_filter_in_empty_array() {
    let result = parse_filter("key", &json!({ "$in": [] }));
    match &result {
        FilterOp::In(arr) => {
            assert_eq!(arr.len(), 0, "空In数组应该被接受");
        }
        _ => {
            panic!("空In数组应该被接受");
        }
    }
}

#[test]
fn test_filter_in_very_large_array() {
    let mut large_array = Vec::new();
    for i in 0..10_000 {
        large_array.push(json!(i));
    }

    let result = parse_filter("key", &json!({ "$in": large_array }));
    match &result {
        FilterOp::In(arr) => {
            assert_eq!(arr.len(), 10_000, "大In数组应该被保留");
        }
        _ => {
            panic!("大In数组应该被保留");
        }
    }
}

#[test]
fn test_filter_in_mixed_types() {
    let mixed_array = json!([1, "string", true, null, {"obj": "data"}, [1, 2, 3]]);
    let result = parse_filter("key", &mixed_array);
    match &result {
        FilterOp::In(_) => {
            // 混合类型应该被接受
        }
        _ => {
            panic!("混合类型In数组应该被接受");
        }
    }
}

#[test]
fn test_filter_between_same_values() {
    let result = parse_filter("key", &json!({ "$between": [100, 100] }));
    match &result {
        FilterOp::Between(a, b) => {
            assert_eq!((*a, *b), (100.0, 100.0), "相同值的Between应该被接受");
        }
        _ => {
            panic!("相同值的Between应该被接受");
        }
    }
}

#[test]
fn test_filter_between_reversed() {
    let result = parse_filter("key", &json!({ "$between": [200, 100] }));
    match &result {
        FilterOp::Between(a, b) => {
            // 反向的Between应该被接受（不检查顺序）
            assert_eq!((*a, *b), (200.0, 100.0), "反向Between应该被原样保留");
        }
        _ => {
            panic!("反向Between应该被接受");
        }
    }
}

#[test]
fn test_filter_between_infinity_bounds() {
    let result = parse_filter(
        "key",
        &json!({ "$between": [f64::NEG_INFINITY, f64::INFINITY] }),
    );
    match &result {
        FilterOp::Between(a, b) => {
            // a和b是f64值，直接检查
            assert!(a.is_infinite() && b.is_infinite(), "应该是无限范围");
        }
        _ => {
            panic!("无限范围Between应该被接受");
        }
    }
}

#[test]
fn test_filter_contains_empty_string() {
    let result = parse_filter("key", &json!({ "$contains": "" }));
    match &result {
        FilterOp::Contains(s) => {
            assert_eq!(s, "", "空Contains应该被接受");
        }
        _ => {
            panic!("空Contains应该被接受");
        }
    }
}

#[test]
fn test_filter_contains_very_long_string() {
    let long_string = "a".repeat(1_000_000);
    let result = parse_filter("key", &json!({ "$contains": long_string }));
    match &result {
        FilterOp::Contains(s) => {
            assert_eq!(s.len(), 1_000_000, "超长Contains应该被保留");
        }
        _ => {
            panic!("超长Contains应该被保留");
        }
    }
}

// ============================================================
// Section 6: 字符串注入测试
// ============================================================

#[test]
fn test_filter_like_sql_injection() {
    let injection_patterns = vec![
        "'; DROP TABLE users; --",
        "' OR '1'='1",
        "admin' --",
        "x' OR 'y'='y",
        "'; EXEC xp_cmdshell('dir'); --",
    ];

    for pattern in injection_patterns {
        let result = parse_filter("key", &json!({ "$like": pattern }));
        match &result {
            FilterOp::Like(_) => {
                // SQL注入字符串应该被原样保留，由后续处理
            }
            _ => {
                panic!("SQL注入字符串应该被接受（由后续层防护）");
            }
        }
    }
}

#[test]
fn test_filter_regex_rejection_attack() {
    // ReDoS攻击：恶意正则导致指数级回溯
    let malicious_regexes = vec![
        "(a+)+$",    // ReDoS
        "((a+)+)+$", // 更严重的ReDoS
        "(a|a)+$",   // 看起来简单但危险
    ];

    for pattern in malicious_regexes {
        let result = parse_filter("key", &json!({ "$regex": pattern }));
        match &result {
            FilterOp::Regex(_) => {
                // 恶意正则应该被接受（由后续层防护）
            }
            _ => {
                panic!("恶意正则应该被接受（由后续层防护）");
            }
        }
    }
}

#[test]
fn test_filter_unicode_injection() {
    let unicode_patterns = vec![
        "🔥🚀💀",
        "\u{200B}\u{200C}\u{200D}", // 零宽字符
        "-café",                    // 带BOM的文本
        "\n\r\n",                   // 控制字符序列
    ];

    for pattern in unicode_patterns {
        let result = parse_filter("key", &json!({ "$like": pattern }));
        match &result {
            FilterOp::Like(_) => {
                // Unicode应该被接受
            }
            _ => {
                panic!("Unicode字符串应该被接受");
            }
        }
    }
}

// ============================================================
// Section 7: 逻辑操作符边界测试
// ============================================================

#[test]
fn test_filter_or_empty_array() {
    let result = parse_filter("test", &json!({ "$or": [] }));
    match &result {
        FilterOp::Or(conds) => {
            assert_eq!(conds.len(), 0, "空Or数组应该被接受");
        }
        _ => {
            panic!("空Or数组应该被接受");
        }
    }
}

#[test]
fn test_filter_and_empty_array() {
    let result = parse_filter("test", &json!({ "$and": [] }));
    match &result {
        FilterOp::And(conds) => {
            assert_eq!(conds.len(), 0, "空And数组应该被接受");
        }
        _ => {
            panic!("空And数组应该被接受");
        }
    }
}

#[test]
fn test_filter_nor_empty_array() {
    let result = parse_filter("test", &json!({ "$nor": [] }));
    match &result {
        FilterOp::Nor(conds) => {
            assert_eq!(conds.len(), 0, "空Nor数组应该被接受");
        }
        _ => {
            panic!("空Nor数组应该被接受");
        }
    }
}

#[test]
fn test_filter_or_single_condition() {
    let result = parse_filter("test", &json!({ "$or": [{"key": "value"}] }));
    match &result {
        FilterOp::Or(conds) => {
            assert_eq!(conds.len(), 1, "单条件Or应该被接受");
        }
        _ => {
            panic!("单条件Or应该被接受");
        }
    }
}

#[test]
fn test_filter_and_single_condition() {
    let result = parse_filter("test", &json!({ "$and": [{"key": "value"}] }));
    match &result {
        FilterOp::And(conds) => {
            assert_eq!(conds.len(), 1, "单条件And应该被接受");
        }
        _ => {
            panic!("单条件And应该被接受");
        }
    }
}

#[test]
fn test_filter_nested_logical_ops() {
    // 嵌套逻辑操作符
    let filter = json!({
        "$and": [
            { "key1": "value1" },
            { "$or": [
                { "key2": "value2" },
                { "$and": [
                    { "key3": "value3" },
                    { "key4": "value4" }
                ]}
            ]}
        ]
    });

    let result = parse_filter("test", &filter);
    match &result {
        FilterOp::And(conds) => {
            // 应该解析嵌套逻辑
            assert!(conds.len() > 0, "应该有条件");
        }
        _ => {
            panic!("嵌套逻辑操作符应该被解析");
        }
    }
}

#[test]
fn test_filter_mixed_ops() {
    // 混合操作符
    let filter = json!({
        "$and": [
            { "key1": { "$gt": 10 } },
            { "key2": { "$in": [1, 2, 3] } },
            { "key3": { "$like": "pattern" } }
        ]
    });

    let result = parse_filter("test", &filter);
    match &result {
        FilterOp::And(conds) => {
            assert_eq!(conds.len(), 3, "混合操作应该被正确解析");
        }
        _ => {
            panic!("混合操作符应该被正确解析");
        }
    }
}

// ============================================================
// Section 8: IsNull和Exists边界测试
// ============================================================

#[test]
fn test_filter_is_null_true() {
    let result = parse_filter("key", &json!({ "$is_null": true }));
    match &result {
        FilterOp::IsNull(true) => {
            // 正确
        }
        _ => {
            panic!("$is_null:true应该被解析");
        }
    }
}

#[test]
fn test_filter_is_null_false() {
    let result = parse_filter("key", &json!({ "$is_null": false }));
    match &result {
        FilterOp::IsNull(false) => {
            // 正确
        }
        _ => {
            panic!("$is_null:false应该被解析");
        }
    }
}

#[test]
fn test_filter_exists_true() {
    let result = parse_filter("key", &json!({ "$exists": true }));
    match &result {
        FilterOp::Exists(true) => {
            // 正确
        }
        _ => {
            panic!("$exists:true应该被解析");
        }
    }
}

#[test]
fn test_filter_exists_false() {
    let result = parse_filter("key", &json!({ "$exists": false }));
    match &result {
        FilterOp::Exists(false) => {
            // 正确
        }
        _ => {
            panic!("$exists:false应该被解析");
        }
    }
}

// ============================================================
// Section 9: 比较操作符边界测试
// ============================================================

#[test]
fn test_filter_gt_infinity() {
    let result = parse_filter("key", &json!({ "$gt": f64::INFINITY }));
    match &result {
        FilterOp::Gt(f) => {
            assert!(f.is_infinite() && f.is_sign_positive(), "应该是+INFINITY");
        }
        _ => {
            panic!("$gt:INFINITY应该被解析");
        }
    }
}

#[test]
fn test_filter_lt_neg_infinity() {
    let result = parse_filter("key", &json!({ "$lt": f64::NEG_INFINITY }));
    match &result {
        FilterOp::Lt(f) => {
            assert!(f.is_infinite() && f.is_sign_negative(), "应该是-INFINITY");
        }
        _ => {
            panic!("$lt:-INFINITY应该被解析");
        }
    }
}

#[test]
fn test_filter_gte_nan() {
    let result = parse_filter("key", &json!({ "$gte": f64::NAN }));
    match &result {
        FilterOp::Gte(f) => {
            assert!(f.is_nan(), "应该是NaN");
        }
        _ => {
            panic!("$gte:NaN应该被解析");
        }
    }
}

#[test]
fn test_filter_lte_nan() {
    let result = parse_filter("key", &json!({ "$lte": f64::NAN }));
    match &result {
        FilterOp::Lte(f) => {
            assert!(f.is_nan(), "应该是NaN");
        }
        _ => {
            panic!("$lte:NaN应该被解析");
        }
    }
}

#[test]
fn test_filter_ne_null() {
    let result = parse_filter("key", &json!({ "$ne": Value::Null }));
    match &result {
        FilterOp::Ne(Value::Null) => {
            // 正确
        }
        _ => {
            panic!("$ne:null应该被解析");
        }
    }
}

// ============================================================
// Section 10: Type操作符测试
// ============================================================

#[test]
fn test_filter_type_string() {
    let result = parse_filter("key", &json!({ "$type": "string" }));
    match &result {
        FilterOp::Type(t) => {
            assert_eq!(t, "string", "$type:'string'应该被解析");
        }
        _ => {
            panic!("$type:'string'应该被解析");
        }
    }
}

#[test]
fn test_filter_type_number() {
    let result = parse_filter("key", &json!({ "$type": "number" }));
    match &result {
        FilterOp::Type(t) => {
            assert_eq!(t, "number", "$type:'number'应该被解析");
        }
        _ => {
            panic!("$type:'number'应该被解析");
        }
    }
}

#[test]
fn test_filter_type_bool() {
    let result = parse_filter("key", &json!({ "$type": "bool" }));
    match &result {
        FilterOp::Type(t) => {
            assert_eq!(t, "bool", "$type:'bool'应该被解析");
        }
        _ => {
            panic!("$type:'bool'应该被解析");
        }
    }
}

#[test]
fn test_filter_type_array() {
    let result = parse_filter("key", &json!({ "$type": "array" }));
    match &result {
        FilterOp::Type(t) => {
            assert_eq!(t, "array", "$type:'array'应该被解析");
        }
        _ => {
            panic!("$type:'array'应该被解析");
        }
    }
}

#[test]
fn test_filter_type_null() {
    let result = parse_filter("key", &json!({ "$type": "null" }));
    match &result {
        FilterOp::Type(t) => {
            assert_eq!(t, "null", "$type:'null'应该被解析");
        }
        _ => {
            panic!("$type:'null'应该被解析");
        }
    }
}

#[test]
fn test_filter_type_invalid() {
    let result = parse_filter("key", &json!({ "$type": "invalid_type" }));
    match &result {
        FilterOp::Type(t) => {
            assert_eq!(t, "invalid_type", "任意类型字符串都应该被接受");
        }
        _ => {
            panic!("任意类型字符串都应该被接受");
        }
    }
}

// ============================================================
// Section 11: All和Size操作符测试
// ============================================================

#[test]
fn test_filter_all_empty() {
    let result = parse_filter("key", &json!({ "$all": [] }));
    match &result {
        FilterOp::All(arr) => {
            assert_eq!(arr.len(), 0, "空All数组应该被接受");
        }
        _ => {
            panic!("空All数组应该被接受");
        }
    }
}

#[test]
fn test_filter_all_mixed_types() {
    let result = parse_filter("key", &json!({ "$all": [1, "two", true, null] }));
    match &result {
        FilterOp::All(_) => {
            // 混合类型应该被接受
        }
        _ => {
            panic!("All的混合类型应该被接受");
        }
    }
}

#[test]
fn test_filter_size_zero() {
    let result = parse_filter("key", &json!({ "$size": 0 }));
    match &result {
        FilterOp::Size(0) => {
            // 零size应该被接受
        }
        _ => {
            panic!("零size应该被接受");
        }
    }
}

#[test]
fn test_filter_size_very_large() {
    let result = parse_filter("key", &json!({ "$size": 18446744073709551615u64 }));
    match &result {
        FilterOp::Size(size) => {
            assert_eq!(*size, 18446744073709551615, "极大size应该被保留");
        }
        _ => {
            panic!("极大size应该被保留");
        }
    }
}

#[test]
fn test_filter_size_negative_number() {
    let result = parse_filter("key", &json!({ "$size": -1 }));
    // 负size会被视为普通比较，而不是Size操作符
    match &result {
        FilterOp::Eq(_) => {
            // 负数不是有效size，会降级为Eq
        }
        _ => {
            // 其他行为也可以接受
        }
    }
}

// ============================================================
// Section 12: Not操作符测试
// ============================================================

#[test]
fn test_filter_not_empty() {
    let result = parse_filter("test", &json!({ "$not": [] }));
    match &result {
        FilterOp::Not(conds) => {
            assert_eq!(conds.len(), 0, "空Not数组应该被接受");
        }
        _ => {
            panic!("空Not数组应该被接受");
        }
    }
}

#[test]
fn test_filter_not_nested() {
    let result = parse_filter(
        "test",
        &json!({
            "$not": [
                { "key1": "value1" },
                { "$and": [{"key2": "value2"}, {"key3": "value3"}] }
            ]
        }),
    );
    match &result {
        FilterOp::Not(conds) => {
            assert_eq!(conds.len(), 2, "嵌套Not应该被解析");
        }
        _ => {
            panic!("嵌套Not应该被解析");
        }
    }
}
