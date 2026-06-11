/// 成本模型：基于分析模型估算 LSM-tree 性能
///
/// 核心思想：
///   - 成本模型驱动：W(c) = w_writes * C_write + w_reads * C_read + w_space * C_space
///   - 贝叶斯优化探索参数空间，减少实际评估次数

use serde::{Deserialize, Serialize};

use super::params::{CompactionStyle, CostWeights, LsmParams, WorkloadProfile};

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
        let write_amp = match params.compaction_style {
            CompactionStyle::Leveled => params.size_ratio as f64,
            CompactionStyle::Tiered => 1.0,
            CompactionStyle::Fifo => 1.0,
            CompactionStyle::Hybrid => params.size_ratio as f64 / 2.0,
        };

        let num_levels = Self::estimate_levels(params, workload.data_size);
        let bloom_efficiency = 1.0 / (2.0_f64.powi(params.bloom_bits_per_key as i32));
        let read_amp = num_levels as f64 * bloom_efficiency * (1.0 + workload.range_ratio);

        let space_amp = match params.compaction_style {
            CompactionStyle::Leveled => 1.1,
            CompactionStyle::Tiered => params.size_ratio as f64 / 2.0,
            CompactionStyle::Fifo => 2.0,
            CompactionStyle::Hybrid => (params.size_ratio as f64 / 2.0 + 1.1) / 2.0,
        };

        let block_count = (workload.data_size as f64 / params.block_size as f64).ceil();
        let cache_hit_rate = if block_count > 0.0 {
            (params.memtable_size as f64 / workload.data_size as f64).min(0.9)
        } else {
            0.0
        };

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
