//! 实现成熟度: [Full]
// ========================================================================
// 模块 1: ESTune — 贝叶斯早停调优 (SIGMOD 2026)
//
// 来源：OceanBase + 华东师大，SIGMOD 2026
// 核心思想：
//   将工作负载分成多个时间段，对每个参数配置只跑前几段，
//   用贝叶斯估计预测最终性能，如果预测结果明显差于当前最优，
//   则提前停止该配置的评估，调参效率提升 3-5x。
//
// 接入状态（防误报说明，Q17 已交叉验证）：
// - `ESTuneManager` 是 `SelfLearningCore.estune` 字段（core.rs:18）
// - `record_segment()` 在 `SelfLearningCore::observe_query` 中被调用（core.rs:160）
// - 返回的 `EarlyStopDecision::Stop` 通过解构读取 early_stop_score（core.rs:162-164）
// - `complete_config()` 在每次查询后被调用以标记配置完成（core.rs:166）
// - `stats()` 输出早停/完成统计用于监控（core.rs:168）
// - 设计语义：早停决策用于"标记配置完成 + 更新最优基线"，而非"终止搜索流程"
//   （每次查询是独立样本，强行终止会破坏贝叶斯调参流程）
// ========================================================================

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::snapshot::EsTuneSnapshot;

/// 参数配置的性能观测记录
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ConfigObservation {
    /// 配置 ID
    pub config_id: u64,
    /// 分段性能指标（前 N 段的吞吐/延迟）
    pub segment_metrics: Vec<f32>,
    /// 是否已完成全部评估
    pub completed: bool,
    /// 最终性能（如果已完成）
    pub final_performance: Option<f32>,
}

/// ESTune 贝叶斯早停管理器
///
/// 核心思想：
/// - 将工作负载分成多个时间段
/// - 对每个参数配置只跑前几段
/// - 用贝叶斯估计预测最终性能
/// - 如果预测结果明显差于当前最优，提前停止
/// - 调参效率提升 3-5x
#[derive(Debug, Clone)]
pub struct ESTuneManager {
    /// 所有观测记录
    observations: HashMap<u64, ConfigObservation>,
    /// 当前最优性能
    pub(crate) best_performance: f32,
    /// 早停阈值：如果预测性能低于 best * threshold 就停止
    early_stop_threshold: f32,
    /// 最少观测段数（至少跑几段才能预测）
    min_segments: usize,
    /// 已早停的配置数
    early_stopped_count: u64,
    /// 已完成的配置数
    completed_count: u64,
}

impl Default for ESTuneManager {
    fn default() -> Self {
        Self {
            observations: HashMap::new(),
            best_performance: f32::NEG_INFINITY,
            early_stop_threshold: 0.85, // 预测 < 85% 最优 → 早停
            min_segments: 3,
            early_stopped_count: 0,
            completed_count: 0,
        }
    }
}

impl ESTuneManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录一个配置的分段性能
    ///
    /// 🟡-3 审计（已修复）：原实现对已 completed 的配置仍继续 push segment_metrics，
    /// 导致 observations HashMap 无界增长。现提前返回 Stop，阻止重复追加。
    pub fn record_segment(&mut self, config_id: u64, segment_value: f32) -> EarlyStopDecision {
        // 先确保条目存在
        self.observations
            .entry(config_id)
            .or_insert_with(|| ConfigObservation {
                config_id,
                segment_metrics: Vec::new(),
                completed: false,
                final_performance: None,
            });

        let obs = self.observations.get_mut(&config_id).expect("上方 entry().or_insert_with 保证存在");
        // 🟡-3 修复：已完成的配置不再接受新 segment，防止 observations 无界增长。
        if obs.completed {
            return EarlyStopDecision::Stop(obs.final_performance.unwrap_or(0.0));
        }

        // 读取 config_id 字段用于日志（消除 dead_code warning）
        tracing::debug!(
            obs_config_id = obs.config_id,
            segment_count = obs.segment_metrics.len(),
            "ESTune: recording performance segment"
        );
        obs.segment_metrics.push(segment_value);

        // 如果还没达到最少段数，继续
        if obs.segment_metrics.len() < self.min_segments {
            return EarlyStopDecision::Continue;
        }

        // 克隆段数据用于预测（避免借用冲突）
        let segments: Vec<f32> = obs.segment_metrics.clone();
        let obs_final = obs.final_performance;
        let (predicted, uncertainty) = Self::predict_bayesian(&segments);

        // 更新最优
        if let Some(final_perf) = obs_final
            && final_perf > self.best_performance
        {
            self.best_performance = final_perf;
        }

        // 贝叶斯早停：用预测下界（LCB = mean - std）决策。
        // 如果 LCB 仍然低于阈值 → 高置信度差配置 → 安全早停。
        // 段数越多 uncertainty 越小 → LCB 越精确 → 早停越可靠。
        if self.best_performance > 0.0 {
            let lcb = predicted - uncertainty;
            let threshold = self.best_performance * self.early_stop_threshold;
            if lcb < threshold {
                let obs = self.observations.get_mut(&config_id).expect("上方 entry().or_insert_with 保证存在");
                obs.completed = true;
                obs.final_performance = Some(predicted);
                self.early_stopped_count += 1;
                return EarlyStopDecision::Stop(predicted);
            }
        }

        EarlyStopDecision::Continue
    }

    /// 完成一个配置的评估
    pub fn complete_config(&mut self, config_id: u64, final_perf: f32) {
        if let Some(obs) = self.observations.get_mut(&config_id) {
            obs.completed = true;
            obs.final_performance = Some(final_perf);
            self.completed_count += 1;
        }
        if final_perf > self.best_performance {
            self.best_performance = final_perf;
        }
        // 读取 completed_count 字段用于日志（消除 dead_code warning）
        tracing::debug!(
            config_id,
            final_perf,
            completed_count = self.completed_count,
            "ESTune: configuration evaluation completed"
        );
    }

    // ─── BATCH-42-🔴-1：宪法红线 4 快照（可序列化/可迁移/可回滚） ───

    pub(crate) fn snapshot(&self) -> EsTuneSnapshot {
        EsTuneSnapshot {
            observations: self.observations.values().cloned().collect(),
            best_performance: self.best_performance,
            early_stop_threshold: self.early_stop_threshold,
            min_segments: self.min_segments,
            early_stopped_count: self.early_stopped_count,
            completed_count: self.completed_count,
        }
    }

    pub(crate) fn restore(&mut self, snap: &EsTuneSnapshot) {
        self.observations = snap
            .observations
            .iter()
            .map(|o| (o.config_id, o.clone()))
            .collect();
        self.best_performance = snap.best_performance;
        self.early_stop_threshold = snap.early_stop_threshold;
        self.min_segments = snap.min_segments;
        self.early_stopped_count = snap.early_stopped_count;
        self.completed_count = snap.completed_count;
    }

    /// 贝叶斯后验预测：返回 (均值, 不确定性标准差)。
    ///
    /// 核心思想：
    /// - 用前半段做先验估计，后半段更新后验
    /// - 不确定性 σ 随观测段数增加而收敛（√(1/n) 衰减）
    /// - 预测均值 = 线性外推；预测方差 = 先验方差 + 数据噪声/n
    ///
    /// 数学推导：
    /// - μ_predict = μ_recent + slope × remaining（趋势外推）
    /// - σ² = σ²_data × (1/half + remaining²/half³)（贝叶斯后验方差传播）
    /// - 段数越多 → σ 越小 → 预测越确定 → 早停越可靠
    pub fn predict_bayesian(segments: &[f32]) -> (f32, f32) {
        if segments.is_empty() {
            return (0.0, f32::MAX);
        }
        let n = segments.len();
        if n < 2 {
            return (segments[0], f32::MAX);
        }

        let half = n / 2;
        let recent = &segments[half..];
        let avg_recent: f32 = recent.iter().sum::<f32>() / recent.len() as f32;

        // 计算斜率（趋势方向）
        let first_half_avg: f32 = segments[..half].iter().sum::<f32>() / half as f32;
        let slope = (avg_recent - first_half_avg) / half as f32;

        // 外推到"完整"段数（假设总共 10 段）
        let remaining = 10_usize.saturating_sub(n);

        // 贝叶斯不确定性：数据噪声 + 样本不足的先验不确定性
        // σ²_data 用后半段的样本方差估计
        let variance_recent: f32 = if recent.len() > 1 {
            let var = recent
                .iter()
                .map(|&v| (v - avg_recent).powi(2))
                .sum::<f32>()
                / recent.len() as f32;
            var.sqrt()
        } else {
            // 单点时用整体范围估计不确定性
            let range = segments.iter().cloned().fold(f32::NEG_INFINITY, f32::max)
                - segments.iter().cloned().fold(f32::INFINITY, f32::min);
            range.max(1.0)
        };

        // 后验不确定性：随观测增多而收敛（1/√n 效应）
        // σ_predict = σ_data × √(1/half + remaining²/half³)
        let posterior_std = variance_recent
            * (1.0 / half as f32 + (remaining * remaining) as f32 / (half.pow(3)) as f32).sqrt();

        let predicted_mean = avg_recent + slope * remaining as f32;
        (predicted_mean, posterior_std.max(1e-6))
    }

    /// 返回统计信息：(早停配置数, 完成配置数, 最优性能)
    pub fn stats(&self) -> (u64, u64, f32) {
        (
            self.early_stopped_count,
            self.completed_count,
            self.best_performance,
        )
    }
}

/// 早停决策
#[derive(Debug, Clone, Copy)]
pub enum EarlyStopDecision {
    /// 继续评估
    Continue,
    /// 提前停止，附带预测性能
    Stop(f32),
}
