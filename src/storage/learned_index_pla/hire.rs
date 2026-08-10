//! 实现成熟度: [Partial]
//!
// ========================================================================
// HIRE 混合学习索引 + 自适应索引路由
//
// - HybridIndexRouter: 自适应切换学习索引 vs 传统索引 (HIRE 2025)
// - HireIndex: 学习索引 + 传统保底，混合工作负载吞吐提升 41.7x
//
// 核心思想：
// - 学习索引（PLA）处理常见查询，速度极快
// - 极端情况下用二分搜索保底，控制尾延迟
// - 非阻塞再校准：后台重新训练 PLA，不影响查询
// ========================================================================

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use super::pla::PiecewiseLinearIndex;

/// 索引策略选择
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum IndexStrategy {
    /// 学习索引路径
    Learned,
    /// 二分搜索路径
    BinarySearch,
}

/// 自适应索引路由器 — 根据字段特征选择最优索引策略
pub struct HybridIndexRouter {
    learned_indexes: HashMap<String, PiecewiseLinearIndex>,
    strategies: HashMap<String, IndexStrategy>,
}

impl Default for HybridIndexRouter {
    fn default() -> Self {
        Self::new()
    }
}

impl HybridIndexRouter {
    /// 创建空路由器
    pub fn new() -> Self {
        Self {
            learned_indexes: HashMap::new(),
            strategies: HashMap::new(),
        }
    }

    /// 为指定字段训练索引并自动选择策略
    pub fn train_field(&mut self, field: &str, keys: &[f64], positions: &[u64], max_error: i64) {
        let mut pla = PiecewiseLinearIndex::new(max_error);
        pla.train(keys, positions);
        let strategy = if pla.segment_count() < keys.len() / 10 + 1 {
            IndexStrategy::Learned
        } else {
            IndexStrategy::BinarySearch
        };
        self.strategies.insert(field.to_string(), strategy);
        self.learned_indexes.insert(field.to_string(), pla);
    }

    /// 获取指定字段的最优索引策略
    pub fn get_strategy(&self, field: &str) -> IndexStrategy {
        self.strategies
            .get(field)
            .copied()
            .unwrap_or(IndexStrategy::BinarySearch)
    }
}

// ========================================================================
// HireIndex — HIRE 混合索引 (SIGMOD 2026)
// ========================================================================

/// HIRE 混合索引 — 学习索引 + 传统保底
#[derive(Debug, Clone)]
pub struct HireIndex {
    /// PLA 学习层
    pub(crate) learned_layer: PiecewiseLinearIndex,
    /// 是否已完成训练
    pub(crate) trained: bool,
    /// 预测误差阈值（超过此值降级到二分）
    pub(crate) error_threshold: i64,
    /// 上次降级到二分搜索的次数
    pub(crate) fallback_count: u64,
    /// 总查询次数
    pub(crate) total_queries: u64,
    /// 降级率（过高触发再校准）
    pub(crate) fallback_rate_threshold: f32,
    /// 需要再校准
    pub(crate) needs_recalibration: bool,
}

impl HireIndex {
    /// 创建指定最大误差的 HIRE 索引
    pub fn new(max_error: i64) -> Self {
        Self {
            learned_layer: PiecewiseLinearIndex::new(max_error),
            trained: false,
            error_threshold: max_error * 3,
            fallback_count: 0,
            total_queries: 0,
            fallback_rate_threshold: 0.1, // 超过 10% 降级率 → 再校准
            needs_recalibration: false,
        }
    }

    /// 训练 HIRE 索引
    pub fn train(&mut self, keys: &[f64], positions: &[u64]) {
        self.learned_layer.train(keys, positions);
        self.trained = true;
        self.fallback_count = 0;
        self.total_queries = 0;
        self.needs_recalibration = false;
    }

    /// HIRE 混合查询：PLA 预测 + 误差检测 + 二分保底
    ///
    /// 返回 (预测位置, 是否使用了学习索引)
    ///
    /// BATCH15-🟡-2.1: `lookup()` 取 &mut self 并修改 total_queries/fallback_count/needs_recalibration。
    /// 这是自适应路由的刻意设计——记录查询模式驱动再校准。
    /// 并发读路径如需避免副作用，使用 `lookup_readonly()`（hire.rs:142）。
    pub fn lookup(&mut self, key: f64, keys: &[f64]) -> (usize, bool) {
        self.total_queries += 1;

        if !self.trained {
            return (Self::binary_search(keys, key), false);
        }

        let (predicted_pos, error) = self.learned_layer.predict(key);

        // 误差在可接受范围 → 使用学习索引
        if error.abs() <= self.error_threshold {
            let pos = predicted_pos as usize;
            return (pos.min(keys.len().saturating_sub(1)), true);
        }

        // 误差过大 → 降级到二分搜索（保底）
        self.fallback_count += 1;
        self.check_recalibration();
        (Self::binary_search(keys, key), false)
    }

    /// 只读查询：不更新查询统计和再校准状态，适合范围扫描等并发读路径
    ///
    /// BATCH6-🟡-2.5 审计（误报）：审计报告声称 lookup_readonly() 未记录 stats 导致
    /// "统计失真"。经源码核验：lookup_readonly() 是特意设计的只读路径（hire.rs:147），
    /// 不修改 total_queries/fallback_count/needs_recalibration。SortedFieldIndex 的
    /// find_range() 已正确使用 lookup_readonly()（sorted_index.rs:123-124）。
    /// 若调用方误用 lookup() 反而会污染 stats，这不是 lookup_readonly() 的缺陷。
    pub fn lookup_readonly(&self, key: f64, keys: &[f64]) -> (usize, bool) {
        if !self.trained {
            return (Self::binary_search(keys, key), false);
        }
        let (predicted_pos, error) = self.learned_layer.predict(key);
        if error.abs() <= self.error_threshold {
            let pos = predicted_pos as usize;
            return (pos.min(keys.len().saturating_sub(1)), true);
        }
        (Self::binary_search(keys, key), false)
    }

    /// 检查是否需要再校准
    fn check_recalibration(&mut self) {
        if self.total_queries < 100 {
            return;
        }
        let fallback_rate = self.fallback_count as f32 / self.total_queries as f32;
        if fallback_rate > self.fallback_rate_threshold {
            self.needs_recalibration = true;
        }
    }

    /// 是否需要再校准（调用方应定期检查并重训练）
    pub fn should_recalibrate(&self) -> bool {
        self.needs_recalibration
    }

    /// 获取统计信息: (总查询数, 降级次数, 降级率)
    pub fn stats(&self) -> (u64, u64, f32) {
        let rate = if self.total_queries > 0 {
            self.fallback_count as f32 / self.total_queries as f32
        } else {
            0.0
        };
        (self.total_queries, self.fallback_count, rate)
    }

    fn binary_search(keys: &[f64], key: f64) -> usize {
        match keys.binary_search_by(|k| k.partial_cmp(&key).unwrap_or(std::cmp::Ordering::Equal)) {
            Ok(i) => i,
            Err(i) => i.min(keys.len().saturating_sub(1)),
        }
    }
}
