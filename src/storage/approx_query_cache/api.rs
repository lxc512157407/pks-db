//! 近似查询缓存公共 API
//!
//! 提供全局缓存操作函数：查询、写入、失效、统计和配置。
//!
//! 实现成熟度: [Partial]

use super::cache::{encode_rows_binary, ApproxCache};
use crate::storage::observer::ObserverSystem;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

/// 全局近似查询缓存
// S-3 TODO: instance-ize — global static 破坏多实例隔离
static APPROX_CACHE: once_cell::sync::Lazy<RwLock<ApproxCache>> =
    once_cell::sync::Lazy::new(|| RwLock::new(ApproxCache::new(60, 1000)));

/// 已注册 observer 的表
// S-3 TODO: instance-ize — global static 破坏多实例隔离
static REGISTERED_TABLES: once_cell::sync::Lazy<RwLock<Vec<String>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(Vec::new()));

/// 生成查询指纹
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

/// 查询缓存（精确匹配 + 语义近似匹配）
///
/// 返回 (二进制结果, 总行数)
pub fn cache_get(
    table: &str,
    filters: &HashMap<String, Value>,
    fields: &[String],
) -> Option<(Vec<u8>, u64)> {
    let key = query_fingerprint(table, filters, fields);
    if let Ok(mut cache) = APPROX_CACHE.write() {
        // 1. 精确匹配
        if let Some(result) = cache.get_and_touch(&key) {
            return Some(result);
        }
        // 2. 语义近似匹配
        let features = ApproxCache::filters_to_features(filters);
        if let Some(result) = cache.semantic_lookup(table, &features) {
            return Some(result);
        }
    }
    None
}

/// 写入缓存（二进制序列化 + 智能适配）
pub fn cache_put(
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
    if let Ok(mut cache) = APPROX_CACHE.write() {
        cache.put_binary(key, binary, total, feature_vec);
    }

    if let Ok(mut tables) = REGISTERED_TABLES.write() {
        if !tables.iter().any(|t| t == table) {
            let _observer_id = observers.register_observer(table, move |event| {
                if let Ok(mut cache) = APPROX_CACHE.write() {
                    cache.invalidate_table(&event.table);
                }
            });
            tables.push(table.to_string());
        }
    }
}

/// 失效指定表的所有缓存
pub fn invalidate_table(table: &str) {
    if let Ok(mut cache) = APPROX_CACHE.write() {
        cache.invalidate_table(table);
    }
}

/// 缓存统计
pub fn cache_stats() -> (usize, u64) {
    if let Ok(cache) = APPROX_CACHE.read() {
        cache.stats()
    } else {
        (0, 0)
    }
}

/// 配置缓存参数
pub fn cache_configure(ttl_secs: u64, max_entries: usize) {
    if let Ok(mut cache) = APPROX_CACHE.write() {
        cache.default_ttl = ttl_secs;
        cache.max_entries = max_entries;
    }
}

/// A-81 S-2: 清空全部近似查询缓存。
pub fn cache_clear() {
    if let Ok(mut cache) = APPROX_CACHE.write() {
        cache.clear();
    }
}
