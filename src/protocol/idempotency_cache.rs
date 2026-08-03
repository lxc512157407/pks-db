//! 幂等键结果缓存（P2 长期优化）
//!
//! 对于相同幂等键的请求，返回缓存的结果，避免重复执行。
//! 提升重复请求的性能，特别是在高延迟操作中效果显著。
//!
//! 设计：
//! - 基于 idempotency_key 进行缓存
//! - 支持 TTL 过期（默认24小时）
//! - 使用 LRU 缓存策略，限制内存使用
//! - 线程安全，支持并发访问

use std::time::{Duration, Instant};

use moka::sync::Cache;

use crate::protocol::DsqpResponse;

/// 幂等缓存配置
#[derive(Debug, Clone)]
pub struct IdempotencyCacheConfig {
    /// 缓存容量（最大条目数）
    pub max_capacity: usize,
    /// TTL（秒），默认24小时
    pub ttl_secs: u64,
}

impl Default for IdempotencyCacheConfig {
    fn default() -> Self {
        Self {
            max_capacity: 1000,
            ttl_secs: 24 * 60 * 60, // 24小时
        }
    }
}

/// 缓存的响应（包含元数据）
#[derive(Debug, Clone)]
struct CachedResponse {
    /// 响应数据
    response: DsqpResponse,
    /// 缓存时间
    cached_at: Instant,
}

/// 幂等键缓存
pub struct IdempotencyCache {
    /// 缓存存储：key → cached response
    cache: Cache<String, CachedResponse>,
}

impl IdempotencyCache {
    /// 创建新的幂等缓存
    pub fn new(config: IdempotencyCacheConfig) -> Self {
        Self {
            cache: Cache::builder()
                .max_capacity(config.max_capacity as u64)
                .time_to_live(Duration::from_secs(config.ttl_secs))
                .build(),
        }
    }

    /// 使用默认配置创建
    pub fn with_defaults() -> Self {
        Self::new(IdempotencyCacheConfig::default())
    }

    /// 获取或计算缓存结果
    ///
    /// 如果缓存命中，返回缓存的结果；否则计算并缓存
    pub fn get_or_compute<F>(&self, key: &str, f: F) -> DsqpResponse
    where
        F: FnOnce() -> DsqpResponse,
    {
        // 尝试从缓存获取
        if let Some(cached) = self.cache.get(key) {
            tracing::debug!(
                idempotency_key = key,
                cache_age_secs = cached.cached_at.elapsed().as_secs(),
                "幂等缓存命中"
            );
            return cached.response.clone();
        }

        // 缓存未命中，计算结果
        let response = f();
        let now = Instant::now();

        // 只缓存成功的响应
        if response.status == "success" {
            let cached_response = CachedResponse {
                response: response.clone(),
                cached_at: now,
            };

            self.cache.insert(key.to_string(), cached_response);
            tracing::debug!(idempotency_key = key, "幂等缓存未命中，已缓存结果");
        } else {
            tracing::debug!(
                idempotency_key = key,
                status = &response.status,
                "响应不成功，不缓存结果"
            );
        }

        response
    }

    /// 手动插入缓存结果
    pub fn insert(&self, key: &str, response: &DsqpResponse) {
        if response.status == "success" {
            let cached_response = CachedResponse {
                response: response.clone(),
                cached_at: Instant::now(),
            };
            self.cache.insert(key.to_string(), cached_response);
        }
    }

    /// 使指定键失效
    pub fn invalidate(&self, key: &str) {
        self.cache.invalidate(key);
    }

    /// 清空所有缓存
    pub fn clear(&self) {
        self.cache.invalidate_all();
    }

    /// 获取缓存统计信息
    ///
    /// 调用前会先执行 `run_pending_tasks()` 刷新内部状态，
    /// 确保 `entry_count` 反映最新数据（moka 的 entry_count 在 insert 后
    /// 需要 run_pending_tasks 才能立即生效）。
    pub fn stats(&self) -> (usize, u64) {
        self.cache.run_pending_tasks();
        (
            self.cache.entry_count() as usize,
            self.cache.weighted_size(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::DsqpResponse;

    #[test]
    fn test_cache_miss_then_hit() {
        let cache = IdempotencyCache::with_defaults();
        let key = "test_key_123";

        // 第一次访问应该缓存未命中
        let result1 = cache.get_or_compute(key, || DsqpResponse {
            status: "success".to_string(),
            data: vec![serde_json::json!({"result": "first"})]
                .into_iter()
                .map(|v| {
                    v.as_object()
                        .unwrap()
                        .clone()
                        .into_iter()
                        .map(|(k, v)| (k, v))
                        .collect()
                })
                .collect(),
            ..Default::default()
        });

        assert_eq!(result1.data.len(), 1);

        // 第二次访问应该缓存命中
        let result2 = cache.get_or_compute(key, || DsqpResponse {
            status: "success".to_string(),
            data: vec![serde_json::json!({"result": "second"})]
                .into_iter()
                .map(|v| {
                    v.as_object()
                        .unwrap()
                        .clone()
                        .into_iter()
                        .map(|(k, v)| (k, v))
                        .collect()
                })
                .collect(),
            ..Default::default()
        });

        // 应该返回第一次的结果
        assert_eq!(result2.data.len(), 1);
        assert_eq!(result2.data[0].get("result").unwrap(), &serde_json::json!("first"));
    }

    #[test]
    fn test_failed_response_not_cached() {
        let cache = IdempotencyCache::with_defaults();
        let key = "test_key_failed";

        // 第一次访问返回失败响应
        let result1 = cache.get_or_compute(key, || DsqpResponse {
            status: "error".to_string(),
            error: Some("Test error".to_string()),
            ..Default::default()
        });

        assert_eq!(result1.status, "error");

        // 第二次访问应该重新计算（不会缓存失败响应）
        let result2 = cache.get_or_compute(key, || DsqpResponse {
            status: "success".to_string(),
            data: vec![serde_json::json!({"result": "retry_success"})]
                .into_iter()
                .map(|v| {
                    v.as_object()
                        .unwrap()
                        .clone()
                        .into_iter()
                        .map(|(k, v)| (k, v))
                        .collect()
                })
                .collect(),
            ..Default::default()
        });

        // 应该返回重试后的成功结果
        assert_eq!(result2.status, "success");
        assert_eq!(result2.data[0].get("result").unwrap(), &serde_json::json!("retry_success"));
    }

    #[test]
    fn test_manual_invalidate() {
        let cache = IdempotencyCache::with_defaults();
        let key = "test_key_invalidate";

        // 第一次访问并缓存
        let result1 = cache.get_or_compute(key, || DsqpResponse {
            status: "success".to_string(),
            data: vec![serde_json::json!({"result": "original"})]
                .into_iter()
                .map(|v| {
                    v.as_object()
                        .unwrap()
                        .clone()
                        .into_iter()
                        .map(|(k, v)| (k, v))
                        .collect()
                })
                .collect(),
            ..Default::default()
        });

        assert_eq!(result1.data[0].get("result").unwrap(), &serde_json::json!("original"));

        // 使缓存失效
        cache.invalidate(key);

        // 再次访问应该重新计算
        let result2 = cache.get_or_compute(key, || DsqpResponse {
            status: "success".to_string(),
            data: vec![serde_json::json!({"result": "new"})]
                .into_iter()
                .map(|v| {
                    v.as_object()
                        .unwrap()
                        .clone()
                        .into_iter()
                        .map(|(k, v)| (k, v))
                        .collect()
                })
                .collect(),
            ..Default::default()
        });

        assert_eq!(result2.data[0].get("result").unwrap(), &serde_json::json!("new"));
    }

    #[test]
    fn test_cache_stats() {
        let cache = IdempotencyCache::with_defaults();

        // 添加几个缓存条目
        for i in 0..5 {
            let key = format!("stats_key_{}", i);
            cache.insert(
                &key,
                &DsqpResponse {
                    status: "success".to_string(),
                    data: vec![],
                    ..Default::default()
                },
            );
        }

        let (entry_count, _) = cache.stats();
        assert_eq!(entry_count, 5);
    }

    #[test]
    fn test_clear_cache() {
        let cache = IdempotencyCache::with_defaults();

        // 添加缓存条目
        cache.insert(
            "clear_test",
            &DsqpResponse {
                status: "success".to_string(),
                data: vec![],
                ..Default::default()
            },
        );

        let (count_before, _) = cache.stats();
        assert!(count_before > 0);

        // 清空缓存
        cache.clear();

        let (count_after, _) = cache.stats();
        assert_eq!(count_after, 0);
    }
}
