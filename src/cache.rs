/// 查询结果缓存 v2 - 基于 moka TinyLFU
///
/// 研究结论:
/// - 成熟技术: moka (TinyLFU, 内置TTL, 线程安全, 生产验证)
/// - 前沿技术: S3-FIFO (quick_cache, 零写命中, 但需自实现TTL)
/// - 论文思想: PaperCache (自适应淘汰, 但无Rust crate, 小缓存overhead>benefit)
/// - 决策: moka 完美匹配 (<10000条, 读密集, 60s TTL)
use crate::protocol::DsqpResponse;
use moka::sync::Cache;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// 全局查询缓存 - moka TinyLFU + 内置 TTL + 线程安全
static QUERY_CACHE: once_cell::sync::Lazy<Cache<String, Arc<DsqpResponse>>> =
    once_cell::sync::Lazy::new(|| {
        Cache::builder()
            .max_capacity(8192)
            .time_to_live(Duration::from_secs(60))
            .initial_capacity(1024)
            .build()
    });

/// Compute request fingerprint for plan cache.
/// Multi-table fields: HashMap<table_name, Vec<field_name>>.
pub fn fingerprint(
    operation: &str,
    table: &str,
    filters: &HashMap<String, Value>,
    fields: &HashMap<String, Vec<String>>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(operation.as_bytes());
    hasher.update(table.as_bytes());
    let mut pairs: Vec<_> = filters.iter().collect();
    pairs.sort_by_key(|(k, _)| *k);
    for (k, v) in pairs {
        hasher.update(k.as_bytes());
        hasher.update(serde_json::to_string(v).unwrap_or_default().as_bytes());
    }
    let mut field_pairs: Vec<_> = fields.iter().collect();
    field_pairs.sort_by_key(|(k, _)| *k);
    for (table_name, field_list) in field_pairs {
        hasher.update(table_name.as_bytes());
        let mut sorted = field_list.clone();
        sorted.sort();
        for f in &sorted {
            hasher.update(f.as_bytes());
        }
    }
    hex_encode(hasher.finalize().as_ref())
}

/// 获取缓存（返回 Arc，避免深拷贝）
pub fn get(fp: &str) -> Option<Arc<DsqpResponse>> {
    QUERY_CACHE.get(fp)
}

/// 写入缓存（接收所有权，返回 Arc 供调用方继续使用，避免额外 clone）
pub fn put(fp: String, response: DsqpResponse, _ttl: Option<Duration>) -> Arc<DsqpResponse> {
    record_table_fp(&response.table, &fp);
    let arc = Arc::new(response);
    QUERY_CACHE.insert(fp, Arc::clone(&arc));
    arc
}

/// 清空缓存
pub fn clear() {
    QUERY_CACHE.invalidate_all();
}

/// 按 table 清除该表相关的缓存条目
/// 通过维护的 table → fingerprints 映射精确清除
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

/// 记录 table → fingerprint 映射（在 put 时调用）
pub fn record_table_fp(table: &str, fp: &str) {
    let mut mapping = TABLE_FP_MAPPING.write().unwrap();
    mapping.entry(table.to_string())
        .or_insert_with(Vec::new)
        .push(fp.to_string());
}

use std::sync::RwLock as StdRwLock;

/// table → fingerprints 映射，用于 invalidate_table 精确清除
static TABLE_FP_MAPPING: once_cell::sync::Lazy<StdRwLock<HashMap<String, Vec<String>>>> =
    once_cell::sync::Lazy::new(|| StdRwLock::new(HashMap::new()));

/// 缓存统计
pub fn stats() -> CacheStats {
    CacheStats {
        entries: QUERY_CACHE.entry_count() as usize,
        total_hits: 0,
    }
}

#[derive(Debug, Clone)]
pub struct CacheStats {
    pub entries: usize,
    pub total_hits: u64,
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}



// ========================================================================
// Plan Cache - caches query patterns (not values)
// ========================================================================

/// A simple LRU plan cache for query plans.
/// Uses moka internally for TTL-based eviction.
pub struct PlanCache {
    cache: Cache<String, Arc<serde_json::Value>>,
}

impl PlanCache {
    pub fn new(max_capacity: usize) -> Self {
        Self {
            cache: Cache::builder()
                .max_capacity(max_capacity as u64)
                .time_to_live(Duration::from_secs(300))
                .initial_capacity(256)
                .build(),
        }
    }

    pub fn insert_plan(&self, fingerprint: String, plan_json: serde_json::Value) {
        self.cache.insert(fingerprint, Arc::new(plan_json));
    }

    pub fn get_plan(&self, fingerprint: &str) -> Option<serde_json::Value> {
        self.cache.get(fingerprint).map(|arc| (*arc).clone())
    }

    pub fn len(&self) -> usize {
        self.cache.entry_count() as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fingerprint() {
        let fields1: HashMap<String, Vec<String>> = HashMap::from([("users".into(), vec!["id".into()])]);
        let fields2: HashMap<String, Vec<String>> = HashMap::from([("users".into(), vec!["id".into()])]);
        let fields3: HashMap<String, Vec<String>> = HashMap::from([("users".into(), vec!["name".into()])]);
        let fp1 = fingerprint("select", "users", &Default::default(), &fields1);
        let fp2 = fingerprint("select", "users", &Default::default(), &fields2);
        let fp3 = fingerprint("select", "users", &Default::default(), &fields3);
        assert_eq!(fp1, fp2);
        assert_ne!(fp1, fp3);
    }
}
