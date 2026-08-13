/// 压力测试与边界场景测试
///
/// 覆盖大量记录、多字段索引压力测试、索引合并重建、
/// 统计信息、布尔/null 索引、不同数据类型精确匹配等
use super::*;
use serde_json::json;
use std::collections::HashSet;

#[test]
fn test_manager_large_number_of_records() {
    let mut mgr = FieldIndexManager::new(&["status".into()]);

    let n = 1000u64;
    for i in 0..n {
        let status = if i % 2 == 0 { "even" } else { "odd" };
        let row = json!({"status": status});
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), i);
    }

    let evens = mgr.query_eq("status", &json!("even"));
    assert_eq!(evens.len(), 500);

    let odds = mgr.query_eq("status", &json!("odd"));
    assert_eq!(odds.len(), 500);

    let all = mgr.query_or(&[("status", &json!("even")), ("status", &json!("odd"))]);
    assert_eq!(all.len(), 1000);

    let none = mgr.query_and(&[("status", &json!("even")), ("status", &json!("odd"))]);
    assert!(none.is_empty());
}

#[test]
fn test_exact_match_different_value_types() {
    let mut mgr =
        FieldIndexManager::new(&["name".into(), "age".into(), "active".into(), "score".into()]);

    let row = json!({"name": "alice", "age": 25, "active": true, "score": 99.5});
    mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);

    assert_eq!(mgr.query_eq("name", &json!("alice")), HashSet::from([1]));
    assert!(mgr.query_eq("name", &json!("Ali")).is_empty());

    assert_eq!(mgr.query_eq("age", &json!(25)), HashSet::from([1]));
    assert!(mgr.query_eq("age", &json!(26)).is_empty());

    assert_eq!(mgr.query_eq("active", &json!(true)), HashSet::from([1]));
    assert!(mgr.query_eq("active", &json!(false)).is_empty());

    assert_eq!(mgr.query_eq("score", &json!(99.5)), HashSet::from([1]));
    assert!(mgr.query_eq("score", &json!(99.6)).is_empty());
}

#[test]
fn test_index_merge_via_rebuild() {
    let mut mgr = FieldIndexManager::new(&["status".into()]);

    let batch1: Vec<(Vec<u8>, u64)> = (0..50u64)
        .map(|i| {
            let status = if i % 2 == 0 { "even" } else { "odd" };
            let row = json!({"status": status});
            (serde_json::to_vec(&row).unwrap(), i)
        })
        .collect();
    mgr.rebuild_from_records(&batch1);
    assert_eq!(mgr.query_eq("status", &json!("even")).len(), 25);
    assert_eq!(mgr.query_eq("status", &json!("odd")).len(), 25);

    let batch2: Vec<(Vec<u8>, u64)> = (100..200u64)
        .map(|i| {
            let status = if i % 3 == 0 { "div3" } else { "other" };
            let row = json!({"status": status});
            (serde_json::to_vec(&row).unwrap(), i)
        })
        .collect();
    mgr.rebuild_from_records(&batch2);

    assert!(mgr.query_eq("status", &json!("even")).is_empty());
    assert!(mgr.query_eq("status", &json!("odd")).is_empty());
    let div3_count = mgr.query_eq("status", &json!("div3")).len();
    assert!(div3_count > 0);
    let other_count = mgr.query_eq("status", &json!("other")).len();
    assert_eq!(div3_count + other_count, 100);
}

#[test]
fn test_index_stats() {
    let mut mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

    let rows = vec![
        (json!({"status": "active", "city": "beijing"}), 1u64),
        (json!({"status": "active", "city": "shanghai"}), 2),
        (json!({"status": "inactive", "city": "beijing"}), 3),
        (json!({"status": "pending", "city": "shenzhen"}), 4),
    ];
    for (row, ptr) in &rows {
        mgr.insert_record(&serde_json::to_vec(row).unwrap(), *ptr);
    }

    let status_idx = mgr.get_field_index("status").unwrap();
    assert_eq!(status_idx.len(), 4);
    assert_eq!(status_idx.values().len(), 3);

    let city_idx = mgr.get_field_index("city").unwrap();
    assert_eq!(city_idx.len(), 4);
    let mut city_vals = city_idx.values();
    city_vals.sort();
    assert_eq!(city_vals, vec!["beijing", "shanghai", "shenzhen"]);
}

#[test]
fn test_bool_and_null_indexing() {
    let mut mgr = FieldIndexManager::new(&["verified".into(), "deleted_at".into()]);

    let rows = vec![
        (json!({"verified": true, "deleted_at": null}), 1u64),
        (json!({"verified": false, "deleted_at": null}), 2),
        (json!({"verified": true, "deleted_at": "2024-01-01"}), 3),
        (json!({"verified": false, "deleted_at": null}), 4),
    ];
    for (row, ptr) in &rows {
        mgr.insert_record(&serde_json::to_vec(row).unwrap(), *ptr);
    }

    assert_eq!(
        mgr.query_eq("verified", &json!(true)),
        HashSet::from([1, 3])
    );
    assert_eq!(
        mgr.query_eq("verified", &json!(false)),
        HashSet::from([2, 4])
    );

    assert_eq!(
        mgr.query_eq("deleted_at", &json!(null)),
        HashSet::from([1, 2, 4])
    );
    assert_eq!(
        mgr.query_eq("deleted_at", &json!("2024-01-01")),
        HashSet::from([3])
    );
}

#[test]
fn test_manager_many_fields_stress() {
    let fields: Vec<String> = (0..20).map(|i| format!("field_{}", i)).collect();
    let mut mgr = FieldIndexManager::new(&fields);

    for i in 0..200u64 {
        let mut map = serde_json::Map::new();
        for f in 0..20 {
            map.insert(format!("field_{}", f), json!(format!("val_{}", i % 5)));
        }
        let row = serde_json::Value::Object(map);
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), i);
    }

    for f in 0..20 {
        let field = format!("field_{}", f);
        let idx = mgr.get_field_index(&field).unwrap();
        assert_eq!(idx.len(), 200);
        assert_eq!(idx.values().len(), 5);
    }

    let result = mgr.query_and(&[("field_0", &json!("val_0")), ("field_1", &json!("val_0"))]);
    assert_eq!(result.len(), 40);
}
