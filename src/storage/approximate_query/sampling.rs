/// 采样策略与参数定义
///
/// 包含采样策略枚举、近似查询参数和基础采样函数。

use serde::{Deserialize, Serialize};

/// 采样策略
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum SamplingStrategy {
    /// 均匀随机采样
    Uniform,
    /// 分层采样（按某字段分层）
    Stratified,
    /// 水塘采样（流式数据）
    Reservoir,
}

impl Default for SamplingStrategy {
    fn default() -> Self {
        SamplingStrategy::Uniform
    }
}

/// 近似查询参数
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApproxParams {
    /// 目标精度（0.0 - 1.0）
    pub precision: f64,
    /// 置信水平（0.0 - 1.0）
    pub confidence: f64,
    /// 采样策略
    pub strategy: SamplingStrategy,
    /// 最大采样数量（0 = 自动计算）
    pub max_sample_size: usize,
}

impl Default for ApproxParams {
    fn default() -> Self {
        ApproxParams {
            precision: 0.95,
            confidence: 0.95,
            strategy: SamplingStrategy::Uniform,
            max_sample_size: 0,
        }
    }
}

/// 计算所需采样量
///
/// 基于中心极限定理：n = (z^2 * p * (1-p)) / e^2
pub fn calculate_sample_size(precision: f64, confidence: f64, population: usize) -> usize {
    let z = match confidence {
        c if c >= 0.99 => 2.576,
        c if c >= 0.95 => 1.96,
        c if c >= 0.90 => 1.645,
        c if c >= 0.80 => 1.282,
        _ => 1.0,
    };

    let e = 1.0 - precision;
    let p = 0.5;
    let n = (z * z * p * (1.0 - p)) / (e * e);

    let n_adjusted = if population > 0 {
        let n_finite = n / (1.0 + (n - 1.0) / population as f64);
        n_finite as usize
    } else {
        n as usize
    };

    n_adjusted.max(30).min(population)
}

/// 均匀随机采样
pub fn uniform_sample(data: &[serde_json::Value], sample_size: usize) -> Vec<serde_json::Value> {
    if data.len() <= sample_size {
        return data.to_vec();
    }

    let mut result = Vec::with_capacity(sample_size);
    let step = data.len() / sample_size;
    let mut seed = 42u64;

    for i in 0..sample_size {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let offset = (seed as usize) % step;
        let idx = i * step + offset;
        if idx < data.len() {
            result.push(data[idx].clone());
        }
    }
    result
}
