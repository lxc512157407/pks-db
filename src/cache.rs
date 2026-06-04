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

/// 计算请求指纹
pub fn fingerprint(operation: &str, table: &str, filters: &HashMap<String, Value>, fields: &[String]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(operation.as_bytes());
    hasher.update(table.as_bytes());
    let mut pairs: Vec<_> = filters.iter().collect();
    pairs.sort_by_key(|(k, _)| *k);
    for (k, v) in pairs {
        hasher.update(k.as_bytes());
        hasher.update(serde_json::to_string(v).unwrap_or_default().as_bytes());
    }
    for f in fields {
        hasher.update(f.as_bytes());
    }
    hex_encode(hasher.finalize().as_ref())
}

/// 获取缓存
pub fn get(fp: &str) -> Option<DsqpResponse> {
    QUERY_CACHE.get(fp).map(|arc| (*arc).clone())
}

/// 写入缓存
pub fn put(fp: String, response: DsqpResponse, _ttl: Option<Duration>) {
    QUERY_CACHE.insert(fp, Arc::new(response));
}

/// 清空缓存
pub fn clear() {
    QUERY_CACHE.invalidate_all();
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fingerprint() {
        let fp1 = fingerprint("select", "users", &Default::default(), &["id".into()]);
        let fp2 = fingerprint("select", "users", &Default::default(), &["id".into()]);
        let fp3 = fingerprint("select", "users", &Default::default(), &["name".into()]);
        assert_eq!(fp1, fp2);
        assert_ne!(fp1, fp3);
    }
}
