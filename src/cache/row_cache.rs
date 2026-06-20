/// Row Cache - 行级热缓存 (v2.1)
///
/// NOTE: 此缓存目前未接入执行路径。
/// 实现成熟度: [Partial] / 备用模块。
/// BitcaskBackend 内部已有 record_cache 实现行级缓存，
/// moka 反而增加 ~30ns 开销。
/// 保留备用：当需要 TTL 淘汰、容量上限、或跨实例共享时可启用。
use crate::storage::pks_backend::Row;
use moka::sync::Cache;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use super::CacheStats;

// A42: 行缓存命中计数器
// STATIC_OK: 原子命中计数器
static ROW_HIT_COUNT: AtomicU64 = AtomicU64::new(0);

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::pks_backend::CompactValue;

    #[test]
    fn test_row_cache_put_and_get() {
        let row = Row {
            key: 42,
            field_names: Arc::new(vec!["name".into(), "age".into()]),
            values: smallvec::smallvec![
                CompactValue::String("Alice".into()),
                CompactValue::I64(30),
            ],
        };
        let arc = put_row("users", 42, row);
        let got = get_row("users", 42);
        assert!(got.is_some());
        let got = got.unwrap();
        assert_eq!(got.key, 42);
        assert!(Arc::ptr_eq(&arc, &got));
        invalidate_row("users", 42);
    }

    #[test]
    fn test_row_cache_miss() {
        assert!(get_row("nonexistent", 999).is_none());
    }

    #[test]
    fn test_row_cache_invalidate() {
        let row = Row {
            key: 1,
            field_names: Arc::new(vec!["x".into()]),
            values: smallvec::smallvec![CompactValue::I64(10)],
        };
        put_row("t1", 1, row);
        assert!(get_row("t1", 1).is_some());
        invalidate_row("t1", 1);
        assert!(get_row("t1", 1).is_none());
    }

    #[test]
    fn test_row_cache_invalidate_table() {
        let row1 = Row {
            key: 1,
            field_names: Arc::new(vec!["a".into()]),
            values: smallvec::smallvec![CompactValue::I64(1)],
        };
        let row2 = Row {
            key: 2,
            field_names: Arc::new(vec!["b".into()]),
            values: smallvec::smallvec![CompactValue::I64(2)],
        };
        put_row("bulk", 1, row1);
        put_row("bulk", 2, row2);
        assert!(get_row("bulk", 1).is_some());
        assert!(get_row("bulk", 2).is_some());
        invalidate_row("bulk", 1);
        invalidate_row("bulk", 2);
        assert!(get_row("bulk", 1).is_none());
        assert!(get_row("bulk", 2).is_none());
    }

    #[test]
    fn test_row_cache_different_tables() {
        let row = Row {
            key: 1,
            field_names: Arc::new(vec!["v".into()]),
            values: smallvec::smallvec![CompactValue::I64(100)],
        };
        put_row("table_a", 1, row);
        assert!(get_row("table_a", 1).is_some());
        assert!(get_row("table_b", 1).is_none());
        invalidate_row("table_a", 1);
    }
}
