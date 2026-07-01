//! 采样策略与参数定义
//!
//! 包含采样策略枚举、近似查询参数和基础采样函数。
//!
//! 实现成熟度: [Partial]

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static SAMPLE_NONCE: AtomicU64 = AtomicU64::new(0);

/// 采样策略
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum SamplingStrategy {
    /// 均匀随机采样
    #[default]
    Uniform,
    /// 分层采样（按某字段分层）
    Stratified,
    /// 水塘采样（流式数据）
    Reservoir,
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

    // B4 FIX: clamp precision to (0,1) to avoid e=0 division by zero
    let precision = precision.clamp(1e-9, 1.0 - 1e-9);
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
    // BugHunt-R2 FIX (BUG-12): sample_size=0 时 data.len() > 0 会跳过 <= 检查，
    // 进入 uniform_sample_with_seed 后 step = data.len() / 0 除零 panic。
    if sample_size == 0 || data.len() <= sample_size {
        return data.to_vec();
    }

    uniform_sample_with_seed(data, sample_size, fresh_sample_seed())
}

#[doc(hidden)]
pub fn uniform_sample_with_seed(
    data: &[serde_json::Value],
    sample_size: usize,
    mut seed: u64,
) -> Vec<serde_json::Value> {
    // BugHunt-R2 FIX (BUG-12): 同上，sample_size=0 除零保护
    if sample_size == 0 || data.len() <= sample_size {
        return data.to_vec();
    }

    let mut result = Vec::with_capacity(sample_size);
    let step = data.len() / sample_size;

    for i in 0..sample_size {
        seed = splitmix64(seed);
        let offset = (seed as usize) % step;
        let idx = i * step + offset;
        if idx < data.len() {
            result.push(data[idx].clone());
        }
    }
    result
}

fn fresh_sample_seed() -> u64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let nonce = SAMPLE_NONCE.fetch_add(1, Ordering::Relaxed);

    splitmix64(now ^ nonce.rotate_left(17))
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}
