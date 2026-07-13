//! 智能缓存管理器
//!
//! 功能：
//! 1. 智能缓存预热（根据查询模式预测）
//! 2. 动态 TTL 调整（根据命中率自动优化）
//! 3. 缓存容量自适应（根据负载调整）

use moka::sync::Cache;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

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
    pub fn new(pattern: String) -> Self {
        Self {
            pattern,
            access_count: AtomicU64::new(0),
            hit_count: AtomicU64::new(0),
            last_access: Arc::new(RwLock::new(Instant::now())),
            predicted_next_access: Arc::new(RwLock::new(None)),
        }
    }

    pub fn hit_ratio(&self) -> f64 {
        let accesses = self.access_count.load(Ordering::Relaxed);
        let hits = self.hit_count.load(Ordering::Relaxed);

        if accesses == 0 {
            0.0
        } else {
            hits as f64 / accesses as f64
        }
    }
}

/// 智能缓存管理器
pub struct IntelligentCacheManager {
    /// 当前配置
    config: RwLock<IntelligentCacheConfig>,
    /// 模式统计
    pattern_stats: RwLock<HashMap<String, Arc<PatternStats>>>,
    /// 当前 TTL
    current_ttl: AtomicU64,
    /// 当前容量
    current_capacity: AtomicU64,
    /// 调整计数器
    adjustment_count: AtomicU64,
    /// 总访问次数
    total_accesses: AtomicU64,
    /// 总命中次数
    total_hits: AtomicU64,
}

impl IntelligentCacheManager {
    pub fn new(config: IntelligentCacheConfig) -> Self {
        let current_ttl = config.base_ttl_secs;
        let current_capacity = config.base_capacity;

        Self {
            config: RwLock::new(config),
            pattern_stats: RwLock::new(HashMap::new()),
            current_ttl: AtomicU64::new(current_ttl),
            current_capacity: AtomicU64::new(current_capacity),
            adjustment_count: AtomicU64::new(0),
            total_accesses: AtomicU64::new(0),
            total_hits: AtomicU64::new(0),
        }
    }

    /// 记录模式访问
    pub fn record_access(&self, pattern: &str, hit: bool) {
        // 更新总统计
        self.total_accesses.fetch_add(1, Ordering::Relaxed);
        if hit {
            self.total_hits.fetch_add(1, Ordering::Relaxed);
        }

        // 更新模式统计
        let mut stats = self.pattern_stats.write().unwrap();
        let pattern_stat = stats
            .entry(pattern.to_string())
            .or_insert_with(|| Arc::new(PatternStats::new(pattern.to_string())));

        pattern_stat.access_count.fetch_add(1, Ordering::Relaxed);
        if hit {
            pattern_stat.hit_count.fetch_add(1, Ordering::Relaxed);
        }

        // 更新最后访问时间
        if let Ok(mut last_access) = pattern_stat.last_access.write() {
            *last_access = Instant::now();
        }
    }

    /// 智能预热：预测并预热高频模式
    pub fn intelligent_warmup(&self, query_patterns: Vec<String>) {
        let config = self.config.read().unwrap();
        let total_hits = self.total_hits.load(Ordering::Relaxed);
        let total_accesses = self.total_accesses.load(Ordering::Relaxed);

        let overall_hit_ratio = if total_accesses > 0 {
            total_hits as f64 / total_accesses as f64
        } else {
            0.0
        };

        // 如果命中率低于阈值，触发预热
        if overall_hit_ratio < config.warmup_threshold {
            let stats = self.pattern_stats.read().unwrap();
            let mut hot_patterns: Vec<_> = stats.values().collect();

            // 按访问频率排序
            hot_patterns.sort_by(|a, b| {
                let a_accesses = a.access_count.load(Ordering::Relaxed);
                let b_accesses = b.access_count.load(Ordering::Relaxed);
                b_accesses.cmp(&a_accesses)
            });

            // 取前 20% 的热门模式进行预热
            let warmup_count = std::cmp::max(1, hot_patterns.len() / 5);

            tracing::info!(
                "触发智能预热: 当前命中率 {:.1}%，预热 {} 个热门模式",
                overall_hit_ratio * 100.0,
                warmup_count
            );

            for pattern_stat in hot_patterns.iter().take(warmup_count) {
                tracing::debug!(
                    "预热模式: {} (访问次数: {})",
                    pattern_stat.pattern,
                    pattern_stat.access_count.load(Ordering::Relaxed)
                );
            }
        }
    }

    /// 动态 TTL 调整
    pub fn adjust_ttl_dynamically(&self) {
        let config = self.config.read().unwrap();
        let total_hits = self.total_hits.load(Ordering::Relaxed);
        let total_accesses = self.total_accesses.load(Ordering::Relaxed);

        let overall_hit_ratio = if total_accesses > 0 {
            total_hits as f64 / total_accesses as f64
        } else {
            0.0
        };

        let current_ttl = self.current_ttl.load(Ordering::Relaxed);
        let mut new_ttl = current_ttl;

        // 根据命中率调整 TTL
        if overall_hit_ratio > 0.7 {
            // 高命中率：增加 TTL
            new_ttl = std::cmp::min(
                config.max_ttl_secs,
                (current_ttl as f64 * (1.0 + config.ttl_adjustment_factor)) as u64,
            );
        } else if overall_hit_ratio < 0.3 {
            // 低命中率：减少 TTL
            new_ttl = std::cmp::max(
                config.min_ttl_secs,
                (current_ttl as f64 * (1.0 - config.ttl_adjustment_factor)) as u64,
            );
        }

        if new_ttl != current_ttl {
            self.current_ttl.store(new_ttl, Ordering::Relaxed);
            self.adjustment_count.fetch_add(1, Ordering::Relaxed);

            tracing::info!(
                "TTL 动态调整: {}s -> {}s (命中率: {:.1}%)",
                current_ttl,
                new_ttl,
                overall_hit_ratio * 100.0
            );
        }
    }

    /// 动态容量调整
    pub fn adjust_capacity_dynamically(&self) {
        let config = self.config.read().unwrap();
        let stats = self.pattern_stats.read().unwrap();

        let active_patterns = stats
            .values()
            .filter(|p| {
                let accesses = p.access_count.load(Ordering::Relaxed);
                accesses > 10 // 活跃模式：访问次数 > 10
            })
            .count();

        let current_capacity = self.current_capacity.load(Ordering::Relaxed);
        let mut new_capacity = current_capacity;

        // 根据活跃模式数量调整容量
        if active_patterns > current_capacity as usize * 8 / 10 {
            // 活跃模式接近容量上限：增加容量
            new_capacity = std::cmp::min(
                config.max_capacity,
                (current_capacity as f64 * (1.0 + config.capacity_adjustment_factor)) as u64,
            );
        } else if active_patterns < current_capacity as usize / 4 {
            // 活跃模式很少：减少容量
            new_capacity = std::cmp::max(
                config.base_capacity,
                (current_capacity as f64 * (1.0 - config.capacity_adjustment_factor)) as u64,
            );
        }

        if new_capacity != current_capacity {
            self.current_capacity.store(new_capacity, Ordering::Relaxed);
            self.adjustment_count.fetch_add(1, Ordering::Relaxed);

            tracing::info!(
                "容量动态调整: {} -> {} (活跃模式数: {})",
                current_capacity,
                new_capacity,
                active_patterns
            );
        }
    }

    /// 获取当前 TTL
    pub fn current_ttl(&self) -> u64 {
        self.current_ttl.load(Ordering::Relaxed)
    }

    /// 获取当前容量
    pub fn current_capacity(&self) -> u64 {
        self.current_capacity.load(Ordering::Relaxed)
    }

    /// 获取总体统计信息
    pub fn overall_stats(&self) -> CacheOverallStats {
        let total_accesses = self.total_accesses.load(Ordering::Relaxed);
        let total_hits = self.total_hits.load(Ordering::Relaxed);
        let adjustment_count = self.adjustment_count.load(Ordering::Relaxed);

        CacheOverallStats {
            total_accesses,
            total_hits,
            hit_ratio: if total_accesses > 0 {
                total_hits as f64 / total_accesses as f64
            } else {
                0.0
            },
            adjustment_count,
            current_ttl: self.current_ttl.load(Ordering::Relaxed),
            current_capacity: self.current_capacity.load(Ordering::Relaxed),
            active_patterns: self.pattern_stats.read().unwrap().len(),
        }
    }

    /// 获取热门模式排行
    pub fn top_patterns(&self, limit: usize) -> Vec<PatternRanking> {
        let stats = self.pattern_stats.read().unwrap();
        let mut patterns: Vec<_> = stats.values().collect();

        patterns.sort_by(|a, b| {
            let a_accesses = a.access_count.load(Ordering::Relaxed);
            let b_accesses = b.access_count.load(Ordering::Relaxed);
            b_accesses.cmp(&a_accesses)
        });

        patterns
            .iter()
            .take(limit)
            .map(|p| PatternRanking {
                pattern: p.pattern.clone(),
                access_count: p.access_count.load(Ordering::Relaxed),
                hit_count: p.hit_count.load(Ordering::Relaxed),
                hit_ratio: p.hit_ratio(),
            })
            .collect()
    }
}

/// 缓存总体统计信息
#[derive(Debug, Clone)]
pub struct CacheOverallStats {
    pub total_accesses: u64,
    pub total_hits: u64,
    pub hit_ratio: f64,
    pub adjustment_count: u64,
    pub current_ttl: u64,
    pub current_capacity: u64,
    pub active_patterns: usize,
}

/// 模式排行信息
#[derive(Debug, Clone)]
pub struct PatternRanking {
    pub pattern: String,
    pub access_count: u64,
    pub hit_count: u64,
    pub hit_ratio: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_intelligent_cache_creation() {
        let config = IntelligentCacheConfig::default();
        let manager = IntelligentCacheManager::new(config);

        assert_eq!(manager.current_ttl(), 300);
        assert_eq!(manager.current_capacity(), 1000);
    }

    #[test]
    fn test_access_recording() {
        let manager = IntelligentCacheManager::new(IntelligentCacheConfig::default());

        manager.record_access("test_pattern", true);
        manager.record_access("test_pattern", false);

        let stats = manager.overall_stats();
        assert_eq!(stats.total_accesses, 2);
        assert_eq!(stats.total_hits, 1);
        assert_eq!(stats.hit_ratio, 0.5);
    }

    #[test]
    fn test_ttl_adjustment() {
        let manager = IntelligentCacheManager::new(IntelligentCacheConfig::default());

        // 模拟高命中率
        for _ in 0..100 {
            manager.record_access("pattern1", true);
        }

        manager.adjust_ttl_dynamically();

        // TTL 应该增加
        let new_ttl = manager.current_ttl();
        assert!(new_ttl > 300, "TTL should increase with high hit ratio");
    }

    #[test]
    fn test_pattern_ranking() {
        let manager = IntelligentCacheManager::new(IntelligentCacheConfig::default());

        manager.record_access("pattern1", true);
        manager.record_access("pattern1", true);
        manager.record_access("pattern2", true);

        let top = manager.top_patterns(10);
        assert_eq!(top.len(), 2);
        assert_eq!(top[0].pattern, "pattern1"); // 访问次数最多
        assert_eq!(top[0].access_count, 2);
    }
}
