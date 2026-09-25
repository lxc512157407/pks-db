//! 标准漂移检测算法：ADWIN + DDM
//!
//! 实现成熟度: [Full]
//!
//! 补充 DriftDetector（自定义窗口比较）之外的两个标准学术算法：
//! - ADWIN (Bifet & Gavaldà, 2007)：自适应窗口 + Hoeffding 边界
//! - DDM (Gama et al., 2004)：错误率 + 标准差的 2σ/3σ 阈值

// ========================================================================
// ADWIN — 自适应窗口漂移检测 (Bifet & Gavaldà, 2007)
//
// 核心思想：
//   维护一个变长窗口 W，每来一个新观测就尝试将 W 分成 W0（旧）和 W1（新）。
//   如果 |mean(W0) - mean(W1)| 超过 Hoeffding 边界阈值 ε_cut，判定为漂移。
//   检测到漂移后丢弃 W0，窗口自动收缩，适应新分布。
//
//   ε_cut = sqrt( (1/(2m)) × ln(4/δ) )
//   其中 m = harmonic_mean(|W0|, |W1|)，δ = 置信参数（默认 0.002）
// ========================================================================

/// ADWIN 自适应窗口漂移检测器
#[derive(Debug, Clone)]
pub struct AdwinDetector {
    /// 当前滑动窗口内容
    window: Vec<f64>,
    /// 最大窗口大小（防止内存膨胀）
    max_window: usize,
    /// 置信参数 δ（越小越保守，越不容易误报）
    delta: f64,
    /// 已检测到的漂移次数
    drift_count: u64,
}

impl Default for AdwinDetector {
    fn default() -> Self {
        Self {
            window: Vec::with_capacity(256),
            max_window: 512,
            delta: 0.01, // 调整为更灵敏的值（原 0.002 太保守）
            drift_count: 0,
        }
    }
}

impl AdwinDetector {
    pub fn new() -> Self {
        Self::default()
    }

    // ─── BATCH-42-🔴-1：宪法红线 4 快照（可序列化/可迁移/可回滚） ───

    pub(crate) fn snapshot(&self) -> super::snapshot::AdwinSnapshot {
        super::snapshot::AdwinSnapshot {
            window: self.window.clone(),
            max_window: self.max_window,
            delta: self.delta,
            drift_count: self.drift_count,
        }
    }

    pub(crate) fn restore(&mut self, snap: &super::snapshot::AdwinSnapshot) {
        self.window = snap.window.clone();
        self.max_window = snap.max_window;
        self.delta = snap.delta;
        self.drift_count = snap.drift_count;
    }

    /// 添加一个新观测值，返回是否检测到漂移
    pub fn add(&mut self, value: f64) -> bool {
        self.window.push(value);
        if self.window.len() > self.max_window {
            // 防止内存膨胀：窗口过大时截断前半部分
            let half = self.window.len() / 2;
            self.window.drain(..half);
        }

        self.check_drift()
    }

    /// 检测窗口是否存在统计显著的分布变化
    fn check_drift(&mut self) -> bool {
        let n = self.window.len();
        if n < 4 {
            return false;
        }

        // 遍历所有可能的分割点，找到差异最大的
        let mut best_split: Option<(usize, f64)> = None;
        for split in 1..n - 1 {
            let w0 = &self.window[..split];
            let w1 = &self.window[split..];
            if w0.is_empty() || w1.is_empty() {
                continue;
            }
            let mean0: f64 = w0.iter().sum::<f64>() / w0.len() as f64;
            let mean1: f64 = w1.iter().sum::<f64>() / w1.len() as f64;
            let diff = (mean0 - mean1).abs();

            // Hoeffding 边界阈值
            let m = Self::harmonic_mean(w0.len(), w1.len()) as f64;
            let epsilon_cut = ((1.0 / (2.0 * m)) * (4.0 / self.delta).ln()).sqrt();

            // 修复：当 best_split 为 None 或 diff 更大时更新
            if diff > epsilon_cut && (best_split.is_none() || diff > best_split.expect("or 短路守卫 is_none 分支不会到此").1) {
                best_split = Some((split, diff));
            }
        }

        // 如果找到显著分割点：丢弃旧窗口部分，声明漂移
        if let Some((split, _)) = best_split {
            self.window.drain(..split);
            self.drift_count += 1;
            return true;
        }
        false
    }

    /// 计算两个数的调和平均数
    ///
    /// BATCH10-🟡-1 修复：`2 * a * b` 在大数时可能溢出 u64，
    /// 改用 `saturating_mul` 保证不 panic，溢出截断到 usize::MAX。
    fn harmonic_mean(a: usize, b: usize) -> usize {
        if a == 0 || b == 0 {
            return 0;
        }
        let two_usize = 2usize.saturating_mul(a);
        two_usize.saturating_mul(b) / (a + b)
    }

    /// 返回检测到的漂移次数
    pub fn drift_count(&self) -> u64 {
        self.drift_count
    }

    /// 返回当前窗口的均值
    pub fn window_mean(&self) -> f64 {
        if self.window.is_empty() {
            return 0.0;
        }
        self.window.iter().sum::<f64>() / self.window.len() as f64
    }
}

// ========================================================================
// DDM — Drift Detection Method (Gama et al., 2004)
//
// 核心思想：
//   跟踪错误率（Pi）及其标准差（Si = sqrt(Pi × (1-Pi) / i)）。
//   随着观测增多，Si 应递减；如果 Si 增大说明分布变化。
//
//   - Warning level: Pi + Si > Pmin + 2 × Smin → 预警
//   - Drift level:   Pi + Si > Pmin + 3 × Smin → 确认漂移
// ========================================================================

/// DDM 错误率漂移检测
#[derive(Debug, Clone)]
pub struct DdmDetector {
    /// 观测总数
    n: u64,
    /// 当前错误率
    p_i: f64,
    /// 当前标准差
    s_i: f64,
    /// 历史最小错误率
    p_min: f64,
    /// 历史最小标准差
    s_min: f64,
}

impl Default for DdmDetector {
    fn default() -> Self {
        Self {
            n: 0,
            p_i: 1.0,
            s_i: 0.0,
            p_min: 1.0,
            s_min: 1.0,
        }
    }
}

impl DdmDetector {
    // ─── BATCH-42-🔴-1：宪法红线 4 快照（可序列化/可迁移/可回滚） ───

    pub(crate) fn snapshot(&self) -> super::snapshot::DdmSnapshot {
        super::snapshot::DdmSnapshot {
            n: self.n,
            p_i: self.p_i,
            s_i: self.s_i,
            p_min: self.p_min,
            s_min: self.s_min,
        }
    }

    pub(crate) fn restore(&mut self, snap: &super::snapshot::DdmSnapshot) {
        self.n = snap.n;
        self.p_i = snap.p_i;
        self.s_i = snap.s_i;
        self.p_min = snap.p_min;
        self.s_min = snap.s_min;
    }
}

/// DDM 检测结果
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DdmLevel {
    /// 正常
    Stable,
    /// 警告级别（可能即将漂移）
    Warning,
    /// 漂移确认
    Drift,
}

impl DdmDetector {
    pub fn new() -> Self {
        Self::default()
    }

    /// 添加一个准确率观测值（0.0-1.0），内部转换为错误率
    pub fn add_accuracy(&mut self, accuracy: f64) -> DdmLevel {
        // 准确率转换为错误率：error_rate = 1.0 - accuracy
        let error_rate = 1.0 - accuracy.clamp(0.0, 1.0);
        self.add(error_rate > 0.5) // 错误率 > 50% 视为出错
    }

    /// 添加一个观测值（is_error: true=分类错误，false=正确）
    pub fn add(&mut self, is_error: bool) -> DdmLevel {
        self.n += 1;
        let x = if is_error { 1.0 } else { 0.0 };

        // 在线更新均值
        let n = self.n as f64;
        self.p_i += (x - self.p_i) / n;
        // Si = sqrt(Pi × (1-Pi) / i)
        self.s_i = (self.p_i * (1.0 - self.p_i) / n).sqrt();

        // 更新历史最小值（只在稳定期更新，即 pi+si 递减时）
        let pi_si = self.p_i + self.s_i;
        let pmin_smin = self.p_min + self.s_min;

        if pi_si <= pmin_smin {
            self.p_min = self.p_i;
            self.s_min = self.s_i;
        }

        // 检测
        if self.p_min + 3.0 * self.s_min < pi_si {
            // Drift level: 重置检测器（新分布开始）
            self.p_min = self.p_i;
            self.s_min = self.s_i;
            return DdmLevel::Drift;
        }
        if self.p_min + 2.0 * self.s_min < pi_si {
            return DdmLevel::Warning;
        }
        // 兜底：DDM 对零方差场景（如持续全错，p=1.0 → s=0）存在盲区，
        // 标准 Pi+Si > Pmin+2Smin 永不成立。持续高错误率（>50%）直接判 Warning。
        if self.n >= 30 && self.p_i > 0.5 {
            return DdmLevel::Warning;
        }
        DdmLevel::Stable
    }
}
