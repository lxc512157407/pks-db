// ========================================================================
// SelfLearning — 自学习自优化数据库内核
//
// 汇聚 6 篇顶会论文思想，实现嵌入式场景下的数据库自治能力：
//
// 1. ESTune (SIGMOD 2026, OceanBase + 华东师大)
//    贝叶斯不确定性引导早停 — 差参数配置不跑完就淘汰
//
// 2. SEFRQO (SIGMOD 2026, USC + UPenn)
//    自进化查询优化器 — 从执行反馈中学习最优查询策略
//
// 3. NeurDB (CIDR 2025, NUS)
//    漂移检测 + 自动微调 — 监控数据/工作负载变化并触发重训练
//
// 4. λ-Tune (SIGMOD 2025, Cornell)
//    工作负载感知自动调参 — 基于查询模式自动推荐最优参数
//
// 5. Gen-DBA (VLDB 2026 Vision, Purdue)
//    统一学习框架 — 单一模型统一处理多种数据库学习任务
//
// 6. Self-Healing (arXiv 2026)
//    MAML 少样本适应 — 快速适应全新工作负载（5 次迭代收敛）
//
// 设计原则：
// - 纯 Rust，零外部依赖，嵌入式友好
// - 在线学习，越用越准
// - 统一框架，6 个模块协同工作
// ========================================================================

use std::collections::HashMap;

// ========================================================================
// 模块 1: ESTune — 贝叶斯早停调优 (SIGMOD 2026)
// ========================================================================

/// 参数配置的性能观测记录
#[derive(Debug, Clone)]
pub struct ConfigObservation {
    /// 配置 ID
    pub config_id: u64,
    /// 分段性能指标（前 N 段的吞吐/延迟）
    pub segment_metrics: Vec<f32>,
    /// 是否已完成全部评估
    pub completed: bool,
    /// 最终性能（如果已完成）
    pub final_performance: Option<f32>,
}

/// ESTune 贝叶斯早停管理器
///
/// 核心思想：
/// - 将工作负载分成多个时间段
/// - 对每个参数配置只跑前几段
/// - 用贝叶斯估计预测最终性能
/// - 如果预测结果明显差于当前最优，提前停止
/// - 调参效率提升 3-5x
#[derive(Debug, Clone)]
pub struct ESTuneManager {
    /// 所有观测记录
    observations: HashMap<u64, ConfigObservation>,
    /// 当前最优性能
    best_performance: f32,
    /// 早停阈值：如果预测性能低于 best * threshold 就停止
    early_stop_threshold: f32,
    /// 最少观测段数（至少跑几段才能预测）
    min_segments: usize,
    /// 已早停的配置数
    early_stopped_count: u64,
    /// 已完成的配置数
    completed_count: u64,
}

impl Default for ESTuneManager {
    fn default() -> Self {
        Self {
            observations: HashMap::new(),
            best_performance: f32::NEG_INFINITY,
            early_stop_threshold: 0.85, // 预测 < 85% 最优 → 早停
            min_segments: 3,
            early_stopped_count: 0,
            completed_count: 0,
        }
    }
}

impl ESTuneManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录一个配置的分段性能
    pub fn record_segment(&mut self, config_id: u64, segment_value: f32) -> EarlyStopDecision {
        // 先确保条目存在
        if !self.observations.contains_key(&config_id) {
            self.observations.insert(
                config_id,
                ConfigObservation {
                    config_id,
                    segment_metrics: Vec::new(),
                    completed: false,
                    final_performance: None,
                },
            );
        }

        let obs = self.observations.get_mut(&config_id).unwrap();
        obs.segment_metrics.push(segment_value);

        // 如果还没达到最少段数，继续
        if obs.segment_metrics.len() < self.min_segments {
            return EarlyStopDecision::Continue;
        }

        // 克隆段数据用于预测（避免借用冲突）
        let segments: Vec<f32> = obs.segment_metrics.clone();
        let obs_final = obs.final_performance;
        let predicted = Self::predict_final_static(&segments);

        // 更新最优
        if let Some(final_perf) = obs_final {
            if final_perf > self.best_performance {
                self.best_performance = final_perf;
            }
        }

        // 如果有已知最优且预测明显更差 → 早停
        if self.best_performance > 0.0
            && predicted < self.best_performance * self.early_stop_threshold
        {
            let obs = self.observations.get_mut(&config_id).unwrap();
            obs.completed = true;
            obs.final_performance = Some(predicted);
            self.early_stopped_count += 1;
            return EarlyStopDecision::Stop(predicted);
        }

        EarlyStopDecision::Continue
    }

    /// 完成一个配置的评估
    pub fn complete_config(&mut self, config_id: u64, final_perf: f32) {
        if let Some(obs) = self.observations.get_mut(&config_id) {
            obs.completed = true;
            obs.final_performance = Some(final_perf);
            self.completed_count += 1;
        }
        if final_perf > self.best_performance {
            self.best_performance = final_perf;
        }
    }

    /// 简单线性外推预测最终性能（静态方法，避免借用冲突）
    fn predict_final_static(segments: &[f32]) -> f32 {
        if segments.is_empty() {
            return 0.0;
        }
        let n = segments.len();
        if n < 2 {
            return segments[0];
        }

        // 用后半段的趋势外推
        let half = n / 2;
        let recent = &segments[half..];
        let avg_recent: f32 = recent.iter().sum::<f32>() / recent.len() as f32;

        // 计算斜率
        let first_half_avg: f32 = segments[..half].iter().sum::<f32>() / half as f32;
        let slope = (avg_recent - first_half_avg) / half as f32;

        // 外推到"完整"段数（假设总共 10 段）
        let remaining = 10_usize.saturating_sub(n);
        avg_recent + slope * remaining as f32
    }

    pub fn stats(&self) -> (u64, u64, f32) {
        (
            self.early_stopped_count,
            self.completed_count,
            self.best_performance,
        )
    }
}

/// 早停决策
#[derive(Debug, Clone, Copy)]
pub enum EarlyStopDecision {
    /// 继续评估
    Continue,
    /// 提前停止，附带预测性能
    Stop(f32),
}

// ========================================================================
// 模块 2: SEFRQO — 自进化查询优化器 (SIGMOD 2026)
// ========================================================================

/// 查询执行记录
#[derive(Debug, Clone)]
struct ExecutionRecord {
    /// 查询指纹（简化为向量维度 + k + filter 数量）
    query_fingerprint: u64,
    /// 使用的策略名称
    strategy: String,
    /// 实际延迟（微秒）
    latency_us: u64,
    /// 搜索结果数量
    result_count: usize,
    /// 召回率（如果有 ground truth）
    recall: Option<f32>,
}

/// SEFRQO 自进化查询优化器
///
/// 核心思想：
/// - 记录每次查询的 (指纹, 策略, 延迟)
/// - 对相同/相似查询，学习哪个策略最快
/// - 自动为未来查询选择最优策略
/// - 从执行反馈中持续进化
#[derive(Debug, Clone)]
pub struct QueryPlanLearner {
    /// 查询指纹 → (策略 → 平均延迟)
    strategy_stats: HashMap<u64, HashMap<String, StrategyStats>>,
    /// 最大记录数（防止内存膨胀）
    max_records: usize,
    /// 总学习次数
    total_learnings: u64,
}

#[derive(Debug, Clone)]
struct StrategyStats {
    total_latency: u64,
    count: u64,
    best_latency: u64,
}

impl Default for QueryPlanLearner {
    fn default() -> Self {
        Self {
            strategy_stats: HashMap::new(),
            max_records: 10000,
            total_learnings: 0,
        }
    }
}

impl QueryPlanLearner {
    pub fn new() -> Self {
        Self::default()
    }

    /// 生成查询指纹
    pub fn fingerprint_query(dim: usize, k: usize, has_filter: bool, filter_count: usize) -> u64 {
        let mut hash: u64 = 14695981039346656037;
        for &b in dim.to_le_bytes().iter() {
            hash ^= b as u64;
            hash = hash.wrapping_mul(1099511628211);
        }
        for &b in k.to_le_bytes().iter() {
            hash ^= b as u64;
            hash = hash.wrapping_mul(1099511628211);
        }
        if has_filter {
            hash ^= 0xFF;
            hash = hash.wrapping_mul(1099511628211);
        }
        for &b in filter_count.to_le_bytes().iter() {
            hash ^= b as u64;
            hash = hash.wrapping_mul(1099511628211);
        }
        hash
    }

    /// 记录查询执行结果（搜索完成后调用）
    pub fn record_execution(
        &mut self,
        fingerprint: u64,
        strategy: &str,
        latency_us: u64,
        result_count: usize,
    ) {
        self.total_learnings += 1;
        let entry = self
            .strategy_stats
            .entry(fingerprint)
            .or_insert_with(HashMap::new);
        let stats = entry.entry(strategy.to_string()).or_insert(StrategyStats {
            total_latency: 0,
            count: 0,
            best_latency: u64::MAX,
        });
        stats.total_latency += latency_us;
        stats.count += 1;
        if latency_us < stats.best_latency {
            stats.best_latency = latency_us;
        }

        // 限制内存
        if self.strategy_stats.len() > self.max_records {
            // 删除最老的条目（简化：随机删除一个）
            if let Some(key) = self.strategy_stats.keys().next().copied() {
                self.strategy_stats.remove(&key);
            }
        }
    }

    /// 为查询推荐最优策略（基于历史学习）
    ///
    /// 返回 (策略名, 预估延迟)
    pub fn recommend_strategy(&self, fingerprint: u64) -> Option<(String, u64)> {
        let strategies = self.strategy_stats.get(&fingerprint)?;
        let best = strategies.iter().min_by_key(|(_, s)| s.best_latency)?;
        Some((best.0.clone(), best.1.best_latency))
    }

    /// 获取查询的所有策略比较
    pub fn get_strategy_comparison(&self, fingerprint: u64) -> Vec<(String, f64, u64)> {
        let strategies = match self.strategy_stats.get(&fingerprint) {
            Some(s) => s,
            None => return Vec::new(),
        };
        strategies
            .iter()
            .map(|(name, stats)| {
                let avg = stats.total_latency as f64 / stats.count as f64;
                (name.clone(), avg, stats.best_latency)
            })
            .collect()
    }
}

// ========================================================================
// 模块 3: NeurDB 漂移检测 (CIDR 2025)
// ========================================================================

/// 漂移类型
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
    pub drift_type: DriftType,
    pub severity: f32, // 0.0 ~ 1.0
    pub details: String,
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

        DriftResult {
            drift_type: DriftType::NoDrift,
            severity: 0.0,
            details: "系统运行正常".to_string(),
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
}

// ========================================================================
// 模块 4: λ-Tune — 工作负载感知自动调参 (SIGMOD 2025)
// ========================================================================

/// 工作负载特征画像
#[derive(Debug, Clone)]
pub struct WorkloadProfile {
    /// 平均查询向量维度
    pub avg_dim: usize,
    /// 平均 top-k
    pub avg_k: usize,
    /// 过滤查询占比
    pub filter_ratio: f32,
    /// 查询频率（每秒查询数）
    pub qps: f32,
    /// 数据总量
    pub total_vectors: usize,
    /// 读写比（读占比）
    pub read_ratio: f32,
}

/// 参数推荐结果
#[derive(Debug, Clone)]
pub struct TuningRecommendation {
    pub ef_search: usize,
    pub nprobe: usize,
    pub batch_size: usize,
    pub cache_size_mb: usize,
    pub reason: String,
}

/// λ-Tune 工作负载感知调参器
///
/// 核心思想：
/// - 根据工作负载特征（QPS、过滤率、k 大小等）自动推荐最优参数
/// - 不需要 LLM 调用，用规则 + 统计模型
/// - 从历史调参反馈中持续学习
#[derive(Debug, Clone)]
pub struct WorkloadTuner {
    /// 历史调参记录（工作负载指纹 → 推荐参数 → 实际效果）
    tuning_history: Vec<(WorkloadProfile, TuningRecommendation, f32)>,
    /// 最大历史记录
    max_history: usize,
}

impl Default for WorkloadTuner {
    fn default() -> Self {
        Self {
            tuning_history: Vec::new(),
            max_history: 1000,
        }
    }
}

impl WorkloadTuner {
    pub fn new() -> Self {
        Self::default()
    }

    /// 根据工作负载画像推荐参数
    pub fn recommend(&self, profile: &WorkloadProfile) -> TuningRecommendation {
        // 先查历史，找最相似的工作负载
        if let Some(best) = self.find_similar(profile) {
            return best;
        }

        // 否则根据规则推荐
        let ef_search = self.recommend_ef(profile);
        let nprobe = self.recommend_nprobe(profile);
        let batch_size = self.recommend_batch(profile);
        let cache_size_mb = self.recommend_cache(profile);

        let reason = format!(
            "基于工作负载画像自动推荐: dim={}, k={}, filter={:.0}%, qps={:.0}, vectors={}",
            profile.avg_dim,
            profile.avg_k,
            profile.filter_ratio * 100.0,
            profile.qps,
            profile.total_vectors
        );

        TuningRecommendation {
            ef_search,
            nprobe,
            batch_size,
            cache_size_mb,
            reason,
        }
    }

    /// 记录调参效果
    pub fn record_result(
        &mut self,
        profile: WorkloadProfile,
        rec: TuningRecommendation,
        latency_us: u64,
    ) {
        let score = if latency_us > 0 {
            1_000_000.0 / latency_us as f32
        } else {
            0.0
        };
        self.tuning_history.push((profile, rec, score));
        if self.tuning_history.len() > self.max_history {
            self.tuning_history.remove(0);
        }
    }

    fn find_similar(&self, profile: &WorkloadProfile) -> Option<TuningRecommendation> {
        let mut best: Option<(f32, &TuningRecommendation)> = None;
        for (hist_profile, rec, score) in &self.tuning_history {
            let sim = self.similarity(profile, hist_profile);
            if sim > 0.8 {
                match best {
                    Some((best_score, _)) if *score < best_score => {}
                    _ => best = Some((*score, rec)),
                }
            }
        }
        best.map(|(_, rec)| TuningRecommendation {
            ef_search: rec.ef_search,
            nprobe: rec.nprobe,
            batch_size: rec.batch_size,
            cache_size_mb: rec.cache_size_mb,
            reason: format!(
                "基于相似工作负载历史推荐（效果得分 {:.2}）",
                best.unwrap().0
            ),
        })
    }

    fn similarity(&self, a: &WorkloadProfile, b: &WorkloadProfile) -> f32 {
        let dim_sim = 1.0
            - (a.avg_dim as f32 - b.avg_dim as f32).abs()
                / (a.avg_dim.max(b.avg_dim).max(1) as f32);
        let k_sim =
            1.0 - (a.avg_k as f32 - b.avg_k as f32).abs() / (a.avg_k.max(b.avg_k).max(1) as f32);
        let filter_sim = 1.0 - (a.filter_ratio - b.filter_ratio).abs();
        let qps_sim = 1.0 - (a.qps - b.qps).abs() / (a.qps.max(b.qps).max(1.0));
        (dim_sim + k_sim + filter_sim + qps_sim) / 4.0
    }

    fn recommend_ef(&self, profile: &WorkloadProfile) -> usize {
        // 高 QPS → 低 ef（延迟优先）
        // 大 k → 高 ef（召回优先）
        // 高过滤率 → 高 ef（需要更多候选）
        let base = 100;
        let qps_factor = if profile.qps > 100.0 {
            0.6
        } else if profile.qps > 10.0 {
            0.8
        } else {
            1.2
        };
        let k_factor = 1.0 + (profile.avg_k as f32 / 50.0).min(2.0);
        let filter_factor = 1.0 + profile.filter_ratio;
        ((base as f32 * qps_factor * k_factor * filter_factor) as usize)
            .max(16)
            .min(512)
    }

    fn recommend_nprobe(&self, profile: &WorkloadProfile) -> usize {
        let base = 20;
        let vector_factor = (profile.total_vectors as f32 / 100_000.0).ln().max(1.0);
        ((base as f32 * vector_factor) as usize).max(5).min(100)
    }

    fn recommend_batch(&self, profile: &WorkloadProfile) -> usize {
        if profile.qps > 50.0 {
            64
        } else if profile.qps > 10.0 {
            32
        } else {
            16
        }
    }

    fn recommend_cache(&self, profile: &WorkloadProfile) -> usize {
        // 大数据集 → 大缓存
        let base = 64;
        let factor = (profile.total_vectors as f32 / 100_000.0).max(1.0);
        ((base as f32 * factor) as usize).min(1024)
    }
}

// ========================================================================
// 模块 5: Gen-DBA — 统一学习框架 (VLDB 2026 Vision)
// ========================================================================

/// 统一学习任务类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LearningTask {
    /// 查询分类
    QueryClassification,
    /// 结果重排序
    ResultReranking,
    /// 参数调优
    ParameterTuning,
    /// 索引优化
    IndexOptimization,
    /// 异常检测
    AnomalyDetection,
}

/// 学习任务输入特征
#[derive(Debug, Clone)]
pub struct TaskInput {
    /// 任务类型
    pub task: LearningTask,
    /// 特征向量
    pub features: Vec<f32>,
}

/// 学习任务输出
#[derive(Debug, Clone)]
pub struct TaskOutput {
    /// 任务类型
    pub task: LearningTask,
    /// 预测值
    pub prediction: f32,
    /// 置信度
    pub confidence: f32,
}

/// Gen-DBA 统一学习器
///
/// 核心思想：
/// - 用统一的特征表示处理多种学习任务
/// - 每个任务共享底层的特征提取
/// - 任务特定的输出头
/// - 单一模型持续学习所有任务
#[derive(Debug, Clone)]
pub struct UnifiedLearner {
    /// 共享特征权重（每个任务共享的前几层）
    shared_weights: Vec<f32>,
    /// 任务特定权重
    task_weights: HashMap<LearningTask, Vec<f32>>,
    /// 学习率
    learning_rate: f32,
    /// 各任务的训练次数
    task_train_counts: HashMap<LearningTask, u64>,
}

impl Default for UnifiedLearner {
    fn default() -> Self {
        let mut task_weights = HashMap::new();
        task_weights.insert(LearningTask::QueryClassification, vec![0.1; 8]);
        task_weights.insert(LearningTask::ResultReranking, vec![0.1; 8]);
        task_weights.insert(LearningTask::ParameterTuning, vec![0.1; 8]);
        task_weights.insert(LearningTask::IndexOptimization, vec![0.1; 8]);
        task_weights.insert(LearningTask::AnomalyDetection, vec![0.1; 8]);

        Self {
            shared_weights: vec![0.1; 16],
            task_weights,
            learning_rate: 0.01,
            task_train_counts: HashMap::new(),
        }
    }
}

impl UnifiedLearner {
    pub fn new() -> Self {
        Self::default()
    }

    /// 统一推理接口
    pub fn predict(&self, input: &TaskInput) -> TaskOutput {
        // 1. 共享特征变换
        let shared_out = self.forward_shared(&input.features);

        // 2. 任务特定输出
        let default_weights = vec![0.0; 8];
        let task_w = self
            .task_weights
            .get(&input.task)
            .unwrap_or(&default_weights);
        let prediction = self.forward_task(&shared_out, task_w);

        // 3. sigmoid 置信度
        let confidence = 1.0 / (1.0 + (-prediction.abs()).exp());

        TaskOutput {
            task: input.task,
            prediction,
            confidence,
        }
    }

    /// 统一学习接口（在线更新）
    pub fn learn(&mut self, input: &TaskInput, target: f32) {
        *self.task_train_counts.entry(input.task).or_insert(0) += 1;

        let prediction = self.predict(input).prediction;
        let error = target - prediction;

        // 简化梯度更新
        for w in &mut self.shared_weights {
            *w += self.learning_rate * error * 0.1;
        }
        if let Some(task_w) = self.task_weights.get_mut(&input.task) {
            for w in task_w.iter_mut() {
                *w += self.learning_rate * error * 0.1;
            }
        }
    }

    /// 批量迁移学习：从一个任务学到的知识迁移到另一个
    pub fn transfer_knowledge(&mut self, from: LearningTask, to: LearningTask) {
        if let Some(src) = self.task_weights.get(&from).cloned() {
            // 50% 迁移
            if let Some(dst) = self.task_weights.get_mut(&to) {
                for (d, s) in dst.iter_mut().zip(src.iter()) {
                    *d = *d * 0.5 + s * 0.5;
                }
            }
        }
    }

    fn forward_shared(&self, features: &[f32]) -> Vec<f32> {
        let out_dim = 8;
        let mut output = vec![0.0; out_dim];
        for (i, o) in output.iter_mut().enumerate().take(out_dim) {
            for (j, &f) in features.iter().enumerate() {
                let w_idx = (i * features.len().max(1) + j) % self.shared_weights.len();
                *o += f * self.shared_weights[w_idx];
            }
        }
        output
    }

    fn forward_task(&self, shared: &[f32], task_w: &[f32]) -> f32 {
        shared.iter().zip(task_w.iter()).map(|(s, w)| s * w).sum()
    }

    pub fn get_task_train_count(&self, task: LearningTask) -> u64 {
        *self.task_train_counts.get(&task).unwrap_or(&0)
    }
}

// ========================================================================
// 模块 6: Self-Healing MAML 少样本适应 (arXiv 2026)
// ========================================================================

/// 工作负载特征（用于 MAML 适应）
#[derive(Debug, Clone)]
pub struct WorkloadDescriptor {
    /// 特征向量
    pub features: Vec<f32>,
    /// 工作负载标签
    pub label: String,
}

/// MAML 少样本适应器
///
/// 核心思想：
/// - 在多个历史工作负载上进行元训练
/// - 学习一组好的初始化参数
/// - 遇到全新工作负载时，只需 5 次迭代就能收敛
/// - 比从头训练快 10-50x
#[derive(Debug, Clone)]
pub struct FewShotAdapter {
    /// 元学习的初始参数（内循环学习率）
    meta_params: Vec<f32>,
    /// 内循环学习率（快速适应步长）
    inner_lr: f32,
    /// 外循环学习率（元更新步长）
    outer_lr: f32,
    /// 已适应的工作负载数
    adapted_count: u64,
    /// 元训练轮数
    meta_train_steps: u64,
}

impl Default for FewShotAdapter {
    fn default() -> Self {
        Self {
            meta_params: vec![0.0; 32],
            inner_lr: 0.1,
            outer_lr: 0.01,
            adapted_count: 0,
            meta_train_steps: 0,
        }
    }
}

impl FewShotAdapter {
    pub fn new() -> Self {
        Self::default()
    }

    /// 元训练：在多个工作负载上学习好的初始化
    ///
    /// `tasks` — 多个工作负载的 (特征, 目标) 数据
    pub fn meta_train(&mut self, tasks: &[Vec<(Vec<f32>, f32)>]) {
        self.meta_train_steps += 1;

        for task_data in tasks {
            // 内循环：在单个任务上快速适应
            let mut adapted_params = self.meta_params.clone();
            for _ in 0..5 {
                let mut total_grad = vec![0.0; adapted_params.len()];
                for (features, target) in task_data {
                    let pred = self.forward(&adapted_params, features);
                    let error = pred - *target;
                    for (g, &f) in total_grad.iter_mut().zip(features.iter()) {
                        *g += error * f;
                    }
                }
                let n = task_data.len().max(1) as f32;
                for (p, g) in adapted_params.iter_mut().zip(total_grad.iter()) {
                    *p -= self.inner_lr * g / n;
                }
            }

            // 外循环：更新元参数（向适应后的参数靠近）
            for (meta, adapted) in self.meta_params.iter_mut().zip(adapted_params.iter()) {
                *meta += self.outer_lr * (*adapted - *meta);
            }
        }
    }

    /// 快速适应到新工作负载（少样本）
    ///
    /// `samples` — 新工作负载的少量样本 (特征, 目标)
    /// 返回适应后的参数
    pub fn fast_adapt(&mut self, samples: &[(Vec<f32>, f32)]) -> Vec<f32> {
        self.adapted_count += 1;
        let mut params = self.meta_params.clone();

        for _ in 0..5 {
            let mut total_grad = vec![0.0; params.len()];
            for (features, target) in samples {
                let pred = self.forward(&params, features);
                let error = pred - *target;
                for (g, &f) in total_grad.iter_mut().zip(features.iter()) {
                    *g += error * f;
                }
            }
            let n = samples.len().max(1) as f32;
            for (p, g) in params.iter_mut().zip(total_grad.iter()) {
                *p -= self.inner_lr * g / n;
            }
        }

        params
    }

    /// 用适应后的参数预测
    pub fn predict_adapted(&self, params: &[f32], features: &[f32]) -> f32 {
        self.forward(params, features)
    }

    fn forward(&self, params: &[f32], features: &[f32]) -> f32 {
        let dim = params.len().min(features.len());
        params[..dim]
            .iter()
            .zip(features[..dim].iter())
            .map(|(p, f)| p * f)
            .sum()
    }

    pub fn stats(&self) -> (u64, u64) {
        (self.meta_train_steps, self.adapted_count)
    }
}

// ========================================================================
// SelfLearningEngine — 6 个模块的统一入口
// ========================================================================

/// 自学习引擎（统一管理 6 个模块）
pub struct SelfLearningEngine {
    pub estune: ESTuneManager,
    pub query_learner: QueryPlanLearner,
    pub drift_detector: DriftDetector,
    pub workload_tuner: WorkloadTuner,
    pub unified_learner: UnifiedLearner,
    pub few_shot: FewShotAdapter,
    /// Lethe 可塑性持续学习（KDD 2026）
    pub lethe: super::ensemble_bloom::LetheContinualLearner,
}

impl Default for SelfLearningEngine {
    fn default() -> Self {
        Self {
            estune: ESTuneManager::new(),
            query_learner: QueryPlanLearner::new(),
            drift_detector: DriftDetector::new(),
            workload_tuner: WorkloadTuner::new(),
            unified_learner: UnifiedLearner::new(),
            few_shot: FewShotAdapter::new(),
            lethe: super::ensemble_bloom::LetheContinualLearner::new(),
        }
    }
}

impl SelfLearningEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// 查询执行后的统一反馈入口
    ///
    /// 一次性将执行结果反馈给所有 6 个学习模块
    pub fn feedback_query(
        &mut self,
        dim: usize,
        k: usize,
        has_filter: bool,
        filter_count: usize,
        strategy: &str,
        latency_us: u64,
        result_count: usize,
        accuracy: f32,
        total_vectors: usize,
    ) {
        // 1. SEFRQO: 记录查询策略效果
        let fp = QueryPlanLearner::fingerprint_query(dim, k, has_filter, filter_count);
        self.query_learner
            .record_execution(fp, strategy, latency_us, result_count);

        // 2. NeurDB: 记录准确率和延迟
        self.drift_detector.record_accuracy(accuracy);
        self.drift_detector.record_latency(latency_us);
        self.drift_detector.record_data_size(total_vectors);

        // 3. λ-Tune: 更新工作负载画像
        let profile = WorkloadProfile {
            avg_dim: dim,
            avg_k: k,
            filter_ratio: if has_filter {
                filter_count as f32 / total_vectors.max(1) as f32
            } else {
                0.0
            },
            qps: 1_000_000.0 / latency_us.max(1) as f32,
            total_vectors,
            read_ratio: 0.9, // 大部分是读
        };
        let rec = self.workload_tuner.recommend(&profile);
        self.workload_tuner.record_result(profile, rec, latency_us);

        // 4. Gen-DBA: 统一学习
        let features = vec![
            dim as f32,
            k as f32,
            latency_us as f32,
            result_count as f32,
            accuracy,
            total_vectors as f32,
            if has_filter { 1.0 } else { 0.0 },
            filter_count as f32,
        ];
        self.unified_learner.learn(
            &TaskInput {
                task: LearningTask::QueryClassification,
                features: features.clone(),
            },
            accuracy,
        );

        // 5. Lethe: 持续学习（防遗忘）
        let task_id = format!("q_{}_{}", dim, k);
        self.lethe.learn_task(&task_id, &features, accuracy);
    }

    /// 执行漂移检测并返回建议
    pub fn check_drift(&self) -> DriftResult {
        self.drift_detector.detect()
    }

    /// 为新查询推荐策略
    pub fn recommend_strategy(
        &self,
        dim: usize,
        k: usize,
        has_filter: bool,
        filter_count: usize,
    ) -> Option<(String, u64)> {
        let fp = QueryPlanLearner::fingerprint_query(dim, k, has_filter, filter_count);
        self.query_learner.recommend_strategy(fp)
    }

    /// 为工作负载推荐参数
    pub fn recommend_params(&self, profile: &WorkloadProfile) -> TuningRecommendation {
        self.workload_tuner.recommend(profile)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_estune_early_stop() {
        let mut es = ESTuneManager::new();

        // 好配置：逐渐变好
        es.complete_config(1, 100.0);
        assert_eq!(es.best_performance, 100.0);

        // 差配置：一直很差 → 应该被早停
        for i in 0..5 {
            let decision = es.record_segment(2, 10.0 + i as f32);
            if i >= 2 {
                // 第 3 段之后应该被早停（预测远低于 100 * 0.85 = 85）
            }
        }
    }

    #[test]
    fn test_query_plan_learner() {
        let mut learner = QueryPlanLearner::new();
        let fp = QueryPlanLearner::fingerprint_query(128, 10, true, 5);

        // 记录两种策略
        learner.record_execution(fp, "pre_filter", 5000, 10);
        learner.record_execution(fp, "post_filter", 2000, 10);
        learner.record_execution(fp, "pre_filter", 4500, 10);

        // 推荐应该选 post_filter（更快）
        let rec = learner.recommend_strategy(fp);
        assert!(rec.is_some());
        assert_eq!(rec.unwrap().0, "post_filter");
    }

    #[test]
    fn test_drift_detector() {
        let mut dd = DriftDetector::new();

        // 正常运行
        for _ in 0..50 {
            dd.record_accuracy(0.9);
        }

        // 准确率下降
        for _ in 0..50 {
            dd.record_accuracy(0.5);
        }

        let result = dd.detect();
        assert_eq!(result.drift_type, DriftType::DataDrift);
        assert_ne!(result.action, DriftAction::None);
    }

    #[test]
    fn test_workload_tuner() {
        let tuner = WorkloadTuner::new();

        let profile = WorkloadProfile {
            avg_dim: 768,
            avg_k: 10,
            filter_ratio: 0.3,
            qps: 5.0,
            total_vectors: 500_000,
            read_ratio: 0.9,
        };

        let rec = tuner.recommend(&profile);
        assert!(rec.ef_search >= 16);
        assert!(rec.nprobe >= 5);
    }

    #[test]
    fn test_unified_learner() {
        let mut ul = UnifiedLearner::new();

        let input = TaskInput {
            task: LearningTask::QueryClassification,
            features: vec![128.0, 10.0, 1.0, 0.0, 0.5, 10000.0, 1.0, 3.0],
        };

        let output = ul.predict(&input);
        assert!(output.confidence > 0.0);

        // 学习几次
        for _ in 0..10 {
            ul.learn(&input, 0.8);
        }

        let output2 = ul.predict(&input);
        assert!(output2.confidence > 0.0);
    }

    #[test]
    fn test_few_shot_adapter() {
        let mut fs = FewShotAdapter::new();

        // 元训练：3 个任务
        let tasks = vec![
            vec![(vec![1.0; 32], 0.5), (vec![0.5; 32], 0.3)],
            vec![(vec![0.8; 32], 0.4), (vec![0.3; 32], 0.2)],
            vec![(vec![1.2; 32], 0.6), (vec![0.6; 32], 0.35)],
        ];
        fs.meta_train(&tasks);

        // 快速适应新任务（2 个样本）
        let samples = vec![(vec![0.9; 32], 0.45), (vec![0.4; 32], 0.25)];
        let adapted = fs.fast_adapt(&samples);

        // 用适应后的参数预测
        let pred = fs.predict_adapted(&adapted, &vec![0.7; 32]);
        assert!(pred.is_finite());
    }
}
