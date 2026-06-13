/// 近似查询引擎
///
/// 基于 ICDE'25 / SIGMOD'25 Adaptive Sampling
///
/// 牺牲少量精度换取数量级的速度提升：
/// - 采样聚合：对大数据集进行随机采样后计算
/// - 置信区间：基于中心极限定理估计误差范围
/// - 自适应采样：根据数据分布自动调整采样率

mod sampling;
mod aggregation;

pub use sampling::{SamplingStrategy, ApproxParams, calculate_sample_size, uniform_sample};
pub use aggregation::{ApproxResult, approx_count, approx_sum, approx_avg};

#[cfg(test)]
#[path = "../approximate_query_tests.rs"]
mod approximate_query_tests;
