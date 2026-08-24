use super::normalize::normalize_field_value;
/// FieldIndexManager 扩展测试 + normalize_field_value 边界测试
///
/// 覆盖多字段索引、反向索引移除、has_field_index / indexed_fields /
/// get_field_index / clear 验证、normalize 大数/边界值、空索引字段配置等
use super::*;
use serde_json::json;
use std::collections::HashSet;

#[test]
fn test_manager_multiple_indexed_fields_same_record() {
    let mut mgr = FieldIndexManager::new(&["status".into(), "city".into(), "role".into()]);

    let row = json!({"status": "active", "city": "beijing", "role": "admin", "age": 25});
    mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 42);

    assert_eq!(
        mgr.query_eq("status", &json!("active")),
        HashSet::from([42])
    );
    assert_eq!(mgr.query_eq("city", &json!("beijing")), HashSet::from([42]));
    assert_eq!(mgr.query_eq("role", &json!("admin")), HashSet::from([42]));
    assert!(mgr.query_eq("age", &json!(25)).is_empty());
}

#[test]
fn test_manager_remove_nonexistent_record() {
    let mut mgr = FieldIndexManager::new(&["status".into()]);

    let row = json!({"status": "active"});
    mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 100);

    let ghost = json!({"status": "ghost"});
    mgr.remove_record(&serde_json::to_vec(&ghost).unwrap(), 999);

    assert_eq!(
        mgr.query_eq("status", &json!("active")),
        HashSet::from([100])
    );
}

#[test]
fn test_manager_remove_by_ptr_multi_field() {
    let mut mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

    let row1 = json!({"status": "active", "city": "beijing"});
    let row2 = json!({"status": "active", "city": "shanghai"});
    mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 1);
    mgr.insert_record(&serde_json::to_vec(&row2).unwrap(), 2);

    mgr.remove_by_ptr(1);

    assert_eq!(mgr.query_eq("status", &json!("active")), HashSet::from([2]));
    assert!(mgr.query_eq("city", &json!("beijing")).is_empty());
    assert_eq!(mgr.query_eq("city", &json!("shanghai")), HashSet::from([2]));
}

#[test]
fn test_field_index_manager_has_field_index() {
    let mgr = FieldIndexManager::new(&["status".into(), "city".into()]);
    assert!(!mgr.has_field_index("status"));
    assert!(!mgr.has_field_index("city"));
    assert!(!mgr.has_field_index("age"));
}

#[test]
fn test_field_index_manager_indexed_fields() {
    let mgr = FieldIndexManager::new(&["status".into(), "city".into(), "country".into()]);
    let mut fields = mgr.indexed_fields();
    fields.sort();
    assert_eq!(fields, vec!["city", "country", "status"]);
}

#[test]
fn test_field_index_manager_get_field_index() {
    let mut mgr = FieldIndexManager::new(&["status".into()]);
    assert!(mgr.get_field_index("status").is_none());
    let row = json!({"status": "active"});
    mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);
    assert!(mgr.get_field_index("status").is_some());
    assert!(mgr.get_field_index("nonexistent").is_none());
}

#[test]
fn test_field_index_manager_clear() {
    let mut mgr = FieldIndexManager::new(&["status".into()]);
    let row = json!({"status": "active"});
    mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);
    assert!(!mgr.get_field_index("status").unwrap().is_empty());
    mgr.clear();
    assert!(mgr.get_field_index("status").unwrap().is_empty());
}

#[test]
fn test_field_index_manager_empty_json() {
    let mut mgr = FieldIndexManager::new(&["status".into()]);
    mgr.insert_record(&[], 1);
    mgr.insert_record(&serde_json::to_vec(&json!("just a string")).unwrap(), 2);
    mgr.insert_record(&serde_json::to_vec(&json!([1, 2, 3])).unwrap(), 3);
    assert!(mgr.query_eq("status", &json!("active")).is_empty());
}

#[allow(clippy::approx_constant)]
#[test]
fn test_normalize_edge_cases() {
    assert_eq!(normalize_field_value(&json!(0)), "0");
    assert_eq!(normalize_field_value(&json!(-42)), "-42");
    assert_eq!(normalize_field_value(&json!(0.0)), "0");
    assert_eq!(
        normalize_field_value(&json!(-3.14)).starts_with("-3.14"),
        true
    );
    assert_eq!(normalize_field_value(&json!("")), "");
    let arr = normalize_field_value(&json!([1, 2, 3]));
    assert!(arr.starts_with("["));
    let obj = normalize_field_value(&json!({"key": "value"}));
    assert!(obj.starts_with("{"));
}

#[test]
fn test_field_index_manager_remove_record() {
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

#[test]
fn test_multiple_indexed_fields_same_record() {
    let mut mgr = FieldIndexManager::new(&["status".into(), "city".into(), "country".into()]);
    let row = json!({"status": "active", "city": "beijing", "country": "CN", "age": 25});
    mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);

    assert_eq!(mgr.query_eq("status", &json!("active")), HashSet::from([1]));
    assert_eq!(mgr.query_eq("city", &json!("beijing")), HashSet::from([1]));
    assert_eq!(mgr.query_eq("country", &json!("CN")), HashSet::from([1]));
    assert!(mgr.query_eq("age", &json!(25)).is_empty());
}

#[test]
fn test_normalize_large_numbers() {
    assert_eq!(
        normalize_field_value(&json!(u64::MAX)),
        u64::MAX.to_string()
    );
    assert_eq!(
        normalize_field_value(&json!(i64::MIN)),
        i64::MIN.to_string()
    );
    assert_eq!(
        normalize_field_value(&json!(i64::MAX)),
        i64::MAX.to_string()
    );

    let norm = normalize_field_value(&json!(1.0));
    assert_eq!(norm, "1");

    let norm = normalize_field_value(&json!(100.0));
    assert_eq!(norm, "100");

    let norm = normalize_field_value(&json!(0.123));
    assert!(norm.starts_with("0.123"));
}

#[test]
fn test_no_indexed_fields_configured() {
    let mut mgr = FieldIndexManager::new(&[]);

    let row = json!({"status": "active", "city": "beijing"});
    mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);

    assert!(mgr.query_eq("status", &json!("active")).is_empty());
    assert!(mgr.query_eq("city", &json!("beijing")).is_empty());
    assert!(mgr.indexed_fields().is_empty());
    assert!(mgr.get_field_index("status").is_none());
}

#[test]
fn test_remove_record_ignores_non_indexed_fields() {
    let mut mgr = FieldIndexManager::new(&["status".into()]);

    let row = json!({"status": "active", "city": "beijing"});
    mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);

    mgr.remove_record(&serde_json::to_vec(&row).unwrap(), 1);

    assert!(mgr.query_eq("status", &json!("active")).is_empty());
}
