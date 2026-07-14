//! 调试 null equals 的问题

use serde_json::json;

/// 测试 null 值的解析
#[test]
fn debug_null_value_parsing() {
    // 当 value 是 null 时，serde_json 如何解析
    let node = serde_json::from_value::<serde_json::Value>(json!({
        "step": "step1",
        "field": "value",
        "operator": "equals",
        "value": null
    }))
    .unwrap();

    println!("node: {}", serde_json::to_string_pretty(&node).unwrap());
    println!("node.value: {:?}", node.get("value"));
    println!(
        "node.value is_null: {}",
        node.get("value").map(|v| v.is_null()).unwrap_or(false)
    );

    // 检查 value 字段是否存在
    if let Some(val) = node.get("value") {
        println!("value type: {}", val);
        println!("value == Value::Null: {}", *val == serde_json::Value::Null);
    }
}
