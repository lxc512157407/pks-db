//! 实现成熟度: [Partial]
// ========================================================================
// 模块 3: NeurDB 漂移检测 (CIDR 2025)
//
// 来源：NUS，CIDR 2025
// 核心思想：
//   持续监控分类准确率、查询延迟、数据分布，
//   当检测到漂移（准确率下降、延迟飙升、分布偏移）时，
//   自动触发相应组件的微调。
// ========================================================================

/// 漂移类型
#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DriftType {
    /// 数据分布变化
    DataDrift,
    /// 查询模式变化
    WorkloadDrift,
    /// 性能退化
    PerformanceDrift,
    /// 无漂移
    NoDrift,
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
    accuracy_threshold: f32, // 低于此值触发
    latency_spike_threshold: f64, // 延迟突然增大多少倍触发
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
    ///
    /// 比较最近窗口和之前窗口的指标差异
    pub fn detect(&self) -> DriftResult {
        // 1. 检测准确率漂移
        if let Some(drift) = self.detect_accuracy_drift() {
            return drift;
        }

        // 2. 检测延迟漂移
        if let Some(drift) = self.detect_latency_drift() {
            return drift;
        }

        // 3. 检测数据量漂移
        if let Some(drift) = self.detect_data_drift() {
            return drift;
        }

        // 4. 检测工作负载模式漂移（查询模式变化）
        if let Some(drift) = self.detect_workload_drift() {
            return drift;
        }

        DriftResult {
            drift_type: DriftType::NoDrift,
            severity: 0.0,
            details: "系统运行正常".to_string(),
            action: DriftAction::None,
        }
    }

    /// 检测准确率漂移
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
                drift_type: DriftType::DataDrift,
                severity: drop.min(1.0),
                details: format!(
                    "分类准确率从 {:.2} 降至 {:.2}（下降 {:.2}）",
                    old_avg, new_avg, drop
                ),
                action: if drop > 0.3 {
                    DriftAction::FullRetrain
                } else {
                    DriftAction::RetrainClassifier
                },
            });
        }
        None
    }

    /// 检测延迟漂移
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
                drift_type: DriftType::PerformanceDrift,
                severity: ((ratio - 1.0) / 5.0).min(1.0) as f32,
                details: format!(
                    "查询延迟从 {:.0}us 升至 {:.0}us（{:.1}x）",
                    old_avg, new_avg, ratio
                ),
                action: DriftAction::AdjustParams,
            });
        }
        None
    }

    /// 检测数据量漂移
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
                // 数据量变化超过 50%
                return Some(DriftResult {
                    drift_type: DriftType::DataDrift,
                    severity: (change as f32).min(1.0),
                    details: format!(
                        "数据量从 {} 变化至 {}（{:.0}% 变化）",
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
    ///
    /// 当延迟方差显著增大时，说明查询模式变得更多样化（工作负载漂移）
    fn detect_workload_drift(&self) -> Option<DriftResult> {
        if self.latency_history.len() < self.window_size * 2 {
            return None;
        }

        let mid = self.latency_history.len() - self.window_size;
        let old_var = Self::variance(&self.latency_history[..mid]);
        let new_var = Self::variance(&self.latency_history[mid..]);

        // 新窗口方差比旧窗口大 3 倍以上 → 工作负载模式变化
        if old_var > 1.0 && new_var / old_var > 3.0 {
            let ratio = new_var / old_var;
            return Some(DriftResult {
                drift_type: DriftType::WorkloadDrift,
                severity: ((ratio - 1.0) / 10.0).min(1.0) as f32,
                details: format!(
                    "查询延迟方差从 {:.0} 升至 {:.0}（{:.1}x），工作负载模式变化",
                    old_var, new_var, ratio
                ),
                action: DriftAction::AdjustParams,
            });
        }
        None
    }

    /// 计算数据的方差
    fn variance(data: &[f64]) -> f64 {
        if data.is_empty() {
            return 0.0;
        }
        let mean = data.iter().sum::<f64>() / data.len() as f64;
        data.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / data.len() as f64
    }
}
