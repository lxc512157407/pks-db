//! result_cache 集成测试 — 从 src/cache/result_cache.rs 迁移（铁律 16）
//!
//! 覆盖全局 QUERY_CACHE 的 put/get/invalidate_table/clear 行为。
//! 所有触及全局缓存的用例通过 CACHE_GUARD 互斥锁序列化，避免并行测试互相污染。

// F6: result_cache 全局 free fn 已移除（实例化到 CacheManager）。
// 用测试专用共享 CacheManager + 同名本地包装函数保持调用不变。
use pks_db::cache::fingerprint;
use pks_db::cache::CacheManager;
use pks_db::protocol::DsqpResponse;
use std::collections::HashMap;
use std::sync::Arc;

static RC_CM: once_cell::sync::Lazy<CacheManager> =
    once_cell::sync::Lazy::new(CacheManager::with_defaults);
fn get(fp: &str) -> Option<Arc<DsqpResponse>> {
    RC_CM.get_result(fp)
}
fn put(fp: String, r: DsqpResponse, _ttl: Option<std::time::Duration>, tk: &str) -> Arc<DsqpResponse> {
    RC_CM.put_result(fp, r, tk)
}
fn clear() {
    RC_CM.clear_results();
}
fn invalidate_table(t: &str) {
    RC_CM.invalidate_table(t);
}

/// 保护全局 QUERY_CACHE 的测试互斥锁
static CACHE_GUARD: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

#[test]
fn result_cache_put_and_get() {
    let _g = CACHE_GUARD.lock();
    let fp = fingerprint("select", "t1", &HashMap::new(), &HashMap::new());
    let resp = DsqpResponse::ok("select", "t1", vec![], Some(0));
    put(fp.clone(), resp, None, "t1");
    let got = get(&fp);
    assert!(got.is_some());
    assert_eq!(got.unwrap().table, "t1");
    clear();
}

#[test]
fn result_cache_get_nonexistent() {
    assert!(get("nonexistent_fp").is_none());
}

#[test]
fn result_cache_invalidate_table() {
    let _g = CACHE_GUARD.lock();
    let fp_a = fingerprint("select", "ta", &HashMap::new(), &HashMap::new());
    let fp_b = fingerprint("select", "tb", &HashMap::new(), &HashMap::new());
    put(
        fp_a.clone(),
        DsqpResponse::ok("select", "ta", vec![], None),
        None,
        "ta",
    );
    put(
        fp_b.clone(),
        DsqpResponse::ok("select", "tb", vec![], None),
        None,
        "tb",
    );
    invalidate_table("ta");
    assert!(get(&fp_a).is_none());
    assert!(get(&fp_b).is_some());
    clear();
}

#[test]
fn result_cache_clear() {
    let _g = CACHE_GUARD.lock();
    let fp = fingerprint("select", "x", &HashMap::new(), &HashMap::new());
    put(
        fp.clone(),
        DsqpResponse::ok("select", "x", vec![], None),
        None,
        "x",
    );
    clear();
    assert!(get(&fp).is_none());
}

#[test]
fn result_cache_invalidate_table_nonexistent() {
    invalidate_table("no_such_table_no_panic");
}

#[test]
fn result_cache_invalidate_table_idempotent() {
    let _g = CACHE_GUARD.lock();
    let fp = fingerprint("select", "idem", &HashMap::new(), &HashMap::new());
    put(
        fp.clone(),
        DsqpResponse::ok("select", "idem", vec![], None),
        None,
        "idem",
    );
    invalidate_table("idem");
    invalidate_table("idem");
}

#[test]
fn result_cache_put_overwrites() {
    let _g = CACHE_GUARD.lock();
    let fp = fingerprint("select", "ow", &HashMap::new(), &HashMap::new());
    put(
        fp.clone(),
        DsqpResponse::ok("select", "ow", vec![], Some(0)),
        None,
        "ow",
    );
    put(
        fp.clone(),
        DsqpResponse::ok("select", "ow", vec![], Some(42)),
        None,
        "ow",
    );
    assert_eq!(get(&fp).unwrap().total, Some(42));
    clear();
}

#[test]
fn result_cache_arc_sharing() {
    let _g = CACHE_GUARD.lock();
    let fp = fingerprint("select", "arc", &HashMap::new(), &HashMap::new());
    let arc_put = put(
        fp.clone(),
        DsqpResponse::ok("select", "arc", vec![], None),
        None,
        "arc",
    );
    let arc_get = get(&fp).unwrap();
    assert!(Arc::ptr_eq(&arc_put, &arc_get));
    clear();
}
