/// Row Cache - 行级热缓存 (v2.1)
///
/// NOTE: 此缓存目前未接入执行路径。
/// 实现成熟度: [Partial] / 备用模块。
/// BitcaskBackend 内部已有 record_cache 实现行级缓存，
/// moka 反而增加 ~30ns 开销。
/// 保留备用：当需要 TTL 淘汰、容量上限、或跨实例共享时可启用。
use crate::storage::pks_backend::Row;
use moka::sync::Cache;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::CacheStats;

// A42: 行缓存命中计数器
// STATIC_OK: 原子命中计数器
static ROW_HIT_COUNT: AtomicU64 = AtomicU64::new(0);

// S-3 TODO: instance-ize — global static 破坏多实例隔离
static ROW_CACHE: once_cell::sync::Lazy<Cache<(String, i64), Arc<Row>>> =
    once_cell::sync::Lazy::new(|| {
        Cache::builder()
            .max_capacity(100_000)
            .time_to_idle(Duration::from_secs(300))
            .initial_capacity(1024)
            .build()
    });

/// 获取缓存的行
pub fn get_row(table: &str, row_id: i64) -> Option<Arc<Row>> {
    let hit = ROW_CACHE.get(&(table.to_string(), row_id));
    if hit.is_some() {
        // A42: 命中时递增计数器
        ROW_HIT_COUNT.fetch_add(1, Ordering::Relaxed);
    }
    hit
}

/// 缓存行
pub fn put_row(table: &str, row_id: i64, row: Row) -> Arc<Row> {
    let arc = Arc::new(row);
    ROW_CACHE.insert((table.to_string(), row_id), Arc::clone(&arc));
    arc
}

/// 使指定行缓存失效
pub fn invalidate_row(table: &str, row_id: i64) {
    ROW_CACHE.invalidate(&(table.to_string(), row_id));
}

/// 使指定表的所有行缓存失效
pub fn invalidate_table_rows(table: &str) {
    let t = table.to_string();
    let _ = ROW_CACHE.invalidate_entries_if(move |k, _| k.0 == t);
}

/// 行缓存统计
pub fn row_cache_stats() -> CacheStats {
    CacheStats {
        entries: ROW_CACHE.entry_count() as usize,
        total_hits: ROW_HIT_COUNT.load(Ordering::Relaxed),
    }
}

/// A-81 S-2: 清空全部行缓存
pub fn clear_row_cache() {
    ROW_CACHE.invalidate_all();
    ROW_CACHE.run_pending_tasks();
}
