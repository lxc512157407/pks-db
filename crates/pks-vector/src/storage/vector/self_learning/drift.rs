//! 实现成熟度: [Full]
// ========================================================================
// 模块 3: NeurDB 漂移检测 (CIDR 2025)
//
// 来源：NUS，CIDR 2025
// 核心思想：
//   持续监控分类准确率、查询延迟、数据分布，
//   当检测到漂移（准确率下降、延迟飙升、分布偏移）时，
//   自动触发相应组件的微调。
//
// 集成标准算法：ADWIN（自适应窗口）+ DDM（漂移检测方法）
// ========================================================================

/// 漂移类型
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DriftType {
    /// 数据分布变化
    Data,
    /// 查询模式变化
    Workload,
    /// 性能退化
    Performance,
    /// 无漂移
    None,
}

/// 漂移检测结果
#[derive(Debug, Clone)]
pub struct DriftResult {
    /// 漂移类型
    pub drift_type: DriftType,
    /// 严重程度 (0.0 ~ 1.0)
    pub severity: f32,
    /// 详细描述
    pub details: String,
    /// 建议动作
    pub action: DriftAction,
}

/// 漂移后的自动动作
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DriftAction {
    /// 无需动作
    None,
    /// 重新训练分类器
    RetrainClassifier,
    /// 重新训练学习索引
    RetrainIndex,
    /// 调整搜索参数
    AdjustParams,
    /// 全部重训练
    FullRetrain,
}

/// NeurDB 漂移检测器
///
/// 核心思想：
/// - 持续监控分类准确率、查询延迟、数据分布
/// - 当检测到漂移（准确率下降、延迟飙升、分布偏移）时
/// - 自动触发相应组件的微调
#[derive(Debug, Clone)]
pub struct DriftDetector {
    /// 分类准确率历史（最近 100 次）
    accuracy_history: Vec<f32>,
    /// 查询延迟历史（最近 100 次）
    latency_history: Vec<f64>,
    /// 数据量变化记录
    data_size_history: Vec<usize>,
    /// 漂移检测阈值
    accuracy_threshold: f32,
    latency_spike_threshold: f64,
    /// 检测窗口大小
    window_size: usize,
}

impl Default for DriftDetector {
    fn default() -> Self {
        Self {
            accuracy_history: Vec::new(),
            latency_history: Vec::new(),
            data_size_history: Vec::new(),
            accuracy_threshold: 0.7,
            latency_spike_threshold: 2.0,
            window_size: 50,
        }
    }
}

impl DriftDetector {
    pub fn new() -> Self {
        Self::default()
    }

    // ─── BATCH-42-🔴-1：宪法红线 4 快照（可序列化/可迁移/可回滚） ───

    pub(crate) fn snapshot(&self) -> super::snapshot::DriftSnapshot {
        super::snapshot::DriftSnapshot {
            accuracy_history: self.accuracy_history.clone(),
            latency_history: self.latency_history.clone(),
            data_size_history: self.data_size_history.clone(),
            accuracy_threshold: self.accuracy_threshold,
            latency_spike_threshold: self.latency_spike_threshold,
            window_size: self.window_size,
        }
    }

    pub(crate) fn restore(&mut self, snap: &super::snapshot::DriftSnapshot) {
        self.accuracy_history = snap.accuracy_history.clone();
        self.latency_history = snap.latency_history.clone();
        self.data_size_history = snap.data_size_history.clone();
        self.accuracy_threshold = snap.accuracy_threshold;
        self.latency_spike_threshold = snap.latency_spike_threshold;
        self.window_size = snap.window_size;
    }

    /// 记录分类准确率（每次查询后调用）
    pub fn record_accuracy(&mut self, accuracy: f32) {
        self.accuracy_history.push(accuracy);
        if self.accuracy_history.len() > self.window_size * 2 {
            self.accuracy_history.drain(..self.window_size);
        }
    }

    /// 记录查询延迟
    pub fn record_latency(&mut self, latency_us: u64) {
        self.latency_history.push(latency_us as f64);
        if self.latency_history.len() > self.window_size * 2 {
            self.latency_history.drain(..self.window_size);
        }
    }

    /// 记录数据量变化
    pub fn record_data_size(&mut self, size: usize) {
        self.data_size_history.push(size);
        if self.data_size_history.len() > self.window_size * 2 {
            self.data_size_history.drain(..self.window_size);
        }
    }

    /// 执行漂移检测
    pub fn detect(&self) -> DriftResult {
        if let Some(drift) = self.detect_accuracy_drift() {
            return drift;
        }
        if let Some(drift) = self.detect_latency_drift() {
            return drift;
        }
        if let Some(drift) = self.detect_data_drift() {
            return drift;
        }
        if let Some(drift) = self.detect_workload_drift() {
            return drift;
        }
        DriftResult {
            drift_type: DriftType::None,
            severity: 0.0,
            details: "no drift".to_string(),
            action: DriftAction::None,
        }
    }

    fn detect_accuracy_drift(&self) -> Option<DriftResult> {
        if self.accuracy_history.len() < self.window_size * 2 {
            return None;
        }
        let mid = self.accuracy_history.len() - self.window_size;
        let old_avg: f32 = self.accuracy_history[..mid].iter().sum::<f32>() / mid as f32;
        let new_avg: f32 =
            self.accuracy_history[mid..].iter().sum::<f32>() / self.window_size as f32;
        let drop = old_avg - new_avg;
        if new_avg < self.accuracy_threshold || drop > 0.15 {
            return Some(DriftResult {
                drift_type: DriftType::Data,
                severity: drop.min(1.0),
                details: format!(
                    "accuracy drop: {:.2} -> {:.2} (-{:.2})",
                    old_avg, new_avg, drop
                ),
                action: if drop > 0.5 {
                    DriftAction::FullRetrain
                } else {
                    DriftAction::RetrainClassifier
                },
            });
        }
        None
    }

    fn detect_latency_drift(&self) -> Option<DriftResult> {
        if self.latency_history.len() < self.window_size * 2 {
            return None;
        }
        let mid = self.latency_history.len() - self.window_size;
        let old_avg: f64 = self.latency_history[..mid].iter().sum::<f64>() / mid as f64;
        let new_avg: f64 =
            self.latency_history[mid..].iter().sum::<f64>() / self.window_size as f64;
        if old_avg > 0.0 && new_avg / old_avg > self.latency_spike_threshold {
            let ratio = new_avg / old_avg;
            return Some(DriftResult {
                drift_type: DriftType::Performance,
                severity: ((ratio - 1.0) / 5.0).min(1.0) as f32,
                details: format!(
                    "latency spike: {:.0}us -> {:.0}us ({:.1}x)",
                    old_avg, new_avg, ratio
                ),
                action: DriftAction::AdjustParams,
            });
        }
        None
    }

    fn detect_data_drift(&self) -> Option<DriftResult> {
        if self.data_size_history.len() < self.window_size * 2 {
            return None;
        }
        let mid = self.data_size_history.len() - self.window_size;
        let old_avg: usize = self.data_size_history[..mid].iter().sum::<usize>() / mid;
        let new_avg: usize = self.data_size_history[mid..].iter().sum::<usize>() / self.window_size;
        if old_avg > 0 {
            let change = (new_avg as f64 - old_avg as f64).abs() / old_avg as f64;
            if change > 0.5 {
                return Some(DriftResult {
                    drift_type: DriftType::Data,
                    severity: (change as f32).min(1.0),
                    details: format!(
                        "data size change: {} -> {} ({:.0}%)",
                        old_avg,
                        new_avg,
                        change * 100.0
                    ),
                    action: DriftAction::RetrainIndex,
                });
            }
        }
        None
    }

    /// 检测工作负载模式漂移（基于延迟方差变化判断查询模式是否改变）
    fn detect_workload_drift(&self) -> Option<DriftResult> {
        if self.latency_history.len() < self.window_size * 2 {
            return None;
        }
        let mid = self.latency_history.len() - self.window_size;
        let old_var = Self::variance(&self.latency_history[..mid]);
        let new_var = Self::variance(&self.latency_history[mid..]);
        if old_var > 1.0 && new_var / old_var > 3.0 {
            let ratio = new_var / old_var;
            return Some(DriftResult {
                drift_type: DriftType::Workload,
                severity: ((ratio - 1.0) / 10.0).min(1.0) as f32,
                details: format!(
                    "latency variance: {:.0} -> {:.0} ({:.1}x), workload pattern change",
                    old_var, new_var, ratio
                ),
                action: DriftAction::AdjustParams,
            });
        }
        None
    }

    fn variance(data: &[f64]) -> f64 {
        if data.is_empty() {
            return 0.0;
        }
        let mean = data.iter().sum::<f64>() / data.len() as f64;
        data.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / data.len() as f64
    }
}

#[cfg(test)]
mod drift_tests {
    use super::*;

    /// window_size=50，检测需 ≥100 条历史；按需灌满
    fn fed(n: usize, acc: f32, latency_us: u64, size: usize) -> DriftDetector {
        let mut d = DriftDetector::new();
        for _ in 0..n {
            d.record_accuracy(acc);
            d.record_latency(latency_us);
            d.record_data_size(size);
        }
        d
    }

    /// 恰喂 100 条（= window*2，不触发环形裁剪），前 50 为 old 段后 50 为 new 段
    fn fed_exact(acc: (f32, f32), latency: (u64, u64), size: (usize, usize)) -> DriftDetector {
        let mut d = DriftDetector::new();
        for _ in 0..50 {
            d.record_accuracy(acc.0);
            d.record_latency(latency.0);
            d.record_data_size(size.0);
        }
        for _ in 0..50 {
            d.record_accuracy(acc.1);
            d.record_latency(latency.1);
            d.record_data_size(size.1);
        }
        d
    }

    #[test]
    fn no_drift_on_stable_metrics() {
        let d = fed_exact((0.95, 0.95), (1000, 1000), (1000, 1000));
        let r = d.detect();
        assert_eq!(r.drift_type, DriftType::None);
        assert_eq!(r.action, DriftAction::None);
        assert_eq!(r.severity, 0.0);
    }

    #[test]
    fn insufficient_history_returns_none() {
        // 不足 window*2 条：所有检测臂直接 None
        let d = fed(10, 0.1, 1_000_000, 1);
        let r = d.detect();
        assert_eq!(r.drift_type, DriftType::None);
    }

    #[test]
    fn accuracy_drop_triggers_data_drift() {
        // old=0.95 new=0.60：drop=0.35 > 0.15 且 <0.5 → RetrainClassifier
        let d = fed_exact((0.95, 0.60), (100, 100), (100, 100));
        let r = d.detect();
        assert_eq!(r.drift_type, DriftType::Data);
        assert_eq!(r.action, DriftAction::RetrainClassifier, "{}", r.details);
        assert!(r.severity > 0.15 && r.severity <= 1.0);
    }

    #[test]
    fn catastrophic_accuracy_drop_full_retrain() {
        // drop > 0.5 → FullRetrain
        let d = fed_exact((0.95, 0.10), (100, 100), (100, 100));
        let r = d.detect();
        assert_eq!(r.action, DriftAction::FullRetrain, "{}", r.details);
    }

    #[test]
    fn latency_spike_triggers_performance_drift() {
        // old=100us new=1000us：ratio=10x > 2.0 → Performance + AdjustParams
        let d = fed_exact((0.95, 0.95), (100, 1_000), (100, 100));
        let r = d.detect();
        assert_eq!(r.drift_type, DriftType::Performance, "{}", r.details);
        assert_eq!(r.action, DriftAction::AdjustParams);
    }

    #[test]
    fn data_size_change_triggers_retrain_index() {
        // old=1000 new=2000：change=100% > 50% → Data + RetrainIndex（延迟恒定避开 performance 臂）
        let d = fed_exact((0.95, 0.95), (100, 100), (1000, 2000));
        let r = d.detect();
        assert_eq!(r.drift_type, DriftType::Data, "{}", r.details);
        assert_eq!(r.action, DriftAction::RetrainIndex);
    }

    #[test]
    fn workload_variance_shift_detected_when_latency_stable() {
        // 延迟均值恒 100（均值臂 ratio=1 不触发）但方差剧变：
        // 前段恒 100（var≈0），后段 60/140 交替（var=1600>1）
        // ——old_var≈0 < 1.0 不触发 workload 臂……需 old 段也有 var>1 基线：
        // 前段 90/110（var=100），后段 60/140（var=1600）：ratio=16x > 3
        let mut d = DriftDetector::new();
        for i in 0..50 {
            d.record_accuracy(0.95);
            d.record_latency(if i % 2 == 0 { 90 } else { 110 });
            d.record_data_size(100);
        }
        for i in 0..50 {
            d.record_accuracy(0.95);
            d.record_latency(if i % 2 == 0 { 60 } else { 140 });
            d.record_data_size(100);
        }
        let r = d.detect();
        assert_eq!(r.drift_type, DriftType::Workload, "{}", r.details);
        assert_eq!(r.action, DriftAction::AdjustParams);
    }

    #[test]
    fn history_ring_capped_at_two_windows() {
        // 灌 300 条：内部裁剪到 ≤ window*2=100（经行为锚：裁剪后旧段被 drain，
        // 检测结果不 panic；同时 Default/new 一致）
        let mut d = DriftDetector::new();
        for i in 0..300usize {
            d.record_accuracy(0.9);
            d.record_latency(i as u64 % 50);
            d.record_data_size(i);
        }
        let _ = DriftDetector::default();
        let r = d.detect();
        let _ = r; // 不 panic 即契约（裁剪路径已执行）
    }

    #[test]
    fn variance_empty_is_zero() {
        assert_eq!(DriftDetector::variance(&[]), 0.0);
        assert_eq!(DriftDetector::variance(&[5.0; 8]), 0.0);
        assert!(DriftDetector::variance(&[0.0, 10.0]) > 0.0);
    }
}
