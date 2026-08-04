//! 近似查询缓存公共 API
//!
//! 提供实例级缓存操作（executor.approx_cache 实例）。
//!
//! 实现成熟度: [Partial]

use super::cache::{ApproxCache, encode_rows_binary};
use crate::storage::observer::ObserverSystem;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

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
        // 🟠-2 修复（审计报告 27）：锁中毒时不再静默跳过（否则读路径永久 miss），
        // 通过 into_inner() 恢复守卫——ApproxCache 无危险的半完成状态。
        let mut cache = self.cache.write().unwrap_or_else(|p| p.into_inner());
        if let Some(result) = cache.get_and_touch(&key) {
            return Some(result);
        }
        let features = ApproxCache::filters_to_features(filters);
        if let Some(result) = cache.semantic_lookup(table, &features) {
            return Some(result);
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
        let mut cache = self.cache.write().unwrap_or_else(|p| p.into_inner());
        cache.put_binary(key, binary, total, feature_vec);

        let mut tables = self
            .registered_tables
            .lock()
            .expect("registered tables lock poisoned");
        if !tables.iter().any(|t| t == table) {
            let cache_arc = Arc::clone(&self.cache);
            let _observer_id = observers.register_observer(table, move |event| {
                let mut cache = cache_arc.write().unwrap_or_else(|p| p.into_inner());
                cache.invalidate_table(&event.table);
            });
            tables.push(table.to_string());
        }
    }

    /// 失效指定表的所有缓存。
    pub fn invalidate_table(&self, table: &str) {
        // 🟠-2 修复（审计报告 27）：失效路径中毒时静默跳过 → 陈旧读持续到 TTL。
        // 这是最危险的 fail-open，必须恢复守卫执行失效。
        let mut cache = self.cache.write().unwrap_or_else(|p| p.into_inner());
        cache.invalidate_table(table);
    }

    /// 缓存统计 → (entries, total_hits)。
    pub fn stats(&self) -> (usize, u64) {
        self.cache
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .stats()
    }

    /// 配置缓存参数。
    pub fn configure(&self, ttl_secs: u64, max_entries: usize) {
        let mut cache = self.cache.write().unwrap_or_else(|p| p.into_inner());
        cache.default_ttl = ttl_secs;
        cache.max_entries = max_entries;
    }

    /// 清空全部近似查询缓存。
    pub fn clear(&self) {
        let mut cache = self.cache.write().unwrap_or_else(|p| p.into_inner());
        cache.clear();
    }
}

impl Default for ApproxQueryCache {
    fn default() -> Self {
        Self::new()
    }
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

// D3：近似缓存全局单例（global_cache + cache_get/put/invalidate_table/stats/configure/clear）
// 已删除——生产走 executor.approx_cache 实例，测试改用本地 ApproxQueryCache::new() 实例。
// query_fingerprint 是纯函数无状态，保留。
