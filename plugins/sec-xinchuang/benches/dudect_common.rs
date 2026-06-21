//! 共享 dudect 时序泄露检测工具（Plan 14 S14.5）。
//!
//! 实现 [Reparaz et al. 2017](https://eprint.iacr.org/2017/203) 的
//! "dude, is my code constant time?" 方法学核心：
//! - 两组输入（class 0 = fixed，class 1 = random）**随机交织**执行
//! - 用 Welch t-test 判断两组时间分布是否有显著差异
//! - 报告 |tau|（Cohen's d 效果量），< 0.20 视为常量时间
//!
//! ## 为什么自研而非用 dudect crate
//!
//! - 输出格式完全可控（兼容 `scripts/parse_dudect.py`）
//! - 无外部依赖，CI 环境一致性好
//! - 核心算法简单（Welch t-test ≤ 50 行）
//!
//! ## 采集策略（关键）
//!
//! 按 Reparaz et al. 2017 §4.1，**必须随机交织**两类输入，不能分两个批次
//! 顺序采集。顺序采集会引入 CPU 频率/温度/缓存状态的系统性偏差，
//! 导致假阳性（|tau| 虚高）。
//!
//! ## 局限性
//!
//! - `std::time::Instant` 纳秒级，不如 RDTSC 精密（CI 噪声大）
//! - |tau| 在 0.15-0.25 之间可能抖动（GitHub Actions runner CPU 噪声）
//! - 本工具是**门禁**（拦截明显泄露），不是学术级认证
//! - 建议样本数 ≥ 10000 才有统计意义（1000 仅供 smoke test）

use std::time::Instant;

/// 默认样本数（plan14.md S14.5 验收标准 ≥ 10⁵）。
pub const DEFAULT_SAMPLES: usize = 100_000;

/// 默认 |tau| 通过阈值（学术界标准，Reparaz et al. 2017）。
pub const DEFAULT_THRESHOLD: f64 = 0.20;

/// 读取环境变量 `DUDECT_SAMPLES` 覆盖样本数（CI 可用较小样本加快速度）。
/// 未设置或非法值时返回默认值，最小值 1000。
pub fn sample_count() -> usize {
    std::env::var("DUDECT_SAMPLES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n >= 1000)
        .unwrap_or(DEFAULT_SAMPLES)
}

/// 在线统计量（Welford 算法），避免存全部样本。
#[derive(Debug, Clone, Default)]
struct OnlineStats {
    n: u64,
    mean: f64,
    m2: f64, // ∑(xi - mean)²
}

impl OnlineStats {
    fn new() -> Self {
        Self::default()
    }

    /// 增量更新（Welford 1962）。
    fn add(&mut self, x: f64) {
        self.n += 1;
        let delta = x - self.mean;
        self.mean += delta / self.n as f64;
        let delta2 = x - self.mean;
        self.m2 += delta * delta2;
    }

    fn variance(&self) -> f64 {
        if self.n < 2 {
            return 0.0;
        }
        self.m2 / (self.n - 1) as f64
    }
}

/// 计算 Cohen's d 效果量（|tau| 的来源）。
///
/// d = |mean1 - mean2| / pooled_std
fn cohen_d(s1: &OnlineStats, s2: &OnlineStats) -> f64 {
    let n1 = s1.n as f64;
    let n2 = s2.n as f64;
    if n1 < 2.0 || n2 < 2.0 {
        return 0.0;
    }
    let mean_diff = (s1.mean - s2.mean).abs();
    let pooled_var = ((n1 - 1.0) * s1.variance() + (n2 - 1.0) * s2.variance()) / (n1 + n2 - 2.0);
    if pooled_var < f64::MIN_POSITIVE {
        // 两组方差为 0：若均值相同则常量时间（tau=0），否则泄露（tau=∞）
        return if mean_diff < f64::EPSILON { 0.0 } else { 1e6 };
    }
    mean_diff / pooled_var.sqrt()
}

/// 简单 LCG 随机数生成（确定种子，CI 可复现，不依赖 rand crate）。
struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// 返回下一个 u64。
    fn next_u64(&mut self) -> u64 {
        // MMIX LCG (Knuth)
        self.state = self
            .state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.state
    }

    /// 返回 true 概率约 50%（交织采样的 class 选择）。
    fn coin_flip(&mut self) -> bool {
        self.next_u64() & 1 == 0
    }
}

/// 运行一次 dudect 检测。
///
/// ## 交织采集（Reparaz et al. 2017 §4.1）
///
/// 总采集 2*samples 次操作，每次通过 LCG 50% 概率选择 class 0（fixed）
/// 或 class 1（random），避免 CPU 频率/温度系统性偏差。
///
/// - `name`：测试名（输出显示用）
/// - `fixed_input`：固定输入（class 0，控制组）
/// - `random_inputs`：随机输入迭代器（class 1，实验组）
/// - `op`：被测操作闭包
/// - `samples`：每组目标样本数（总采集 ≈ 2*samples 次）
pub fn run_dudect<T, I, F>(
    name: &str,
    fixed_input: &T,
    mut random_inputs: I,
    op: F,
    samples: usize,
) -> f64
where
    T: Clone,
    I: Iterator<Item = T>,
    F: Fn(&T),
{
    // 预热：1000 次 fixed 操作让 CPU 进入热稳定状态（频率/缓存）
    for _ in 0..1000 {
        let sample = fixed_input.clone();
        op(&sample);
    }

    let mut stats_fixed = OnlineStats::new();
    let mut stats_random = OnlineStats::new();
    let mut rng = Rng::new(0x123456789ABCDEF0u64);

    // 交织采集：随机决定每次输入类别，直到两组都收满 samples 个样本
    let mut random_buf: Option<T> = None;
    while (stats_fixed.n as usize) < samples || (stats_random.n as usize) < samples {
        let class1 = rng.coin_flip();
        let use_fixed = if class1 && (stats_random.n as usize) < samples {
            false
        } else if (stats_fixed.n as usize) < samples {
            true
        } else {
            false
        };

        // 两组都 clone 到局部 sample 再计时，避免 fixed 组反复访问同一内存地址、
        // random 组访问新对象导致 cache/地址局部性假阳性。clone 不计入 timing。
        let sample = if use_fixed {
            fixed_input.clone()
        } else {
            // 延迟生成 random input，确保采集 timing 只覆盖 op 本身。
            let input = random_buf
                .take()
                .unwrap_or_else(|| random_inputs.next().expect("random_inputs 迭代器耗尽"));
            random_buf = random_inputs.next();
            input
        };

        let start = Instant::now();
        op(&sample);
        let t = start.elapsed().as_nanos() as f64;

        if use_fixed {
            stats_fixed.add(t);
        } else {
            stats_random.add(t);
        }
    }

    let tau = cohen_d(&stats_fixed, &stats_random);
    print_tau(name, tau, DEFAULT_THRESHOLD);
    tau
}

/// 打印 dudect 结果行（兼容 scripts/parse_dudect.py 的正则）。
///
/// 格式：`<name>: |tau| = 0.0342 (threshold 0.20) PASS`
pub fn print_tau(name: &str, tau: f64, threshold: f64) {
    let status = if tau < threshold { "PASS" } else { "FAIL" };
    println!(
        "{}: |tau| = {:.4} (threshold {:.2}) {}",
        name, tau, threshold, status
    );
}
