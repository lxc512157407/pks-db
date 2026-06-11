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

pub mod params;
pub mod cost_model;
pub mod tuner;

#[cfg(test)]
mod tests;

// 统一导出所有公开类型，保持外部引用兼容
pub use params::{CompactionStyle, LsmParams, WorkloadProfile, CostWeights};
pub use cost_model::{CostEstimate, CostModel};
pub use tuner::{TuningSuggestion, CamalTuner, CamalSummary};
