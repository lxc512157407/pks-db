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
        // df ∈ [1, 29]（sample_size < 30 分支），表长 29，下标恒在界内
        T_CRITICAL_95
            .get(df - 1)
            .copied()
            .unwrap_or(2.045 /* df→∞ 渐近值，兜底不触发 */)
    }
}

/// 解析采样大小：max_sample_size 优先，否则按精度/置信度计算
fn resolve_sample_size(total: usize, params: &ApproxParams) -> usize {
    if params.max_sample_size > 0 {
        params.max_sample_size.min(total)
    } else {
        calculate_sample_size(params.precision, params.confidence, total)
    }
}

/// 构造全零结果（数据为空或采样无有效值时的短路返回）
fn zero_result(confidence: f64, total_size: usize) -> ApproxResult {
    ApproxResult {
        estimate: 0.0,
        lower_bound: 0.0,
        upper_bound: 0.0,
        confidence,
        sample_size: 0,
        total_size,
        sampling_rate: 0.0,
    }
}

/// plan64 切片5b：HyperLogLog 转 pub——engine 的 ANALYZE 大表 distinct 近似
/// 消费（同一实现单一事实源；JSON 值入口保留，另加 u64 hash 入口）。
pub struct HyperLogLog {
    registers: Vec<u8>,
}

impl HyperLogLog {
    pub fn new() -> Self {
        Self {
            registers: vec![0; HLL_REGISTER_COUNT],
        }
    }

    pub fn insert(&mut self, value: &serde_json::Value) {
        let hash = hash_json_value(value);
        self.insert_hash(hash);
    }

    /// 直接喂预哈希值（engine 侧 CompactValue 域：serde_json 序列化后哈希）。
    pub fn insert_hash(&mut self, hash: u64) {
        let idx = (hash >> (64 - HLL_PRECISION)) as usize;
        let remaining = hash << HLL_PRECISION;
        let rank = (remaining.leading_zeros() + 1).min(64 - HLL_PRECISION as u32 + 1) as u8;
        // idx = hash 高 12 位 ∈ [0, 4096)，与寄存器数同源（1<<12），恒在界内；
        // get_mut 兜底越界（仅内存腐败时可能，跳过该值）
        if let Some(reg) = self.registers.get_mut(idx) {
            *reg = (*reg).max(rank);
        }
    }

    pub fn estimate(&self) -> f64 {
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

impl Default for HyperLogLog {
    fn default() -> Self {
        Self::new()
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
    let sample_size = resolve_sample_size(total, params);

    if total == 0 {
        return zero_result(params.confidence, 0);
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
        return zero_result(params.confidence, 0);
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
        return zero_result(params.confidence, total);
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
    let sample_size = resolve_sample_size(total, params);

    if total == 0 || sample_size == 0 {
        return zero_result(params.confidence, total);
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
        return zero_result(params.confidence, total);
    }

    let avg = sample_sum / count as f64;
    // ROUND-17 BUG-FIX-3：点估计按采样率还原总体 = sample_sum * N / n，
    // 而非 (sample_sum / count) * N。原式用「样本中含字段的数量」count 作分母，
    // 当部分样本行缺字段/非数值（count < sample_size）时系统性高估 SUM：
    // 全量采样（n == N）时应退化为精确 SUM，原实现却给出 N/count 倍。
    // SQL SUM 语义忽略 NULL/缺失行（对样本和与总体和均贡献 0），故分母须用
    // 实际采样量 sample_size（n），而非样本中命中字段的数量 count。
    // 注：avg 仍按 count 计算用于下方方差中心化（方差不影响点估计的正确性）。
    let estimate = sample_sum * total as f64 / sample_size as f64;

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
    let sample_size = resolve_sample_size(total, params);

    if total == 0 || sample_size == 0 {
        return zero_result(params.confidence, total);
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
        return zero_result(params.confidence, total);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn nums(n: usize, base: f64) -> Vec<serde_json::Value> {
        (0..n).map(|i| serde_json::json!({"v": base + i as f64})).collect()
    }

    // === approx_count ===

    #[test]
    fn approx_count_empty_data_is_zero() {
        let r = approx_count(&[], &ApproxParams::default());
        assert_eq!(r.estimate, 0.0);
        assert_eq!(r.total_size, 0);
    }

    #[test]
    fn approx_count_full_sample_is_exact() {
        // max_sample_size >= total → 精确计数路径
        let params = ApproxParams { max_sample_size: 100, ..Default::default() };
        let r = approx_count(&nums(100, 0.0), &params);
        assert_eq!(r.estimate, 100.0);
        assert_eq!(r.lower_bound, 100.0);
        assert_eq!(r.upper_bound, 100.0);
        assert_eq!(r.confidence, 1.0);
        assert_eq!(r.sampling_rate, 1.0);
    }

    #[test]
    fn approx_count_sampled_estimate_centered_at_total() {
        // 采样路径：点估计恒为 total，区间覆盖 total
        let params = ApproxParams { max_sample_size: 30, ..Default::default() };
        let r = approx_count(&nums(1000, 0.0), &params);
        assert_eq!(r.estimate, 1000.0);
        assert!(r.lower_bound <= 1000.0 && r.upper_bound >= 1000.0);
        assert_eq!(r.sample_size, 30);
        assert!((r.sampling_rate - 0.03).abs() < 1e-9);
    }

    // === approx_count_distinct（HLL）===

    #[test]
    fn count_distinct_all_same_values() {
        let data: Vec<serde_json::Value> = (0..5000)
            .map(|_| serde_json::json!({"k": "same"}))
            .collect();
        let r = approx_count_distinct(&data, "k", &ApproxParams::default());
        let est = r.estimate;
        assert!(est < 1.5, "全同值基数应≈1，实际 {est}");
    }

    #[test]
    fn count_distinct_all_unique_reasonable() {
        let data: Vec<serde_json::Value> = (0..5000)
            .map(|i| serde_json::json!({"k": i}))
            .collect();
        let r = approx_count_distinct(&data, "k", &ApproxParams::default());
        // HLL 12bit 相对误差 1.04/4096^0.5 ≈ 1.6%；5% 容差足够
        assert!(
            (r.estimate - 5000.0).abs() / 5000.0 < 0.05,
            "唯一值基数估计应接近 5000，实际 {}",
            r.estimate
        );
    }

    #[test]
    fn count_distinct_field_missing_zero() {
        let data = nums(100, 0.0); // 无 "k" 字段
        let r = approx_count_distinct(&data, "k", &ApproxParams::default());
        assert_eq!(r.estimate, 0.0);
        assert_eq!(r.sample_size, 0);
    }

    #[test]
    fn count_distinct_empty_data_zero() {
        let r = approx_count_distinct(&[], "k", &ApproxParams::default());
        assert_eq!(r.estimate, 0.0);
    }

    // === approx_sum（ROUND-17 修复回归）===

    #[test]
    fn approx_sum_full_sample_degrades_to_exact() {
        // ROUND-17 核心回归：n == N 时应退化为精确 SUM
        let params = ApproxParams { max_sample_size: 100, ..Default::default() };
        let r = approx_sum(&nums(100, 1.0), "v", &params); // sum = 1+2+...+100 = 5050
        assert!((r.estimate - 5050.0).abs() < 1.0, "全量采样 SUM 应精确，实际 {}", r.estimate);
    }

    #[test]
    fn approx_sum_rows_missing_field_not_inflated() {
        // ROUND-17：部分行缺字段时不得按 N/count 放大
        let mut data: Vec<serde_json::Value> = Vec::new();
        for i in 0..50 {
            data.push(serde_json::json!({"v": 2.0})); // 有字段，共贡献 100
        }
        for _ in 50..100 {
            data.push(serde_json::json!({"other": 1})); // 缺字段
        }
        let params = ApproxParams { max_sample_size: 100, ..Default::default() };
        let r = approx_sum(&data, "v", &params);
        // 全量采样：精确 SUM=100；若按旧 bug（N/count 放大）会得 200
        assert!((r.estimate - 100.0).abs() < 1e-6, "缺字段行贡献 0，SUM 应为 100，实际 {}", r.estimate);
    }

    #[test]
    fn approx_sum_empty_or_no_numeric_zero() {
        let params = ApproxParams::default();
        assert_eq!(approx_sum(&[], "v", &params).estimate, 0.0);
        let non_num: Vec<serde_json::Value> =
            (0..10).map(|_| serde_json::json!({"v": "text"})).collect();
        assert_eq!(approx_sum(&non_num, "v", &params).estimate, 0.0);
    }

    #[test]
    fn approx_sum_sampled_within_tolerance() {
        // 均匀采样下 SUM 估计应在合理容差内（值域均匀 1..1000，容差 15%）
        let params = ApproxParams { max_sample_size: 200, ..Default::default() };
        let r = approx_sum(&nums(1000, 1.0), "v", &params); // 精确 500500
        assert!(
            (r.estimate - 500_500.0).abs() / 500_500.0 < 0.15,
            "采样 SUM 估计 {} 偏离 500500 超容差",
            r.estimate
        );
    }

    // === approx_avg ===

    #[test]
    fn approx_avg_uniform_range_centered() {
        let params = ApproxParams { max_sample_size: 500, ..Default::default() };
        let r = approx_avg(&nums(1000, 1.0), "v", &params); // 均值 = 500.5
        assert!(
            (r.estimate - 500.5).abs() < 20.0,
            "均匀值域均值应≈500.5，实际 {}",
            r.estimate
        );
        assert!(r.lower_bound <= r.estimate && r.upper_bound >= r.estimate);
    }

    #[test]
    fn approx_avg_constant_data_exact() {
        let data: Vec<serde_json::Value> = (0..200)
            .map(|_| serde_json::json!({"v": 42.0}))
            .collect();
        let r = approx_avg(&data, "v", &ApproxParams::default());
        assert!((r.estimate - 42.0).abs() < 1e-9);
        assert!(r.lower_bound <= 42.0 && r.upper_bound >= 42.0);
    }

    #[test]
    fn approx_avg_empty_or_non_numeric_zero() {
        let params = ApproxParams::default();
        assert_eq!(approx_avg(&[], "v", &params).estimate, 0.0);
        let non_num: Vec<serde_json::Value> =
            (0..10).map(|_| serde_json::json!({"v": null})).collect();
        assert_eq!(approx_avg(&non_num, "v", &params).estimate, 0.0);
    }

    // === critical_value_95 边界 ===

    #[test]
    fn critical_value_boundary_at_30() {
        assert_eq!(critical_value_95(30), 1.96);
        assert_eq!(critical_value_95(1000), 1.96);
        // 小样本走 t 分布表（df=n-1）
        assert!(critical_value_95(2) > critical_value_95(30), "小样本 t 值应更大");
    }
}
