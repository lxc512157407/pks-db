//! 计算节点热行缓存（Phase 1 存算分离深化）
//!
//! 在 `RemoteShardBackend` 的 `stateless_mode` 下提供 bounded LRU 行缓存，
//! 减少重复热键的 RPC 跳数。写穿透（写成功后 invalidate 本地副本）。
//!
//! 设计边界：
//! - 只缓存 `get()` 单行，scan 结果不缓存（避免与 `CacheManager` 重叠）。
//! - 仅 `stateless_mode = true` 时启用（存储节点本地读走 TieredStore 缓存，不需要）。
//! - 容量/TTL 可配，默认 10000 行 / 30s TTL / 10s idle。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use moka::sync::Cache;

use crate::storage::pks_backend::Row;

/// 计算节点行缓存（table + key → Row）。
#[derive(Clone)]
pub struct ComputeNodeCache {
    /// (table_name, key) → Row
    cache: Cache<(String, i64), Arc<Row>>,
    /// table_name → [(table_name, key)] 索引（DDL 批量失效用）。
    ///
    /// moka 不支持前缀失效，需维护次级索引。写路径 best-effort 维护，
    /// 竞争失败仅影响 DDL 批量失效精度（TTL 仍兜底）。
    /// 类型即契约（表名→[(表名,行键)] 二级索引），加别名反而遮蔽键序语义。
    #[allow(clippy::type_complexity)]
    table_keys: Arc<parking_lot::RwLock<HashMap<String, Vec<(String, i64)>>>>,
    /// 每表最大追踪 key 数（防止 table_keys 内存无限增长）。
    max_tracked_keys_per_table: usize,
}

impl ComputeNodeCache {
    /// 创建计算节点缓存。
    ///
    /// - `capacity`: 最大缓存行数（默认 10000）。
    /// - `ttl_secs`: 行缓存 TTL（默认 30s）；idle 超时 = ttl_secs / 3。
    pub fn new(capacity: u64, ttl_secs: u64) -> Self {
        let idle = std::cmp::max(ttl_secs / 3, 1);
        let max_tracked = (capacity as usize).saturating_mul(2).max(1024);
        Self {
            cache: Cache::builder()
                .max_capacity(capacity)
                .time_to_live(Duration::from_secs(ttl_secs))
                .time_to_idle(Duration::from_secs(idle))
                .build(),
            table_keys: Arc::new(parking_lot::RwLock::new(HashMap::new())),
            max_tracked_keys_per_table: max_tracked,
        }
    }

    /// 默认配置（10000 行 / 30s TTL / 10s idle）。
    pub fn with_default() -> Self {
        Self::new(10_000, 30)
    }

    /// 缓存容量。
    pub fn capacity(&self) -> u64 {
        self.cache.policy().max_capacity().unwrap_or(0)
    }

    /// 查缓存（table, key）→ Row。
    pub fn get(&self, table: &str, key: i64) -> Option<Arc<Row>> {
        self.cache.get(&(table.to_string(), key))
    }

    /// 写缓存（table, key）→ Row）。
    ///
    /// 同时维护 table_keys 索引（best-effort，竞争失败不影响缓存正确性）。
    pub fn insert(&self, table: &str, key: i64, row: Arc<Row>) {
        self.cache.insert((table.to_string(), key), row);
        if let Some(mut keys) = self.table_keys.try_write() {
            let entry = keys.entry(table.to_string()).or_default();
            if entry.len() < self.max_tracked_keys_per_table {
                entry.push((table.to_string(), key));
            }
        }
    }

    /// 失效单行（写操作成功后调用）。
    pub fn invalidate(&self, table: &str, key: i64) {
        self.cache.invalidate(&(table.to_string(), key));
    }

    /// 失效整表（DDL 时调用）。
    pub fn invalidate_table(&self, table: &str) {
        let keys: Vec<(String, i64)> = self.table_keys.write().remove(table).unwrap_or_default();
        for (t, k) in keys {
            self.cache.invalidate(&(t, k));
        }
        self.cache.run_pending_tasks();
    }

    /// 缓存统计。
    pub fn stats(&self) -> (u64, u64) {
        let cap = self.cache.policy().max_capacity().unwrap_or(0);
        (cap, self.cache.entry_count())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_row(key: i64) -> Arc<Row> {
        use crate::storage::pks_backend::CompactValue;
        use smallvec::smallvec;
        Arc::new(Row {
    system_values: std::collections::HashMap::new(),
            key,
            field_names: Arc::new(vec!["id".to_string(), "name".to_string()]),
            values: smallvec![
                CompactValue::I64(key),
                CompactValue::String(format!("user_{}", key))
            ],
        })
    }

    /// 基本 get/miss/insert 闭环。
    #[test]
    fn cache_get_miss_insert_hit() {
        let cache = ComputeNodeCache::new(100, 60);
        assert!(cache.get("t", 1).is_none());
        cache.insert("t", 1, sample_row(1));
        let hit = cache.get("t", 1).unwrap();
        assert_eq!(hit.key, 1);
        assert_eq!(hit.values.len(), 2);
    }

    /// 不同 key 不串。
    #[test]
    fn cache_key_isolation() {
        let cache = ComputeNodeCache::new(100, 60);
        cache.insert("t", 1, sample_row(1));
        cache.insert("t", 2, sample_row(2));
        assert_eq!(cache.get("t", 1).unwrap().key, 1);
        assert_eq!(cache.get("t", 2).unwrap().key, 2);
        assert!(cache.get("t", 3).is_none());
    }

    /// invalidate 后缓存消失。
    #[test]
    fn cache_invalidate_single() {
        let cache = ComputeNodeCache::new(100, 60);
        cache.insert("t", 1, sample_row(1));
        assert!(cache.get("t", 1).is_some());
        cache.invalidate("t", 1);
        assert!(cache.get("t", 1).is_none());
    }

    /// invalidate_table 批量失效。
    #[test]
    fn cache_invalidate_table() {
        let cache = ComputeNodeCache::new(100, 60);
        cache.insert("t1", 1, sample_row(1));
        cache.insert("t1", 2, sample_row(2));
        cache.insert("t2", 1, sample_row(99));
        cache.invalidate_table("t1");
        assert!(cache.get("t1", 1).is_none());
        assert!(cache.get("t1", 2).is_none());
        // t2 不受影响
        assert!(cache.get("t2", 1).is_some());
    }

    /// capacity 上限：超过容量后 moka TinyLFU 驱逐，cache 仍可正常读写。
    #[test]
    fn cache_capacity_eviction() {
        let cache = ComputeNodeCache::new(2, 300);
        cache.insert("t", 1, sample_row(1));
        cache.insert("t", 2, sample_row(2));
        // 超容插入应淘汰旧条目（moka 内部策略），cache 本身不 panic
        cache.insert("t", 3, sample_row(3));
        // 至少最新一条可读
        assert!(cache.get("t", 3).is_some());
    }

    /// with_default 快捷构造。
    #[test]
    fn cache_with_default() {
        let cache = ComputeNodeCache::with_default();
        assert_eq!(cache.capacity(), 10_000);
        cache.insert("t", 1, sample_row(1));
        assert!(cache.get("t", 1).is_some());
    }
}
