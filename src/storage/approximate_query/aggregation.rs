//! 近似聚合函数
//!
//! 提供近似 COUNT、SUM、AVG 聚合计算。
//!
//! 实现成熟度: [Partial]

use super::sampling::{calculate_sample_size, uniform_sample, ApproxParams};
use serde::{Deserialize, Serialize};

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

/// 近似 COUNT
pub fn approx_count(data: &[serde_json::Value], params: &ApproxParams) -> ApproxResult {
    let total = data.len();
    let _sample_size = if params.max_sample_size > 0 {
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

    ApproxResult {
        estimate: total as f64,
        lower_bound: total as f64,
        upper_bound: total as f64,
        confidence: 1.0,
        sample_size: total,
        total_size: total,
        sampling_rate: 1.0,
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
        if let Some(val) = item.get(field) {
            if let Some(num) = val.as_f64() {
                sample_sum += num;
                count += 1;
            }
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
        if let Some(val) = item.get(field) {
            if let Some(num) = val.as_f64() {
                variance += (num - avg).powi(2);
            }
        }
    }
    variance /= count as f64;

    let z = 1.96;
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
        if let Some(val) = item.get(field) {
            if let Some(num) = val.as_f64() {
                sum += num;
                count += 1;
                values.push(num);
            }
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
    let z = 1.96;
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
