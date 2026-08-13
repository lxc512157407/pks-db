use crate::storage::vector::{VectorStore, meta_lookup};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::panic::{AssertUnwindSafe, catch_unwind};

fn kv(key: &[u8], value: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(key.len() as u8);
    out.extend_from_slice(key);
    out.extend_from_slice(&(value.len() as u16).to_le_bytes());
    out.extend_from_slice(value);
    out
}

fn metadata_value(store: &VectorStore, id: u64) -> Value {
    serde_json::from_str(&store.get_metadata(id).expect("metadata should exist"))
        .expect("decoded metadata should be valid JSON")
}

#[test]
fn json_string_literals_keep_their_string_type_after_binary_roundtrip() {
    let mut store = VectorStore::new(2);

    assert!(store.insert(
        1,
        vec![1.0, 0.0],
        Some(r#"{"truth":"true","digits":"123","float":"1.5","plain":"abc"}"#.into()),
    ));

    let decoded = metadata_value(&store, 1);
    assert_eq!(decoded["truth"], json!("true"));
    assert_eq!(decoded["digits"], json!("123"));
    assert_eq!(decoded["float"], json!("1.5"));
    assert_eq!(decoded["plain"], json!("abc"));
}

#[test]
fn non_string_json_values_keep_their_native_type_after_binary_roundtrip() {
    let mut store = VectorStore::new(2);

    assert!(store.insert(
        1,
        vec![1.0, 0.0],
        Some(r#"{"flag":true,"count":123,"score":1.5,"nested":{"a":1},"list":[1,2]}"#.into()),
    ));

    let decoded = metadata_value(&store, 1);
    assert_eq!(decoded["flag"], json!(true));
    assert_eq!(decoded["count"], json!(123));
    assert_eq!(decoded["score"], json!(1.5));
    assert_eq!(decoded["nested"], json!({"a": 1}));
    assert_eq!(decoded["list"], json!([1, 2]));
}

#[test]
fn reinserting_same_id_without_metadata_clears_stale_metadata() {
    let mut store = VectorStore::new(2);

    assert!(store.insert(7, vec![1.0, 0.0], Some(r#"{"stale":"yes"}"#.into())));
    assert!(store.get_metadata(7).is_some());

    assert!(store.insert(7, vec![0.0, 1.0], None));

    assert!(store.get_metadata(7).is_none());
}

#[test]
fn reinserting_same_id_with_invalid_metadata_clears_stale_metadata() {
    let mut store = VectorStore::new(2);

    assert!(store.insert(8, vec![1.0, 0.0], Some(r#"{"stale":"yes"}"#.into())));
    assert!(store.get_metadata(8).is_some());

    assert!(store.insert(8, vec![0.0, 1.0], Some("not-json".into())));

    assert!(store.get_metadata(8).is_none());
}

#[test]
fn empty_object_metadata_is_treated_as_absent_not_stale() {
    let mut store = VectorStore::new(2);

    assert!(store.insert(9, vec![1.0, 0.0], Some(r#"{"old":"value"}"#.into())));
    assert!(store.insert(9, vec![0.0, 1.0], Some("{}".into())));

    assert!(store.get_metadata(9).is_none());
}

#[test]
fn oversized_key_and_value_entries_are_skipped_without_poisoning_valid_entries() {
    let mut store = VectorStore::new(2);
    let long_key = "k".repeat(256);
    let long_value = "v".repeat(65_536);
    let meta = json!({
        "valid": "kept",
        long_key: "dropped",
        "too_long": long_value,
    })
    .to_string();

    assert!(store.insert(10, vec![1.0, 0.0], Some(meta)));

    let decoded = metadata_value(&store, 10);
    assert_eq!(decoded, json!({"valid": "kept"}));
    let raw = store
        .get_metadata_raw(10)
        .expect("valid entry should be stored");
    assert_eq!(meta_lookup(raw, b"valid"), Some(b"\"kept\"".as_slice()));
    assert_eq!(meta_lookup(raw, b"too_long"), None);
}

#[test]
fn all_oversized_entries_result_in_absent_metadata() {
    let mut store = VectorStore::new(2);
    let long_key = "k".repeat(256);
    let meta = json!({ long_key: "dropped" }).to_string();

    assert!(store.insert(11, vec![1.0, 0.0], Some(meta)));

    assert!(store.get_metadata(11).is_none());
}

#[test]
fn malformed_raw_metadata_skips_invalid_utf8_entries_and_keeps_valid_entries() {
    let mut raw = kv(b"ok", br#""yes""#);
    raw.extend_from_slice(&kv(&[0xff, 0xfe], b"bad-key"));
    raw.extend_from_slice(&kv(b"bad-value", &[0xff, 0xfe]));

    let mut store = VectorStore::new(2);
    assert!(store.insert_raw_meta(12, vec![1.0, 0.0], Some(raw)));

    let decoded = metadata_value(&store, 12);
    assert_eq!(decoded, json!({"ok": "yes"}));
}

#[test]
fn meta_lookup_matches_exact_keys_not_prefixes_or_missing_suffixes() {
    let mut raw = kv(b"a", b"one");
    raw.extend_from_slice(&kv(b"ab", b"two"));
    raw.extend_from_slice(&kv(b"a\0", b"nul"));

    assert_eq!(meta_lookup(&raw, b"a"), Some(b"one".as_slice()));
    assert_eq!(meta_lookup(&raw, b"ab"), Some(b"two".as_slice()));
    assert_eq!(meta_lookup(&raw, b"a\0"), Some(b"nul".as_slice()));
    assert_eq!(meta_lookup(&raw, b""), None);
    assert_eq!(meta_lookup(&raw, b"abc"), None);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn malformed_raw_metadata_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
        let lookup = catch_unwind(AssertUnwindSafe(|| meta_lookup(&bytes, b"target").map(|v| v.len())));
        prop_assert!(lookup.is_ok());

        let decode = catch_unwind(AssertUnwindSafe(|| {
            let mut store = VectorStore::new(2);
            store.insert_raw_meta(99, vec![1.0, 0.0], Some(bytes));
            store.get_metadata(99)
        }));
        prop_assert!(decode.is_ok());
    }
}
