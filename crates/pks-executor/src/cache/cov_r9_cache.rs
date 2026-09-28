/// 第9轮：Cache 缓存层测试
use crate::cache::{self, CacheManager, CacheStats, fingerprint, pattern_fingerprint};
use crate::storage::pks_backend::types::{CompactValue, Row};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

// F6: result_cache 全局 clear/stats free fn 已移除（实例化到 CacheManager）。
// 用测试专用共享 CacheManager + 同名本地包装函数保持调用不变。
// cache::register_ttl / has_ttl / is_expired 仍可用，保留 cache:: 前缀调用。
static RC_CM: once_cell::sync::Lazy<CacheManager> =
    once_cell::sync::Lazy::new(CacheManager::with_defaults);
fn clear() {
    RC_CM.clear_results();
}
fn stats() -> CacheStats {
    RC_CM.result_stats()
}

#[test]
fn test_fingerprint_deterministic() {
    let fp1 = fingerprint("select", "t", &HashMap::new(), &HashMap::new());
    let fp2 = fingerprint("select", "t", &HashMap::new(), &HashMap::new());
    assert_eq!(fp1, fp2);
}

#[test]
fn test_fingerprint_different_table() {
    let fp1 = fingerprint("select", "a", &HashMap::new(), &HashMap::new());
    let fp2 = fingerprint("select", "b", &HashMap::new(), &HashMap::new());
    assert_ne!(fp1, fp2);
}

#[test]
fn test_fingerprint_different_op() {
    let fp1 = fingerprint("select", "t", &HashMap::new(), &HashMap::new());
    let fp2 = fingerprint("insert", "t", &HashMap::new(), &HashMap::new());
    assert_ne!(fp1, fp2);
}

#[test]
fn test_fingerprint_with_filters() {
    let mut f = HashMap::new();
    f.insert("age".to_string(), json!(25));
    let fp = fingerprint("select", "t", &f, &HashMap::new());
    assert!(!fp.is_empty());
}

#[test]
fn test_fingerprint_with_fields() {
    let mut fields = HashMap::new();
    fields.insert(
        "users".to_string(),
        vec!["name".to_string(), "age".to_string()],
    );
    let fp = fingerprint("select", "t", &HashMap::new(), &fields);
    assert!(!fp.is_empty());
}

#[test]
fn test_pattern_fp_nonempty() {
    let fp = pattern_fingerprint("select", "users", &HashMap::new(), &HashMap::new());
    assert!(!fp.is_empty());
}

#[test]
fn test_pattern_fp_deterministic() {
    let fp1 = pattern_fingerprint("select", "users", &HashMap::new(), &HashMap::new());
    let fp2 = pattern_fingerprint("select", "users", &HashMap::new(), &HashMap::new());
    assert_eq!(fp1, fp2);
}

#[test]
fn test_pattern_fp_diff_table() {
    let fp1 = pattern_fingerprint("select", "a", &HashMap::new(), &HashMap::new());
    let fp2 = pattern_fingerprint("select", "b", &HashMap::new(), &HashMap::new());
    assert_ne!(fp1, fp2);
}

#[test]
fn test_pattern_fp_diff_fields() {
    let mut f1 = HashMap::new();
    f1.insert("t".to_string(), vec!["a".to_string()]);
    let mut f2 = HashMap::new();
    f2.insert("t".to_string(), vec!["b".to_string()]);
    let fp1 = pattern_fingerprint("select", "t", &HashMap::new(), &f1);
    let fp2 = pattern_fingerprint("select", "t", &HashMap::new(), &f2);
    assert_ne!(fp1, fp2);
}

#[test]
fn test_ttl_register() {
    let ttl = pks_db::storage::ttl::TtlManager::new();
    ttl.register("ttl_t", 1, 60);
    assert!(ttl.has_ttl("ttl_t", 1));
}

#[test]
fn test_no_ttl() {
    let ttl = pks_db::storage::ttl::TtlManager::new();
    assert!(!ttl.has_ttl("ttl_miss", 999));
}

#[test]
fn test_ttl_not_expired() {
    let ttl = pks_db::storage::ttl::TtlManager::new();
    ttl.register("ttl_t2", 1, 3600);
    assert!(!ttl.is_expired("ttl_t2", 1));
}

#[test]
fn test_cache_stats() {
    let stats = stats();
    // stats.entries >= 0 (always true, just smoke test)
    let _ = stats.entries;
    let _ = stats.total_hits;
}

#[test]
fn test_cache_clear_smoke() {
    clear();
}

#[test]
fn test_make_row_and_compact_value() {
    let row = Row {
        key: 1,
        field_names: Arc::new(vec!["id".to_string(), "name".to_string()]),
        values: smallvec::SmallVec::from_vec(
            vec![json!(42), json!("test")]
                .into_iter()
                .map(CompactValue::from_json_value)
                .collect(),
        ),
     system_values: std::collections::HashMap::new()};
    assert_eq!(row.key, 1);
    assert_eq!(row.field_names.len(), 2);
    assert_eq!(row.values.len(), 2);
}

#[test]
fn test_compact_value_from_json() {
    let v_int = CompactValue::from_json_value(json!(42));
    assert_eq!(v_int.as_i64(), Some(42));

    let v_str = CompactValue::from_json_value(json!("hello"));
    assert_eq!(v_str.as_str(), Some("hello"));

    let v_bool = CompactValue::from_json_value(json!(true));
    assert_eq!(v_bool.as_bool(), Some(true));

    let v_null = CompactValue::from_json_value(json!(null));
    assert!(v_null.is_null());
}
