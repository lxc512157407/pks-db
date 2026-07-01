use pks_db::storage::approx_query_cache::{
    cache_clear, cache_configure, cache_get, cache_put, cache_stats, decode_rows_binary,
    invalidate_table,
};
use pks_db::storage::observer::ObserverSystem;
use proptest::prelude::*;
use serde_json::{json, Value};
use serial_test::serial;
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
    (0..count).map(|i| row(i as i64, &format!("n{i}"))).collect()
}

#[test]
#[serial]
fn max_entries_zero_does_not_store_entries() {
    cache_clear();
    cache_configure(60, 0);
    let observers = Arc::new(ObserverSystem::new());
    let query_filters = filters(&[("age", json!(18))]);
    let fields = vec!["id".to_string(), "name".to_string()];

    cache_put(
        &observers,
        "approx_zero_capacity",
        &query_filters,
        &fields,
        rows(10),
        10,
    );

    assert_eq!(cache_stats(), (0, 0));
    assert!(cache_get("approx_zero_capacity", &query_filters, &fields).is_none());

    cache_configure(60, 1000);
    cache_clear();
}

#[test]
#[serial]
fn ttl_zero_entries_are_immediately_unavailable_and_removed_on_exact_lookup() {
    cache_clear();
    cache_configure(0, 10);
    let observers = Arc::new(ObserverSystem::new());
    let query_filters = filters(&[("status", json!("active"))]);
    let fields = vec!["id".to_string()];

    cache_put(
        &observers,
        "approx_ttl_zero",
        &query_filters,
        &fields,
        rows(10),
        10,
    );

    assert_eq!(cache_stats().0, 1);
    assert!(cache_get("approx_ttl_zero", &query_filters, &fields).is_none());
    assert_eq!(cache_stats(), (0, 0));

    cache_configure(60, 1000);
    cache_clear();
}

#[test]
#[serial]
fn cache_put_skips_rows_with_key_longer_than_binary_format_limit() {
    cache_clear();
    cache_configure(60, 10);
    let observers = Arc::new(ObserverSystem::new());
    let query_filters = filters(&[("kind", json!("long_key"))]);
    let fields = vec!["id".to_string()];
    let mut oversized = HashMap::new();
    oversized.insert("k".repeat(256), json!(1));
    let data = vec![oversized; 10];

    cache_put(
        &observers,
        "approx_long_key",
        &query_filters,
        &fields,
        data,
        10,
    );

    assert_eq!(cache_stats(), (0, 0));
    assert!(cache_get("approx_long_key", &query_filters, &fields).is_none());

    cache_clear();
}

#[test]
#[serial]
fn cache_put_skips_rows_with_value_longer_than_binary_format_limit() {
    cache_clear();
    cache_configure(60, 10);
    let observers = Arc::new(ObserverSystem::new());
    let query_filters = filters(&[("kind", json!("long_value"))]);
    let fields = vec!["payload".to_string()];
    let mut oversized = HashMap::new();
    oversized.insert("payload".to_string(), json!("x".repeat(65_536)));
    let data = vec![oversized; 10];

    cache_put(
        &observers,
        "approx_long_value",
        &query_filters,
        &fields,
        data,
        10,
    );

    assert_eq!(cache_stats(), (0, 0));
    assert!(cache_get("approx_long_value", &query_filters, &fields).is_none());

    cache_clear();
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
#[serial]
fn invalidate_table_removes_exact_and_semantic_hits_for_that_table_only() {
    cache_clear();
    cache_configure(60, 10);
    let observers = Arc::new(ObserverSystem::new());
    let query_filters = filters(&[("score", json!({ "$gt": 10 }))]);
    let fields = vec!["id".to_string()];

    cache_put(
        &observers,
        "approx_invalidate_a",
        &query_filters,
        &fields,
        rows(10),
        10,
    );
    cache_put(
        &observers,
        "approx_invalidate_b",
        &query_filters,
        &fields,
        rows(10),
        10,
    );

    invalidate_table("approx_invalidate_a");

    assert!(cache_get("approx_invalidate_a", &query_filters, &fields).is_none());
    assert!(cache_get("approx_invalidate_b", &query_filters, &fields).is_some());

    cache_clear();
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
