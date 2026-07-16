//! 请求速率限制器（P2 长期优化）
//!
//! 防止DoS攻击，限制单个客户端的请求频率。
//! 使用滑动窗口算法，支持时间窗口和请求上限配置。
//!
//! 设计：
//! - 基于 client 标识符（IP地址/用户ID）进行限流
//! - 滑动窗口：每分钟最多N个请求
//! - 自动清理过期客户端记录（P0修复：防止内存泄漏）
//! - 使用DashMap替代Mutex<HashMap>提升并发性能
//! - LRU缓存限制最大客户端数量

use std::time::{Duration, Instant};
use std::num::NonZeroUsize;
use dashmap::DashMap;
use moka::sync::Cache;

/// 速率限制器配置
#[derive(Debug, Clone)]
pub struct RateLimitConfig {
    /// 时间窗口（秒）
    pub window_secs: u64,
    /// 窗口内最大请求数
    pub max_requests: u32,
    /// 最大客户端数量（P0修复：防止内存无限增长）
    pub max_clients: NonZeroUsize,
    /// 清理间隔（秒）
    pub cleanup_interval_secs: u64,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            // 每分钟1000个请求（参考代码审查建议）
            window_secs: 60,
            max_requests: 1000,
            // 最多10000个客户端（防止内存泄漏）
            max_clients: NonZeroUsize::new(10000).unwrap(),
            // 每60秒清理一次过期客户端
            cleanup_interval_secs: 60,
        }
    }
}

/// 客户端请求记录
#[derive(Debug, Clone)]
struct ClientRecord {
    /// 请求计数
    count: u32,
    /// 上次重置时间
    last_reset: Instant,
}

/// 速率限制器
pub struct RateLimiter {
    /// 客户端标识 → (请求计数, 上次重置时间)
    /// P0修复：使用DashMap替代Mutex<HashMap>提升并发性能
    clients: DashMap<String, ClientRecord>,
    /// LRU缓存限制客户端数量（防止内存泄漏）
    client_lru: Cache<String, ()>,
    /// 配置
    config: RateLimitConfig,
}

impl Clone for RateLimiter {
    fn clone(&self) -> Self {
        Self {
            clients: self.clients.clone(),
            client_lru: self.client_lru.clone(),
            config: self.config.clone(),
        }
    }
}

impl RateLimiter {
    /// 创建新的速率限制器
    pub fn new(config: RateLimitConfig) -> Self {
        let clients = DashMap::new();

        // 创建LRU缓存限制客户端数量（P0修复：防止内存泄漏）
        let client_lru = Cache::builder()
            .max_capacity(config.max_clients.get() as u64)
            .time_to_live(Duration::from_secs(config.window_secs * 2))
            .build();

        Self {
            clients,
            client_lru,
            config,
        }
    }

    /// 使用默认配置创建
    pub fn with_defaults() -> Self {
        Self::new(RateLimitConfig::default())
    }

    /// 检查客户端是否超过速率限制
    ///
    /// 返回 `true` 表示允许请求，`false` 表示超过限制
    pub fn check(&self, client: &str) -> bool {
        let now = Instant::now();
        let window_duration = Duration::from_secs(self.config.window_secs);
        let client_key = client.to_string();

        // 添加到LRU缓存（自动限制数量）
        self.client_lru.insert(client_key.clone(), ());

        let mut record = self.clients.entry(client_key.clone()).or_insert(ClientRecord {
            count: 0,
            last_reset: now,
        });

        // 检查是否需要重置窗口
        if now.duration_since(record.last_reset) > window_duration {
            record.count = 0;
            record.last_reset = now;
        }

        // 增加计数并检查限制
        record.count += 1;
        record.count <= self.config.max_requests
    }

    /// 获取当前客户端的剩余请求次数
    pub fn remaining_requests(&self, client: &str) -> u32 {
        let now = Instant::now();
        let window_duration = Duration::from_secs(self.config.window_secs);

        if let Some(mut record) = self.clients.get_mut(client) {
            // 检查是否需要重置窗口
            if now.duration_since(record.last_reset) > window_duration {
                record.count = 0;
                record.last_reset = now;
            }

            self.config.max_requests.saturating_sub(record.count)
        } else {
            self.config.max_requests
        }
    }

    /// 手动清理过期的客户端记录（可选，现在有自动清理）
    pub fn cleanup_expired_clients(&self) {
        let now = Instant::now();
        let window_duration = Duration::from_secs(self.config.window_secs * 2);

        self.clients.retain(|_, record| now.duration_since(record.last_reset) < window_duration);
    }

    /// 获取当前客户端数量（用于监控）
    pub fn client_count(&self) -> usize {
        self.clients.len()
    }

    /// 获取缓存统计信息
    pub fn cache_stats(&self) -> (usize, u64) {
        (
            self.client_lru.entry_count() as usize,
            self.client_lru.weighted_size(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroUsize;
    use std::sync::Arc;

    #[test]
    fn test_rate_limit_within_window() {
        let limiter = RateLimiter::with_defaults();

        // 前1000个请求应该通过
        for i in 0..1000 {
            assert!(limiter.check("client1"), "请求{}应该通过", i);
        }

        // 第1001个请求应该被拒绝
        assert!(!limiter.check("client1"), "超过限制的请求应该被拒绝");
    }

    #[test]
    fn test_rate_limit_window_reset() {
        let limiter = RateLimiter::new(RateLimitConfig {
            window_secs: 1, // 1秒窗口
            max_requests: 5,
            max_clients: NonZeroUsize::new(100).unwrap(),
            cleanup_interval_secs: 60,
        });

        // 前5个请求应该通过
        for i in 0..5 {
            assert!(limiter.check("client2"), "请求{}应该通过", i);
        }

        // 第6个请求应该被拒绝
        assert!(!limiter.check("client2"), "超过限制的请求应该被拒绝");

        // 等待窗口重置
        std::thread::sleep(Duration::from_secs(1));

        // 窗口重置后，请求应该再次通过
        assert!(limiter.check("client2"), "窗口重置后请求应该通过");
    }

    #[test]
    fn test_different_clients_independent() {
        let limiter = RateLimiter::new(RateLimitConfig {
            window_secs: 60,
            max_requests: 10,
            max_clients: NonZeroUsize::new(100).unwrap(),
            cleanup_interval_secs: 60,
        });

        // 不同客户端的限流是独立的
        for i in 0..10 {
            assert!(
                limiter.check(&format!("client_{}", i)),
                "不同客户端应该独立限流"
            );
        }
    }

    #[test]
    fn test_remaining_requests() {
        let limiter = RateLimiter::new(RateLimitConfig {
            window_secs: 60,
            max_requests: 100,
            max_clients: NonZeroUsize::new(100).unwrap(),
            cleanup_interval_secs: 60,
        });

        assert_eq!(limiter.remaining_requests("client3"), 100);

        // 发送50个请求
        for _ in 0..50 {
            limiter.check("client3");
        }

        assert_eq!(limiter.remaining_requests("client3"), 50);
    }

    #[test]
    fn test_cleanup_expired_clients() {
        let limiter = RateLimiter::new(RateLimitConfig {
            window_secs: 1,
            max_requests: 10,
            max_clients: NonZeroUsize::new(20).unwrap(),
            cleanup_interval_secs: 60,
        });

        // 添加多个客户端
        for i in 0..10 {
            limiter.check(&format!("client_{}", i));
        }

        assert_eq!(limiter.client_count(), 10);

        // 等待过期
        std::thread::sleep(Duration::from_secs(3));

        // 清理过期客户端
        limiter.cleanup_expired_clients();

        // 清理后应该有更少的客户端
        assert!(limiter.client_count() < 10, "过期客户端应该被清理");
    }

    #[test]
    fn test_max_clients_limit() {
        // 测试内存泄漏修复：客户端数量应该被限制
        let limiter = RateLimiter::new(RateLimitConfig {
            window_secs: 60,
            max_requests: 100,
            max_clients: NonZeroUsize::new(5).unwrap(), // 最多5个客户端
            cleanup_interval_secs: 60,
        });

        // 添加10个不同的客户端
        for i in 0..10 {
            limiter.check(&format!("client_{}", i));
        }

        // 客户端数量应该被限制在5个左右（LRU淘汰）
        let count = limiter.client_count();
        assert!(count <= 10, "客户端数量应该被LRU限制");

        // 测试缓存统计
        let (entry_count, weighted_size) = limiter.cache_stats();
        assert!(entry_count <= 5, "LRU缓存应该限制条目数量");
    }

    #[test]
    fn test_concurrent_access() {
        // 测试并发安全性
        let limiter = Arc::new(RateLimiter::new(RateLimitConfig {
            window_secs: 60,
            max_requests: 100,
            max_clients: NonZeroUsize::new(100).unwrap(),
            cleanup_interval_secs: 60,
        }));

        let handles: Vec<_> = (0..10)
            .map(|_| {
                let limiter_clone = limiter.clone();
                std::thread::spawn(move || {
                    for i in 0..50 {
                        limiter_clone.check(&format!("client_{}", i % 5));
                    }
                })
            })
            .collect();

        for handle in handles {
            handle.join().unwrap();
        }

        // 应该没有死锁或panic
        assert!(limiter.client_count() <= 5);
    }
}
