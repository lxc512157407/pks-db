/// 覆盖率驱动测试：src/protocol/request.rs
///
/// 覆盖 DsqpRequest 的 4 个方法全部分支：
/// - transaction_id(): via 有/无 + data fallback + 均无
/// - data_map(): Object / Array 首元素为 Object / 空数组 / 首元素非 Object / 标量
/// - data_array(): Array 含多个 Object / Array 含非 Object 元素 / 非空 Object / 空对象 / 标量
/// - is_bulk(): Array / 非 Array
/// + Default::default() 逐字段精确断言
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;

// =========================================================================
// Default 实现
// =========================================================================

#[test]
fn default_operation_is_select() {
    let req = DsqpRequest::default();
    assert_eq!(req.operation, DsqpOperation::Select);
}

#[test]
fn default_table_is_empty() {
    let req = DsqpRequest::default();
    assert!(req.table.is_empty());
}

#[test]
fn default_data_is_empty_object() {
    let req = DsqpRequest::default();
    assert!(req.data.is_object());
    assert!(req.data.as_object().unwrap().is_empty());
}

#[test]
fn default_collections_are_empty() {
    let req = DsqpRequest::default();
    assert!(req.filters.is_empty());
    assert!(req.fields.is_empty());
    assert!(req.via.is_empty());
    assert!(req.order_by.is_empty());
    assert!(req.sensitive.is_empty());
    assert!(req.steps.is_empty());
    assert!(req.compensations.is_empty());
    assert!(req.on_error.is_empty());
    assert!(req.pipeline_steps.is_empty());
}

#[test]
fn default_optionals_are_none() {
    let req = DsqpRequest::default();
    assert!(req.pagination.is_none());
    assert!(req.aggregate.is_none());
    assert!(req.vector.is_none());
    assert!(req.vector_normalized.is_none());
    assert!(req.top_k.is_none());
    assert!(req.score_threshold.is_none());
    assert!(req.filter_id.is_none());
    assert!(req.query_text.is_none());
    assert!(req.rrf_k.is_none());
    assert!(req.since.is_none());
    assert!(req.ttl.is_none());
    assert!(req.dedup_threshold.is_none());
    assert!(req.src.is_none());
    assert!(req.dst.is_none());
    assert!(req.weight.is_none());
    assert!(req.node.is_none());
    assert!(req.key.is_none());
    assert!(req.value.is_none());
    assert!(req.tune_rounds.is_none());
    assert!(req.subject.is_none());
    assert!(req.predicate.is_none());
    assert!(req.object.is_none());
    assert!(req.predicates.is_none());
    assert!(req.max_depth.is_none());
    assert!(req.column.is_none());
    assert!(req.agg_type.is_none());
    assert!(req.filter_op.is_none());
    assert!(req.filter_value.is_none());
    assert!(req.backup_path.is_none());
    assert!(req.vector_field.is_none());
    assert!(req.join_type.is_none());
    assert!(req.dry_run.is_none());
    assert!(req.explain.is_none());
    assert!(req.trace_id.is_none());
    assert!(req.idempotency_key.is_none());
    assert!(req.confirm.is_none());
    assert!(req.scope.is_none());
    assert!(req.budget.is_none());
    assert!(req.pipeline_steps_parallel.is_none());
    assert!(req.response_template.is_none());
}

#[test]
fn default_distinct_is_false() {
    let req = DsqpRequest::default();
    assert!(!req.distinct);
}

// =========================================================================
// transaction_id()
// =========================================================================

#[test]
fn transaction_id_from_via_map() {
    let mut req = DsqpRequest::default();
    req.via.insert("transaction_id".into(), "tx-123".into());
    assert_eq!(req.transaction_id(), Some("tx-123"));
}

#[test]
fn transaction_id_fallback_to_data() {
    let mut req = DsqpRequest::default();
    req.data = json!({"transaction_id": "tx-from-data"});
    assert_eq!(req.transaction_id(), Some("tx-from-data"));
}

#[test]
fn transaction_id_via_takes_precedence_over_data() {
    let mut req = DsqpRequest::default();
    req.via.insert("transaction_id".into(), "via-wins".into());
    req.data = json!({"transaction_id": "data-loses"});
    assert_eq!(req.transaction_id(), Some("via-wins"));
}

#[test]
fn transaction_id_returns_none_when_absent() {
    let req = DsqpRequest::default();
    assert_eq!(req.transaction_id(), None);
}

#[test]
fn transaction_id_returns_none_when_data_value_not_string() {
    let mut req = DsqpRequest::default();
    req.data = json!({"transaction_id": 12345});
    assert_eq!(req.transaction_id(), None);
}

// =========================================================================
// data_map()
// =========================================================================

#[test]
fn data_map_from_object() {
    let mut req = DsqpRequest::default();
    req.data = json!({"name": "alice", "age": 30});
    let map = req.data_map();
    assert_eq!(map.len(), 2);
    assert_eq!(map.get("name"), Some(&json!("alice")));
    assert_eq!(map.get("age"), Some(&json!(30)));
}

#[test]
fn data_map_from_array_first_element_object() {
    let mut req = DsqpRequest::default();
    req.data = json!([{"a": 1, "b": 2}, {"c": 3}]);
    let map = req.data_map();
    assert_eq!(map.len(), 2);
    assert_eq!(map.get("a"), Some(&json!(1)));
    assert_eq!(map.get("b"), Some(&json!(2)));
}

#[test]
fn data_map_from_empty_array_returns_empty() {
    let mut req = DsqpRequest::default();
    req.data = json!([]);
    let map = req.data_map();
    assert!(map.is_empty());
}

#[test]
fn data_map_from_array_first_element_not_object_returns_empty() {
    let mut req = DsqpRequest::default();
    req.data = json!(["string", {"a": 1}]);
    let map = req.data_map();
    assert!(map.is_empty());
}

#[test]
fn data_map_from_scalar_returns_empty() {
    let mut req = DsqpRequest::default();
    req.data = json!("just a string");
    let map = req.data_map();
    assert!(map.is_empty());
}

#[test]
fn data_map_from_null_returns_empty() {
    let mut req = DsqpRequest::default();
    req.data = json!(null);
    let map = req.data_map();
    assert!(map.is_empty());
}

// =========================================================================
// data_array()
// =========================================================================

#[test]
fn data_array_from_multiple_objects() {
    let mut req = DsqpRequest::default();
    req.data = json!([{"a": 1}, {"b": 2}, {"c": 3}]);
    let arr = req.data_array();
    assert_eq!(arr.len(), 3);
    assert_eq!(arr[0].get("a"), Some(&json!(1)));
    assert_eq!(arr[1].get("b"), Some(&json!(2)));
    assert_eq!(arr[2].get("c"), Some(&json!(3)));
}

#[test]
fn data_array_skips_non_object_elements() {
    let mut req = DsqpRequest::default();
    req.data = json!([{"a": 1}, "skip", 42, {"b": 2}]);
    let arr = req.data_array();
    assert_eq!(arr.len(), 2);
    assert_eq!(arr[0].get("a"), Some(&json!(1)));
    assert_eq!(arr[1].get("b"), Some(&json!(2)));
}

#[test]
fn data_array_from_non_empty_object_wraps_in_vec() {
    let mut req = DsqpRequest::default();
    req.data = json!({"x": 10});
    let arr = req.data_array();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0].get("x"), Some(&json!(10)));
}

#[test]
fn data_array_from_empty_object_returns_empty_vec() {
    let mut req = DsqpRequest::default();
    req.data = json!({});
    let arr = req.data_array();
    assert!(arr.is_empty());
}

#[test]
fn data_array_from_scalar_returns_empty_vec() {
    let mut req = DsqpRequest::default();
    req.data = json!(42);
    let arr = req.data_array();
    assert!(arr.is_empty());
}

#[test]
fn data_array_from_null_returns_empty_vec() {
    let mut req = DsqpRequest::default();
    req.data = json!(null);
    let arr = req.data_array();
    assert!(arr.is_empty());
}

#[test]
fn data_array_from_empty_array_returns_empty_vec() {
    let mut req = DsqpRequest::default();
    req.data = json!([]);
    let arr = req.data_array();
    assert!(arr.is_empty());
}

#[test]
fn data_array_all_elements_non_object_returns_empty() {
    let mut req = DsqpRequest::default();
    req.data = json!([1, "two", true, null]);
    let arr = req.data_array();
    assert!(arr.is_empty());
}

// =========================================================================
// is_bulk()
// =========================================================================

#[test]
fn is_bulk_true_for_array() {
    let mut req = DsqpRequest::default();
    req.data = json!([{"a": 1}, {"b": 2}]);
    assert!(req.is_bulk());
}

#[test]
fn is_bulk_true_for_empty_array() {
    let mut req = DsqpRequest::default();
    req.data = json!([]);
    assert!(req.is_bulk());
}

#[test]
fn is_bulk_false_for_object() {
    let mut req = DsqpRequest::default();
    req.data = json!({"a": 1});
    assert!(!req.is_bulk());
}

#[test]
fn is_bulk_false_for_scalar() {
    let mut req = DsqpRequest::default();
    req.data = json!("string");
    assert!(!req.is_bulk());
}

#[test]
fn is_bulk_false_for_null() {
    let mut req = DsqpRequest::default();
    req.data = json!(null);
    assert!(!req.is_bulk());
}

// =========================================================================
// proptest 不变量
// =========================================================================

use proptest::prelude::*;
use serde_json::Value;

proptest! {
    /// 不变量：data_map() 对 Object 输入返回与原 serde_json::Map 相同数量的键值对。
    /// 注意：重复键会被 Map 去重，因此比较去重后的数量。
    #[test]
    fn prop_data_map_object_keys_match(
        keys in proptest::collection::vec("[a-z]{1,3}", 0..10),
    ) {
        let mut map = serde_json::Map::new();
        for k in &keys {
            map.insert(k.clone(), json!(1));
        }
        let expected_len = map.len();
        let mut req = DsqpRequest::default();
        req.data = Value::Object(map);
        let result = req.data_map();
        prop_assert_eq!(result.len(), expected_len);
    }

    /// 不变量：is_bulk() 为 true 当且仅当 data 为 Array。
    #[test]
    fn prop_is_bulk_iff_array(
        is_arr in any::<bool>(),
    ) {
        let mut req = DsqpRequest::default();
        req.data = if is_arr { json!([]) } else { json!({}) };
        prop_assert_eq!(req.is_bulk(), is_arr);
    }

    /// 不变量：data_array() 对 Array 输入，长度 ≤ 原数组长度（因 filter_map 跳过非 Object）。
    #[test]
    fn prop_data_array_len_le_input_len(
        n in 0usize..20,
    ) {
        let arr: Vec<Value> = (0..n).map(|i| {
            if i % 2 == 0 {
                json!({"k": i})
            } else {
                json!(i)
            }
        }).collect();
        let mut req = DsqpRequest::default();
        req.data = Value::Array(arr);
        let result = req.data_array();
        prop_assert!(result.len() <= n);
    }
}
