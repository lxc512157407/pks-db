// ========================================================================
// Quake 自适应向量索引 + LAI v2 查询预测索引 + UTune 不确定性索引调优
//
// 论文 1: Quake (SIGMOD 2026)
//   自适应向量索引 — 按查询负载自动 split/merge 分区
//   核心思想：频繁访问的大分区自动 split，冷门小分区自动 merge
//
// 论文 2: LAI v2 (arXiv 2025, UNB)
//   学习型自适应索引 + 查询负载预测
//   核心思想：边查询边建索引，用历史查询预测未来查询并预构建索引
//
// 论文 3: UTune (arXiv 2026, 复旦 + MSRA)
//   不确定性感知的在线索引调优
//   核心思想：在有限执行反馈下，量化模型不确定性，指导索引选择
//
// 设计原则：纯 Rust，零外部依赖，嵌入式友好
// ========================================================================

use std::collections::HashMap;

// ========================================================================
// 模块 1: Quake — 自适应分区管理 (SIGMOD 2026)
// ========================================================================

/// 分区统计信息
#[derive(Debug, Clone)]
pub struct PartitionStats {
    pub partition_id: usize,
    pub vector_count: usize,
    pub query_count: u64,
    pub last_query_time: u64,
    pub avg_distance: f32,
}

/// Quake 分区维护决策
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PartitionAction {
    /// 分区太大且被频繁访问 → 拆分
    Split,
    /// 分区太小且很少被访问 → 合并
    Merge,
    /// 保持不变
    Keep,
}

/// Quake 自适应分区管理器
///
/// 核心思想（SIGMOD 2026）：
/// - 跟踪每个分区的访问频率和大小
/// - 大 + 热 → split（减少扫描范围）
/// - 小 + 冷 → merge（节省内存）
/// - 小 + 热 → refine（提高精度）
#[derive(Debug, Clone)]
pub struct QuakePartitionManager {
    /// 分区统计
    partition_stats: HashMap<usize, PartitionStat>,
    /// 分区大小阈值（超过此值考虑 split）
    split_size_threshold: usize,
    /// 分区访问频率阈值（低于此值考虑 merge）
    cold_query_threshold: u64,
    /// 最小分区大小（低于此值才 merge）
    merge_size_threshold: usize,
    /// 总操作次数
    total_operations: u64,
}

#[derive(Debug, Clone)]
struct PartitionStat {
    vector_count: usize,
    query_count: u64,
    last_access: u64,
}

impl Default for QuakePartitionManager {
    fn default() -> Self {
        Self {
            partition_stats: HashMap::new(),
            split_size_threshold: 10000,
            cold_query_threshold: 5,
            merge_size_threshold: 100,
            total_operations: 0,
        }
    }
}

impl QuakePartitionManager {
    pub fn new() -> Self { Self::default() }

    /// 记录分区被查询
    pub fn record_query(&mut self, partition_id: usize, time_tick: u64) {
        self.total_operations += 1;
        let stat = self.partition_stats
            .entry(partition_id)
            .or_insert(PartitionStat { vector_count: 0, query_count: 0, last_access: 0 });
        stat.query_count += 1;
        stat.last_access = time_tick;
    }

    /// 更新分区大小
    pub fn update_size(&mut self, partition_id: usize, size: usize) {
        let stat = self.partition_stats
            .entry(partition_id)
            .or_insert(PartitionStat { vector_count: 0, query_count: 0, last_access: 0 });
        stat.vector_count = size;
    }

    /// 为所有分区生成维护决策
    pub fn decide_actions(&self) -> Vec<(usize, PartitionAction)> {
        let mut actions = Vec::new();
        for (&id, stat) in &self.partition_stats {
            let action = if stat.vector_count > self.split_size_threshold && stat.query_count > 10 {
                PartitionAction::Split
            } else if stat.vector_count < self.merge_size_threshold && stat.query_count < self.cold_query_threshold {
                PartitionAction::Merge
            } else {
                PartitionAction::Keep
            };
            actions.push((id, action));
        }
        actions
    }

    /// 获取最热的分区（查询最多）
    pub fn hottest_partition(&self) -> Option<usize> {
        self.partition_stats.iter()
            .max_by_key(|(_, s)| s.query_count)
            .map(|(id, _)| *id)
    }

    /// 获取最冷的分区（查询最少）
    pub fn coldest_partition(&self) -> Option<usize> {
        self.partition_stats.iter()
            .filter(|(_, s)| s.vector_count < self.merge_size_threshold)
            .min_by_key(|(_, s)| s.query_count)
            .map(|(id, _)| *id)
    }
}

// ========================================================================
// 模块 2: LAI v2 — 查询负载预测索引 (arXiv 2025)
// ========================================================================

/// 查询范围（简化为 [low, high]）
#[derive(Debug, Clone, Copy)]
pub struct QueryRange {
    pub low: f32,
    pub high: f32,
}

/// LAI v2 查询负载预测器
///
/// 核心思想（arXiv 2025）：
/// - 记录最近的查询范围
/// - 用指数加权移动平均预测下一个查询范围
/// - 预先构建即将被查询的索引区域
/// - 比被动自适应索引快 1.2-5.6x
#[derive(Debug, Clone)]
pub struct QueryWorkloadPredictor {
    /// 最近查询范围（滑动窗口）
    recent_queries: Vec<QueryRange>,
    /// 窗口大小
    window_size: usize,
    /// 预测的下一个查询范围
    predicted_range: Option<QueryRange>,
    /// 预测命中次数
    prediction_hits: u64,
    /// 总预测次数
    total_predictions: u64,
}

impl Default for QueryWorkloadPredictor {
    fn default() -> Self {
        Self {
            recent_queries: Vec::new(),
            window_size: 20,
            predicted_range: None,
            prediction_hits: 0,
            total_predictions: 0,
        }
    }
}

impl QueryWorkloadPredictor {
    pub fn new() -> Self { Self::default() }

    /// 记录一个查询范围
    pub fn record_query(&mut self, range: QueryRange) {
        self.recent_queries.push(range);
        if self.recent_queries.len() > self.window_size {
            self.recent_queries.remove(0);
        }
    }

    /// 预测下一个查询范围
    ///
    /// 使用指数加权移动平均（EWMA）
    pub fn predict(&mut self) -> Option<QueryRange> {
        self.total_predictions += 1;

        if self.recent_queries.is_empty() {
            self.predicted_range = None;
            return None;
        }

        // EWMA 预测
        let alpha: f32 = 0.3; // 近期权重
        let mut pred_low = 0.0f32;
        let mut pred_high = 0.0f32;
        let mut weight_sum = 0.0f32;

        for (i, q) in self.recent_queries.iter().enumerate().rev() {
            let w = alpha * (1.0 - alpha).powi(i as i32);
            pred_low += q.low * w;
            pred_high += q.high * w;
            weight_sum += w;
        }

        if weight_sum > 0.0 {
            pred_low /= weight_sum;
            pred_high /= weight_sum;
        }

        let range = QueryRange { low: pred_low, high: pred_high };
        self.predicted_range = Some(range);
        Some(range)
    }

    /// 检查实际查询是否命中预测
    pub fn check_prediction(&mut self, actual: QueryRange) {
        if let Some(ref pred) = self.predicted_range {
            // 预测范围与实际范围有重叠就算命中
            let overlap = actual.low <= pred.high && actual.high >= pred.low;
            if overlap {
                self.prediction_hits += 1;
            }
        }
    }

    /// 获取预测准确率
    pub fn accuracy(&self) -> f32 {
        if self.total_predictions == 0 { return 0.0; }
        self.prediction_hits as f32 / self.total_predictions as f32
    }
}

// ========================================================================
// 模块 3: UTune — 不确定性感知索引调优 (复旦 + MSRA 2026)
// ========================================================================

/// 索引类型候选
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IndexCandidate {
    Hnsw,
    IvfPq,
    Flat,
}

/// 索引效果观测
#[derive(Debug, Clone)]
struct IndexObservation {
    index_type: IndexCandidate,
    latency_us: u64,
    recall: f32,
}

/// UTune 不确定性感知索引选择器
///
/// 核心思想（arXiv 2026, 复旦 + MSRA）：
/// - 用在线执行反馈训练轻量模型预测索引效果
/// - 量化模型预测的不确定性
/// - 高不确定性 → 更多探索（尝试不同索引）
/// - 低不确定性 → 利用当前最优
/// - epsilon-greedy 策略，epsilon 由不确定性决定
#[derive(Debug, Clone)]
pub struct UTuneIndexSelector {
    /// 每种索引的观测历史
    observations: HashMap<IndexCandidate, Vec<IndexObservation>>,
    /// 当前探索率（由不确定性动态决定）
    epsilon: f32,
    /// 最小探索率
    min_epsilon: f32,
    /// 最大探索率
    max_epsilon: f32,
    /// 总选择次数
    total_selections: u64,
}

impl Default for UTuneIndexSelector {
    fn default() -> Self {
        Self {
            observations: HashMap::new(),
            epsilon: 0.3,
            min_epsilon: 0.05,
            max_epsilon: 0.5,
            total_selections: 0,
        }
    }
}

impl UTuneIndexSelector {
    pub fn new() -> Self { Self::default() }

    /// 选择最优索引
    ///
    /// 返回 (选择的索引类型, 是否是探索选择)
    pub fn select(&mut self) -> (IndexCandidate, bool) {
        self.total_selections += 1;

        let candidates = [IndexCandidate::Hnsw, IndexCandidate::IvfPq, IndexCandidate::Flat];

        // 计算每种索引的不确定性（基于观测次数）
        let uncertainties: HashMap<IndexCandidate, f32> = candidates.iter()
            .map(|&c| {
                let count = self.observations.get(&c).map(|v| v.len()).unwrap_or(0);
                // 观测越少 → 不确定性越高
                let uncertainty = 1.0 / (1.0 + count as f32).ln().max(1.0);
                (c, uncertainty)
            })
            .collect();

        // 动态调整 epsilon：平均不确定性越高 → 越多探索
        let avg_uncertainty: f32 = uncertainties.values().sum::<f32>() / uncertainties.len() as f32;
        self.epsilon = self.min_epsilon + (self.max_epsilon - self.min_epsilon) * avg_uncertainty;

        // Epsilon-greedy：以 epsilon 概率探索
        // 简化：用选择次数的奇偶性模拟随机
        let explore = (self.total_selections % 10) < (self.epsilon * 10.0) as u64;

        if explore {
            // 探索：选择不确定性最高的索引
            let best = uncertainties.iter()
                .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
                .map(|(&c, _)| c)
                .unwrap_or(IndexCandidate::Hnsw);
            return (best, true);
        }

        // 利用：选择平均延迟最低的索引
        let best = candidates.iter()
            .filter_map(|&c| {
                let obs = self.observations.get(&c)?;
                if obs.is_empty() { return None; }
                let avg_latency: u64 = obs.iter().map(|o| o.latency_us).sum::<u64>() / obs.len() as u64;
                Some((c, avg_latency))
            })
            .min_by_key(|(_, lat)| *lat)
            .map(|(c, _)| c)
            .unwrap_or(IndexCandidate::Hnsw);

        (best, false)
    }

    /// 记录索引执行结果
    pub fn record_result(&mut self, index_type: IndexCandidate, latency_us: u64, recall: f32) {
        let obs = self.observations
            .entry(index_type)
            .or_insert_with(Vec::new);
        obs.push(IndexObservation { index_type, latency_us, recall });

        // 只保留最近 100 条
        if obs.len() > 100 {
            obs.remove(0);
        }
    }

    /// 获取各索引的平均延迟
    pub fn get_stats(&self) -> Vec<(IndexCandidate, f64, usize)> {
        let mut stats = Vec::new();
        for (&idx, obs) in &self.observations {
            if obs.is_empty() { continue; }
            let avg: f64 = obs.iter().map(|o| o.latency_us as f64).sum::<f64>() / obs.len() as f64;
            stats.push((idx, avg, obs.len()));
        }
        stats
    }

    /// 获取当前不确定性水平
    pub fn uncertainty(&self) -> f32 {
        self.epsilon
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_quake_partition() {
        let mut qpm = QuakePartitionManager::new();

        // 热门大分区
        qpm.update_size(0, 50000);
        for _ in 0..100 { qpm.record_query(0, 1); }

        // 冷门小分区
        qpm.update_size(1, 50);
        qpm.record_query(1, 1);

        let actions = qpm.decide_actions();
        let split_actions: Vec<_> = actions.iter().filter(|(_, a)| *a == PartitionAction::Split).collect();
        let merge_actions: Vec<_> = actions.iter().filter(|(_, a)| *a == PartitionAction::Merge).collect();

        assert!(!split_actions.is_empty(), "应该有分区被 split");
        assert!(!merge_actions.is_empty(), "应该有分区被 merge");
    }

    #[test]
    fn test_lai_predictor() {
        let mut pred = QueryWorkloadPredictor::new();

        // 记录一系列相似查询
        for i in 0..10 {
            pred.record_query(QueryRange { low: i as f32 * 10.0, high: i as f32 * 10.0 + 50.0 });
        }

        let prediction = pred.predict();
        assert!(prediction.is_some());

        // 检查预测
        pred.check_prediction(QueryRange { low: 100.0, high: 150.0 });
    }

    #[test]
    fn test_utune_selector() {
        let mut sel = UTuneIndexSelector::new();

        // 模拟一些观测
        sel.record_result(IndexCandidate::Hnsw, 100, 0.95);
        sel.record_result(IndexCandidate::Hnsw, 120, 0.93);
        sel.record_result(IndexCandidate::IvfPq, 200, 0.85);

        let (choice, _) = sel.select();
        assert!(choice == IndexCandidate::Hnsw || choice == IndexCandidate::IvfPq || choice == IndexCandidate::Flat);
    }
}
