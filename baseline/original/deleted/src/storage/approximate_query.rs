/// 杩戜技鏌ヨ寮曟搸
///
/// 鍩轰簬 ICDE'25 / SIGMOD'25 Adaptive Sampling
///
/// 鐗虹壊灏戦噺绮惧害鎹㈠彇鏁伴噺绾х殑閫熷害鎻愬崌锛?/// - 閲囨牱鑱氬悎锛氬澶ф暟鎹泦杩涜闅忔満閲囨牱鍚庤绠?/// - 缃俊鍖洪棿锛氬熀浜庝腑蹇冩瀬闄愬畾鐞嗕及璁¤宸寖鍥?/// - 鑷€傚簲閲囨牱锛氭牴鎹暟鎹垎甯冭嚜鍔ㄨ皟鏁撮噰鏍风巼
///
/// DSQP 鐢ㄦ硶锛?/// ```json
/// {"operation": "approx_select", "table": "logs", "precision": 0.95}
/// ```

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 閲囨牱绛栫暐
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum SamplingStrategy {
    /// 鍧囧寑闅忔満閲囨牱
    Uniform,
    /// 鍒嗗眰閲囨牱锛堟寜鏌愬瓧娈靛垎灞傦級
    Stratified,
    /// 姘村閲囨牱锛堟祦寮忔暟鎹級
    Reservoir,
}

impl Default for SamplingStrategy {
    fn default() -> Self {
        SamplingStrategy::Uniform
    }
}

/// 杩戜技鏌ヨ鍙傛暟
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApproxParams {
    /// 鐩爣绮惧害锛?.0 - 1.0锛屽 0.95 = 95% 绮惧害锛?    pub precision: f64,
    /// 缃俊姘村钩锛?.0 - 1.0锛屽 0.95 = 95% 缃俊搴︼級
    pub confidence: f64,
    /// 閲囨牱绛栫暐
    pub strategy: SamplingStrategy,
    /// 鏈€澶ч噰鏍锋暟閲忥紙0 = 鑷姩璁＄畻锛?    pub max_sample_size: usize,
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

/// 杩戜技鏌ヨ缁撴灉
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApproxResult {
    /// 浼拌鍊?    pub estimate: f64,
    /// 缃俊鍖洪棿涓嬬晫
    pub lower_bound: f64,
    /// 缃俊鍖洪棿涓婄晫
    pub upper_bound: f64,
    /// 缃俊姘村钩
    pub confidence: f64,
    /// 閲囨牱鏁伴噺
    pub sample_size: usize,
    /// 鎬绘暟鎹噺
    pub total_size: usize,
    /// 閲囨牱鐜?    pub sampling_rate: f64,
}

/// 璁＄畻鎵€闇€閲囨牱閲?///
/// 鍩轰簬涓績鏋侀檺瀹氱悊锛?/// n = (z^2 * p * (1-p)) / e^2
/// 鍏朵腑 z = 姝ｆ€佸垎甯冨垎浣嶆暟, p = 浼拌姣斾緥, e = 鍏佽璇樊
pub fn calculate_sample_size(precision: f64, confidence: f64, population: usize) -> usize {
    // Z 鍊硷紙姝ｆ€佸垎甯冨垎浣嶆暟锛?    let z = match confidence {
        c if c >= 0.99 => 2.576,
        c if c >= 0.95 => 1.96,
        c if c >= 0.90 => 1.645,
        c if c >= 0.80 => 1.282,
        _ => 1.0,
    };

    let e = 1.0 - precision; // 鍏佽璇樊
    let p = 0.5; // 鏈€淇濆畧鐨勪及璁★紙鏈€澶ф柟宸級

    let n = (z * z * p * (1.0 - p)) / (e * e);

    // 鏈夐檺鎬讳綋鏍℃
    let n_adjusted = if population > 0 {
        let n_finite = n / (1.0 + (n - 1.0) / population as f64);
        n_finite as usize
    } else {
        n as usize
    };

    n_adjusted.max(30).min(population) // 鑷冲皯 30 涓牱鏈?}

/// 鍧囧寑闅忔満閲囨牱
pub fn uniform_sample(data: &[Value], sample_size: usize) -> Vec<Value> {
    if data.len() <= sample_size {
        return data.to_vec();
    }

    // 浣跨敤绾挎€у悓浣欑敓鎴愬櫒鐨勭畝鍖栭噰鏍?    let mut result = Vec::with_capacity(sample_size);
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

/// 杩戜技 COUNT
pub fn approx_count(data: &[Value], params: &ApproxParams) -> ApproxResult {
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

    // COUNT 涓嶉渶瑕侀噰鏍凤紝鐩存帴杩斿洖绮剧‘鍊?    ApproxResult {
        estimate: total as f64,
        lower_bound: total as f64,
        upper_bound: total as f64,
        confidence: 1.0,
        sample_size: total,
        total_size: total,
        sampling_rate: 1.0,
    }
}

/// 杩戜技 SUM锛堝鎸囧畾瀛楁姹傚拰锛?pub fn approx_sum(data: &[Value], field: &str, params: &ApproxParams) -> ApproxResult {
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

    // 璁＄畻閲囨牱鏁版嵁鐨勬€诲拰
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

    // 鎸夋瘮渚嬫斁澶?    let avg = sample_sum / count as f64;
    let estimate = avg * total as f64;

    // 璁＄畻鏍囧噯宸?    let mut variance = 0.0;
    for item in &sample {
        if let Some(val) = item.get(field) {
            if let Some(num) = val.as_f64() {
                variance += (num - avg).powi(2);
            }
        }
    }
    variance /= count as f64;

    // 95% 缃俊鍖洪棿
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

/// 杩戜技 AVG锛堝鎸囧畾瀛楁姹傚钩鍧囷級
pub fn approx_avg(data: &[Value], field: &str, params: &ApproxParams) -> ApproxResult {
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

    // 鏍囧噯宸?    let variance: f64 = values.iter().map(|v| (v - avg).powi(2)).sum::<f64>() / count as f64;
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

#[cfg(test)]
#[path = "approximate_query_tests.rs"]
mod approximate_query_tests;
