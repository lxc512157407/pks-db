/// 智能缓存配置和统计模块
///
/// 提供智能缓存的配置定义和模式统计功能

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Instant;

/// 智能缓存配置
#[derive(Debug, Clone)]
pub struct IntelligentCacheConfig {
    /// 基础 TTL（秒）
    pub base_ttl_secs: u64,
    /// 最大 TTL（秒）
    pub max_ttl_secs: u64,
    /// 最小 TTL（秒）
    pub min_ttl_secs: u64,
    /// 基础容量
    pub base_capacity: u64,
    /// 最大容量
    pub max_capacity: u64,
    /// 预热阈值命中率（低于此值时触发预热）
    pub warmup_threshold: f64,
    /// TTL 调整因子（每次调整的百分比）
    pub ttl_adjustment_factor: f64,
    /// 容量调整因子（每次调整的百分比）
    pub capacity_adjustment_factor: f64,
}

impl Default for IntelligentCacheConfig {
    fn default() -> Self {
        Self {
            base_ttl_secs: 300, // 5分钟
            max_ttl_secs: 3600, // 1小时
            min_ttl_secs: 60,   // 1分钟
            base_capacity: 1000,
            max_capacity: 10000,
            warmup_threshold: 0.5,           // 50%命中率
            ttl_adjustment_factor: 0.2,      // 20%调整
            capacity_adjustment_factor: 0.5, // 50%调整
        }
    }
}

/// 模式统计信息
#[derive(Debug)]
pub struct PatternStats {
    /// 模式指纹
    pub pattern: String,
    /// 访问次数
    pub access_count: AtomicU64,
    /// 命中次数
    pub hit_count: AtomicU64,
    /// 最后访问时间
    pub last_access: Arc<RwLock<Instant>>,
    /// 预测的下次访问时间
    pub predicted_next_access: Arc<RwLock<Option<Instant>>>,
}

impl PatternStats {
    /// 创建新的模式统计
    pub fn new(pattern: String) -> Self {
        Self {
            pattern,
            access_count: AtomicU64::new(0),
            hit_count: AtomicU64::new(0),
            last_access: Arc::new(RwLock::new(Instant::now())),
            predicted_next_access: Arc::new(RwLock::new(None)),
        }
    }

    /// 计算命中率
    pub fn hit_ratio(&self) -> f64 {
        let accesses = self.access_count.load(Ordering::Relaxed);
        let hits = self.hit_count.load(Ordering::Relaxed);

        if accesses == 0 {
            0.0
        } else {
            hits as f64 / accesses as f64
        }
    }

    /// 记录访问
    pub fn record_access(&self, hit: bool) {
        self.access_count.fetch_add(1, Ordering::Relaxed);
        if hit {
            self.hit_count.fetch_add(1, Ordering::Relaxed);
        }
    }
}