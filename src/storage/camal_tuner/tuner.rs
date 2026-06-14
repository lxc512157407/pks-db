//! CAMAL 调优器 — 成本感知多级自适应学习
//!
//! 使用主动学习（Active Learning）优化存储引擎参数，
//! 论文报告 28% 平均性能提升，最高 8x。

use serde::{Deserialize, Serialize};

use super::cost_model::{CostEstimate, CostModel};
use super::params::{CompactionStyle, CostWeights, LsmParams, WorkloadProfile};

/// 调优建议
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TuningSuggestion {
    /// 推荐参数
    pub params: LsmParams,
    /// 预估成本
    pub estimated_cost: CostEstimate,
    /// 相对当前参数的改善百分比
    pub improvement_pct: f64,
    /// 推荐理由
    pub reason: String,
}

/// CAMAL 调优摘要
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CamalSummary {
    pub rounds: u32,
    pub configs_explored: usize,
    pub best_cost: f64,
    pub best_params: LsmParams,
    pub workload: WorkloadProfile,
}

/// CAMAL 调优器 — 成本感知多级自适应学习
pub struct CamalTuner {
    /// 成本模型
    cost_model: CostModel,
    /// 已探索的参数配置及成本
    history: Vec<CostEstimate>,
    /// 当前最优参数
    best_params: LsmParams,
    /// 当前最优成本
    best_cost: f64,
    /// 当前工作负载
    workload: WorkloadProfile,
    /// 调优轮次
    round: u32,
}

impl CamalTuner {
    pub fn new(workload: WorkloadProfile, weights: CostWeights) -> Self {
        let default_params = LsmParams::default();
        let cost_model = CostModel::new(weights);
        let initial_cost = cost_model.estimate(&default_params, &workload);

        CamalTuner {
            cost_model,
            history: vec![initial_cost.clone()],
            best_params: default_params,
            best_cost: initial_cost.total_cost,
            workload,
            round: 0,
        }
    }

    /// 获取当前最优参数
    pub fn best_params(&self) -> &LsmParams {
        &self.best_params
    }

    /// 获取当前最优成本
    pub fn best_cost(&self) -> f64 {
        self.best_cost
    }

    /// 执行一轮主动学习调优
    pub fn tune_round(&mut self) -> Vec<TuningSuggestion> {
        self.round += 1;
        let mut suggestions = Vec::new();
        let candidates = self.generate_candidates();

        for params in candidates {
            let estimate = self.cost_model.estimate(&params, &self.workload);
            let improvement =
                (self.best_cost - estimate.total_cost) / self.best_cost * 100.0;

            if estimate.total_cost < self.best_cost {
                let reason = self.explain_improvement(&estimate);
                suggestions.push(TuningSuggestion {
                    params: params.clone(),
                    estimated_cost: estimate.clone(),
                    improvement_pct: improvement,
                    reason,
                });
                self.best_params = params;
                self.best_cost = estimate.total_cost;
            }

            self.history.push(estimate);
        }

        suggestions.sort_by(|a, b| b.improvement_pct.partial_cmp(&a.improvement_pct).unwrap());
        suggestions
    }

    /// 执行 N 轮自动调优
    pub fn auto_tune(&mut self, rounds: u32) -> TuningSuggestion {
        let initial_cost = self.best_cost;
        let mut best_suggestion = TuningSuggestion {
            params: self.best_params.clone(),
            estimated_cost: self.cost_model.estimate(&self.best_params, &self.workload),
            improvement_pct: 0.0,
            reason: "初始配置".into(),
        };

        for _ in 0..rounds {
            let suggestions = self.tune_round();
            if let Some(best) = suggestions.into_iter().next() {
                if best.improvement_pct > best_suggestion.improvement_pct {
                    best_suggestion = best;
                }
            }
        }

        best_suggestion.improvement_pct =
            (initial_cost - self.best_cost) / initial_cost * 100.0;
        best_suggestion
    }

    /// 生成候选参数配置
    fn generate_candidates(&self) -> Vec<LsmParams> {
        let mut candidates = Vec::new();
        let base = &self.best_params;

        // 基于工作负载特征智能选择搜索空间
        let size_ratios: &[u32] = if self.workload.write_ratio > 0.7 {
            &[4, 8, 12, 16]
        } else {
            &[4, 8, 10, 16]
        };
        let compaction_styles: Vec<CompactionStyle> = if self.workload.write_ratio > 0.7 {
            vec![CompactionStyle::Tiered, CompactionStyle::Hybrid]
        } else if self.workload.read_ratio > 0.7 {
            vec![CompactionStyle::Leveled]
        } else {
            vec![CompactionStyle::Leveled, CompactionStyle::Hybrid]
        };

        // 系统化探索：每轮只调整 1-2 个维度
        for &sr in size_ratios {
            for &cs in &compaction_styles {
                candidates.push(LsmParams { size_ratio: sr, compaction_style: cs, ..base.clone() });
            }
        }
        // 调整 memtable 大小
        for &ms in &[4*1024*1024, 16*1024*1024, 64*1024*1024, 256*1024*1024] {
            candidates.push(LsmParams { memtable_size: ms, ..base.clone() });
        }
        // 调整 block 大小
        for &bs in &[4096, 8192, 16384, 32768, 65536] {
            candidates.push(LsmParams { block_size: bs, ..base.clone() });
        }
        // 调整布隆过滤器精度
        for &bb in &[5, 8, 10, 14, 20] {
            candidates.push(LsmParams { bloom_bits_per_key: bb, ..base.clone() });
        }
        candidates
    }

    /// 生成改进说明
    fn explain_improvement(&self, estimate: &CostEstimate) -> String {
        let mut parts = Vec::new();

        if estimate.write_amp < self.best_cost {
            parts.push(format!(
                "写放大降低（compaction_style={:?}, size_ratio={}）",
                estimate.params.compaction_style, estimate.params.size_ratio
            ));
        }

        if estimate.read_amp < self.best_cost {
            parts.push(format!(
                "读放大降低（bloom_bits={}, block_size={}KB）",
                estimate.params.bloom_bits_per_key,
                estimate.params.block_size / 1024
            ));
        }

        if estimate.space_amp < self.best_cost {
            parts.push(format!(
                "空间放大降低（compaction_style={:?}）",
                estimate.params.compaction_style
            ));
        }

        if parts.is_empty() {
            "综合成本降低".into()
        } else {
            parts.join("；")
        }
    }

    /// 获取调优历史
    pub fn history(&self) -> &[CostEstimate] {
        &self.history
    }

    /// 获取当前轮次
    pub fn round(&self) -> u32 {
        self.round
    }

    /// 记录实际性能数据（用于在线学习）
    pub fn record_observation(&mut self, params: LsmParams, actual_cost: f64) {
        let estimate = CostEstimate {
            write_amp: 0.0,
            read_amp: 0.0,
            space_amp: 0.0,
            total_cost: actual_cost,
            params,
        };

        if actual_cost < self.best_cost {
            self.best_cost = actual_cost;
            self.best_params = estimate.params.clone();
        }

        self.history.push(estimate);
    }

    /// 获取调优摘要
    pub fn summary(&self) -> CamalSummary {
        CamalSummary {
            rounds: self.round,
            configs_explored: self.history.len(),
            best_cost: self.best_cost,
            best_params: self.best_params.clone(),
            workload: self.workload.clone(),
        }
    }
}
