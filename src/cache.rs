/// 查询结果缓存 - 基于指纹的 DashMap 缓存
use crate::protocol::DsqpResponse;
use dashmap::DashMap;
use once_cell::sync::Lazy;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// 缓存条目
struct CacheEntry {
    response: DsqpResponse,
    created_at: Instant,
    ttl: Option<Duration>,
    hits: u64,
}

impl CacheEntry {
    fn is_expired(&self) -> bool {
        self.ttl
            .map(|t| self.created_at.elapsed() > t)
            .unwrap_or(false)
    }
}

/// 全局指纹缓存
static FINGERPRINT_CACHE: Lazy<DashMap<String, CacheEntry>> = Lazy::new(|| {
    DashMap::with_capacity(8192)
});

/// 最大缓存条目数
const MAX_CACHE_ENTRIES: usize = 8192;

/// 计算请求指纹
pub fn fingerprint(operation: &str, table: &str, filters: &HashMap<String, Value>, fields: &[String]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(operation.as_bytes());
    hasher.update(table.as_bytes());
    // 按 key 排序保证一致性
    let mut pairs: Vec<_> = filters.iter().collect();
    pairs.sort_by_key(|(k, _)| *k);
    for (k, v) in pairs {
        hasher.update(k.as_bytes());
        hasher.update(serde_json::to_string(v).unwrap_or_default().as_bytes());
    }
    for f in fields {
        hasher.update(f.as_bytes());
    }
    hex::encode(hasher.finalize())
}

/// 获取缓存
pub fn get(fp: &str) -> Option<DsqpResponse> {
    if let Some(mut entry) = FINGERPRINT_CACHE.get_mut(fp) {
        if entry.is_expired() {
            drop(entry);
            FINGERPRINT_CACHE.remove(fp);
            return None;
        }
        entry.hits += 1;
        return Some(entry.response.clone());
    }
    None
}

/// 写入缓存
pub fn put(fp: String, response: DsqpResponse, ttl: Option<Duration>) {
    // 容量检查
    if FINGERPRINT_CACHE.len() >= MAX_CACHE_ENTRIES {
        // 简单淘汰：清除最早 25% 的条目
        let to_remove: Vec<String> = FINGERPRINT_CACHE
            .iter()
            .take(MAX_CACHE_ENTRIES / 4)
            .map(|r| r.key().clone())
            .collect();
        for key in to_remove {
            FINGERPRINT_CACHE.remove(&key);
        }
    }
    FINGERPRINT_CACHE.insert(
        fp,
        CacheEntry {
            response,
            created_at: Instant::now(),
            ttl,
            hits: 0,
        },
    );
}

/// 清空缓存
pub fn clear() {
    FINGERPRINT_CACHE.clear();
}

/// 缓存统计
pub fn stats() -> CacheStats {
    let mut total_hits = 0u64;
    let mut expired = 0usize;
    for entry in FINGERPRINT_CACHE.iter() {
        total_hits += entry.hits;
        if entry.is_expired() {
            expired += 1;
        }
    }
    CacheStats {
        entries: FINGERPRINT_CACHE.len(),
        total_hits,
        expired,
    }
}

#[derive(Debug, Clone)]
pub struct CacheStats {
    pub entries: usize,
    pub total_hits: u64,
    pub expired: usize,
}

// hex 编码简单实现（避免额外依赖）
mod hex {
    const HEX_CHARS: &[u8; 16] = b"0123456789abcdef";

    pub fn encode(bytes: impl AsRef<[u8]>) -> String {
        let bytes = bytes.as_ref();
        let mut s = String::with_capacity(bytes.len() * 2);
        for &b in bytes {
            s.push(HEX_CHARS[(b >> 4) as usize] as char);
            s.push(HEX_CHARS[(b & 0x0f) as usize] as char);
        }
        s
    }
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
