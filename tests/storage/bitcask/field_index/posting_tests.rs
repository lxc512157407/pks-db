/// FieldPostingIndex 单元测试
///
/// 覆盖 insert / remove / query_eq / values / len / is_empty / clear
/// 以及重复 ptr 幂等性、大量 posting 压力测试等场景。
use pks_db::storage::bitcask::field_index::posting::FieldPostingIndex;
use serde_json::json;
use std::collections::HashSet;

#[test]
fn test_field_posting_index_basic() {
    let mut idx = FieldPostingIndex::default();
    idx.insert("alice", 1);
    idx.insert("bob", 2);
    idx.insert("alice", 3);

    let result = idx.query_eq("alice");
    assert_eq!(result, HashSet::from([1, 3]));

    let result = idx.query_eq("bob");
    assert_eq!(result, HashSet::from([2]));

    let result = idx.query_eq("charlie");
    assert!(result.is_empty());
}

#[test]
fn test_field_posting_index_remove() {
    let mut idx = FieldPostingIndex::default();
    idx.insert("alice", 1);
    idx.insert("alice", 2);
    idx.remove("alice", 1);

    let result = idx.query_eq("alice");
    assert_eq!(result, HashSet::from([2]));

    // 移除最后一个后整个 posting 被清理
    idx.remove("alice", 2);
    assert!(idx.query_eq("alice").is_empty());
}

#[test]
fn test_posting_index_values() {
    let mut idx = FieldPostingIndex::default();
    idx.insert("alice", 1);
    idx.insert("bob", 2);
    idx.insert("charlie", 3);
    idx.insert("alice", 4); // 重复 key，不增加新 value

    let mut vals = idx.values();
    vals.sort();
    assert_eq!(vals, vec!["alice", "bob", "charlie"]);
}

#[test]
fn test_posting_index_len() {
    let mut idx = FieldPostingIndex::default();
    assert_eq!(idx.len(), 0);

    idx.insert("a", 1);
    assert_eq!(idx.len(), 1);

    idx.insert("a", 2);
    assert_eq!(idx.len(), 2);

    idx.insert("b", 3);
    assert_eq!(idx.len(), 3);

    idx.remove("a", 1);
    assert_eq!(idx.len(), 2);

    idx.remove("a", 2);
    assert_eq!(idx.len(), 1);

    // 移除不存在的 ptr 不影响长度
    idx.remove("a", 999);
    assert_eq!(idx.len(), 1);
}

#[test]
fn test_posting_index_is_empty() {
    let mut idx = FieldPostingIndex::default();
    assert!(idx.is_empty());

    idx.insert("x", 1);
    assert!(!idx.is_empty());

    idx.remove("x", 1);
    assert!(idx.is_empty());
}

#[test]
fn test_posting_index_clear() {
    let mut idx = FieldPostingIndex::default();
    idx.insert("a", 1);
    idx.insert("b", 2);
    idx.insert("c", 3);

    idx.clear();
    assert!(idx.is_empty());
    assert_eq!(idx.len(), 0);
    assert!(idx.values().is_empty());
    assert!(idx.query_eq("a").is_empty());
}

#[test]
fn test_posting_index_duplicate_ptr_idempotent() {
    let mut idx = FieldPostingIndex::default();
    idx.insert("alice", 42);
    idx.insert("alice", 42);
    idx.insert("alice", 42);

    assert_eq!(idx.len(), 1);
    assert_eq!(idx.query_eq("alice"), HashSet::from([42]));
}

#[test]
fn test_field_posting_index_values() {
    let mut idx = FieldPostingIndex::default();
    idx.insert("alice", 1);
    idx.insert("bob", 2);
    idx.insert("charlie", 3);
    idx.insert("alice", 4);
    let mut vals = idx.values();
    vals.sort();
    assert_eq!(vals, vec!["alice", "bob", "charlie"]);
}

#[test]
fn test_field_posting_index_len_and_empty() {
    let mut idx = FieldPostingIndex::default();
    assert!(idx.is_empty());
    assert_eq!(idx.len(), 0);
    idx.insert("alice", 1);
    idx.insert("alice", 2);
    idx.insert("bob", 3);
    assert!(!idx.is_empty());
    assert_eq!(idx.len(), 3);
    idx.remove("alice", 1);
    idx.remove("alice", 2);
    idx.remove("bob", 3);
    assert!(idx.is_empty());
}

#[test]
fn test_field_posting_index_clear() {
    let mut idx = FieldPostingIndex::default();
    idx.insert("alice", 1);
    idx.insert("bob", 2);
    idx.clear();
    assert!(idx.is_empty());
    assert!(idx.query_eq("alice").is_empty());
    assert!(idx.query_eq("bob").is_empty());
}

#[test]
fn test_field_posting_index_duplicate_ptr() {
    let mut idx = FieldPostingIndex::default();
    idx.insert("alice", 1);
    idx.insert("alice", 1);
    idx.insert("alice", 1);
    let result = idx.query_eq("alice");
    assert_eq!(result.len(), 1);
    assert!(result.contains(&1));
}

#[test]
fn test_posting_contains_nonexistent_value() {
    let mut idx = FieldPostingIndex::default();
    idx.insert("alice", 1);
    idx.insert("bob", 2);

    assert!(!idx.query_eq("alice").is_empty());
    assert!(!idx.query_eq("bob").is_empty());
    assert!(idx.query_eq("charlie").is_empty());
    assert!(idx.query_eq("").is_empty());

    idx.remove("alice", 1);
    assert!(idx.query_eq("alice").is_empty());
}

#[test]
fn test_large_posting_stress() {
    let mut idx = FieldPostingIndex::default();

    let n = 10_000u64;
    for i in 0..n {
        idx.insert("bulk", i);
    }
    assert_eq!(idx.len(), n as usize);
    let result = idx.query_eq("bulk");
    assert_eq!(result.len(), n as usize);

    // 移除一半
    for i in 0..n / 2 {
        idx.remove("bulk", i);
    }
    assert_eq!(idx.len(), (n / 2) as usize);

    let remaining = idx.query_eq("bulk");
    assert!(remaining.iter().all(|&p| p >= n / 2));

    idx.clear();
    assert!(idx.is_empty());
    assert_eq!(idx.len(), 0);
}

#[test]
fn test_posting_index_many_values_stats() {
    let mut idx = FieldPostingIndex::default();

    for v in 0..100u64 {
        let key = format!("val_{}", v);
        idx.insert(&key, v * 3);
        idx.insert(&key, v * 3 + 1);
        idx.insert(&key, v * 3 + 2);
    }

    assert_eq!(idx.len(), 300);
    let vals = idx.values();
    assert_eq!(vals.len(), 100);

    for v in 0..100u64 {
        let key = format!("val_{}", v);
        let result = idx.query_eq(&key);
        assert_eq!(result.len(), 3);
    }
}

#[test]
fn test_double_remove_safety() {
    let mut idx = FieldPostingIndex::default();
    idx.insert("alice", 42);
    idx.insert("alice", 43);

    idx.remove("alice", 42);
    assert_eq!(idx.len(), 1);

    idx.remove("alice", 42);
    assert_eq!(idx.len(), 1);

    idx.remove("nonexistent", 99);
    assert_eq!(idx.len(), 1);

    idx.remove("alice", 43);
    assert!(idx.is_empty());
}
