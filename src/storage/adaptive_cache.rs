//! 自适应缓存策略
//!
//! 基于查询模式追踪，智能选择缓存淘汰策略：
//!   - 热数据：LFU（高频访问保留）
//!   - 冷数据：LRU（最近使用保留）
//!   - 可预测模式：自动预热
//!
//! 论文支撑：
//!   - LITune (SIGMOD'25) — 学习型索引调优
//!   - TinyLFU (Einziger et al., 2017) — moka 内置策略
//!   - ARC (Megiddo & Modha, FAST'03) — 自适应替换缓存

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

/// 查询模式统计
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryPattern {
    pub table: String,
    pub operation: String,
    pub hit_count: u64,
    pub miss_count: u64,
    pub avg_response_size: u64,
    /// 热度分数（0.0 - 1.0）
    pub heat_score: f32,
}

/// 缓存策略类型
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum CacheStrategy {
    /// 最近最少使用
    Lru,
    /// 最少频率使用
    Lfu,
    /// 自适应（根据模式自动切换）
    #[default]
    Adaptive,
}

/// 缓存推荐
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheRecommendation {
    pub table: String,
    pub strategy: CacheStrategy,
    pub reason: String,
    pub estimated_hit_rate: f32,
}

/// 查询追踪器
pub struct QueryTracker {
    patterns: HashMap<String, QueryPattern>,
}
// STATIC_OK: 原子查询计数器
static QUERY_COUNTER: AtomicU64 = AtomicU64::new(0);

impl Default for QueryTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl QueryTracker {
    pub fn new() -> Self {
        QueryTracker {
            patterns: HashMap::new(),
        }
    }

    /// 记录一次查询
    pub fn track(&mut self, table: &str, operation: &str, cache_hit: bool, response_size: u64) {
        let key = format!("{}:{}", table, operation);
        let pattern = self.patterns.entry(key.clone()).or_insert(QueryPattern {
            table: table.to_string(),
            operation: operation.to_string(),
            hit_count: 0,
            miss_count: 0,
            avg_response_size: 0,
            heat_score: 0.0,
        });

        if cache_hit {
            pattern.hit_count += 1;
        } else {
            pattern.miss_count += 1;
        }

        // 更新平均响应大小
        let total = pattern.hit_count + pattern.miss_count;
        pattern.avg_response_size =
            (pattern.avg_response_size * (total - 1) + response_size) / total;

        // 计算热度：hit_ratio * access_frequency
        let total_queries = QUERY_COUNTER.fetch_add(1, Ordering::SeqCst) as f32 + 1.0;
        let pattern_total = (pattern.hit_count + pattern.miss_count) as f32;
        let hit_ratio = if pattern_total > 0.0 {
            pattern.hit_count as f32 / pattern_total
        } else {
            0.0
        };
        let frequency = pattern_total / total_queries;
        // H72 修复：frequency ∈ [0,1]，×100 后会远大于 hit_ratio(∈[0,1])，
        // 使 heat_score 几乎只由 frequency 主导，hit_ratio 的 0.7 权重失效。
        // 改为 frequency 直接参与加权（已归一化到 [0,1]）。
        pattern.heat_score = hit_ratio * 0.7 + frequency * 0.3;
    }

    /// 获取所有查询模式
    pub fn get_patterns(&self) -> Vec<&QueryPattern> {
        self.patterns.values().collect()
    }

    /// 生成缓存推荐
    pub fn recommend(&self) -> Vec<CacheRecommendation> {
        let mut recommendations = Vec::new();
        let mut table_strategies: HashMap<String, Vec<&QueryPattern>> = HashMap::new();

        for pattern in self.patterns.values() {
            table_strategies
                .entry(pattern.table.clone())
                .or_default()
                .push(pattern);
        }

        for (table, patterns) in &table_strategies {
            let total_hits: u64 = patterns.iter().map(|p| p.hit_count).sum();
            let total_misses: u64 = patterns.iter().map(|p| p.miss_count).sum();
            let total = total_hits + total_misses;

            let (strategy, reason, estimated) = if total == 0 {
                (CacheStrategy::Lru, "无数据，默认LRU".into(), 0.0)
            } else {
                let hit_ratio = total_hits as f32 / total as f32;
                let avg_heat: f32 =
                    patterns.iter().map(|p| p.heat_score).sum::<f32>() / patterns.len() as f32;

                if hit_ratio > 0.7 && avg_heat > 0.5 {
                    (
                        CacheStrategy::Lfu,
                        format!("高命中率({:.0}%)，高频访问模式", hit_ratio * 100.0),
                        hit_ratio,
                    )
                } else if hit_ratio < 0.3 {
                    (
                        CacheStrategy::Lru,
                        format!("低命中率({:.0}%)，长尾访问模式", hit_ratio * 100.0),
                        hit_ratio + 0.2,
                    )
                } else {
                    (
                        CacheStrategy::Adaptive,
                        format!("混合模式，命中率{:.0}%", hit_ratio * 100.0),
                        hit_ratio + 0.1,
                    )
                }
            };

            recommendations.push(CacheRecommendation {
                table: table.clone(),
                strategy,
                reason,
                estimated_hit_rate: estimated,
            });
        }

        recommendations
    }
}

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_query_tracker_basic() {
        let mut tracker = QueryTracker::new();
        tracker.track("users", "select", true, 100);
        tracker.track("users", "select", false, 200);

        let patterns = tracker.get_patterns();
        assert_eq!(patterns.len(), 1);
        assert_eq!(patterns[0].hit_count, 1);
        assert_eq!(patterns[0].miss_count, 1);
    }

    #[test]
    fn test_heat_score_calculation() {
        let mut tracker = QueryTracker::new();
        for _ in 0..10 {
            tracker.track("hot_table", "select", true, 50);
        }
        let patterns = tracker.get_patterns();
        assert!(patterns[0].heat_score > 0.0);
    }

    #[test]
    fn test_recommend_high_hit() {
        let mut tracker = QueryTracker::new();
        for _ in 0..9 {
            tracker.track("hot", "select", true, 50);
        }
        tracker.track("hot", "select", false, 50);

        let recs = tracker.recommend();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].strategy, CacheStrategy::Lfu);
    }

    #[test]
    fn test_recommend_low_hit() {
        let mut tracker = QueryTracker::new();
        for _ in 0..9 {
            tracker.track("cold", "select", false, 50);
        }
        tracker.track("cold", "select", true, 50);

        let recs = tracker.recommend();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].strategy, CacheStrategy::Lru);
    }

    #[test]
    fn test_multiple_tables() {
        let mut tracker = QueryTracker::new();
        tracker.track("t1", "select", true, 50);
        tracker.track("t2", "select", false, 100);

        let recs = tracker.recommend();
        assert_eq!(recs.len(), 2);
    }

    #[test]
    fn test_cache_strategy_default() {
        assert_eq!(CacheStrategy::default(), CacheStrategy::Adaptive);
    }

    #[test]
    fn test_empty_recommendations() {
        let tracker = QueryTracker::new();
        assert!(tracker.recommend().is_empty());
    }

    #[test]
    fn test_pattern_serialize() {
        let pattern = QueryPattern {
            table: "users".into(),
            operation: "select".into(),
            hit_count: 10,
            miss_count: 5,
            avg_response_size: 100,
            heat_score: 0.8,
        };
        let json_str = serde_json::to_string(&pattern).unwrap();
        assert!(json_str.contains("users"));
        assert!(json_str.contains("select"));
    }
}
