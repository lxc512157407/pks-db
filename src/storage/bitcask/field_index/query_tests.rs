/// AND / OR / NOT 查询测试
///
/// 覆盖 query_and / query_or / query_not 的各种场景：
/// 多字段组合查询、空条件、无重叠结果、AND+NOT 组合、多值匹配、空索引查询等
use super::*;
use serde_json::json;
use std::collections::HashSet;

#[test]
fn test_field_index_and_query() {
    let mut mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

    let row1 = json!({"status": "active", "city": "beijing"});
    let row2 = json!({"status": "active", "city": "shanghai"});
    let row3 = json!({"status": "inactive", "city": "beijing"});

    mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 100);
    mgr.insert_record(&serde_json::to_vec(&row2).unwrap(), 200);
    mgr.insert_record(&serde_json::to_vec(&row3).unwrap(), 300);

    let result = mgr.query_and(&[("status", &json!("active")), ("city", &json!("beijing"))]);
    assert_eq!(result, HashSet::from([100]));
}

#[test]
fn test_field_index_or_query() {
    let mut mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

    let row1 = json!({"status": "active", "city": "beijing"});
    let row2 = json!({"status": "active", "city": "shanghai"});
    let row3 = json!({"status": "inactive", "city": "guangzhou"});

    mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 100);
    mgr.insert_record(&serde_json::to_vec(&row2).unwrap(), 200);
    mgr.insert_record(&serde_json::to_vec(&row3).unwrap(), 300);

    let result = mgr.query_or(&[("city", &json!("beijing")), ("city", &json!("guangzhou"))]);
    assert_eq!(result, HashSet::from([100, 300]));
}

#[test]
fn test_field_index_not_query() {
    let mut mgr = FieldIndexManager::new(&["status".into()]);

    let row1 = json!({"status": "active"});
    let row2 = json!({"status": "active"});
    let row3 = json!({"status": "inactive"});

    mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 100);
    mgr.insert_record(&serde_json::to_vec(&row2).unwrap(), 200);
    mgr.insert_record(&serde_json::to_vec(&row3).unwrap(), 300);

    let all = HashSet::from([100, 200, 300]);
    let result = mgr.query_not("status", &json!("active"), &all);
    assert_eq!(result, HashSet::from([300]));
}

#[test]
fn test_and_query_empty_result() {
    let mut mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

    let row1 = json!({"status": "active", "city": "beijing"});
    let row2 = json!({"status": "inactive", "city": "shanghai"});

    mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 100);
    mgr.insert_record(&serde_json::to_vec(&row2).unwrap(), 200);

    let result = mgr.query_and(&[("status", &json!("active")), ("city", &json!("shanghai"))]);
    assert!(result.is_empty());

    let result = mgr.query_and(&[("status", &json!("inactive")), ("city", &json!("beijing"))]);
    assert!(result.is_empty());
}

#[test]
fn test_query_and_empty_conditions() {
    let mgr = FieldIndexManager::new(&["status".into()]);
    let result = mgr.query_and(&[]);
    assert!(result.is_empty());
}

#[test]
fn test_query_or_empty_conditions() {
    let mgr = FieldIndexManager::new(&["status".into()]);
    let result = mgr.query_or(&[]);
    assert!(result.is_empty());
}

#[test]
fn test_and_query_with_no_overlap() {
    let mut mgr = FieldIndexManager::new(&["status".into(), "city".into()]);
    let row1 = json!({"status": "active", "city": "beijing"});
    let row2 = json!({"status": "inactive", "city": "shanghai"});
    mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 1);
    mgr.insert_record(&serde_json::to_vec(&row2).unwrap(), 2);

    let result = mgr.query_and(&[("status", &json!("active")), ("city", &json!("shanghai"))]);
    assert!(result.is_empty());
}

#[test]
fn test_and_not_combined_query() {
    let mut mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

    let rows = vec![
        (json!({"status": "active", "city": "beijing"}), 1u64),
        (json!({"status": "active", "city": "shanghai"}), 2),
        (json!({"status": "inactive", "city": "beijing"}), 3),
        (json!({"status": "inactive", "city": "shanghai"}), 4),
    ];
    for (row, ptr) in &rows {
        mgr.insert_record(&serde_json::to_vec(row).unwrap(), *ptr);
    }

    let and_result = mgr.query_and(&[("status", &json!("active")), ("city", &json!("beijing"))]);
    assert_eq!(and_result, HashSet::from([1]));

    let all_ptrs: HashSet<u64> = vec![1, 2, 3, 4].into_iter().collect();
    let not_result = mgr.query_not("status", &json!("active"), &all_ptrs);
    assert_eq!(not_result, HashSet::from([3, 4]));

    let combined: HashSet<u64> = and_result.intersection(&not_result).cloned().collect();
    assert!(combined.is_empty());

    let not_city = mgr.query_not("city", &json!("beijing"), &all_ptrs);
    let active = mgr.query_eq("status", &json!("active"));
    let combined2: HashSet<u64> = not_city.intersection(&active).cloned().collect();
    assert_eq!(combined2, HashSet::from([2]));
}

#[test]
fn test_multi_value_match() {
    let mut mgr = FieldIndexManager::new(&["color".into()]);

    let data = vec![
        (json!({"color": "red"}), 1u64),
        (json!({"color": "blue"}), 2),
        (json!({"color": "green"}), 3),
        (json!({"color": "red"}), 4),
        (json!({"color": "yellow"}), 5),
    ];
    for (row, ptr) in &data {
        mgr.insert_record(&serde_json::to_vec(row).unwrap(), *ptr);
    }

    let result = mgr.query_or(&[("color", &json!("red")), ("color", &json!("blue"))]);
    assert_eq!(result, HashSet::from([1, 2, 4]));

    let all = mgr.query_or(&[
        ("color", &json!("red")),
        ("color", &json!("blue")),
        ("color", &json!("green")),
        ("color", &json!("yellow")),
    ]);
    assert_eq!(all.len(), 5);
}

#[test]
fn test_empty_index_query() {
    let mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

    assert!(mgr.query_eq("status", &json!("active")).is_empty());
    assert!(mgr.query_eq("city", &json!("beijing")).is_empty());
    assert!(
        mgr.query_and(&[("status", &json!("active")), ("city", &json!("beijing"))])
            .is_empty()
    );
    assert!(
        mgr.query_or(&[("status", &json!("active")), ("city", &json!("beijing"))])
            .is_empty()
    );

    let all_ptrs: HashSet<u64> = HashSet::from([1, 2, 3]);
    assert_eq!(
        mgr.query_not("status", &json!("active"), &all_ptrs),
        all_ptrs
    );

    assert!(mgr.get_field_index("status").is_none());
    assert!(!mgr.has_field_index("status"));
}

#[test]
fn test_not_query_empty_all_ptrs() {
    let mut mgr = FieldIndexManager::new(&["status".into()]);

    let row = json!({"status": "active"});
    mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);

    let empty_ptrs: HashSet<u64> = HashSet::new();
    let result = mgr.query_not("status", &json!("active"), &empty_ptrs);
    assert!(result.is_empty());
}

#[test]
fn test_and_query_single_condition() {
    let mut mgr = FieldIndexManager::new(&["status".into()]);

    let rows = vec![
        (json!({"status": "active"}), 1u64),
        (json!({"status": "active"}), 2),
        (json!({"status": "inactive"}), 3),
    ];
    for (row, ptr) in &rows {
        mgr.insert_record(&serde_json::to_vec(row).unwrap(), *ptr);
    }

    let result = mgr.query_and(&[("status", &json!("active"))]);
    assert_eq!(result, HashSet::from([1, 2]));
}
