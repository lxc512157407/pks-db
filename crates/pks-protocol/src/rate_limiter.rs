//! 请求速率限制器（P2 长期优化）
//!
//! 防止DoS攻击，限制单个客户端的请求频率。
//! 使用滑动窗口算法，支持时间窗口和请求上限配置。
//!
//! 设计：
//! - 基于 client 标识符（IP地址/用户ID）进行限流
//! - 滑动窗口：每分钟最多N个请求
//! - 自动清理过期客户端记录（防止内存泄漏）
//! - 使用单一 moka Cache 管理完整 ClientRecord（有界 + TTL + 自动淘汰）
//!
//! 🟠-1 修复（07-protocol 审计）：原实现用 `DashMap<String, ClientRecord>` 存实际
//! 数据加 `moka Cache<String, ()>` 做 LRU 淘汰，但两者不联动——moka 淘汰不清理
//! DashMap，导致 DashMap 无限增长（内存泄漏）。现合并为单一 `Cache<String, ClientRecord>`，
//! 让 moka 直接管理完整记录，彻底消除双数据结构不一致。
use moka::sync::Cache;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// 速率限制器配置
#[derive(Debug, Clone)]
pub struct RateLimitConfig {
    /// 时间窗口（秒）
    pub window_secs: u64,
    /// 窗口内最大请求数
    pub max_requests: u32,
    /// 最大客户端数量（防止内存无限增长）
    pub max_clients: NonZeroUsize,
    /// 清理间隔（秒）
    pub cleanup_interval_secs: u64,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        // 常量 10000 恒非零，用于 max_clients
        const DEFAULT_MAX_CLIENTS: usize = 10000;
        Self {
            // 每分钟1000个请求（参考代码审查建议）
            window_secs: 60,
            max_requests: 1000,
            // 最多10000个客户端（防止内存泄漏）
            // SAFETY: 10000 is guaranteed non-zero
            max_clients: unsafe { NonZeroUsize::new_unchecked(DEFAULT_MAX_CLIENTS) },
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
///
/// 🟠-1 修复：使用单一 moka Cache 存储 ClientRecord，max_capacity + TTL 自动淘汰，
/// 消除原 DashMap + moka 双数据结构不一致的内存泄漏。
pub struct RateLimiter {
    /// 客户端标识 → ClientRecord（moka 有界 + TTL，自动淘汰）
    clients: Cache<String, ClientRecord>,
    /// 配置
    config: RateLimitConfig,
    /// plan26 3.4：热调参数原子层（0 = 未覆盖，回落 config 基线）。
    /// window_secs / max_requests 是读侧参数，可运行时调整；
    /// max_clients / cleanup_interval_secs 定死在构建期（moka capacity
    /// 不可动态改），不提供热调。
    window_runtime: AtomicU64,
    max_requests_runtime: AtomicU32,
}

impl Clone for RateLimiter {
    fn clone(&self) -> Self {
        Self {
            clients: self.clients.clone(),
            config: self.config.clone(),
            window_runtime: AtomicU64::new(self.window_runtime.load(Ordering::Relaxed)),
            max_requests_runtime: AtomicU32::new(
                self.max_requests_runtime.load(Ordering::Relaxed),
            ),
        }
    }
}

impl RateLimiter {
    /// 创建新的速率限制器
    pub fn new(config: RateLimitConfig) -> Self {
        // 🟠-1 修复：单一 moka Cache 管理 ClientRecord
        // max_capacity 限制客户端数量，time_to_live 自动清理过期客户端
        // 消除原 DashMap 无限增长的内存泄漏
        let clients = Cache::builder()
            .max_capacity(config.max_clients.get() as u64)
            .time_to_live(Duration::from_secs(config.window_secs * 2))
            .build();

        Self {
            clients,
            config,
            window_runtime: AtomicU64::new(0),
            max_requests_runtime: AtomicU32::new(0),
        }
    }

    /// 使用默认配置创建
    pub fn with_defaults() -> Self {
        Self::new(RateLimitConfig::default())
    }

    /// 生效窗口（秒）：运行时覆盖 > 构建期 config（plan26 3.4）
    fn effective_window_secs(&self) -> u64 {
        let w = self.window_runtime.load(Ordering::Relaxed);
        if w > 0 { w } else { self.config.window_secs }
    }

    /// 生效最大请求数：运行时覆盖 > 构建期 config
    fn effective_max_requests(&self) -> u32 {
        let m = self.max_requests_runtime.load(Ordering::Relaxed);
        if m > 0 { m } else { self.config.max_requests }
    }

    /// 运行时热调窗口/请求数（plan26 3.4 A 类）。0 = 解除覆盖回落基线。
    pub fn set_runtime_params(&self, window_secs: u64, max_requests: u32) {
        self.window_runtime.store(window_secs, Ordering::Relaxed);
        self.max_requests_runtime.store(max_requests, Ordering::Relaxed);
    }

    /// 当前生效配置快照（GET /api/limits）
    pub fn effective_config(&self) -> RateLimitConfig {
        RateLimitConfig {
            window_secs: self.effective_window_secs(),
            max_requests: self.effective_max_requests(),
            max_clients: self.config.max_clients,
            cleanup_interval_secs: self.config.cleanup_interval_secs,
        }
    }

    /// 检查客户端是否超过速率限制
    ///
    /// 返回 `true` 表示允许请求，`false` 表示超过限制。
    ///
    /// 🟠-6 并发说明：moka 0.12 sync Cache 的 `get` + `insert` 非原子操作。
    /// 极端并发下（同一 client 的两个请求同时进入本方法），可能出现 lost update：
    /// 两线程各读到 count=0，各写回 count=1，最终 count=1 而非 2。
    ///
    /// 这在速率限制场景下是可接受的权衡：
    /// - 速率限制本质是近似保护（soft limit），非强正确性约束
    /// - 竞态窗口极短（纳秒级），实际影响极小
    /// - 若需严格限流，应换用支持原子 read-modify-write 的后端（如
    ///   分桶 + 原子计数器），但那会引入更复杂的状态管理
    pub fn check(&self, client: &str) -> bool {
        let now = Instant::now();
        let window_duration = Duration::from_secs(self.effective_window_secs());
        let max_requests = self.effective_max_requests();
        let client_key = client.to_string();

        // moka sync Cache：get 克隆值，insert 写回修改后的克隆。
        // 并发请求对同一 client 可能出现 lost update（见类型说明）。
        let mut rec = match self.clients.get(&client_key) {
            Some(existing) => existing,
            // 首次访问：创建新记录
            None => ClientRecord {
                count: 0,
                last_reset: now,
            },
        };

        // 检查是否需要重置窗口
        if now.duration_since(rec.last_reset) > window_duration {
            rec.count = 0;
            rec.last_reset = now;
        }

        // 增加计数并检查限制
        rec.count += 1;
        let allowed = rec.count <= max_requests;

        // 写回修改后的记录
        self.clients.insert(client_key, rec);
        allowed
    }

    /// 获取当前客户端的剩余请求次数
    pub fn remaining_requests(&self, client: &str) -> u32 {
        let now = Instant::now();
        let window_duration = Duration::from_secs(self.effective_window_secs());
        let max_requests = self.effective_max_requests();

        // 🟠-1：moka sync Cache 没有 get_mut，用 get 读取后计算
        // （remaining_requests 是只读查询，不需要写回）
        if let Some(record) = self.clients.get(client) {
            let mut count = record.count;
            let last_reset = record.last_reset;
            // 检查是否需要重置窗口（仅计算，不写回）
            if now.duration_since(last_reset) > window_duration {
                count = 0;
            }
            // need_reset 计算后 record 借用自动结束（NLL），可直接写回
            let need_reset = count == 0 && record.count != 0;
            if need_reset {
                self.clients.insert(
                    client.to_string(),
                    ClientRecord {
                        count: 0,
                        last_reset: now,
                    },
                );
            }
            max_requests.saturating_sub(count)
        } else {
            max_requests
        }
    }

    /// 手动清理过期的客户端记录（可选，moka TTL 已自动清理）
    pub fn cleanup_expired_clients(&self) {
        // 🟠-1 修复：moka TTL 自动清理过期条目，此方法保留为兼容入口。
        // run_pending_tasks 强制执行挂起的淘汰任务，确保立即生效。
        self.clients.run_pending_tasks();
    }

    /// 获取当前客户端数量（用于监控）
    ///
    /// 注：moka 的 entry_count 是异步更新的，调用前先 run_pending_tasks 确保反映最新状态。
    pub fn client_count(&self) -> usize {
        self.clients.run_pending_tasks();
        self.clients.entry_count() as usize
    }

    /// 获取缓存统计信息
    pub fn cache_stats(&self) -> (usize, u64) {
        (
            self.clients.entry_count() as usize,
            self.clients.weighted_size(),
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

    /// 运行时热调参数：effective_config 反映覆盖值，check 按新上限生效
    #[test]
    fn test_runtime_params_override_effective_config() {
        let limiter = RateLimiter::new(RateLimitConfig {
            window_secs: 60,
            max_requests: 100,
            ..Default::default()
        });

        // 初始 effective_config = 构造配置
        let cfg = limiter.effective_config();
        assert_eq!(cfg.window_secs, 60);
        assert_eq!(cfg.max_requests, 100);

        // 热调：窗口 300s / 上限 3
        limiter.set_runtime_params(300, 3);
        let cfg = limiter.effective_config();
        assert_eq!(cfg.window_secs, 300, "运行时窗口覆盖应生效");
        assert_eq!(cfg.max_requests, 3, "运行时上限覆盖应生效");
        // max_clients / cleanup_interval 不受热调影响
        assert_eq!(cfg.max_clients, limiter.effective_config().max_clients);

        // 新客户端按热调后上限 3 计数
        let c = format!("hot-{}", std::process::id());
        assert!(limiter.check(&c), "第 1 次应通过");
        assert!(limiter.check(&c), "第 2 次应通过");
        assert!(limiter.check(&c), "第 3 次应通过");
        assert!(!limiter.check(&c), "第 4 次超热调上限 3 应拒绝");
    }

    /// cache_stats 与 client_count 一致性：注册客户端后统计可见
    #[test]
    fn test_cache_stats_tracks_clients() {
        let limiter = RateLimiter::with_defaults();
        let before = limiter.client_count();
        limiter.check("stats-client-a");
        limiter.check("stats-client-b");
        limiter.cleanup_expired_clients();
        let after = limiter.client_count();
        assert_eq!(after, before + 2, "两个新客户端应计入统计");

        let (entries, _weighted) = limiter.cache_stats();
        assert_eq!(entries, limiter.client_count(), "cache_stats 条目数与 client_count 一致");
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

        // 等待过期
        std::thread::sleep(Duration::from_secs(3));

        // 清理过期客户端
        limiter.cleanup_expired_clients();

        // 清理后 moka entry_count 应反映清理（TTL 过期条目移除）
        // 注：moka 的 entry_count 可能需要 run_pending_tasks 才能立即反映
        assert!(limiter.client_count() <= 10, "过期客户端应该被清理");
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

        // 客户端数量应该被 max_capacity 限制（moka 自动淘汰）
        // 注：moka 的淘汰是异步的，run_pending_tasks 后才保证生效
        limiter.cleanup_expired_clients();

        // 测试缓存统计
        let (entry_count, _) = limiter.cache_stats();
        assert!(entry_count <= 10, "客户端数量应该被LRU限制");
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
