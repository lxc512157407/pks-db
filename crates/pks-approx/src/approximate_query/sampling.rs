//! 采样策略与参数定义
//!
//! 包含采样策略枚举、近似查询参数和基础采样函数。
//!
//! 实现成熟度: [Partial]

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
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
        if let Some(item) = data.get(idx) {
            result.push(item.clone());
        }
    }
    result
}

// =====================================================================
// 水塘采样（Reservoir Sampling）— Algorithm R (Vitter 1985)
// 单次遍历 O(n) 从未知大小数据流中等概率抽取 k 个样本，
// 每个元素入样概率均为 k/n。适用于流式 / 大数据集。
// =====================================================================

/// 水塘采样，使用时间戳种子（不可复现）
pub fn reservoir_sample(data: &[serde_json::Value], sample_size: usize) -> Vec<serde_json::Value> {
    reservoir_sample_with_seed(data, sample_size, fresh_sample_seed())
}

/// 水塘采样，指定种子（可复现，供测试使用）
#[doc(hidden)]
pub fn reservoir_sample_with_seed(
    data: &[serde_json::Value],
    sample_size: usize,
    mut seed: u64,
) -> Vec<serde_json::Value> {
    let total = data.len();
    // k=0 或空数据 → 返回空（与 uniform 的"不采样"语义不同，
    // reservoir 的 k=0 表示明确要求零个样本）
    if sample_size == 0 || total == 0 {
        return Vec::new();
    }
    // 数据量 <= 水塘大小 → 全部入样
    if total <= sample_size {
        return data.to_vec();
    }

    // Algorithm R：前 k 个直接填入水塘，第 i>k 个以 k/i 概率随机替换
    // total > sample_size 已在上方保证，切片恒在界内；get 兜底防内存腐败
    let mut reservoir: Vec<serde_json::Value> = data
        .get(..sample_size)
        .map(|s| s.to_vec())
        .unwrap_or_default();
    #[allow(clippy::needless_range_loop)]
    // Knuth 水库采样算法R的标准实现：i 从 sample_size 递增生成 j ∈ [0, i] 映射区间，用于从 data[i] 替换 reservoir[j]
    for i in sample_size..total {
        seed = splitmix64(seed);
        // j ∈ [0, i]（含 i），i 从 sample_size 开始，对应 0-based 元素索引
        let j = (seed % (i as u64 + 1)) as usize;
        if j < sample_size {
            if let (Some(slot), Some(item)) = (reservoir.get_mut(j), data.get(i)) {
                *slot = item.clone();
            }
        }
    }
    reservoir
}

// =====================================================================
// 分层采样（Stratified Sampling）
// 按 field 字段值将数据分层，各层按比例均匀采样（最大余数法分配配额）。
// 适用于数据有明显分组特征、需保证各组均有代表的场景。
// =====================================================================

/// 分层采样，使用时间戳种子（不可复现）
pub fn stratified_sample(
    data: &[serde_json::Value],
    sample_size: usize,
    field: &str,
) -> Vec<serde_json::Value> {
    stratified_sample_with_seed(data, sample_size, field, fresh_sample_seed())
}

/// 最大余数法分配各层配额
/// 先按精确比例 floor 取整，再将剩余配额按小数部分从大到小补足。
fn allocate_strata_quotas(
    strata: &BTreeMap<String, Vec<usize>>,
    sample_size: usize,
    total: usize,
) -> Vec<(String, usize)> {
    let mut quotas: Vec<(String, usize)> = Vec::with_capacity(strata.len());
    let mut remainders: Vec<(usize, f64)> = Vec::with_capacity(strata.len());
    let mut allocated = 0usize;

    for (i, (key, indices)) in strata.iter().enumerate() {
        let exact = sample_size as f64 * indices.len() as f64 / total as f64;
        let floor = exact.floor() as usize;
        // 配额不得超过该层实际大小
        let clamped = floor.min(indices.len());
        quotas.push((key.clone(), clamped));
        allocated += clamped;
        remainders.push((i, exact - clamped as f64));
    }

    // 剩余配额按小数部分从大到小逐一补足
    let mut leftover = sample_size.saturating_sub(allocated);
    remainders.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    for &(i, _) in &remainders {
        if leftover == 0 {
            break;
        }
        // i 来自 strata.iter().enumerate()，与 quotas 等长同步压入，恒在界内
        let Some(quota) = quotas.get_mut(i) else {
            continue;
        };
        let stratum_size = strata.get(&quota.0).map(Vec::len).unwrap_or(0);
        if quota.1 < stratum_size {
            quota.1 += 1;
            leftover -= 1;
        }
    }
    quotas
}

/// 分层采样，指定种子（可复现，供测试使用）
#[doc(hidden)]
pub fn stratified_sample_with_seed(
    data: &[serde_json::Value],
    sample_size: usize,
    field: &str,
    mut seed: u64,
) -> Vec<serde_json::Value> {
    let total = data.len();
    if sample_size == 0 || total == 0 {
        return Vec::new();
    }
    if total <= sample_size {
        return data.to_vec();
    }

    // 按字段值分层（BTreeMap 保证遍历顺序确定，同种子可复现）
    let mut strata: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (idx, item) in data.iter().enumerate() {
        let key = item
            .get(field)
            .map(|v| v.to_string())
            .unwrap_or_else(|| "__missing__".into());
        strata.entry(key).or_default().push(idx);
    }
    // 单层时分层无意义，回退均匀采样
    if strata.len() <= 1 {
        return uniform_sample_with_seed(data, sample_size, seed);
    }

    // 最大余数法分配各层配额
    let quotas = allocate_strata_quotas(&strata, sample_size, total);

    // 各层内部 systematic 采样
    let mut result = Vec::with_capacity(sample_size);
    for (key, quota) in &quotas {
        let Some(indices) = strata.get(key) else {
            continue;
        };
        if *quota == 0 || indices.is_empty() {
            continue;
        }
        let q = (*quota).min(indices.len());
        let step = (indices.len() / q).max(1);
        for j in 0..q {
            seed = splitmix64(seed);
            let offset = (seed as usize) % step;
            let local_idx = (j * step + offset).min(indices.len() - 1);
            // local_idx < indices.len() 由上方 min 保证；双层 get 兜底
            if let Some(&data_idx) = indices.get(local_idx)
                && let Some(item) = data.get(data_idx)
            {
                result.push(item.clone());
            }
        }
    }
    result
}

// =====================================================================
// 策略调度器 — 根据 SamplingStrategy 枚举自动路由到对应采样算法
// =====================================================================

/// 按指定策略执行采样
///
/// - `Uniform` → 均匀采样
/// - `Reservoir` → 水塘采样
/// - `Stratified` → 分层采样（需提供 `stratify_field`，否则回退均匀）
pub fn sample_with_strategy(
    data: &[serde_json::Value],
    sample_size: usize,
    strategy: &SamplingStrategy,
    stratify_field: Option<&str>,
) -> Vec<serde_json::Value> {
    match strategy {
        SamplingStrategy::Uniform => uniform_sample(data, sample_size),
        SamplingStrategy::Reservoir => reservoir_sample(data, sample_size),
        SamplingStrategy::Stratified => match stratify_field {
            Some(field) => stratified_sample(data, sample_size, field),
            // 无分层字段时回退均匀采样（安全降级）
            None => uniform_sample(data, sample_size),
        },
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn data(n: usize) -> Vec<serde_json::Value> {
        (0..n).map(|i| serde_json::json!({"v": i})).collect()
    }

    // === calculate_sample_size ===

    #[test]
    fn sample_size_higher_confidence_needs_more_samples() {
        let low = calculate_sample_size(0.95, 0.80, 10_000);
        let high = calculate_sample_size(0.95, 0.99, 10_000);
        assert!(high > low, "99% 置信度应比 80% 需要更多样本：{high} vs {low}");
    }

    #[test]
    fn sample_size_capped_by_population() {
        let n = calculate_sample_size(0.99, 0.99, 50);
        assert!(n <= 50, "样本量不得超过总体：{n}");
    }

    #[test]
    fn sample_size_zero_population() {
        // population=0：min(population) 在 max(30) 之后 → 空**总体**采样量为 0（语义正确）
        let n = calculate_sample_size(0.95, 0.95, 0);
        assert_eq!(n, 0, "空总体无需采样");
    }

    #[test]
    fn sample_size_precision_zero_no_panic() {
        // B4 FIX：precision=0 clamp 防除零
        let n = calculate_sample_size(0.0, 0.95, 1000);
        assert!(n >= 30);
    }

    #[test]
    fn sample_size_min_floor_30() {
        let n = calculate_sample_size(0.999, 0.80, 10_000);
        assert!(n >= 30, "下限 30：{n}");
    }

    // === uniform_sample ===

    #[test]
    fn uniform_sample_zero_size_returns_all() {
        // BugHunt-R2：sample_size=0 曾除零 panic，现返回全量
        let d = data(100);
        let out = uniform_sample(&d, 0);
        assert_eq!(out.len(), 100);
    }

    #[test]
    fn uniform_sample_size_ge_data_returns_all() {
        let d = data(10);
        assert_eq!(uniform_sample(&d, 10).len(), 10);
        assert_eq!(uniform_sample(&d, 20).len(), 10);
    }

    #[test]
    fn uniform_sample_with_seed_deterministic() {
        let d = data(1000);
        let a = uniform_sample_with_seed(&d, 50, 42);
        let b = uniform_sample_with_seed(&d, 50, 42);
        assert_eq!(a, b, "同种子采样应可复现");
        assert_eq!(a.len(), 50);
    }

    #[test]
    fn uniform_sample_with_seed_zero_size_guard() {
        let d = data(10);
        assert_eq!(uniform_sample_with_seed(&d, 0, 1).len(), 10);
    }

    // === reservoir_sample ===

    #[test]
    fn reservoir_sample_zero_size_returns_empty() {
        // 与 uniform 语义不同：k=0 = 明确要求零样本
        assert!(reservoir_sample(&data(100), 0).is_empty());
    }

    #[test]
    fn reservoir_sample_empty_data_returns_empty() {
        assert!(reservoir_sample(&[], 10).is_empty());
    }

    #[test]
    fn reservoir_sample_small_data_returns_all() {
        let d = data(8);
        assert_eq!(reservoir_sample(&d, 10).len(), 8);
    }

    #[test]
    fn reservoir_sample_with_seed_deterministic_and_sized() {
        let d = data(1000);
        let a = reservoir_sample_with_seed(&d, 30, 7);
        let b = reservoir_sample_with_seed(&d, 30, 7);
        assert_eq!(a, b);
        assert_eq!(a.len(), 30);
    }

    #[test]
    fn reservoir_sample_all_items_from_source() {
        // 采样元素必须来自源数据（值域校验）
        let d: Vec<serde_json::Value> = (0..500).map(|i| serde_json::json!({"id": i})).collect();
        let out = reservoir_sample_with_seed(&d, 25, 99);
        let ids: Vec<i64> = out.iter().map(|v| v["id"].as_i64().unwrap()).collect();
        assert!(ids.iter().all(|&i| (0..500).contains(&i)));
        assert_eq!(ids.len(), 25);
    }

    // === stratified_sample ===

    fn stratified_data() -> Vec<serde_json::Value> {
        // 3 层：A×30, B×20, C×10
        let mut d = Vec::new();
        for i in 0..30 {
            d.push(serde_json::json!({"g": "A", "i": i}));
        }
        for i in 0..20 {
            d.push(serde_json::json!({"g": "B", "i": i}));
        }
        for i in 0..10 {
            d.push(serde_json::json!({"g": "C", "i": i}));
        }
        d
    }

    #[test]
    fn stratified_sample_covers_all_strata() {
        let d = stratified_data();
        let out = stratified_sample_with_seed(&d, 12, "g", 1);
        assert_eq!(out.len(), 12);
        let groups: std::collections::BTreeSet<String> =
            out.iter().map(|v| v["g"].as_str().unwrap().to_string()).collect();
        assert_eq!(groups.len(), 3, "各层都应有代表：{groups:?}");
    }

    #[test]
    fn stratified_sample_zero_size_or_empty() {
        let d = stratified_data();
        assert!(stratified_sample_with_seed(&d, 0, "g", 1).is_empty());
        assert!(stratified_sample_with_seed(&[], 10, "g", 1).is_empty());
    }

    #[test]
    fn stratified_sample_small_data_returns_all() {
        let d = stratified_data();
        assert_eq!(stratified_sample_with_seed(&d, 100, "g", 1).len(), 60);
    }

    #[test]
    fn stratified_sample_single_stratum_falls_back_uniform() {
        // 单层时分层无意义，回退均匀采样（不应 panic）
        let d: Vec<serde_json::Value> =
            (0..100).map(|i| serde_json::json!({"g": "only", "i": i})).collect();
        let out = stratified_sample_with_seed(&d, 10, "g", 1);
        assert_eq!(out.len(), 10);
    }

    // === sample_with_strategy 调度 ===

    #[test]
    fn strategy_dispatch_uniform_and_reservoir() {
        let d = data(100);
        assert_eq!(sample_with_strategy(&d, 10, &SamplingStrategy::Uniform, None).len(), 10);
        assert_eq!(sample_with_strategy(&d, 10, &SamplingStrategy::Reservoir, None).len(), 10);
    }

    #[test]
    fn strategy_dispatch_stratified_and_fallback() {
        let d = stratified_data();
        // Stratified + 字段 → 正常分层
        assert_eq!(sample_with_strategy(&d, 9, &SamplingStrategy::Stratified, Some("g")).len(), 9);
        // Stratified 无字段 → 安全降级为均匀
        assert_eq!(sample_with_strategy(&d, 10, &SamplingStrategy::Stratified, None).len(), 10);
    }
}
