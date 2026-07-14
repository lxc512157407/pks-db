//! 调试 NaN 和 null 的处理

use serde_json::json;

/// 测试 serde_json 如何处理 NaN
#[test]
fn debug_nan_serialization() {
    let val = json!(std::f64::NAN);
    println!("NaN serialized as: {}", val);
    println!("NaN is_null: {}", val.is_null());
    println!("NaN as_f64: {:?}", val.as_f64());
}

/// 测试 null 值的比较
#[test]
fn debug_null_comparison() {
    let null1 = serde_json::Value::Null;
    let null2 = serde_json::Value::Null;
    println!("null == null: {}", null1 == null2);
    println!(
        "null is_some_and: {}",
        Some(&null1).is_some_and(|e| Some(&null2) == Some(e))
    );
}
