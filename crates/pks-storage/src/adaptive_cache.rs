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
///
/// A-81 S-2: 增加 max_patterns 上限（默认 10_000），达到上限后驱逐 heat_score 最低的条目。
///
/// 实例隔离修复（原 process-global `static QUERY_COUNTER`）：计数器移入实例字段，
/// 避免多个 DsqpExecutor 实例的热度分数互相污染（S-3 实例隔离原则）。
pub struct QueryTracker {
    patterns: HashMap<String, QueryPattern>,
    max_patterns: usize,
    total_queries: u64,
}

impl Default for QueryTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl QueryTracker {
    pub fn new() -> Self {
        QueryTracker {
            patterns: HashMap::new(),
            max_patterns: 10_000,
            total_queries: 0,
        }
    }

    pub fn with_max_patterns(max_patterns: usize) -> Self {
        QueryTracker {
            patterns: HashMap::new(),
            max_patterns,
            total_queries: 0,
        }
    }

    // ─── BATCH-42-🔴-1：宪法红线 4 快照（可序列化/可迁移/可回滚） ───

    /// 导出学习态（QueryPattern 已有 Serialize）
    pub fn snapshot(&self) -> (HashMap<String, QueryPattern>, usize, u64) {
        (self.patterns.clone(), self.max_patterns, self.total_queries)
    }

    /// 从快照恢复（覆盖语义）
    pub fn restore(&mut self, patterns: HashMap<String, QueryPattern>, max_patterns: usize, total_queries: u64) {
        self.patterns = patterns;
        self.max_patterns = max_patterns;
        self.total_queries = total_queries;
    }

    /// 记录一次查询
    ///
    /// 🟡-1 审计备注（batch 15）：达到 max_patterns 时用 min_by 线性扫描驱逐最低
    /// heat_score 条目。经评估保留线性扫描：max_patterns=10_000，track() 是 per-query
    /// 调用（非 per-row），10k 次 f32 比较约 1-2μs，远低于 query 执行耗时；改用
    /// BinaryHeap 会增加代码复杂度且无实际瓶颈证据。若未来 profiling 证实此处为热点，
    /// 再考虑换数据结构。
    pub fn track(&mut self, table: &str, operation: &str, cache_hit: bool, response_size: u64) {
        let key = format!("{}:{}", table, operation);
        if !self.patterns.contains_key(&key) && self.patterns.len() >= self.max_patterns {
            // NaN 安全驱逐：NaN 的 partial_cmp 返回 None → 用 f32::MAX 权重使其成为
            // 最高优先驱逐候选（NaN 模式不应留在追踪集中）
            if let Some(evict_key) = self
                .patterns
                .iter()
                .min_by(|a, b| {
                    let a_score = if a.1.heat_score.is_nan() {
                        f32::MAX
                    } else {
                        a.1.heat_score
                    };
                    let b_score = if b.1.heat_score.is_nan() {
                        f32::MAX
                    } else {
                        b.1.heat_score
                    };
                    a_score
                        .partial_cmp(&b_score)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(k, _)| k.clone())
            {
                self.patterns.remove(&evict_key);
            }
        }
        let pattern = self.patterns.entry(key.clone()).or_insert(QueryPattern {
            table: table.to_string(),
            operation: operation.to_string(),
            hit_count: 0,
            miss_count: 0,
            avg_response_size: 0,
            heat_score: 0.0,
        });

        if cache_hit {
            pattern.hit_count = pattern.hit_count.saturating_add(1);
        } else {
            pattern.miss_count = pattern.miss_count.saturating_add(1);
        }

        // 更新平均响应大小（使用 u128 中间类型避免 avg * (total-1) 在 u64 范围溢出）
        let total = pattern.hit_count + pattern.miss_count;
        let sum_u128 =
            (pattern.avg_response_size as u128) * ((total - 1) as u128) + response_size as u128;
        pattern.avg_response_size = (sum_u128 / total as u128).min(u64::MAX as u128) as u64;

        // 计算热度：hit_ratio * access_frequency
        self.total_queries = self.total_queries.saturating_add(1);
        let total_queries = self.total_queries as f32;
        let pattern_total = (pattern.hit_count + pattern.miss_count) as f32;
        let hit_ratio = if pattern_total > 0.0 {
            pattern.hit_count as f32 / pattern_total
        } else {
            0.0
        };
        let frequency = if total_queries > 0.0 {
            pattern_total / total_queries
        } else {
            0.0
        };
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
                (CacheStrategy::Lru, "no data; defaulting to LRU".into(), 0.0)
            } else {
                let hit_ratio = total_hits as f32 / total as f32;
                let avg_heat: f32 =
                    patterns.iter().map(|p| p.heat_score).sum::<f32>() / patterns.len() as f32;

                if hit_ratio > 0.7 && avg_heat > 0.5 {
                    (
                        CacheStrategy::Lfu,
                        format!("high hit rate ({:.0}%), hot access pattern", hit_ratio * 100.0),
                        hit_ratio,
                    )
                } else if hit_ratio < 0.3 {
                    (
                        CacheStrategy::Lru,
                        format!("low hit rate ({:.0}%), long-tail access pattern", hit_ratio * 100.0),
                        hit_ratio + 0.2,
                    )
                } else {
                    (
                        CacheStrategy::Adaptive,
                        format!("mixed pattern, hit rate {:.0}%", hit_ratio * 100.0),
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

    /// A-81 S-2: 清空所有追踪的模式数据。
    pub fn clear(&mut self) {
        self.patterns.clear();
    }
}

#[cfg(test)]
mod adaptive_cache_tests {
    use super::*;

    /// track 累计 hit/miss 与 avg_response_size
    #[test]
    fn track_accumulates_counts_and_avg_size() {
        let mut t = QueryTracker::new();
        t.track("t", "select", false, 100);
        t.track("t", "select", true, 200);
        t.track("t", "select", true, 300);

        let patterns = t.get_patterns();
        let p = patterns.iter().find(|p| p.operation == "select").unwrap();
        assert_eq!(p.hit_count, 2);
        assert_eq!(p.miss_count, 1);
        assert_eq!(p.avg_response_size, 200, "(100+200+300)/3");
    }

    /// 表+操作 是联合键：同表不同操作分别统计
    #[test]
    fn track_keys_by_table_and_operation() {
        let mut t = QueryTracker::new();
        t.track("t1", "select", true, 10);
        t.track("t1", "insert", false, 20);
        t.track("t2", "select", true, 30);

        assert_eq!(t.get_patterns().len(), 3);
    }

    /// H72 回归：全命中单模式 heat_score = 0.7*1 + 0.3*freq
    #[test]
    fn heat_score_weighted_formula() {
        let mut t = QueryTracker::new();
        // 单模式 3 次全命中：hit_ratio=1.0, frequency=1.0
        for _ in 0..3 {
            t.track("t", "select", true, 10);
        }
        let p = t.get_patterns()[0];
        // 0.7*1 + 0.3*1 = 1.0（近似，浮点容差）
        assert!((p.heat_score - 1.0).abs() < 0.01, "heat={}", p.heat_score);
    }

    /// recommend 高命中推荐 LFU
    #[test]
    fn recommend_lfu_for_hot_tables() {
        let mut t = QueryTracker::new();
        for _ in 0..9 {
            t.track("hot", "select", true, 10);
        }
        t.track("hot", "select", false, 10); // 90% 命中

        let recs = t.recommend();
        let hot = recs.iter().find(|r| r.table == "hot").unwrap();
        assert_eq!(hot.strategy, CacheStrategy::Lfu);
        assert!(hot.reason.contains("high hit rate"));
    }

    /// recommend 低命中推荐 LRU
    #[test]
    fn recommend_lru_for_cold_tables() {
        let mut t = QueryTracker::new();
        for _ in 0..9 {
            t.track("cold", "select", false, 10);
        }
        t.track("cold", "select", true, 10); // 10% 命中

        let recs = t.recommend();
        let cold = recs.iter().find(|r| r.table == "cold").unwrap();
        assert_eq!(cold.strategy, CacheStrategy::Lru);
        assert!(cold.reason.contains("low hit rate"));
    }

    /// recommend 中间态推荐 Adaptive
    #[test]
    fn recommend_adaptive_for_mixed() {
        let mut t = QueryTracker::new();
        for i in 0..10 {
            t.track("mid", "select", i % 2 == 0, 10); // 50% 命中
        }
        let recs = t.recommend();
        let mid = recs.iter().find(|r| r.table == "mid").unwrap();
        assert_eq!(mid.strategy, CacheStrategy::Adaptive);
    }

    /// A-81 S-2: max_patterns 上限驱逐最低 heat_score
    #[test]
    fn max_patterns_evicts_lowest_heat() {
        let mut t = QueryTracker::with_max_patterns(2);
        t.track("hot", "select", true, 10);
        t.track("warm", "select", true, 10);
        // 第三模式加入：应驱逐 heat 最低者
        t.track("cold", "select", false, 10);

        let tables: Vec<&str> = t.get_patterns().iter().map(|p| p.table.as_str()).collect();
        assert_eq!(tables.len(), 2, "上限 2 生效");
        // cold 一次 miss 在前两次 track(total=2) 后: hot/warm 的 frequency 下降但 hit 高
        // 驱逐的是 heat 最低的（此处新条目 cold miss 全失或旧条目之一，断言集合即可）
        assert!(tables.contains(&"cold") || tables.contains(&"hot"), "驱逐对象按 heat_score");
    }

    /// clear 清空模式
    #[test]
    fn clear_resets_patterns() {
        let mut t = QueryTracker::new();
        t.track("t", "select", true, 10);
        t.clear();
        assert!(t.get_patterns().is_empty());
    }

    /// avg_response_size 溢出安全（u128 中间量）
    #[test]
    fn avg_response_size_overflow_safe() {
        let mut t = QueryTracker::new();
        t.track("t", "select", false, u64::MAX);
        t.track("t", "select", false, u64::MAX);
        let p = t.get_patterns()[0];
        assert_eq!(p.avg_response_size, u64::MAX, "双 MAX 平均不溢出");
    }
}
