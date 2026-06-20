/// Result Cache - 查询结果精确匹配缓存
use crate::protocol::DsqpResponse;
use moka::sync::Cache;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::RwLock as StdRwLock;
use std::time::Duration;

use super::CacheStats;

// A42: 全局命中计数器 - 追踪结果缓存命中次数
// STATIC_OK: 原子命中计数器
static HIT_COUNT: AtomicU64 = AtomicU64::new(0);

// A47: 自适应缓存模式追踪器 - 记录表/操作命中模式，用于推荐缓存策略
static PATTERN_TRACKER: once_cell::sync::Lazy<Mutex<crate::storage::adaptive_cache::QueryTracker>> =
    once_cell::sync::Lazy::new(|| Mutex::new(crate::storage::adaptive_cache::QueryTracker::new()));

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
    let hit = QUERY_CACHE.get(fp);
    if let Some(ref resp) = hit {
        // A42: 命中时递增计数器
        HIT_COUNT.fetch_add(1, Ordering::Relaxed);
        // A47: 记录命中模式（cache_hit=true）
        if let Ok(mut tracker) = PATTERN_TRACKER.lock() {
            tracker.track(&resp.table, &resp.operation, true, 0);
        }
    }
    hit
}

/// 存入查询结果缓存
///
/// `table_key` 必须与 `invalidate_table` 的 key 一致（即 `cache_table_key` 的返回值），
/// 否则写操作后缓存无法失效（回归 bug 防护）。
pub fn put(
    fp: String,
    response: DsqpResponse,
    _ttl: Option<Duration>,
    table_key: &str,
) -> Arc<DsqpResponse> {
    record_table_fp(table_key, &fp);
    // A47: 记录未命中模式（put 表示缓存未命中后回填）
    {
        let (table, operation) = (response.table.clone(), response.operation.clone());
        if let Ok(mut tracker) = PATTERN_TRACKER.lock() {
            tracker.track(&table, &operation, false, 0);
        }
    }
    let arc = Arc::new(response);
    QUERY_CACHE.insert(fp, Arc::clone(&arc));
    // A47: 消费 cache_recommendations — 对冷数据（Lru 策略）的表执行缓存淘汰
    let current_table = arc.table.clone();
    for rec in cache_recommendations() {
        // 跳过当前表（刚插入），仅淘汰其他被判定为冷数据的表
        if rec.table != current_table
            && matches!(
                rec.strategy,
                crate::storage::adaptive_cache::CacheStrategy::Lru
            )
        {
            invalidate_table(&rec.table);
        }
    }
    arc
}

/// 清空所有查询缓存
pub fn clear() {
    QUERY_CACHE.invalidate_all();
    QUERY_CACHE.run_pending_tasks();
    TABLE_FP_MAPPING.write().unwrap().clear();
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
    let fps = mapping.entry(table.to_string()).or_default();
    if !fps.iter().any(|existing| existing == fp) {
        fps.push(fp.to_string());
    }
}

/// 查询缓存统计
pub fn stats() -> CacheStats {
    CacheStats {
        entries: QUERY_CACHE.entry_count() as usize,
        total_hits: HIT_COUNT.load(Ordering::Relaxed),
    }
}

/// A47: 基于记录的查询模式生成自适应缓存策略推荐
pub fn cache_recommendations() -> Vec<crate::storage::adaptive_cache::CacheRecommendation> {
    match PATTERN_TRACKER.lock() {
        Ok(tracker) => tracker.recommend(),
        Err(_) => Vec::new(),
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
        put(fp.clone(), resp, None, "t1");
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
    fn test_clear() {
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
    fn test_invalidate_table_nonexistent() {
        invalidate_table("no_such_table_no_panic");
    }

    #[test]
    fn test_invalidate_table_idempotent() {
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
    fn test_put_overwrites() {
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
    fn test_arc_sharing() {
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
}
