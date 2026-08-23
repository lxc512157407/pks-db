//! UTune 不确定性感知索引选择器
//!
//! 实现成熟度: [Partial]
//!
//! 论文: UTune (arXiv 2026, 复旦 + MSRA)
//! 不确定性感知的在线索引调优。
//! 核心思想：在有限执行反馈下，量化模型不确定性，指导索引选择。

use std::collections::{HashMap, VecDeque};

use super::partition::QuakePartitionManager;

/// 索引类型候选
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IndexCandidate {
    Hnsw,
    IvfPq,
    Flat,
}

/// 索引效果观测
#[derive(Debug, Clone)]
pub(crate) struct IndexObservation {
    pub(crate) index_type: IndexCandidate,
    pub(crate) latency_us: u64,
    pub(crate) recall: f32,
}

/// UTune 不确定性感知索引选择器
///
/// 用在线执行反馈训练轻量模型预测索引效果。
/// 高不确定性 → 更多探索；低不确定性 → 利用当前最优。
#[derive(Debug, Clone)]
pub struct UTuneIndexSelector {
    pub(crate) observations: HashMap<IndexCandidate, VecDeque<IndexObservation>>,
    pub(crate) epsilon: f32,
    pub(crate) min_epsilon: f32,
    pub(crate) max_epsilon: f32,
    pub(crate) total_selections: u64,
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
    /// 创建新的选择器
    pub fn new() -> Self {
        Self::default()
    }

    /// 选择最优索引
    ///
    /// 返回 (选择的索引类型, 是否是探索选择)
    pub fn select(&mut self) -> (IndexCandidate, bool) {
        self.total_selections += 1;

        let candidates = [
            IndexCandidate::Hnsw,
            IndexCandidate::IvfPq,
            IndexCandidate::Flat,
        ];

        // 计算每种索引的不确定性
        let uncertainties: HashMap<IndexCandidate, f32> = candidates
            .iter()
            .map(|&c| {
                let count = self.observations.get(&c).map(|v| v.len()).unwrap_or(0);
                let uncertainty = 1.0 / (1.0 + count as f32).ln().max(1.0);
                (c, uncertainty)
            })
            .collect();

        let avg_uncertainty: f32 = uncertainties.values().sum::<f32>() / uncertainties.len() as f32;
        self.epsilon = self.min_epsilon + (self.max_epsilon - self.min_epsilon) * avg_uncertainty;

        // M29 修复：使用 FNV 哈希混合 total_selections 生成伪随机探索决策，
        // 替代高度规律的 total_selections % 10 模式
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        hash ^= self.total_selections.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
        let rand_val = (hash % 1000) as f32 / 1000.0;
        let explore = rand_val < self.epsilon;

        if explore {
            let best = uncertainties
                .iter()
                .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
                .map(|(&c, _)| c)
                .unwrap_or(IndexCandidate::Hnsw);
            return (best, true);
        }

        // A28: 利用路径综合 latency 和 recall 做决策
        // score = latency / max(recall, 0.1)，recall 低的引擎被惩罚
        let best = candidates
            .iter()
            .filter_map(|&c| {
                let obs = self.observations.get(&c)?;
                if obs.is_empty() {
                    return None;
                }
                let avg_latency: u64 =
                    obs.iter().map(|o| o.latency_us).sum::<u64>() / obs.len() as u64;
                let avg_recall: f32 = obs.iter().map(|o| o.recall).sum::<f32>() / obs.len() as f32;
                let score = avg_latency as f64 / avg_recall.max(0.1) as f64;
                Some((c, score))
            })
            .min_by(|(_, s1), (_, s2)| s1.partial_cmp(s2).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(c, _)| c)
            .unwrap_or(IndexCandidate::Hnsw);

        (best, false)
    }

    /// 记录索引执行结果
    pub fn record_result(&mut self, index_type: IndexCandidate, latency_us: u64, recall: f32) {
        let obs = self.observations.entry(index_type).or_default();
        obs.push_back(IndexObservation {
            index_type,
            latency_us,
            recall,
        });

        if obs.len() > 100 {
            obs.pop_front();
        }
    }

    /// 获取各索引的平均延迟
    pub fn get_stats(&self) -> Vec<(IndexCandidate, f64, usize)> {
        let mut stats = Vec::new();
        for (&idx, obs) in &self.observations {
            if obs.is_empty() {
                continue;
            }
            // 读取 index_type 字段，验证观测记录与索引键的一致性
            if let Some(first) = obs.front()
                && first.index_type != idx
            {
                continue;
            }
            let avg: f64 = obs.iter().map(|o| o.latency_us as f64).sum::<f64>() / obs.len() as f64;
            // 读取 recall 字段计算平均召回率，用于索引质量评估
            let avg_recall: f32 = obs.iter().map(|o| o.recall).sum::<f32>() / obs.len() as f32;
            tracing::debug!(
                index_type = ?idx,
                avg_latency_us = avg,
                avg_recall,
                sample_count = obs.len(),
                "index observation statistics"
            );
            stats.push((idx, avg, obs.len()));
        }
        stats
    }

    /// 获取当前不确定性水平
    pub fn uncertainty(&self) -> f32 {
        self.epsilon
    }

    /// 根据分区热度感知选择索引类型
    ///
    /// 热分区（频繁查询）→ 优先高质量索引（HNSW）保证低延迟
    /// 冷分区（很少查询）→ 可降级到轻量索引（Flat）节省内存
    pub fn select_partition_aware(
        &mut self,
        quake: &QuakePartitionManager,
    ) -> (IndexCandidate, bool) {
        let hot = quake.hottest_partition();
        let cold = quake.coldest_partition();

        // 输出当前不确定性水平，用于调试探索/利用平衡
        tracing::debug!(
            uncertainty = self.uncertainty(),
            has_hot = hot.is_some(),
            has_cold = cold.is_some(),
            "partition-aware index selection"
        );

        let (candidate, explored) = self.select();

        // 如果有冷分区且当前选了高质量索引，考虑是否值得维护
        if cold.is_some() && candidate == IndexCandidate::Hnsw && hot.is_none() {
            // 没有热分区但有冷分区 → 降级到 Flat 省内存
            return (IndexCandidate::Flat, explored);
        }

        (candidate, explored)
    }
}
