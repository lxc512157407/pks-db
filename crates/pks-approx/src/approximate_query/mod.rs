//! 近似查询引擎
//!
//! 基于 ICDE'25 / SIGMOD'25 Adaptive Sampling
//!
//! 牺牲少量精度换取数量级的速度提升：
//! - 采样聚合：对大数据集进行随机采样后计算
//! - COUNT DISTINCT：基于轻量 HyperLogLog 估算基数
//! - 置信区间：基于中心极限定理估计误差范围
//! - 自适应采样：根据数据分布自动调整采样率
//!
//! 实现成熟度: [Partial]

mod aggregation;
mod sampling;

pub use aggregation::{
    ApproxResult, HyperLogLog, approx_avg, approx_count, approx_count_distinct, approx_sum,
};
pub use sampling::{
    ApproxParams, SamplingStrategy, calculate_sample_size, reservoir_sample,
    reservoir_sample_with_seed, sample_with_strategy, stratified_sample,
    stratified_sample_with_seed, uniform_sample, uniform_sample_with_seed,
};
