//! CAMAL-Bitcask 调优器 — 成本感知自适应学习
//!
//! 使用主动学习（Active Learning）搜索 Bitcask 引擎最优参数。
//! 成本模型基于 Bitcask 物理特性（append 写、rotate 构建列索引、GC 全量重写）。
//!
//! 实现成熟度: [Partial]

use serde::{Deserialize, Serialize};

use super::cost_model::{CostEstimate, CostModel};
use super::params::{BitcaskParams, CostWeights, WorkloadProfile};

/// 调优建议
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TuningSuggestion {
    /// 推荐参数
    pub params: BitcaskParams,
    /// 预估成本
    pub estimated_cost: CostEstimate,
    /// 相对初始参数的改善百分比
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
    pub best_params: BitcaskParams,
    pub workload: WorkloadProfile,
}

/// CAMAL-Bitcask 调优器
pub struct CamalTuner {
    /// 成本模型
    cost_model: CostModel,
    /// 已探索的参数配置及成本
    history: Vec<CostEstimate>,
    /// 当前最优参数
    best_params: BitcaskParams,
    /// 当前最优成本
    best_cost: f64,
    /// 当前工作负载
    workload: WorkloadProfile,
    /// 调优轮次
    round: u32,
}

impl CamalTuner {
    pub fn new(workload: WorkloadProfile, weights: CostWeights) -> Self {
        let default_params = BitcaskParams::default();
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

    /// 🟠-18.10 修复：更新工作负载画像与成本权重，使后续 re-tune 基于最新参数而非陈旧快照。
    ///
    /// 原先 camal_ops 的 `or_insert_with` 只在首次创建时用请求参数，后续 retune 调用
    /// 丢弃新 `wl`/`weights`，复用过时工作负载——产生错误的 GPU 阈值。
    /// 保留 best_params/history（探索记忆），仅替换画像与权重。
    pub fn reconfigure(&mut self, workload: WorkloadProfile, weights: CostWeights) {
        self.workload = workload;
        self.cost_model = CostModel::new(weights);
    }

    /// 获取当前最优参数
    pub fn best_params(&self) -> &BitcaskParams {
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
            let improvement = (self.best_cost - estimate.total_cost)
                / self.best_cost.max(f64::MIN_POSITIVE)
                * 100.0;

            if estimate.total_cost < self.best_cost {
                let reason = self.explain_improvement(&estimate, &params);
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

        suggestions.sort_by(|a, b| {
            b.improvement_pct
                .partial_cmp(&a.improvement_pct)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        suggestions
    }

    /// 执行 N 轮自动调优
    pub fn auto_tune(&mut self, rounds: u32) -> TuningSuggestion {
        let initial_cost = self.best_cost;
        let mut best_suggestion = TuningSuggestion {
            params: self.best_params.clone(),
            estimated_cost: self.cost_model.estimate(&self.best_params, &self.workload),
            improvement_pct: 0.0,
            reason: "initial configuration".into(),
        };

        for _ in 0..rounds {
            let suggestions = self.tune_round();
            if let Some(best) = suggestions.into_iter().next()
                && best.improvement_pct > best_suggestion.improvement_pct
            {
                best_suggestion = best;
            }
        }

        best_suggestion.improvement_pct =
            (initial_cost - self.best_cost) / initial_cost.max(f64::MIN_POSITIVE) * 100.0;
        best_suggestion
    }

    /// 生成候选参数配置——基于 Bitcask 工作负载智能搜索
    fn generate_candidates(&self) -> Vec<BitcaskParams> {
        let base = &self.best_params;
        let mut candidates = self.candidates_region_size(base);
        candidates.extend(self.candidates_gc_threshold(base));
        candidates.extend(self.candidates_batch_buffer(base));
        candidates.extend(self.candidates_flush_interval(base));
        candidates.extend(self.candidates_combo(base));
        candidates
    }

    /// region_size 搜索：读多→小 region，写多→大 region
    fn candidates_region_size(&self, base: &BitcaskParams) -> Vec<BitcaskParams> {
        let sizes: &[u64] = if self.workload.read_ratio > 0.7 {
            &[4, 8, 16, 32]
        } else if self.workload.write_ratio > 0.7 {
            &[32, 64, 96, 128]
        } else {
            &[8, 16, 32, 64]
        };
        sizes
            .iter()
            .map(|&rs| BitcaskParams {
                region_size_mb: rs,
                ..base.clone()
            })
            .collect()
    }

    /// gc_threshold 搜索：更新频繁→低阈值，纯插入→高阈值
    fn candidates_gc_threshold(&self, base: &BitcaskParams) -> Vec<BitcaskParams> {
        let thresholds: &[usize] = if self.workload.update_frequency > 0.5 {
            &[2, 4, 6, 8]
        } else if self.workload.update_frequency < 0.1 {
            &[8, 16, 24, 32]
        } else {
            &[4, 8, 12, 16]
        };
        thresholds
            .iter()
            .map(|&gc| BitcaskParams {
                gc_threshold_regions: gc,
                ..base.clone()
            })
            .collect()
    }

    /// batch_buffer 搜索：高吞吐→大缓冲，低延迟→小缓冲
    fn candidates_batch_buffer(&self, base: &BitcaskParams) -> Vec<BitcaskParams> {
        let sizes: &[u64] = if self.workload.write_ratio > 0.6 {
            &[512, 1024, 2048, 4096]
        } else {
            &[64, 128, 256, 512]
        };
        sizes
            .iter()
            .map(|&bs| BitcaskParams {
                batch_buffer_kb: bs,
                ..base.clone()
            })
            .collect()
    }

    /// flush_interval 搜索：持久性→短间隔，吞吐→长间隔
    fn candidates_flush_interval(&self, base: &BitcaskParams) -> Vec<BitcaskParams> {
        let intervals: &[u64] = if self.workload.write_ratio > 0.6 {
            &[10, 25, 50, 100]
        } else {
            &[1, 5, 10, 25]
        };
        intervals
            .iter()
            .map(|&fi| BitcaskParams {
                flush_interval_ms: fi,
                ..base.clone()
            })
            .collect()
    }

    /// 组合探索：针对特定负载模式同时调整多维度
    fn candidates_combo(&self, base: &BitcaskParams) -> Vec<BitcaskParams> {
        let mut combos = Vec::new();
        // 读多+范围多：小 region + 低 GC
        if self.workload.read_ratio > 0.6 && self.workload.range_ratio > 0.3 {
            combos.push(BitcaskParams {
                region_size_mb: 8,
                gc_threshold_regions: 4,
                ..base.clone()
            });
        }
        // 写多+更新多：大 region + 低 GC + 大缓冲
        if self.workload.write_ratio > 0.6 && self.workload.update_frequency > 0.4 {
            combos.push(BitcaskParams {
                region_size_mb: 64,
                gc_threshold_regions: 4,
                batch_buffer_kb: 1024,
                ..base.clone()
            });
        }
        combos
    }

    /// 生成改进说明
    fn explain_improvement(&self, estimate: &CostEstimate, params: &BitcaskParams) -> String {
        format!(
            "写放大={:.2} 读放大={:.2} 空间放大={:.2} | \
             region={}MB gc_threshold={} batch={}KB flush={}ms",
            estimate.write_amp,
            estimate.read_amp,
            estimate.space_amp,
            params.region_size_mb,
            params.gc_threshold_regions,
            params.batch_buffer_kb,
            params.flush_interval_ms,
        )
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
    pub fn record_observation(&mut self, params: BitcaskParams, actual_cost: f64) {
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
