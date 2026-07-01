//! 近似查询缓存公共 API
//!
//! 提供实例级缓存操作，同时保留旧全局函数兼容入口。
//!
//! 实现成熟度: [Partial]

use super::cache::{ApproxCache, encode_rows_binary};
use crate::storage::observer::ObserverSystem;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

/// 实例级近似查询缓存。
pub struct ApproxQueryCache {
    cache: Arc<RwLock<ApproxCache>>,
    registered_tables: Mutex<Vec<String>>,
}

impl ApproxQueryCache {
    /// 创建默认配置的实例（TTL=60s, max_entries=1000）。
    pub fn new() -> Self {
        Self {
            cache: Arc::new(RwLock::new(ApproxCache::new(60, 1000))),
            registered_tables: Mutex::new(Vec::new()),
        }
    }

    /// 查询缓存（精确匹配 + 语义近似匹配）。
    pub fn get(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
        fields: &[String],
    ) -> Option<(Vec<u8>, u64)> {
        let key = query_fingerprint(table, filters, fields);
        if let Ok(mut cache) = self.cache.write() {
            if let Some(result) = cache.get_and_touch(&key) {
                return Some(result);
            }
            let features = ApproxCache::filters_to_features(filters);
            if let Some(result) = cache.semantic_lookup(table, &features) {
                return Some(result);
            }
        }
        None
    }

    /// 写入缓存（二进制序列化 + 智能适配）。
    pub fn put(
        &self,
        observers: &Arc<ObserverSystem>,
        table: &str,
        filters: &HashMap<String, Value>,
        fields: &[String],
        data: Vec<HashMap<String, Value>>,
        total: u64,
    ) {
        if data.len() < 10 {
            return;
        }

        let key = query_fingerprint(table, filters, fields);
        let binary = match encode_rows_binary(&data) {
            Ok(binary) => binary,
            Err(reason) => {
                tracing::warn!(table = %table, reason = %reason, "approx query cache 跳过写入");
                return;
            }
        };
        let feature_vec = ApproxCache::filters_to_features(filters);
        if let Ok(mut cache) = self.cache.write() {
            cache.put_binary(key, binary, total, feature_vec);
        }

        let mut tables = self.registered_tables.lock().expect("registered tables lock poisoned");
        if !tables.iter().any(|t| t == table) {
            let cache_arc = Arc::clone(&self.cache);
            let _observer_id = observers.register_observer(table, move |event| {
                if let Ok(mut cache) = cache_arc.write() {
                    cache.invalidate_table(&event.table);
                }
            });
            tables.push(table.to_string());
        }
    }

    /// 失效指定表的所有缓存。
    pub fn invalidate_table(&self, table: &str) {
        if let Ok(mut cache) = self.cache.write() {
            cache.invalidate_table(table);
        }
    }

    /// 缓存统计 → (entries, total_hits)。
    pub fn stats(&self) -> (usize, u64) {
        match self.cache.read() {
            Ok(cache) => cache.stats(),
            _ => (0, 0),
        }
    }

    /// 配置缓存参数。
    pub fn configure(&self, ttl_secs: u64, max_entries: usize) {
        if let Ok(mut cache) = self.cache.write() {
            cache.default_ttl = ttl_secs;
            cache.max_entries = max_entries;
        }
    }

    /// 清空全部近似查询缓存。
    pub fn clear(&self) {
        if let Ok(mut cache) = self.cache.write() {
            cache.clear();
        }
    }
}

impl Default for ApproxQueryCache {
    fn default() -> Self {
        Self::new()
    }
}

fn global_cache() -> &'static ApproxQueryCache {
    static CACHE: OnceLock<ApproxQueryCache> = OnceLock::new();
    CACHE.get_or_init(ApproxQueryCache::new)
}

/// 生成查询指纹（纯函数，无状态依赖）。
pub fn query_fingerprint(
    table: &str,
    filters: &HashMap<String, Value>,
    fields: &[String],
) -> String {
    use std::collections::BTreeMap;
    let sorted_filters: BTreeMap<_, _> = filters.iter().collect();
    let filter_str = serde_json::to_string(&sorted_filters).unwrap_or_default();
    let fields_str = fields.join(",");
    format!("{}:{}:{}", table, filter_str, fields_str)
}

/// 兼容旧全局 API：查询默认近似缓存。
pub fn cache_get(
    table: &str,
    filters: &HashMap<String, Value>,
    fields: &[String],
) -> Option<(Vec<u8>, u64)> {
    global_cache().get(table, filters, fields)
}

/// 兼容旧全局 API：写入默认近似缓存。
pub fn cache_put(
    observers: &Arc<ObserverSystem>,
    table: &str,
    filters: &HashMap<String, Value>,
    fields: &[String],
    data: Vec<HashMap<String, Value>>,
    total: u64,
) {
    global_cache().put(observers, table, filters, fields, data, total);
}

/// 兼容旧全局 API：失效指定表缓存。
pub fn invalidate_table(table: &str) {
    global_cache().invalidate_table(table);
}

/// 兼容旧全局 API：缓存统计。
pub fn cache_stats() -> (usize, u64) {
    global_cache().stats()
}

/// 兼容旧全局 API：配置默认近似缓存。
pub fn cache_configure(ttl_secs: u64, max_entries: usize) {
    global_cache().configure(ttl_secs, max_entries);
}

/// 兼容旧全局 API：清空默认近似缓存。
pub fn cache_clear() {
    global_cache().clear();
}
