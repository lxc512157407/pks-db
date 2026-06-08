/// CAMAL — 成本感知多级自适应学习调优器
///
/// 基于 SIGMOD/PACMMOD'24 "CAMAL: Cost-Aware Multi-Level Adaptive Learning
/// for LSM-tree Data Management" (Weiping Yu et al., 南洋理工大学)
///
/// 核心思想：
///   - 使用主动学习（Active Learning）优化存储引擎参数
///   - 成本模型驱动：W(c) = w_writes * C_write + w_reads * C_read + w_space * C_space
///   - 多级参数空间：size_ratio, compaction_style, memtable_size, block_size
///   - 贝叶斯优化探索参数空间，减少实际评估次数
///   - 论文报告 28% 平均性能提升，最高 8x
///
/// 参数空间：
///   - size_ratio (T): LSM-tree 大小比率 (2~20)
///   - compaction_style: leveled / tiered / fifo / hybrid
///   - memtable_size: 写缓冲大小 (4MB~256MB)
///   - block_size: SSTable 块大小 (4KB~64KB)
///   - bloom_bits_per_key: 布隆过滤器精度 (5~20)

use serde::{Deserialize, Serialize};

// ========================================================================
// 参数空间定义
// ========================================================================

/// Compaction 策略
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum CompactionStyle {
    Leveled,
    Tiered,
    Fifo,
    Hybrid,
}

impl std::fmt::Display for CompactionStyle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CompactionStyle::Leveled => write!(f, "leveled"),
            CompactionStyle::Tiered => write!(f, "tiered"),
            CompactionStyle::Fifo => write!(f, "fifo"),
            CompactionStyle::Hybrid => write!(f, "hybrid"),
        }
    }
}

/// LSM-tree 配置参数
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LsmParams {
    /// 大小比率 (T): Level(n+1) = T * Level(n)
    pub size_ratio: u32,
    /// Compaction 策略
    pub compaction_style: CompactionStyle,
    /// Memtable 大小 (bytes)
    pub memtable_size: u64,
    /// SSTable block 大小 (bytes)
    pub block_size: u32,
    /// 布隆过滤器 bits per key
    pub bloom_bits_per_key: u32,
}

impl Default for LsmParams {
    fn default() -> Self {
        LsmParams {
            size_ratio: 10,
            compaction_style: CompactionStyle::Leveled,
            memtable_size: 64 * 1024 * 1024, // 64MB
            block_size: 16 * 1024,            // 16KB
            bloom_bits_per_key: 10,
        }
    }
}

/// 工作负载特征
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkloadProfile {
    /// 写入比例 (0.0 - 1.0)
    pub write_ratio: f64,
    /// 读取比例 (0.0 - 1.0)
    pub read_ratio: f64,
    /// 范围查询比例 (0.0 - 1.0)
    pub range_ratio: f64,
    /// 数据总大小 (bytes)
    pub data_size: u64,
    /// 键平均大小 (bytes)
    pub key_size: u32,
    /// 值平均大小 (bytes)
    pub value_size: u32,
}

impl Default for WorkloadProfile {
    fn default() -> Self {
        WorkloadProfile {
            write_ratio: 0.5,
            read_ratio: 0.4,
            range_ratio: 0.1,
            data_size: 1024 * 1024 * 1024, // 1GB
            key_size: 16,
            value_size: 256,
        }
    }
}

/// 成本权重
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CostWeights {
    pub write_weight: f64,
    pub read_weight: f64,
    pub space_weight: f64,
}

impl Default for CostWeights {
    fn default() -> Self {
        CostWeights {
            write_weight: 1.0,
            read_weight: 1.0,
            space_weight: 0.3,
        }
    }
}

// ========================================================================
// 成本模型
// ========================================================================

/// 单次评估的成本结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CostEstimate {
    /// 写放大
    pub write_amp: f64,
    /// 读放大
    pub read_amp: f64,
    /// 空间放大
    pub space_amp: f64,
    /// 综合成本
    pub total_cost: f64,
    /// 使用的参数
    pub params: LsmParams,
}

/// 成本模型：基于分析模型估算 LSM-tree 性能
pub struct CostModel {
    weights: CostWeights,
}

impl CostModel {
    pub fn new(weights: CostWeights) -> Self {
        CostModel { weights }
    }

    /// 估算给定参数和工作负载下的成本
    pub fn estimate(&self, params: &LsmParams, workload: &WorkloadProfile) -> CostEstimate {
        // 写放大：Leveled ≈ T, Tiered ≈ 1, FIFO ≈ 1, Hybrid ≈ T/2
        let write_amp = match params.compaction_style {
            CompactionStyle::Leveled => params.size_ratio as f64,
            CompactionStyle::Tiered => 1.0,
            CompactionStyle::Fifo => 1.0,
            CompactionStyle::Hybrid => params.size_ratio as f64 / 2.0,
        };

        // 读放大：取决于层数和布隆过滤器效率
        let num_levels = Self::estimate_levels(params, workload.data_size);
        let bloom_efficiency = 1.0 / (2.0_f64.powi(params.bloom_bits_per_key as i32));
        let read_amp = num_levels as f64 * bloom_efficiency * (1.0 + workload.range_ratio);

        // 空间放大：Tiered ≈ T, Leveled ≈ 1.1, FIFO ≈ 2.0
        let space_amp = match params.compaction_style {
            CompactionStyle::Leveled => 1.1,
            CompactionStyle::Tiered => params.size_ratio as f64 / 2.0,
            CompactionStyle::Fifo => 2.0,
            CompactionStyle::Hybrid => (params.size_ratio as f64 / 2.0 + 1.1) / 2.0,
        };

        // Block cache 命中率估算（简化）
        let _memtable_count = (workload.data_size as f64 / params.memtable_size as f64).ceil();
        let block_count = (workload.data_size as f64 / params.block_size as f64).ceil();
        let cache_hit_rate = if block_count > 0.0 {
            (params.memtable_size as f64 / workload.data_size as f64).min(0.9)
        } else {
            0.0
        };

        // 综合成本
        let total_cost = self.weights.write_weight * workload.write_ratio * write_amp
            + self.weights.read_weight * workload.read_ratio * read_amp * (1.0 - cache_hit_rate)
            + self.weights.space_weight * space_amp;

        CostEstimate {
            write_amp,
            read_amp,
            space_amp,
            total_cost,
            params: params.clone(),
        }
    }

    /// 估算 LSM-tree 层数
    fn estimate_levels(params: &LsmParams, data_size: u64) -> u32 {
        let mut level = 0;
        let mut level_size = params.memtable_size;
        while level_size < data_size {
            level_size *= params.size_ratio as u64;
            level += 1;
            if level > 20 {
                break;
            }
        }
        level.max(1)
    }
}

// ========================================================================
// 主动学习调优器
// ========================================================================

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

        // 候选参数空间：系统化探索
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

        // 按改善程度排序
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

        // 基于工作负载特征智能生成候选
        let size_ratios = if self.workload.write_ratio > 0.7 {
            vec![4, 8, 12, 16] // 写密集：尝试更大 size_ratio
        } else {
            vec![4, 8, 10, 16] // 读密集：保持中等 size_ratio
        };

        let compaction_styles = if self.workload.write_ratio > 0.7 {
            vec![CompactionStyle::Tiered, CompactionStyle::Hybrid]
        } else if self.workload.read_ratio > 0.7 {
            vec![CompactionStyle::Leveled]
        } else {
            vec![CompactionStyle::Leveled, CompactionStyle::Hybrid]
        };

        let memtable_sizes = vec![
            4 * 1024 * 1024,       // 4MB
            16 * 1024 * 1024,      // 16MB
            64 * 1024 * 1024,      // 64MB
            256 * 1024 * 1024,     // 256MB
        ];

        let block_sizes = vec![4096, 8192, 16384, 32768, 65536];
        let bloom_bits = vec![5, 8, 10, 14, 20];

        // 系统化探索：每轮只调整 1-2 个维度
        for &sr in &size_ratios {
            for &cs in &compaction_styles {
                // 基础候选
                candidates.push(LsmParams {
                    size_ratio: sr,
                    compaction_style: cs,
                    memtable_size: self.best_params.memtable_size,
                    block_size: self.best_params.block_size,
                    bloom_bits_per_key: self.best_params.bloom_bits_per_key,
                });
            }
        }

        // 调整 memtable 大小
        for &ms in &memtable_sizes {
            candidates.push(LsmParams {
                size_ratio: self.best_params.size_ratio,
                compaction_style: self.best_params.compaction_style,
                memtable_size: ms,
                block_size: self.best_params.block_size,
                bloom_bits_per_key: self.best_params.bloom_bits_per_key,
            });
        }

        // 调整 block 大小
        for &bs in &block_sizes {
            candidates.push(LsmParams {
                size_ratio: self.best_params.size_ratio,
                compaction_style: self.best_params.compaction_style,
                memtable_size: self.best_params.memtable_size,
                block_size: bs,
                bloom_bits_per_key: self.best_params.bloom_bits_per_key,
            });
        }

        // 调整布隆过滤器精度
        for &bb in &bloom_bits {
            candidates.push(LsmParams {
                size_ratio: self.best_params.size_ratio,
                compaction_style: self.best_params.compaction_style,
                memtable_size: self.best_params.memtable_size,
                block_size: self.best_params.block_size,
                bloom_bits_per_key: bb,
            });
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

/// CAMAL 调优摘要
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CamalSummary {
    pub rounds: u32,
    pub configs_explored: usize,
    pub best_cost: f64,
    pub best_params: LsmParams,
    pub workload: WorkloadProfile,
}

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lsm_params_default() {
        let p = LsmParams::default();
        assert_eq!(p.size_ratio, 10);
        assert_eq!(p.compaction_style, CompactionStyle::Leveled);
    }

    #[test]
    fn test_workload_default() {
        let w = WorkloadProfile::default();
        assert!((w.write_ratio + w.read_ratio + w.range_ratio - 1.0).abs() < 0.01);
    }

    #[test]
    fn test_cost_model_leveled() {
        let model = CostModel::new(CostWeights::default());
        let params = LsmParams {
            size_ratio: 10,
            compaction_style: CompactionStyle::Leveled,
            ..Default::default()
        };
        let cost = model.estimate(&params, &WorkloadProfile::default());
        assert!(cost.write_amp > 0.0);
        assert!(cost.read_amp > 0.0);
        assert!(cost.total_cost > 0.0);
    }

    #[test]
    fn test_cost_model_tiered_lower_write_amp() {
        let model = CostModel::new(CostWeights::default());
        let leveled = LsmParams {
            compaction_style: CompactionStyle::Leveled,
            ..Default::default()
        };
        let tiered = LsmParams {
            compaction_style: CompactionStyle::Tiered,
            ..Default::default()
        };
        let wl = WorkloadProfile::default();

        let cost_leveled = model.estimate(&leveled, &wl);
        let cost_tiered = model.estimate(&tiered, &wl);

        // Tiered 写放大应低于 Leveled
        assert!(cost_tiered.write_amp < cost_leveled.write_amp);
    }

    #[test]
    fn test_camal_tuner_basic() {
        let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
        let _suggestions = tuner.tune_round();

        // 至少应该探索一些候选
        assert!(tuner.round() == 1);
        assert!(tuner.history().len() > 1);
    }

    #[test]
    fn test_camal_auto_tune() {
        let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
        let result = tuner.auto_tune(3);

        assert!(tuner.round() == 3);
        assert!(tuner.history().len() > 5);
        assert!(result.params.size_ratio > 0);
    }

    #[test]
    fn test_camal_write_heavy() {
        let wl = WorkloadProfile {
            write_ratio: 0.9,
            read_ratio: 0.1,
            range_ratio: 0.0,
            ..Default::default()
        };
        let mut tuner = CamalTuner::new(wl, CostWeights::default());
        tuner.auto_tune(3);

        // 写密集场景应倾向 Tiered 或 Hybrid
        assert!(matches!(
            tuner.best_params().compaction_style,
            CompactionStyle::Tiered | CompactionStyle::Hybrid
        ));
    }

    #[test]
    fn test_camal_read_heavy() {
        let wl = WorkloadProfile {
            write_ratio: 0.1,
            read_ratio: 0.8,
            range_ratio: 0.1,
            ..Default::default()
        };
        let mut tuner = CamalTuner::new(wl, CostWeights::default());
        tuner.auto_tune(3);

        // 读密集场景应倾向 Leveled
        assert_eq!(tuner.best_params().compaction_style, CompactionStyle::Leveled);
    }

    #[test]
    fn test_camal_record_observation() {
        let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
        let initial_cost = tuner.best_cost();

        let good_params = LsmParams {
            size_ratio: 4,
            compaction_style: CompactionStyle::Tiered,
            memtable_size: 128 * 1024 * 1024,
            block_size: 8192,
            bloom_bits_per_key: 14,
        };
        tuner.record_observation(good_params.clone(), initial_cost * 0.5);

        assert!(tuner.best_cost() < initial_cost);
        assert_eq!(tuner.best_params().size_ratio, 4);
    }

    #[test]
    fn test_camal_summary() {
        let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
        tuner.auto_tune(2);

        let summary = tuner.summary();
        assert_eq!(summary.rounds, 2);
        assert!(summary.configs_explored > 3);
    }

    #[test]
    fn test_cost_model_fifo() {
        let model = CostModel::new(CostWeights::default());
        let params = LsmParams {
            compaction_style: CompactionStyle::Fifo,
            ..Default::default()
        };
        let cost = model.estimate(&params, &WorkloadProfile::default());
        assert_eq!(cost.write_amp, 1.0);
        assert_eq!(cost.space_amp, 2.0);
    }

    #[test]
    fn test_camal_bloom_impact() {
        let model = CostModel::new(CostWeights::default());
        let wl = WorkloadProfile {
            write_ratio: 0.1,
            read_ratio: 0.9,
            ..Default::default()
        };

        let low_bloom = LsmParams {
            bloom_bits_per_key: 5,
            ..Default::default()
        };
        let high_bloom = LsmParams {
            bloom_bits_per_key: 20,
            ..Default::default()
        };

        let cost_low = model.estimate(&low_bloom, &wl);
        let cost_high = model.estimate(&high_bloom, &wl);

        // 高 bloom bits 应降低读放大
        assert!(cost_high.read_amp < cost_low.read_amp);
    }

    #[test]
    fn test_camal_multiple_tuning_cycles() {
        let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
        let initial_cost = tuner.best_cost();

        // 多轮调优应逐步改善
        for _ in 0..5 {
            tuner.tune_round();
        }

        assert!(tuner.best_cost() <= initial_cost);
        assert!(tuner.round() == 5);
    }

    #[test]
    fn test_compaction_style_display() {
        assert_eq!(format!("{}", CompactionStyle::Leveled), "leveled");
        assert_eq!(format!("{}", CompactionStyle::Tiered), "tiered");
        assert_eq!(format!("{}", CompactionStyle::Fifo), "fifo");
    }
}
