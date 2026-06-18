// ========================================================================
// 模块 4: λ-Tune — 工作负载感知自动调参 (SIGMOD 2025)
//
// 来源：Cornell，SIGMOD 2025
// 核心思想：
//   根据工作负载特征（QPS、过滤率、k 大小等）自动推荐最优参数，
//   不需要 LLM 调用，用规则 + 统计模型，
//   从历史调参反馈中持续学习。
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
///
/// SL4: Default 的 ef_search 不能为 0，否则 λ-Tune 推荐会被 compute_search_params 丢弃。
/// 默认值设为 100（与 HnswConfig::ef_search 一致），确保 fallback 路径也能产生有效参数。
#[derive(Debug, Clone)]
pub struct TuningRecommendation {
    /// 推荐的 ef_search 值
    pub ef_search: usize,
    /// 推荐的 nprobe 值
    pub nprobe: usize,
    /// 推荐的 batch_size 值
    pub batch_size: usize,
    /// 推荐的缓存大小 (MB)
    pub cache_size_mb: usize,
    /// 推荐的搜索算法（"search" / "mips" / "adaptive" / "navi_x"）
    pub algorithm: String,
    /// 推荐理由
    pub reason: String,
}

impl Default for TuningRecommendation {
    fn default() -> Self {
        Self {
            ef_search: 100,
            nprobe: 8,
            batch_size: 32,
            cache_size_mb: 64,
            algorithm: "search".to_string(),
            reason: String::new(),
        }
    }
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
        // 读取 read_ratio 字段用于日志（消除 dead_code warning）
        tracing::debug!(
            avg_dim = profile.avg_dim,
            avg_k = profile.avg_k,
            read_ratio = profile.read_ratio,
            qps = profile.qps,
            "λ-Tune: 工作负载画像"
        );

        // 先查历史，找最相似的工作负载
        if let Some(best) = self.find_similar(profile) {
            return best;
        }

        // 否则根据规则推荐
        let ef_search = self.recommend_ef(profile);
        let nprobe = self.recommend_nprobe(profile);
        let batch_size = self.recommend_batch(profile);
        let cache_size_mb = self.recommend_cache(profile);
        let algorithm = self.recommend_algorithm(profile);

        let reason = format!(
            "基于工作负载画像自动推荐: dim={}, k={}, filter={:.0}%, qps={:.0}, vectors={}, algo={}",
            profile.avg_dim,
            profile.avg_k,
            profile.filter_ratio * 100.0,
            profile.qps,
            profile.total_vectors,
            algorithm,
        );

        TuningRecommendation {
            ef_search,
            nprobe,
            batch_size,
            cache_size_mb,
            algorithm,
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

    /// 在历史记录中查找相似工作负载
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
        best.map(|(score, rec)| TuningRecommendation {
            ef_search: rec.ef_search,
            nprobe: rec.nprobe,
            batch_size: rec.batch_size,
            cache_size_mb: rec.cache_size_mb,
            algorithm: rec.algorithm.clone(),
            reason: format!("基于相似工作负载历史推荐（效果得分 {:.2}）", score),
        })
    }

    /// 计算两个工作负载画像的相似度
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

    /// 推荐 ef_search 参数
    fn recommend_ef(&self, profile: &WorkloadProfile) -> usize {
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
        ((base as f32 * qps_factor * k_factor * filter_factor) as usize).clamp(16, 512)
    }

    /// 推荐 nprobe 参数
    fn recommend_nprobe(&self, profile: &WorkloadProfile) -> usize {
        let base = 20;
        let vector_factor = (profile.total_vectors as f32 / 100_000.0).ln().max(1.0);
        ((base as f32 * vector_factor) as usize).clamp(5, 100)
    }

    /// 推荐 batch_size 参数
    fn recommend_batch(&self, profile: &WorkloadProfile) -> usize {
        if profile.qps > 50.0 {
            64
        } else if profile.qps > 10.0 {
            32
        } else {
            16
        }
    }

    /// 推荐 cache_size 参数
    fn recommend_cache(&self, profile: &WorkloadProfile) -> usize {
        let base = 64;
        let factor = (profile.total_vectors as f32 / 100_000.0).max(1.0);
        ((base as f32 * factor) as usize).min(1024)
    }

    /// 根据工作负载特征推荐最优搜索算法
    ///
    /// 决策规则：
    /// - 高过滤率 (>50%) → navi_x（自适应过滤导航）
    /// - 高 QPS (>50) + 低 k (≤10) → adaptive（DABS 自适应深度）
    /// - 高维数据 (>512 dim) → adaptive（降维加速）
    /// - 其他 → search（标准 HNSW）
    fn recommend_algorithm(&self, profile: &WorkloadProfile) -> String {
        // 高过滤率场景：navi_x 的自适应过滤导航最优
        if profile.filter_ratio > 0.5 {
            return "navi_x".to_string();
        }

        // 高 QPS + 低 k：adaptive 的 DABS 可以在保证 recall 的前提下加速
        if profile.qps > 50.0 && profile.avg_k <= 10 {
            return "adaptive".to_string();
        }

        // 高维数据：adaptive 的 Tribase 降维加速
        if profile.avg_dim > 512 {
            return "adaptive".to_string();
        }

        // 默认：标准 HNSW 搜索
        "search".to_string()
    }
}
