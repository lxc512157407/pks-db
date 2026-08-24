use crate::storage::approx_query_cache::{ApproxQueryCache, decode_rows_binary};
use crate::storage::observer::ObserverSystem;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

fn filters(pairs: &[(&str, Value)]) -> HashMap<String, Value> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect()
}

fn row(id: i64, name: &str) -> HashMap<String, Value> {
    filters(&[("id", json!(id)), ("name", json!(name))])
}

fn rows(count: usize) -> Vec<HashMap<String, Value>> {
    (0..count)
        .map(|i| row(i as i64, &format!("n{i}")))
        .collect()
}

/// S-3 修复后每个测试持有独立 ApproxQueryCache 实例，不再需要 #[serial]
/// 或 cache_clear() 清理全局状态。

#[test]
fn max_entries_zero_does_not_store_entries() {
    let cache = ApproxQueryCache::new();
    cache.configure(60, 0);
    let observers = Arc::new(ObserverSystem::new());
    let query_filters = filters(&[("age", json!(18))]);
    let fields = vec!["id".to_string(), "name".to_string()];

    cache.put(
        observers.as_ref(),
        "approx_zero_capacity",
        &query_filters,
        &fields,
        &[],
        None,
        false,
        rows(10),
        10,
    );

    assert_eq!(cache.stats(), (0, 0));
    assert!(
        cache
            .get("approx_zero_capacity", &query_filters, &fields, &[], None, false)
            .is_none()
    );
}

#[test]
fn ttl_zero_entries_are_immediately_unavailable_and_removed_on_exact_lookup() {
    let cache = ApproxQueryCache::new();
    cache.configure(0, 10);
    let observers = Arc::new(ObserverSystem::new());
    let query_filters = filters(&[("status", json!("active"))]);
    let fields = vec!["id".to_string()];

    cache.put(
        observers.as_ref(),
        "approx_ttl_zero",
        &query_filters,
        &fields,
        &[],
        None,
        false,
        rows(10),
        10,
    );

    assert_eq!(cache.stats().0, 1);
    assert!(
        cache
            .get("approx_ttl_zero", &query_filters, &fields, &[], None, false)
            .is_none()
    );
    assert_eq!(cache.stats(), (0, 0));
}

#[test]
fn cache_put_skips_rows_with_key_longer_than_binary_format_limit() {
    let cache = ApproxQueryCache::new();
    cache.configure(60, 10);
    let observers = Arc::new(ObserverSystem::new());
    let query_filters = filters(&[("kind", json!("long_key"))]);
    let fields = vec!["id".to_string()];
    let mut oversized = HashMap::new();
    oversized.insert("k".repeat(256), json!(1));
    let data = vec![oversized; 10];

    cache.put(
        observers.as_ref(),
        "approx_long_key",
        &query_filters,
        &fields,
        &[],
        None,
        false,
        data,
        10,
    );

    assert_eq!(cache.stats(), (0, 0));
    assert!(
        cache
            .get("approx_long_key", &query_filters, &fields, &[], None, false)
            .is_none()
    );
}

#[test]
fn cache_put_skips_rows_with_value_longer_than_binary_format_limit() {
    let cache = ApproxQueryCache::new();
    cache.configure(60, 10);
    let observers = Arc::new(ObserverSystem::new());
    let query_filters = filters(&[("kind", json!("long_value"))]);
    let fields = vec!["payload".to_string()];
    let mut oversized = HashMap::new();
    oversized.insert("payload".to_string(), json!("x".repeat(65_536)));
    let data = vec![oversized; 10];

    cache.put(
        observers.as_ref(),
        "approx_long_value",
        &query_filters,
        &fields,
        &[],
        None,
        false,
        data,
        10,
    );

    assert_eq!(cache.stats(), (0, 0));
    assert!(
        cache
            .get("approx_long_value", &query_filters, &fields, &[], None, false)
            .is_none()
    );
}

#[test]
fn decode_rows_binary_rejects_truncated_field_instead_of_returning_partial_row() {
    let mut encoded = Vec::new();
    encoded.extend_from_slice(&1u32.to_le_bytes());
    encoded.extend_from_slice(&2u16.to_le_bytes());
    encoded.push(2);
    encoded.extend_from_slice(b"id");
    encoded.extend_from_slice(&1u16.to_le_bytes());
    encoded.extend_from_slice(b"1");
    encoded.push(4);
    encoded.extend_from_slice(b"name");
    encoded.extend_from_slice(&10u16.to_le_bytes());
    encoded.extend_from_slice(b"abc");

    assert!(decode_rows_binary(&encoded).is_empty());
}

#[test]
fn decode_rows_binary_rejects_declared_row_count_larger_than_available_rows() {
    let mut encoded = Vec::new();
    encoded.extend_from_slice(&2u32.to_le_bytes());
    encoded.extend_from_slice(&1u16.to_le_bytes());
    encoded.push(2);
    encoded.extend_from_slice(b"id");
    encoded.extend_from_slice(&1u16.to_le_bytes());
    encoded.extend_from_slice(b"1");

    assert!(decode_rows_binary(&encoded).is_empty());
}

#[test]
fn invalidate_table_removes_exact_and_semantic_hits_for_that_table_only() {
    let cache = ApproxQueryCache::new();
    cache.configure(60, 10);
    let observers = Arc::new(ObserverSystem::new());
    let query_filters = filters(&[("score", json!({ "$gt": 10 }))]);
    let fields = vec!["id".to_string()];

    cache.put(
        observers.as_ref(),
        "approx_invalidate_a",
        &query_filters,
        &fields,
        &[],
        None,
        false,
        rows(10),
        10,
    );
    cache.put(
        observers.as_ref(),
        "approx_invalidate_b",
        &query_filters,
        &fields,
        &[],
        None,
        false,
        rows(10),
        10,
    );

    cache.invalidate_table("approx_invalidate_a");

    assert!(
        cache
            .get("approx_invalidate_a", &query_filters, &fields, &[], None, false)
            .is_none()
    );
    assert!(
        cache
            .get("approx_invalidate_b", &query_filters, &fields, &[], None, false)
            .is_some()
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn decode_rows_binary_never_panics_on_limited_random_buffers(
        row_count in 0u32..32,
        tail in proptest::collection::vec(any::<u8>(), 0..512),
    ) {
        let mut bytes = row_count.to_le_bytes().to_vec();
        bytes.extend_from_slice(&tail);
        let _ = decode_rows_binary(&bytes);
    }
}
