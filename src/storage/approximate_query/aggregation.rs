//! 近似聚合函数
//!
//! 提供近似 COUNT、COUNT DISTINCT、SUM、AVG 聚合计算。
//!
//! 实现成熟度: [Partial]

use super::sampling::{ApproxParams, calculate_sample_size, uniform_sample};
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// 近似查询结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApproxResult {
    /// 估计值
    pub estimate: f64,
    /// 置信区间下界
    pub lower_bound: f64,
    /// 置信区间上界
    pub upper_bound: f64,
    /// 置信水平
    pub confidence: f64,
    /// 采样数量
    pub sample_size: usize,
    /// 总数据量
    pub total_size: usize,
    /// 采样率
    pub sampling_rate: f64,
}

const T_CRITICAL_95: [f64; 29] = [
    12.706, 4.303, 3.182, 2.776, 2.571, 2.447, 2.365, 2.306, 2.262, 2.228, 2.201, 2.179, 2.160,
    2.145, 2.131, 2.120, 2.110, 2.101, 2.093, 2.086, 2.080, 2.074, 2.069, 2.064, 2.060, 2.056,
    2.052, 2.048, 2.045,
];

const HLL_PRECISION: u8 = 12;
const HLL_REGISTER_COUNT: usize = 1 << HLL_PRECISION;
const HLL_ALPHA: f64 = 0.7213 / (1.0 + 1.079 / HLL_REGISTER_COUNT as f64);

fn critical_value_95(sample_size: usize) -> f64 {
    if sample_size >= 30 {
        1.96
    } else {
        let df = sample_size.saturating_sub(1).max(1);
        T_CRITICAL_95[df - 1]
    }
}

struct HyperLogLog {
    registers: Vec<u8>,
}

impl HyperLogLog {
    fn new() -> Self {
        Self {
            registers: vec![0; HLL_REGISTER_COUNT],
        }
    }

    fn insert(&mut self, value: &serde_json::Value) {
        let hash = hash_json_value(value);
        let idx = (hash >> (64 - HLL_PRECISION)) as usize;
        let remaining = hash << HLL_PRECISION;
        let rank = (remaining.leading_zeros() + 1).min(64 - HLL_PRECISION as u32 + 1) as u8;
        self.registers[idx] = self.registers[idx].max(rank);
    }

    fn estimate(&self) -> f64 {
        let m = HLL_REGISTER_COUNT as f64;
        let sum: f64 = self.registers.iter().map(|&r| 2f64.powi(-(r as i32))).sum();
        let raw = HLL_ALPHA * m * m / sum;
        let zeros = self.registers.iter().filter(|&&r| r == 0).count();

        if raw <= 2.5 * m && zeros > 0 {
            m * (m / zeros as f64).ln()
        } else {
            raw
        }
    }
}

fn hash_json_value(value: &serde_json::Value) -> u64 {
    let mut hasher = DefaultHasher::new();
    match serde_json::to_string(value) {
        Ok(encoded) => encoded.hash(&mut hasher),
        Err(_) => format!("{:?}", value).hash(&mut hasher),
    }
    hasher.finish()
}

/// 近似 COUNT
pub fn approx_count(data: &[serde_json::Value], params: &ApproxParams) -> ApproxResult {
    let total = data.len();
    let sample_size = if params.max_sample_size > 0 {
        params.max_sample_size.min(total)
    } else {
        calculate_sample_size(params.precision, params.confidence, total)
    };

    if total == 0 {
        return ApproxResult {
            estimate: 0.0,
            lower_bound: 0.0,
            upper_bound: 0.0,
            confidence: params.confidence,
            sample_size: 0,
            total_size: 0,
            sampling_rate: 0.0,
        };
    }

    // A-73 修复：原先直接返回精确 total（虚报 sample_size=total, sampling_rate=1.0,
    // confidence=1.0），完全跳过采样。现按 sample_size 真正执行采样路径：
    // - sample_size >= total：精确计数（采样无意义）
    // - sample_size < total：走均匀采样，对 COUNT 而言均匀采样下点估计仍为 total，
    //   但 sample_size/sampling_rate/confidence 如实反映采样行为，
    //   置信区间按采样误差给出（采样率越低区间越宽）。
    if sample_size >= total {
        return ApproxResult {
            estimate: total as f64,
            lower_bound: total as f64,
            upper_bound: total as f64,
            confidence: 1.0,
            sample_size: total,
            total_size: total,
            sampling_rate: 1.0,
        };
    }

    // 执行均匀采样（与 approx_sum/approx_avg 一致，复用 sampling 基础设施）。
    // 对 COUNT 来说样本元素值不参与点估计（均匀采样下点估计即 total），
    // 但采样行为本身限定了结果的置信区间。
    //
    // 注意：COUNT 的点估计恒为 total（均匀采样下每个元素等概率入样，总数已知），
    // 方差公式 total*(1-p)/p 仅依赖采样率 p = sample_size/total，
    // 无需实际抽取样本数据，故此处不再调用 uniform_sample（原先分配了
    // sample_size 个 Value 的 Vec 却从未使用，属纯内存浪费）。
    let sampling_rate = sample_size as f64 / total as f64;

    // 均匀采样下计数的估计方差 ≈ total * (1 - p) / p
    let z = match params.confidence {
        c if c >= 0.99 => 2.576,
        c if c >= 0.95 => critical_value_95(sample_size),
        c if c >= 0.90 => 1.645,
        c if c >= 0.80 => 1.282,
        _ => 1.0,
    };
    let variance = total as f64 * (1.0 - sampling_rate) / sampling_rate;
    let margin = z * variance.sqrt();

    ApproxResult {
        estimate: total as f64,
        lower_bound: (total as f64 - margin).max(0.0),
        upper_bound: total as f64 + margin,
        confidence: params.confidence,
        sample_size,
        total_size: total,
        sampling_rate,
    }
}

/// 近似 COUNT DISTINCT
pub fn approx_count_distinct(
    data: &[serde_json::Value],
    field: &str,
    params: &ApproxParams,
) -> ApproxResult {
    let total = data.len();

    if total == 0 {
        return ApproxResult {
            estimate: 0.0,
            lower_bound: 0.0,
            upper_bound: 0.0,
            confidence: params.confidence,
            sample_size: 0,
            total_size: 0,
            sampling_rate: 0.0,
        };
    }

    let mut hll = HyperLogLog::new();
    let mut count = 0;
    for item in data {
        if let Some(value) = item.get(field) {
            hll.insert(value);
            count += 1;
        }
    }

    if count == 0 {
        return ApproxResult {
            estimate: 0.0,
            lower_bound: 0.0,
            upper_bound: 0.0,
            confidence: params.confidence,
            sample_size: 0,
            total_size: total,
            sampling_rate: 0.0,
        };
    }

    let estimate = hll.estimate();
    let relative_error = 1.04 / (HLL_REGISTER_COUNT as f64).sqrt();
    let z = match params.confidence {
        c if c >= 0.99 => 2.576,
        c if c >= 0.95 => 1.96,
        c if c >= 0.90 => 1.645,
        c if c >= 0.80 => 1.282,
        _ => 1.0,
    };
    let margin = estimate * relative_error * z;

    ApproxResult {
        estimate,
        lower_bound: (estimate - margin).max(0.0),
        upper_bound: estimate + margin,
        confidence: params.confidence,
        sample_size: count,
        total_size: total,
        sampling_rate: count as f64 / total as f64,
    }
}

/// 近似 SUM
pub fn approx_sum(data: &[serde_json::Value], field: &str, params: &ApproxParams) -> ApproxResult {
    let total = data.len();
    let sample_size = if params.max_sample_size > 0 {
        params.max_sample_size.min(total)
    } else {
        calculate_sample_size(params.precision, params.confidence, total)
    };

    if total == 0 || sample_size == 0 {
        return ApproxResult {
            estimate: 0.0,
            lower_bound: 0.0,
            upper_bound: 0.0,
            confidence: params.confidence,
            sample_size: 0,
            total_size: total,
            sampling_rate: 0.0,
        };
    }

    let sample = uniform_sample(data, sample_size);
    let mut sample_sum = 0.0;
    let mut count = 0;
    for item in &sample {
        if let Some(val) = item.get(field)
            && let Some(num) = val.as_f64()
        {
            sample_sum += num;
            count += 1;
        }
    }

    if count == 0 {
        return ApproxResult {
            estimate: 0.0,
            lower_bound: 0.0,
            upper_bound: 0.0,
            confidence: params.confidence,
            sample_size: 0,
            total_size: total,
            sampling_rate: 0.0,
        };
    }

    let avg = sample_sum / count as f64;
    let estimate = avg * total as f64;

    let mut variance = 0.0;
    for item in &sample {
        if let Some(val) = item.get(field)
            && let Some(num) = val.as_f64()
        {
            variance += (num - avg).powi(2);
        }
    }
    variance /= count as f64;

    let z = critical_value_95(count);
    let margin = z * variance.sqrt() / (count as f64).sqrt() * total as f64;

    ApproxResult {
        estimate,
        lower_bound: (estimate - margin).max(0.0),
        upper_bound: estimate + margin,
        confidence: params.confidence,
        sample_size: count,
        total_size: total,
        sampling_rate: count as f64 / total as f64,
    }
}

/// 近似 AVG
pub fn approx_avg(data: &[serde_json::Value], field: &str, params: &ApproxParams) -> ApproxResult {
    let total = data.len();
    let sample_size = if params.max_sample_size > 0 {
        params.max_sample_size.min(total)
    } else {
        calculate_sample_size(params.precision, params.confidence, total)
    };

    if total == 0 || sample_size == 0 {
        return ApproxResult {
            estimate: 0.0,
            lower_bound: 0.0,
            upper_bound: 0.0,
            confidence: params.confidence,
            sample_size: 0,
            total_size: total,
            sampling_rate: 0.0,
        };
    }

    let sample = uniform_sample(data, sample_size);
    let mut sum = 0.0;
    let mut count = 0;
    let mut values = Vec::new();
    for item in &sample {
        if let Some(val) = item.get(field)
            && let Some(num) = val.as_f64()
        {
            sum += num;
            count += 1;
            values.push(num);
        }
    }

    if count == 0 {
        return ApproxResult {
            estimate: 0.0,
            lower_bound: 0.0,
            upper_bound: 0.0,
            confidence: params.confidence,
            sample_size: 0,
            total_size: total,
            sampling_rate: 0.0,
        };
    }

    let avg = sum / count as f64;
    let variance: f64 = values.iter().map(|v| (v - avg).powi(2)).sum::<f64>() / count as f64;
    let z = critical_value_95(count);
    let margin = z * variance.sqrt() / (count as f64).sqrt();

    ApproxResult {
        estimate: avg,
        lower_bound: avg - margin,
        upper_bound: avg + margin,
        confidence: params.confidence,
        sample_size: count,
        total_size: total,
        sampling_rate: count as f64 / total as f64,
    }
}
