//! DOT 动态旋钮选择与 RFECV 剪枝模块 (VLDB 2025, Orange/Inria)
//!
//! 实现成熟度: [Partial]
//!
//! 核心思想：
//! - 数据库有数百个可调参数，但只有少数对性能有显著影响
//! - 用递归特征消除（RFECV）自动识别重要参数
//! - 用似然比检验（LRT）平衡探索与利用
//! - 减少搜索空间 → 调参收敛更快
//!
//! 与 LITune 的关系：
//! - LITune 搜索所有参数空间
//! - DOT 先剪掉不重要的参数，再交给 LITune 搜索
//! - 两阶段：DOT 剪枝 → LITune 精调

use std::collections::{HashMap, VecDeque};

use super::core::TunableParam;

/// DOT 参数重要性评估器
#[derive(Debug, Clone)]
pub struct DotKnobSelector {
    /// 参数重要性分数
    importance_scores: HashMap<TunableParam, f32>,
    /// 每个参数的性能观测（参数值 → 延迟）
    observations: HashMap<TunableParam, VecDeque<(usize, f32)>>,
    /// 重要参数阈值（高于此值的参数被认为重要）
    importance_threshold: f32,
    /// 是否已完成初始评估
    evaluated: bool,
}

impl Default for DotKnobSelector {
    fn default() -> Self {
        let mut importance_scores = HashMap::new();
        let mut observations = HashMap::new();

        // 初始化所有参数（所有参数默认同等重要）
        for param in [
            TunableParam::EfSearch,
            TunableParam::M,
            TunableParam::Nprobe,
            TunableParam::PqM,
        ] {
            importance_scores.insert(param, 1.0);
            observations.insert(param, VecDeque::new());
        }

        Self {
            importance_scores,
            observations,
            importance_threshold: 0.1,
            evaluated: false,
        }
    }
}

impl DotKnobSelector {
    /// 创建新的 DOT 旋钮选择器
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录一次参数-性能观测
    pub fn record_observation(&mut self, param: TunableParam, value: usize, latency_us: f32) {
        if let Some(obs) = self.observations.get_mut(&param) {
            obs.push_back((value, latency_us));
            // 只保留最近 50 条
            if obs.len() > 50 {
                obs.pop_front();
            }
        }
    }

    /// RFECV：递归特征消除计算参数重要性
    ///
    /// 对每个参数，计算"改变该参数值时性能变化的方差"
    /// 方差越大 → 该参数对性能影响越大 → 越重要
    pub fn evaluate_importance(&mut self) {
        for (param, obs) in &self.observations {
            if obs.len() < 3 {
                continue;
            }

            // 计算不同参数值下的平均性能
            let mut value_groups: HashMap<usize, Vec<f32>> = HashMap::new();
            for (val, lat) in obs {
                value_groups.entry(*val).or_default().push(*lat);
            }

            // 如果只有一个值 → 无法评估重要性
            if value_groups.len() < 2 {
                continue;
            }

            // 计算组间方差（不同参数值导致的性能差异）
            let group_means: Vec<f32> = value_groups
                .values()
                .map(|lats| lats.iter().sum::<f32>() / lats.len() as f32)
                .collect();

            let overall_mean = group_means.iter().sum::<f32>() / group_means.len() as f32;
            let between_variance: f32 = group_means
                .iter()
                .map(|m| (m - overall_mean).powi(2))
                .sum::<f32>()
                / group_means.len() as f32;

            // 归一化到 [0, 1]
            self.importance_scores
                .insert(*param, between_variance.sqrt().min(1.0));
        }

        self.evaluated = true;
    }

    /// 获取重要参数列表（超过阈值的）
    pub fn important_params(&self) -> Vec<TunableParam> {
        self.importance_scores
            .iter()
            .filter(|(_, score)| **score > self.importance_threshold)
            .map(|(param, _)| *param)
            .collect()
    }

    /// 获取不重要参数列表（可以忽略的）
    pub fn unimportant_params(&self) -> Vec<TunableParam> {
        self.importance_scores
            .iter()
            .filter(|(_, score)| **score <= self.importance_threshold)
            .map(|(param, _)| *param)
            .collect()
    }

    /// 获取参数重要性排名
    pub fn ranked_params(&self) -> Vec<(TunableParam, f32)> {
        let mut ranked: Vec<_> = self
            .importance_scores
            .iter()
            .map(|(p, s)| (*p, *s))
            .collect();
        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        ranked
    }

    /// 是否已完成评估
    pub fn is_evaluated(&self) -> bool {
        self.evaluated
    }
}

#[cfg(test)]
mod dot_knob_tests {
    use super::*;
    use crate::vector::litune::core::TunableParam;

    #[test]
    fn default_all_params_equal_importance() {
        let s = DotKnobSelector::new();
        assert_eq!(s.ranked_params().len(), 4, "四参数起步");
        // 未评估前全默认 1.0 > 0.1 阈值 → 全重要
        assert_eq!(s.important_params().len(), 4);
        assert!(s.unimportant_params().is_empty());
    }

    #[test]
    fn evaluate_requires_min_observations() {
        // <3 观测的参数跳过评估（保持默认分数）
        let mut s = DotKnobSelector::new();
        s.record_observation(TunableParam::EfSearch, 16, 100.0);
        s.record_observation(TunableParam::EfSearch, 32, 90.0);
        s.evaluate_importance();
        // 2 观测 <3 → EfSearch 保持默认 1.0
        assert!(s.important_params().contains(&TunableParam::EfSearch));
    }

    #[test]
    fn high_variance_param_ranked_important() {
        // EfSearch 不同值延迟差异巨大（16→100us vs 128→10us）→ 高方差 → 重要
        let mut s = DotKnobSelector::new();
        for (val, lat) in [(16usize, 100.0f32), (16, 100.0), (128, 10.0), (128, 10.0)] {
            s.record_observation(TunableParam::EfSearch, val, lat);
        }
        // M 恒定延迟（同值多观测）→ 单值组 → 跳过 → 默认 1.0（仍重要）
        for lat in [50.0f32, 51.0, 49.0] {
            s.record_observation(TunableParam::M, 8, lat);
        }
        s.evaluate_importance();
        assert!(s.important_params().contains(&TunableParam::EfSearch));
    }

    #[test]
    fn low_variance_param_becomes_unimportant() {
        // Nprobe 不同值延迟几乎相同 → 方差~0 → 不重要
        let mut s = DotKnobSelector::new();
        for (val, lat) in [(1usize, 50.0f32), (1, 50.1), (4, 50.05), (4, 49.95), (8, 50.0), (8, 50.02)] {
            s.record_observation(TunableParam::Nprobe, val, lat);
        }
        s.evaluate_importance();
        assert!(
            s.unimportant_params().contains(&TunableParam::Nprobe),
            "低方差参数不重要: {:?}",
            s.ranked_params()
        );
    }

    #[test]
    fn ranked_params_sorted_desc() {
        let mut s = DotKnobSelector::new();
        // EfSearch 巨大方差；Nprobe 零方差
        for (val, lat) in [(16usize, 1000.0f32), (16, 1000.0), (128, 1.0), (128, 1.0)] {
            s.record_observation(TunableParam::EfSearch, val, lat);
        }
        for (val, lat) in [(1usize, 50.0f32), (1, 50.0), (4, 50.0), (4, 50.0)] {
            s.record_observation(TunableParam::Nprobe, val, lat);
        }
        s.evaluate_importance();
        let ranked = s.ranked_params();
        for w in ranked.windows(2) {
            assert!(w[0].1 >= w[1].1, "降序: {:?} vs {:?}", w[0], w[1]);
        }
    }
}
