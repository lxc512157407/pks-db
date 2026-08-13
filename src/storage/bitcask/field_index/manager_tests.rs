use super::normalize::normalize_field_value;
/// FieldIndexManager 基础 CRUD 测试 + normalize_field_value 测试
///
/// 覆盖 insert_record / remove_record / remove_by_ptr / rebuild_from_records /
/// has_field_index / indexed_fields / get_field_index / clear /
/// 空/非对象 JSON 安全性 / normalize 边界情况
use super::*;
use serde_json::json;
use std::collections::HashSet;

#[test]
fn test_field_index_manager_insert_and_query() {
    let mut mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

    let row1 = json!({"status": "active", "city": "beijing", "age": 25});
    let row2 = json!({"status": "active", "city": "shanghai", "age": 30});
    let row3 = json!({"status": "inactive", "city": "beijing", "age": 35});

    mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 100);
    mgr.insert_record(&serde_json::to_vec(&row2).unwrap(), 200);
    mgr.insert_record(&serde_json::to_vec(&row3).unwrap(), 300);

    let result = mgr.query_eq("status", &json!("active"));
    assert_eq!(result, HashSet::from([100, 200]));

    let result = mgr.query_eq("city", &json!("beijing"));
    assert_eq!(result, HashSet::from([100, 300]));

    let result = mgr.query_eq("age", &json!(25));
    assert!(result.is_empty());
}

#[test]
fn test_field_index_remove_by_ptr() {
    let mut mgr = FieldIndexManager::new(&["status".into()]);

    let row1 = json!({"status": "active"});
    mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 100);
    mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 200);

    mgr.remove_by_ptr(100);

    let result = mgr.query_eq("status", &json!("active"));
    assert_eq!(result, HashSet::from([200]));
}

#[test]
fn test_field_index_rebuild() {
    let mut mgr = FieldIndexManager::new(&["status".into()]);

    let row1 = json!({"status": "active"});
    mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 100);

    let row2 = json!({"status": "inactive"});
    let records = vec![
        (serde_json::to_vec(&row1).unwrap(), 10u64),
        (serde_json::to_vec(&row2).unwrap(), 20u64),
    ];
    mgr.rebuild_from_records(&records);

    let result = mgr.query_eq("status", &json!("active"));
    assert_eq!(result, HashSet::from([10]));

    let result = mgr.query_eq("status", &json!("inactive"));
    assert_eq!(result, HashSet::from([20]));

    let result = mgr.query_eq("status", &json!("active"));
    assert!(!result.contains(&100));
}

#[allow(clippy::approx_constant)]
#[test]
fn test_normalize_field_value() {
    assert_eq!(normalize_field_value(&json!("hello")), "hello");
    assert_eq!(normalize_field_value(&json!(42)), "42");
    assert_eq!(normalize_field_value(&json!(true)), "true");
    assert_eq!(normalize_field_value(&json!(null)), "null");
    let norm = normalize_field_value(&json!(3.14));
    assert!(norm.starts_with("3.14"));
}

#[test]
fn test_manager_has_field_index() {
    let mut mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

    assert!(!mgr.has_field_index("status"));

    let row = json!({"status": "active", "city": "beijing"});
    mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);
    assert!(mgr.has_field_index("status"));
    assert!(mgr.has_field_index("city"));
    assert!(!mgr.has_field_index("age"));
}

#[test]
fn test_manager_indexed_fields() {
    let mgr = FieldIndexManager::new(&["a".into(), "b".into(), "c".into()]);
    let mut fields = mgr.indexed_fields();
    fields.sort();
    assert_eq!(fields, vec!["a", "b", "c"]);
}

#[test]
fn test_manager_get_field_index() {
    let mut mgr = FieldIndexManager::new(&["status".into()]);

    assert!(mgr.get_field_index("status").is_none());

    let row = json!({"status": "active"});
    mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);
    assert!(mgr.get_field_index("status").is_some());
    assert!(mgr.get_field_index("age").is_none());
}

#[test]
fn test_manager_clear() {
    let mut mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

    let row1 = json!({"status": "active", "city": "beijing"});
    let row2 = json!({"status": "inactive", "city": "shanghai"});
    mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 100);
    mgr.insert_record(&serde_json::to_vec(&row2).unwrap(), 200);

    mgr.clear();

    assert!(mgr.query_eq("status", &json!("active")).is_empty());
    assert!(mgr.query_eq("city", &json!("beijing")).is_empty());
    assert!(!mgr.indexed_fields().is_empty());
}

#[test]
fn test_manager_insert_empty_json() {
    let mut mgr = FieldIndexManager::new(&["status".into()]);
    mgr.insert_record(&[], 1);
    assert!(mgr.query_eq("status", &json!("active")).is_empty());
}

#[test]
fn test_manager_insert_non_object_json() {
    let mut mgr = FieldIndexManager::new(&["status".into()]);
    let arr = serde_json::to_vec(&json!([1, 2, 3])).unwrap();
    mgr.insert_record(&arr, 1);
    let s = serde_json::to_vec(&json!("just a string")).unwrap();
    mgr.insert_record(&s, 2);
    let n = serde_json::to_vec(&json!(null)).unwrap();
    mgr.insert_record(&n, 3);

    assert!(mgr.query_eq("status", &json!(1)).is_empty());
}

#[allow(clippy::approx_constant)]
#[test]
fn test_normalize_field_value_edge_cases() {
    assert_eq!(normalize_field_value(&json!(0.0)), "0");
    assert_eq!(normalize_field_value(&json!(-42)), "-42");
    assert_eq!(
        normalize_field_value(&json!(-3.14)),
        normalize_field_value(&json!(-3.14))
    );
    assert_eq!(normalize_field_value(&json!("")), "");
    let nested = normalize_field_value(&json!({"a": 1}));
    assert!(nested.contains("a"));
    let arr = normalize_field_value(&json!([1, 2, 3]));
    assert!(arr.contains("1"));
}

#[test]
fn test_manager_remove_record() {
    let mut mgr = FieldIndexManager::new(&["status".into()]);

    let row1 = json!({"status": "active"});
    let row2 = json!({"status": "active"});
    let row3 = json!({"status": "inactive"});

    mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 100);
    mgr.insert_record(&serde_json::to_vec(&row2).unwrap(), 200);
    mgr.insert_record(&serde_json::to_vec(&row3).unwrap(), 300);

    mgr.remove_record(&serde_json::to_vec(&row1).unwrap(), 100);

    let result = mgr.query_eq("status", &json!("active"));
    assert_eq!(result, HashSet::from([200]));

    let result = mgr.query_eq("status", &json!("inactive"));
    assert_eq!(result, HashSet::from([300]));
}
