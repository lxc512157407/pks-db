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
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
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
///
/// A-81 S-2: 增加 max_patterns 上限（默认 10_000），达到上限后驱逐 heat_score 最低的条目。
#[derive(Debug, Clone, Copy, PartialEq)]
struct HeatKey(f32);

impl Eq for HeatKey {}

impl PartialOrd for HeatKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for HeatKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

pub struct QueryTracker {
    patterns: HashMap<String, QueryPattern>,
    heat_index: BinaryHeap<Reverse<(HeatKey, String)>>,
    max_patterns: usize,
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
        Self::with_max_patterns(10_000)
    }

    #[doc(hidden)]
    pub fn with_max_patterns(max_patterns: usize) -> Self {
        QueryTracker {
            patterns: HashMap::new(),
            heat_index: BinaryHeap::new(),
            max_patterns,
        }
    }

    /// 记录一次查询
    pub fn track(&mut self, table: &str, operation: &str, cache_hit: bool, response_size: u64) {
        let key = format!("{}:{}", table, operation);
        if !self.patterns.contains_key(&key) && self.patterns.len() >= self.max_patterns {
            self.evict_coldest_pattern();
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
        self.heat_index
            .push(Reverse((HeatKey(pattern.heat_score), key)));

        // 压缩 heat_index：当堆大小超过 max_patterns * 2 时清理陈旧条目
        // 防止内存泄漏（S12 修复）
        if self.heat_index.len() > self.max_patterns * 2 {
            self.compress_heat_index();
        }
    }

    /// 压缩 heat_index：移除与 patterns 中不匹配或分数陈旧的条目
    fn compress_heat_index(&mut self) {
        let mut valid_entries = Vec::new();
        while let Some(Reverse((heat, key))) = self.heat_index.pop() {
            if let Some(pattern) = self.patterns.get(&key) {
                // 只保留分数匹配的条目（陈旧条目丢弃）
                if HeatKey(pattern.heat_score) == heat {
                    valid_entries.push(Reverse((heat, key)));
                }
            }
        }
        // 重建堆
        self.heat_index = BinaryHeap::from(valid_entries);
    }

    fn evict_coldest_pattern(&mut self) {
        while let Some(Reverse((heat, key))) = self.heat_index.pop() {
            if self
                .patterns
                .get(&key)
                .is_some_and(|pattern| HeatKey(pattern.heat_score) == heat)
            {
                self.patterns.remove(&key);
                return;
            }
        }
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

    /// A-81 S-2: 清空所有追踪的模式数据。
    pub fn clear(&mut self) {
        self.patterns.clear();
        self.heat_index.clear(); // AC-02 修复：同步清空 heat_index
    }
}
