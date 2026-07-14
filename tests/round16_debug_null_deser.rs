//! 调试 null 值的反序列化

use pks_db::storage::pipeline_condition::ConditionNode;
use serde_json::json;

/// 测试 null 值的反序列化
#[test]
fn debug_null_deserialization() {
    // 情况1：value 是 null
    let node1: ConditionNode = serde_json::from_value(json!({
        "step": "step1",
        "field": "value",
        "operator": "equals",
        "value": null
    }))
    .unwrap();

    println!("node1.value: {:?}", node1.value);
    println!("node1.value is Some: {}", node1.value.is_some());

    // 情况2：没有 value 字段
    let node2: ConditionNode = serde_json::from_value(json!({
        "step": "step1",
        "field": "value",
        "operator": "equals"
    }))
    .unwrap();

    println!("node2.value: {:?}", node2.value);
    println!("node2.value is Some: {}", node2.value.is_some());

    // 情况3：value 是字符串
    let node3: ConditionNode = serde_json::from_value(json!({
        "step": "step1",
        "field": "value",
        "operator": "equals",
        "value": "test"
    }))
    .unwrap();

    println!("node3.value: {:?}", node3.value);
    println!("node3.value is Some: {}", node3.value.is_some());

    // 验证
    assert!(node1.value.is_some(), "null 值应该反序列化为 Some");
    assert!(node2.value.is_none(), "缺失字段应该反序列化为 None");
    assert!(node3.value.is_some(), "字符串值应该反序列化为 Some");
}
