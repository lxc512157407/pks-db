/// 覆盖率驱动测试：src/protocol/request.rs 辅助方法
///
/// 测试 DsqpRequest 的辅助方法：
/// - transaction_id: 获取事务ID（优先via，兼容data.transaction_id）
/// - data_map: 获取data作为HashMap（单条操作）
/// - data_array: 获取data作为Vec<HashMap>（批量操作）
/// - is_bulk: 判断是否为批量操作
use crate::protocol::{DsqpRequest, DsqpOperation};
use serde_json::json;
use std::collections::HashMap;

// =========================================================================
// transaction_id() 方法测试
// =========================================================================

#[test]
fn transaction_id_from_via() {
    // AAA: 测试从 via 字段获取事务ID（优先路径）
    let mut request = DsqpRequest::default();
    request.via.insert("transaction_id".to_string(), "txn_12345".to_string());

    let tx_id = request.transaction_id();

    assert_eq!(tx_id, Some("txn_12345"));
}

#[test]
fn transaction_id_from_data_fallback() {
    // AAA: 测试从 data.transaction_id 获取事务ID（兼容路径）
    let mut request = DsqpRequest::default();
    request.data = json!({"transaction_id": "txn_67890"}).into();

    let tx_id = request.transaction_id();

    assert_eq!(tx_id, Some("txn_67890"));
}

#[test]
fn transaction_id_via_priority_over_data() {
    // AAA: 测试 via 优先于 data.transaction_id
    let mut request = DsqpRequest::default();
    request.via.insert("transaction_id".to_string(), "txn_via".to_string());
    request.data = json!({"transaction_id": "txn_data"}).into();

    let tx_id = request.transaction_id();

    assert_eq!(tx_id, Some("txn_via"), "via should take priority over data");
}

#[test]
fn transaction_id_none_when_missing() {
    // AAA: 测试两个路径都不存在时返回 None
    let request = DsqpRequest::default();

    let tx_id = request.transaction_id();

    assert!(tx_id.is_none());
}

#[test]
fn transaction_id_data_non_string_value() {
    // AAA: 测试 data.transaction_id 为非字符串值时返回 None
    let mut request = DsqpRequest::default();
    request.data = json!({"transaction_id": 12345}).into();

    let tx_id = request.transaction_id();

    assert!(tx_id.is_none(), "Non-string transaction_id should return None");
}

// =========================================================================
// data_map() 方法测试
// =========================================================================

#[test]
fn data_map_from_object() {
    // AAA: 测试从 Object 获取 HashMap（主要路径）
    let mut request = DsqpRequest::default();
    request.data = json!({
        "name": "Alice",
        "age": 30,
        "email": "alice@example.com"
    }).into();

    let map = request.data_map();

    assert_eq!(map.len(), 3);
    assert_eq!(map.get("name").unwrap().as_str(), Some("Alice"));
    assert_eq!(map.get("age").unwrap().as_i64(), Some(30));
    assert_eq!(map.get("email").unwrap().as_str(), Some("alice@example.com"));
}

#[test]
fn data_map_from_array_first_element() {
    // AAA: 测试从数组第一个元素获取 HashMap
    let mut request = DsqpRequest::default();
    request.data = json!([
        {"id": 1, "name": "Alice"},
        {"id": 2, "name": "Bob"}
    ]).into();

    let map = request.data_map();

    assert_eq!(map.len(), 2);
    assert_eq!(map.get("id").unwrap().as_i64(), Some(1));
    assert_eq!(map.get("name").unwrap().as_str(), Some("Alice"));
}

#[test]
fn data_map_from_empty_array() {
    // AAA: 测试空数组返回空 HashMap
    let mut request = DsqpRequest::default();
    request.data = json!([]).into();

    let map = request.data_map();

    assert_eq!(map.len(), 0);
}

#[test]
fn data_map_from_non_object_array_element() {
    // AAA: 测试数组第一个元素非对象时返回空 HashMap
    let mut request = DsqpRequest::default();
    request.data = json!([123, "string", true]).into();

    let map = request.data_map();

    assert_eq!(map.len(), 0);
}

#[test]
fn data_map_from_non_object_non_array() {
    // AAA: 测试非对象非数组数据返回空 HashMap
    let mut request = DsqpRequest::default();
    request.data = json!("just a string").into();

    let map = request.data_map();

    assert_eq!(map.len(), 0);
}

#[test]
fn data_map_from_empty_object() {
    // AAA: 测试空对象返回空 HashMap
    let mut request = DsqpRequest::default();
    request.data = json!( {}).into();

    let map = request.data_map();

    assert_eq!(map.len(), 0);
}

// =========================================================================
// data_array() 方法测试
// =========================================================================

#[test]
fn data_array_from_array() {
    // AAA: 测试从数组获取 Vec<HashMap>（主要路径）
    let mut request = DsqpRequest::default();
    request.data = json!([
        {"id": 1, "name": "Alice"},
        {"id": 2, "name": "Bob"},
        {"id": 3, "name": "Charlie"}
    ]).into();

    let array = request.data_array();

    assert_eq!(array.len(), 3);
    assert_eq!(array[0].get("id").unwrap().as_i64(), Some(1));
    assert_eq!(array[1].get("id").unwrap().as_i64(), Some(2));
    assert_eq!(array[2].get("id").unwrap().as_i64(), Some(3));
}

#[test]
fn data_array_from_single_object() {
    // AAA: 测试从单个对象获取包含一个元素的 Vec
    let mut request = DsqpRequest::default();
    request.data = json!({"id": 1, "name": "Single"}).into();

    let array = request.data_array();

    assert_eq!(array.len(), 1);
    assert_eq!(array[0].get("id").unwrap().as_i64(), Some(1));
    assert_eq!(array[0].get("name").unwrap().as_str(), Some("Single"));
}

#[test]
fn data_array_from_empty_object() {
    // AAA: 测试空对象返回空 Vec
    let mut request = DsqpRequest::default();
    request.data = json!( {}).into();

    let array = request.data_array();

    assert_eq!(array.len(), 0);
}

#[test]
fn data_array_from_non_object_array_elements() {
    // AAA: 测试数组中包含非对象元素时过滤掉
    let mut request = DsqpRequest::default();
    request.data = json!([
        {"id": 1},
        "string element",
        123,
        {"id": 2}
    ]).into();

    let array = request.data_array();

    assert_eq!(array.len(), 2); // 只保留对象元素
    assert_eq!(array[0].get("id").unwrap().as_i64(), Some(1));
    assert_eq!(array[1].get("id").unwrap().as_i64(), Some(2));
}

#[test]
fn data_array_from_empty_array() {
    // AAA: 测试空数组返回空 Vec
    let mut request = DsqpRequest::default();
    request.data = json!([]).into();

    let array = request.data_array();

    assert_eq!(array.len(), 0);
}

#[test]
fn data_array_from_non_array_non_object() {
    // AAA: 测试非数组非对象数据返回空 Vec
    let mut request = DsqpRequest::default();
    request.data = json!("just a string").into();

    let array = request.data_array();

    assert_eq!(array.len(), 0);
}

// =========================================================================
// is_bulk() 方法测试
// =========================================================================

#[test]
fn is_bulk_true_for_array() {
    // AAA: 测试数组数据判定为批量操作
    let mut request = DsqpRequest::default();
    request.data = json!([{"id": 1}, {"id": 2}]).into();

    assert!(request.is_bulk());
}

#[test]
fn is_bulk_false_for_object() {
    // AAA: 测试对象数据判定为单条操作
    let mut request = DsqpRequest::default();
    request.data = json!({"id": 1}).into();

    assert!(!request.is_bulk());
}

#[test]
fn is_bulk_false_for_primitive() {
    // AAA: 测试原始类型数据判定为非批量
    let mut request = DsqpRequest::default();
    request.data = json!("string").into();

    assert!(!request.is_bulk());
}

#[test]
fn is_bulk_false_for_null() {
    // AAA: 测试 null 值判定为非批量
    let mut request = DsqpRequest::default();
    request.data = json!(null).into();

    assert!(!request.is_bulk());
}

#[test]
fn is_bulk_true_for_empty_array() {
    // AAA: 测试空数组判定为批量操作
    let mut request = DsqpRequest::default();
    request.data = json!([]).into();

    assert!(request.is_bulk(), "Empty array should still be considered bulk");
}

// =========================================================================
// proptest 不变量（铁律 29）
// =========================================================================

use proptest::prelude::*;

proptest! {
    /// 不变量：data_map 和 data_array 对同一数据的一致性
    #[test]
    fn prop_data_map_array_consistency(
        obj_count in 1usize..10usize,
    ) {
        // 创建对象数组
        let mut request = DsqpRequest::default();
        let mut objects = vec![];
        for i in 0..obj_count {
            objects.push(json!({"id": i, "value": i * 2}));
        }
        request.data = serde_json::Value::Array(objects.into_iter().map(|v| v).collect());

        // 验证一致性
        let map = request.data_map();
        let array = request.data_array();

        prop_assert!(array.len() >= obj_count);
        prop_assert!(map.contains_key("id") || obj_count == 0);
    }

    /// 不变量：is_bulk 与 data 类型的一致性
    #[test]
    fn prop_is_bulk_consistency(is_array in proptest::bool::ANY) {
        let mut request = DsqpRequest::default();

        if is_array {
            request.data = serde_json::Value::Array(vec![]);
            prop_assert!(request.is_bulk());
        } else {
            request.data = serde_json::Value::Object(serde_json::Map::new());
            prop_assert!(!request.is_bulk());
        }
    }

    /// 不变量：transaction_id 优先级一致性
    #[test]
    fn prop_transaction_id_priority(
        has_via in proptest::bool::ANY,
        has_data in proptest::bool::ANY,
    ) {
        let mut request = DsqpRequest::default();

        if has_via {
            request.via.insert("transaction_id".to_string(), "via_txn".to_string());
        }
        if has_data {
            request.data = json!({"transaction_id": "data_txn"}).into();
        }

        let tx_id = request.transaction_id();

        if has_via {
            prop_assert_eq!(tx_id, Some("via_txn"));
        } else if has_data {
            prop_assert_eq!(tx_id, Some("data_txn"));
        } else {
            prop_assert!(tx_id.is_none());
        }
    }
}

// =========================================================================
// 边界条件和特殊情况
// =========================================================================

#[test]
fn transaction_id_empty_string() {
    // 测试空字符串事务ID
    let mut request = DsqpRequest::default();
    request.via.insert("transaction_id".to_string(), String::new());

    let tx_id = request.transaction_id();

    assert_eq!(tx_id, Some(""));
}

#[test]
fn data_map_nested_structures() {
    // 测试嵌套结构的数据映射
    let mut request = DsqpRequest::default();
    request.data = json!({
        "user": {
            "name": "Alice",
            "age": 30
        },
        "metadata": {
            "created": "2023-01-01",
            "updated": "2023-01-02"
        }
    }).into();

    let map = request.data_map();

    assert_eq!(map.len(), 2);
    assert!(map.get("user").unwrap().is_object());
    assert!(map.get("metadata").unwrap().is_object());
}

#[test]
fn data_array_large_array() {
    // 测试大数组的处理
    let mut request = DsqpRequest::default();
    let large_array: Vec<serde_json::Value> = (0..1000)
        .map(|i| json!({"id": i, "value": i * 2}))
        .collect();
    request.data = serde_json::Value::Array(large_array);

    let array = request.data_array();

    assert_eq!(array.len(), 1000);
    assert_eq!(array[0].get("id").unwrap().as_i64(), Some(0));
    assert_eq!(array[999].get("id").unwrap().as_i64(), Some(999));
}

#[test]
fn is_bulk_with_single_element_array() {
    // 测试单元素数组仍为批量操作
    let mut request = DsqpRequest::default();
    request.data = json!([{"id": 1}]).into();

    assert!(request.is_bulk(), "Single element array should be bulk");
}

#[test]
fn data_map_preserves_original_types() {
    // 测试数据类型保留
    let mut request = DsqpRequest::default();
    request.data = json!({
        "string": "text",
        "number": 42,
        "float": 3.14,
        "bool": true,
        "null": null,
        "array": [1, 2, 3]
    }).into();

    let map = request.data_map();

    assert_eq!(map.get("string").unwrap().as_str(), Some("text"));
    assert_eq!(map.get("number").unwrap().as_i64(), Some(42));
    assert_eq!(map.get("float").unwrap().as_f64(), Some(3.14));
    assert_eq!(map.get("bool").unwrap().as_bool(), Some(true));
    assert!(map.get("null").unwrap().is_null());
    assert!(map.get("array").unwrap().is_array());
}