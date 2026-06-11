/// Result Cache - 查询结果精确匹配缓存
use crate::protocol::DsqpResponse;
use moka::sync::Cache;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::RwLock as StdRwLock;
use std::time::Duration;

use super::CacheStats;

/// 全局查询缓存 - moka TinyLFU + 内置 TTL + 线程安全
static QUERY_CACHE: once_cell::sync::Lazy<Cache<String, Arc<DsqpResponse>>> =
    once_cell::sync::Lazy::new(|| {
        Cache::builder()
            .max_capacity(8192)
            .time_to_live(Duration::from_secs(60))
            .initial_capacity(1024)
            .build()
    });

/// 表 → 指纹映射（用于 invalidate_table 批量失效）
static TABLE_FP_MAPPING: once_cell::sync::Lazy<StdRwLock<HashMap<String, Vec<String>>>> =
    once_cell::sync::Lazy::new(|| StdRwLock::new(HashMap::new()));

/// 获取缓存的查询结果
pub fn get(fp: &str) -> Option<Arc<DsqpResponse>> {
    QUERY_CACHE.get(fp)
}

/// 存入查询结果缓存
pub fn put(
    fp: String, response: DsqpResponse, _ttl: Option<Duration>,
) -> Arc<DsqpResponse> {
    record_table_fp(&response.table, &fp);
    let arc = Arc::new(response);
    QUERY_CACHE.insert(fp, Arc::clone(&arc));
    arc
}

/// 清空所有查询缓存
pub fn clear() {
    QUERY_CACHE.invalidate_all();
}

/// 使指定表的所有查询缓存失效
pub fn invalidate_table(table: &str) {
    let fps = {
        let mapping = TABLE_FP_MAPPING.read().unwrap();
        mapping.get(table).cloned().unwrap_or_default()
    };
    for fp in fps {
        QUERY_CACHE.invalidate(&fp);
    }
    TABLE_FP_MAPPING.write().unwrap().remove(table);
}

/// 记录表与指纹的映射关系
pub fn record_table_fp(table: &str, fp: &str) {
    let mut mapping = TABLE_FP_MAPPING.write().unwrap();
    mapping
        .entry(table.to_string())
        .or_insert_with(Vec::new)
        .push(fp.to_string());
}

/// 查询缓存统计
pub fn stats() -> CacheStats {
    CacheStats {
        entries: QUERY_CACHE.entry_count() as usize,
        total_hits: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::fingerprint;
    use std::collections::HashMap;

    /// 保护全局 QUERY_CACHE 的测试互斥锁
    static CACHE_GUARD: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

    #[test]
    fn test_put_and_get() {
        let _g = CACHE_GUARD.lock();
        let fp = fingerprint("select", "t1", &HashMap::new(), &HashMap::new());
        let resp = DsqpResponse::ok("select", "t1", vec![], Some(0));
        put(fp.clone(), resp, None);
        let got = get(&fp);
        assert!(got.is_some());
        assert_eq!(got.unwrap().table, "t1");
        clear();
    }

    #[test]
    fn test_get_nonexistent() {
        assert!(get("nonexistent_fp").is_none());
    }

    #[test]
    fn test_invalidate_table() {
        let _g = CACHE_GUARD.lock();
        let fp_a = fingerprint("select", "ta", &HashMap::new(), &HashMap::new());
        let fp_b = fingerprint("select", "tb", &HashMap::new(), &HashMap::new());
        put(fp_a.clone(), DsqpResponse::ok("select", "ta", vec![], None), None);
        put(fp_b.clone(), DsqpResponse::ok("select", "tb", vec![], None), None);
        invalidate_table("ta");
        assert!(get(&fp_a).is_none());
        assert!(get(&fp_b).is_some());
        clear();
    }

    #[test]
    fn test_clear() {
        let _g = CACHE_GUARD.lock();
        let fp = fingerprint("select", "x", &HashMap::new(), &HashMap::new());
        put(fp.clone(), DsqpResponse::ok("select", "x", vec![], None), None);
        clear();
        assert!(get(&fp).is_none());
    }

    #[test]
    fn test_invalidate_table_nonexistent() {
        invalidate_table("no_such_table_no_panic");
    }

    #[test]
    fn test_invalidate_table_idempotent() {
        let _g = CACHE_GUARD.lock();
        let fp = fingerprint("select", "idem", &HashMap::new(), &HashMap::new());
        put(fp.clone(), DsqpResponse::ok("select", "idem", vec![], None), None);
        invalidate_table("idem");
        invalidate_table("idem");
    }

    #[test]
    fn test_put_overwrites() {
        let _g = CACHE_GUARD.lock();
        let fp = fingerprint("select", "ow", &HashMap::new(), &HashMap::new());
        put(fp.clone(), DsqpResponse::ok("select", "ow", vec![], Some(0)), None);
        put(fp.clone(), DsqpResponse::ok("select", "ow", vec![], Some(42)), None);
        assert_eq!(get(&fp).unwrap().total, Some(42));
        clear();
    }

    #[test]
    fn test_arc_sharing() {
        let _g = CACHE_GUARD.lock();
        let fp = fingerprint("select", "arc", &HashMap::new(), &HashMap::new());
        let arc_put = put(
            fp.clone(),
            DsqpResponse::ok("select", "arc", vec![], None),
            None,
        );
        let arc_get = get(&fp).unwrap();
        assert!(Arc::ptr_eq(&arc_put, &arc_get));
        clear();
    }
}
