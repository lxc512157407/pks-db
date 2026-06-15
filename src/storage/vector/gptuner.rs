/// GPTuner — 轻量模型驱动数据库旋钮调优 (SIGMOD Record 2025)
///
/// 核心思想：
/// 用轻量级学习模型（非 LLM）根据负载模式自动推荐最优索引参数。
/// 比 LITune（纯 RL）更智能：
/// - LITune: 试错式探索，冷启动慢
/// - GPTuner: 先用经验模型预测起点，再用 RL 微调
///
/// 实现方式：
/// 1. 负载画像（Workload Profiler）：分析查询模式的特征
///    - 数据量级、维度、查询频率、过滤选择率
/// 2. 经验模型（Knowledge Model）：基于规则 + 查找表的快速推荐
///    - 规则：大数据量→增大 nprobe，高维→减小 M
/// 3. 贝叶斯优化微调（Bayesian Fine-tuning）：在经验模型基础上微调
///    - 高斯过程替代：用轻量网格搜索
/// 4. 在线反馈循环：持续收集性能数据，更新推荐
///
/// 优势：
/// - 比 LITune 收敛更快（有先验知识）
/// - 嵌入式也能跑（轻量模型，不依赖 LLM）
/// - 支持 HNSW + IVF-PQ + DiskANN 三引擎参数
use std::collections::{HashMap, VecDeque};

use super::litune::{LiTuneOptimizer, QueryObservation, TunableParam};

/// 数据集特征画像
#[derive(Debug, Clone)]
pub struct DatasetProfile {
    /// 向量数量
    pub vector_count: usize,
    /// 向量维度
    pub dimensions: usize,
    /// 平均查询延迟（微秒）
    pub avg_query_latency_us: f32,
    /// 目标召回率
    pub target_recall: f32,
    /// 过滤选择率（0.0~1.0，1.0=无过滤）
    pub filter_selectivity: f32,
    /// 数据增长速率（向量/天）
    pub growth_rate: usize,
    /// 是否有 SSD
    pub has_ssd: bool,
    /// 可用内存（MB）
    pub memory_mb: usize,
}

/// 参数推荐结果
#[derive(Debug, Clone)]
pub struct TuningRecommendation {
    /// 推荐的参数值
    pub params: HashMap<TunableParam, usize>,
    /// 置信度（0.0~1.0）
    pub confidence: f32,
    /// 推荐理由
    pub rationale: String,
    /// 预期效果
    pub expected_recall: f32,
    pub expected_latency_us: f32,
}

/// GPTuner 配置
#[derive(Debug, Clone)]
pub struct GPTunerConfig {
    /// 是否启用 RL 微调
    pub enable_rl_finetune: bool,
    /// RL 微调轮数
    pub rl_warmup_steps: usize,
    /// 经验模型的权重
    pub prior_weight: f32,
}

impl Default for GPTunerConfig {
    fn default() -> Self {
        Self {
            enable_rl_finetune: true,
            rl_warmup_steps: 30,
            prior_weight: 0.7,
        }
    }
}

/// GPTuner 轻量模型驱动调参器
pub struct GPTuner {
    config: GPTunerConfig,
    /// 内部 RL 优化器（用于微调）
    rl_optimizer: Option<LiTuneOptimizer>,
    /// 历史推荐记录
    history: VecDeque<TuningRecommendation>,
    /// 是否已完成初始推荐
    initialized: bool,
}

impl GPTuner {
    pub fn new(config: GPTunerConfig) -> Self {
        Self {
            config,
            rl_optimizer: None,
            history: VecDeque::new(),
            initialized: false,
        }
    }

    /// 第一阶段：基于负载画像的快速推荐（经验模型）
    ///
    /// 规则引擎：
    /// - 数据量 < 10K: ef=50, M=8, nprobe=4
    /// - 数据量 10K~100K: ef=100, M=16, nprobe=8
    /// - 数据量 100K~1M: ef=200, M=24, nprobe=16
    /// - 数据量 > 1M: ef=400, M=32, nprobe=32
    ///
    /// 修正因子：
    /// - 高维(>128): M 增大 50%
    /// - 低过滤选择率(<0.1): nprobe 增大 100%
    /// - 内存受限(<512MB): M 减小 50%
    pub fn recommend(&mut self, profile: &DatasetProfile) -> TuningRecommendation {
        // 基础参数（根据数据量级）
        let (base_ef, base_m, base_nprobe) = match profile.vector_count {
            0..=10_000 => (50, 8, 4),
            10_001..=100_000 => (100, 16, 8),
            100_001..=1_000_000 => (200, 24, 16),
            _ => (400, 32, 32),
        };

        // 修正因子
        let dim_factor = if profile.dimensions > 128 { 1.5 } else { 1.0 };
        let filter_factor = if profile.filter_selectivity < 0.1 {
            2.0
        } else {
            1.0
        };
        let memory_factor = if profile.memory_mb < 512 { 0.5 } else { 1.0 };
        let recall_factor = if profile.target_recall > 0.95 {
            1.5
        } else {
            1.0
        };

        let ef = ((base_ef as f32 * recall_factor).ceil() as usize).max(10);
        let m = ((base_m as f32 * dim_factor * memory_factor).ceil() as usize).max(4);
        let nprobe = ((base_nprobe as f32 * filter_factor).ceil() as usize).max(1);

        let mut params = HashMap::new();
        params.insert(TunableParam::EfSearch, ef);
        params.insert(TunableParam::M, m);
        params.insert(TunableParam::Nprobe, nprobe);

        // 生成推荐理由
        let rationale = format!(
            "数据量{} | 维度{} | 过滤选择率{:.0}% | 内存{}MB → ef={}, M={}, nprobe={}",
            format_count(profile.vector_count),
            profile.dimensions,
            profile.filter_selectivity * 100.0,
            profile.memory_mb,
            ef,
            m,
            nprobe
        );

        // 预估效果
        let expected_recall = (0.85 + (ef as f32 / 500.0).min(0.14)).min(0.99);
        let expected_latency_us =
            profile.avg_query_latency_us * (1.0 - (ef as f32 / 500.0).min(0.5));

        let confidence = self.compute_confidence(profile);

        let rec = TuningRecommendation {
            params: params.clone(),
            confidence,
            rationale,
            expected_recall,
            expected_latency_us,
        };

        // 第二阶段：初始化 RL 微调器（用经验模型的推荐作为起点）
        if self.config.enable_rl_finetune && !self.initialized {
            let mut rl_config = super::litune::LiTuneConfig::default();
            // 用经验模型的推荐值作为 RL 初始值
            rl_config.param_ranges.insert(
                TunableParam::EfSearch,
                super::litune::ParamRange {
                    min: (ef as f32 * 0.5) as usize,
                    max: (ef as f32 * 2.0) as usize,
                    step: (ef / 10).max(5),
                },
            );
            let mut optimizer = LiTuneOptimizer::new(rl_config);
            // 用推荐值覆盖 RL 默认值
            for (&param, &value) in &params {
                optimizer.set_param(param, value);
            }
            optimizer.warmup(self.config.rl_warmup_steps);
            self.rl_optimizer = Some(optimizer);
            self.initialized = true;
        }

        self.push_history(rec.clone());
        rec
    }

    fn push_history(&mut self, rec: TuningRecommendation) {
        const MAX_HISTORY: usize = 1000;
        if self.history.len() >= MAX_HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(rec);
    }

    /// 第三阶段：在线反馈 + RL 微调
    ///
    /// 持续收集查询性能数据，如果偏离预期则触发 RL 微调
    pub fn feedback(&mut self, observation: QueryObservation) -> Option<TuningRecommendation> {
        if let Some(ref mut rl) = self.rl_optimizer {
            rl.observe_and_update(observation.clone());

            // 检查是否需要更新推荐
            let last_rec = self.history.back()?;
            let recall_drop = observation.recall < last_rec.expected_recall * 0.9;
            let latency_spike = observation.latency_us > last_rec.expected_latency_us * 1.5;

            if recall_drop || latency_spike {
                // RL 微调后生成新推荐
                let new_params = rl.get_params().clone();
                let reason = if recall_drop {
                    format!(
                        "recall 降至 {:.1}%，RL 微调参数",
                        observation.recall * 100.0
                    )
                } else {
                    format!(
                        "延迟飙升至 {}us，RL 微调参数",
                        observation.latency_us as u32
                    )
                };

                let new_rec = TuningRecommendation {
                    params: new_params,
                    confidence: last_rec.confidence * 0.9,
                    rationale: reason,
                    expected_recall: observation.recall + 0.05,
                    expected_latency_us: observation.latency_us * 0.8,
                };
                self.push_history(new_rec.clone());
                return Some(new_rec);
            }
        }
        None
    }

    /// 获取当前最优参数（结合经验模型 + RL 微调）
    pub fn get_best_params(&self) -> HashMap<TunableParam, usize> {
        if let Some(ref rl) = self.rl_optimizer {
            // 如果有 RL 结果，优先用 RL 微调后的值
            let rl_params = rl.get_params().clone();
            if let Some(last_rec) = self.history.back() {
                // 混合：prior_weight * 经验模型 + (1-prior_weight) * RL
                let mut result = HashMap::new();
                for (&param, &prior_val) in &last_rec.params {
                    let rl_val = rl_params.get(&param).copied().unwrap_or(prior_val);
                    let mixed = (self.config.prior_weight * prior_val as f32
                        + (1.0 - self.config.prior_weight) * rl_val as f32)
                        .round() as usize;
                    result.insert(param, mixed);
                }
                return result;
            }
            rl_params
        } else if let Some(last_rec) = self.history.back() {
            last_rec.params.clone()
        } else {
            HashMap::new()
        }
    }

    /// 计算推荐置信度
    fn compute_confidence(&self, profile: &DatasetProfile) -> f32 {
        let mut confidence: f32 = 0.5;

        // 数据量越大，经验模型越可靠
        if profile.vector_count > 100_000 {
            confidence += 0.2;
        }
        // 维度在常见范围（32~256）更可靠
        if profile.dimensions >= 32 && profile.dimensions <= 256 {
            confidence += 0.1;
        }
        // 有历史推荐时更可靠
        if !self.history.is_empty() {
            confidence += 0.15;
        }
        // 有 RL 微调时更可靠
        if self.rl_optimizer.is_some() {
            confidence += 0.05;
        }

        confidence.min(1.0)
    }

    /// GPTuner 统计
    pub fn stats(&self) -> GPTunerStats {
        GPTunerStats {
            recommendation_count: self.history.len(),
            initialized: self.initialized,
            best_params: self.get_best_params(),
            last_confidence: self.history.back().map(|r| r.confidence).unwrap_or(0.0),
        }
    }
}

fn format_count(n: usize) -> String {
    match n {
        0..=999 => format!("{}", n),
        1_000..=999_999 => format!("{:.0}K", n as f32 / 1000.0),
        _ => format!("{:.1}M", n as f32 / 1_000_000.0),
    }
}

/// GPTuner 统计
#[derive(Debug, Clone)]
pub struct GPTunerStats {
    pub recommendation_count: usize,
    pub initialized: bool,
    pub best_params: HashMap<TunableParam, usize>,
    pub last_confidence: f32,
}
