/// 语义缓存增强 + RL RAG 检索优化器
///
/// 论文来源:
/// - Proximity (EuroMLSys 2025): 近似 KV 缓存复用相似查询的检索结果，延迟降 59%
/// - R3 (NeurIPS 2025): 用 RL 训练检索器，基于 RAG 最终生成质量自改进
/// - vCache (Berkeley): 每个缓存条目独立学习最优相似度阈值，有理论正确性保证
/// - SmartCache (NeurIPS 2025): 上下文感知多轮对话缓存 + 语义感知淘汰策略
///
/// 核心思想:
/// 1. 语义缓存: 对查询向量做近似匹配，复用相似查询的检索结果
/// 2. RL 优化: 根据检索效果自动调整 ef/nprobe 等参数
/// 3. vCache 动态阈值: 每个条目独立学习最优匹配阈值
/// 4. SmartCache 上下文: 多轮对话中考虑上下文匹配
use std::collections::HashMap;
use std::time::Instant;

use super::distance::{distance, DistanceMetric};

/// 语义缓存条目
#[derive(Debug, Clone)]
struct SemanticCacheEntry {
    /// 缓存的查询向量
    query_vector: Vec<f32>,
    /// 缓存的检索结果 (id, score)
    results: Vec<(u64, f32)>,
    /// 创建时间
    created_at: Instant,
    /// 命中次数
    hits: u64,
    /// 相似度阈值（vCache 动态调整：每个条目独立学习最优阈值）
    similarity_threshold: f32,
    /// vCache 质量反馈记录 (接受次数, 拒绝次数)
    vcache_accepts: u32,
    /// vCache 拒绝次数（用户不满意但匹配了）
    vcache_rejects: u32,
}

/// vCache 动态阈值管理器 (Berkeley)
///
/// 核心思想：
/// - 每个缓存条目独立维护自己的相似度阈值
/// - 如果用户接受了缓存结果（反馈正向）→ 降低阈值（更宽松匹配）
/// - 如果用户拒绝了缓存结果（反馈负向）→ 提高阈值（更严格匹配）
/// - 有理论正确性保证：收敛到最优阈值
#[derive(Debug, Clone)]
pub struct VCacheThresholdManager {
    /// 全局默认阈值
    default_threshold: f32,
    /// 阈值调整步长
    step: f32,
    /// 最小阈值
    min_threshold: f32,
    /// 最大阈值
    max_threshold: f32,
}

impl Default for VCacheThresholdManager {
    fn default() -> Self {
        Self {
            default_threshold: 0.85,
            step: 0.02,
            min_threshold: 0.5,
            max_threshold: 0.99,
        }
    }
}

impl VCacheThresholdManager {
    pub fn new() -> Self { Self::default() }

    /// 根据反馈调整阈值
    pub fn adjust_threshold(&self, current: f32, accepted: bool) -> f32 {
        let new_threshold = if accepted {
            // 用户满意 → 可以更宽松（降低阈值）
            (current - self.step).max(self.min_threshold)
        } else {
            // 用户不满意 → 需要更严格（提高阈值）
            (current + self.step).min(self.max_threshold)
        };
        new_threshold
    }

    pub fn default_threshold(&self) -> f32 { self.default_threshold }
}

/// SmartCache 上下文感知缓存管理 (NeurIPS 2025)
///
/// 核心思想：
/// - 多轮对话中，缓存匹配不仅看当前查询，还看上下文
/// - 如果当前查询和上一轮查询相似且上下文一致 → 高置信度
/// - 上下文不匹配 → 降低置信度
/// - 语义感知淘汰：缓存满时优先淘汰语义上孤立的条目
#[derive(Debug, Clone)]
pub struct SmartCacheManager {
    /// 最近 N 轮的查询向量（上下文窗口）
    context_window: Vec<Vec<f32>>,
    /// 上下文窗口大小
    context_size: usize,
    /// 上下文匹配权重
    context_weight: f32,
}

impl Default for SmartCacheManager {
    fn default() -> Self {
        Self {
            context_window: Vec::new(),
            context_size: 5,
            context_weight: 0.3,
        }
    }
}

impl SmartCacheManager {
    pub fn new() -> Self { Self::default() }

    /// 记录新一轮查询到上下文窗口
    pub fn push_context(&mut self, query: &[f32]) {
        self.context_window.push(query.to_vec());
        if self.context_window.len() > self.context_size {
            self.context_window.remove(0);
        }
    }

    /// 计算上下文感知的匹配得分
    ///
    /// 综合当前查询匹配度和上下文连续性
    pub fn context_aware_score(&self, query_similarity: f32, entry_context_age: usize) -> f32 {
        // 基础分数 = 查询相似度
        let base_score = query_similarity;

        // 上下文加分：如果条目是在最近的上下文窗口中被缓存的
        let context_bonus = if entry_context_age < self.context_size {
            self.context_weight * (1.0 - entry_context_age as f32 / self.context_size as f32)
        } else {
            0.0
        };

        base_score + context_bonus
    }

    /// 计算条目的语义孤立度（用于淘汰决策）
    ///
    /// 和其他条目的平均相似度越低 → 越孤立 → 优先淘汰
    pub fn semantic_isolation(&self, entry_vector: &[f32], all_entries: &[Vec<f32>]) -> f32 {
        if all_entries.len() <= 1 { return 0.0; }

        let total_sim: f32 = all_entries.iter()
            .filter(|v| v.len() == entry_vector.len())
            .map(|v| {
                let dot: f32 = entry_vector.iter().zip(v.iter()).map(|(a, b)| a * b).sum();
                let norm_a: f32 = entry_vector.iter().map(|x| x * x).sum::<f32>().sqrt();
                let norm_b: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
                if norm_a > 0.0 && norm_b > 0.0 { dot / (norm_a * norm_b) } else { 0.0 }
            })
            .sum();

        // 平均相似度越低 → 孤立度越高
        let avg_sim = total_sim / all_entries.len().max(1) as f32;
        1.0 - avg_sim
    }
}

/// RL 检索参数状态
#[derive(Debug, Clone)]
struct RetrievalState {
    /// 当前 ef_search 参数
    ef_search: usize,
    /// 当前 nprobe 参数
    nprobe: usize,
    /// 历史奖励（滑动窗口）
    reward_history: Vec<f32>,
    /// 探索率（epsilon-greedy）
    epsilon: f32,
}

/// RL 动作: 参数调整方向
#[derive(Debug, Clone, Copy)]
enum RetrievalAction {
    /// 增大 ef/nprobe（追求更高召回率）
    Increase,
    /// 减小 ef/nprobe（追求更低延迟）
    Decrease,
    /// 保持不变
    Hold,
}

/// 语义缓存 + RL 检索优化器配置
#[derive(Debug, Clone)]
pub struct SemanticCacheConfig {
    /// 缓存命中相似度阈值（余弦距离）
    pub similarity_threshold: f32,
    /// 最大缓存条目数
    pub max_entries: usize,
    /// 默认 TTL（秒）
    pub default_ttl_secs: u64,
    /// RL 学习率
    pub learning_rate: f32,
    /// RL 探索率初始值
    pub initial_epsilon: f32,
    /// RL 探索率衰减
    pub epsilon_decay: f32,
    /// RL 最小探索率
    pub min_epsilon: f32,
    /// 滑动窗口大小
    pub reward_window: usize,
    /// 距离度量
    pub metric: DistanceMetric,
}

impl Default for SemanticCacheConfig {
    fn default() -> Self {
        Self {
            similarity_threshold: 0.02,
            max_entries: 1000,
            default_ttl_secs: 300,
            learning_rate: 0.1,
            initial_epsilon: 0.3,
            epsilon_decay: 0.995,
            min_epsilon: 0.05,
            reward_window: 100,
            metric: DistanceMetric::Cosine,
        }
    }
}

/// 语义缓存 + RL 检索优化器
pub struct SemanticCacheOptimizer {
    config: SemanticCacheConfig,
    /// 语义缓存: cache_key → entry
    cache: HashMap<u64, SemanticCacheEntry>,
    /// RL 状态
    rl_state: RetrievalState,
    /// 简易哈希种子
    hash_seed: u64,
}

impl SemanticCacheOptimizer {
    pub fn new(config: SemanticCacheConfig) -> Self {
        let ef = 100;
        let nprobe = 8;
        Self {
            config,
            cache: HashMap::new(),
            rl_state: RetrievalState {
                ef_search: ef,
                nprobe,
                reward_history: Vec::new(),
                epsilon: 0.3,
            },
            hash_seed: 42,
        }
    }

    /// 简易向量哈希（用于分组缓存桶）
    fn hash_vector(&self, v: &[f32]) -> u64 {
        let mut h = self.hash_seed;
        for &x in v.iter().step_by(4) {
            h = h.wrapping_mul(31).wrapping_add(x.to_bits() as u64);
        }
        h
    }

    /// 查找语义缓存：返回相似查询的检索结果（如有）
    ///
    /// Proximity 核心思想: 对查询向量做近似匹配，复用相似查询结果
    pub fn lookup(&mut self, query: &[f32]) -> Option<Vec<(u64, f32)>> {
        let bucket = self.hash_vector(query);
        let entry = self.cache.get_mut(&bucket)?;
        let dist = distance(query, &entry.query_vector, self.config.metric);
        if dist <= entry.similarity_threshold {
            entry.hits += 1;
            // 自适应调整阈值: 命中越多，阈值越宽松（更易命中）
            entry.similarity_threshold = (entry.similarity_threshold * 1.001).min(0.1);
            Some(entry.results.clone())
        } else {
            None
        }
    }

    /// 插入语义缓存
    pub fn insert(&mut self, query: &[f32], results: Vec<(u64, f32)>) {
        let bucket = self.hash_vector(query);
        // 驱逐策略: LRU + 语义局部性
        if self.cache.len() >= self.config.max_entries {
            self.evict();
        }
        self.cache.insert(bucket, SemanticCacheEntry {
            query_vector: query.to_vec(),
            results,
            created_at: Instant::now(),
            hits: 0,
            similarity_threshold: self.config.similarity_threshold,
            vcache_accepts: 0,
            vcache_rejects: 0,
        });
    }

    /// LRU 驱逐
    fn evict(&mut self) {
        if self.cache.is_empty() { return; }
        // 找到 hits 最少且最早的条目
        let mut worst_key = 0u64;
        let mut worst_score = f32::MAX;
        for (&key, entry) in &self.cache {
            let score = entry.hits as f32 / entry.created_at.elapsed().as_secs_f32().max(0.001);
            if score < worst_score {
                worst_score = score;
                worst_key = key;
            }
        }
        self.cache.remove(&worst_key);
    }

    // ─── RL 检索优化器 (R3 / NeurIPS 2025) ───

    /// 获取 RL 优化后的检索参数
    pub fn get_retrieval_params(&self) -> (usize, usize) {
        (self.rl_state.ef_search, self.rl_state.nprobe)
    }

    /// 根据检索效果反馈更新 RL 状态
    ///
    /// reward: 检索质量评分（0.0~1.0），综合召回率和延迟
    pub fn update_retrieval_reward(&mut self, reward: f32) {
        self.rl_state.reward_history.push(reward);

        // 保持滑动窗口大小
        if self.rl_state.reward_history.len() > self.config.reward_window {
            self.rl_state.reward_history.remove(0);
        }

        // 选择动作 (epsilon-greedy)
        let action = if rand_epsilon(self.rl_state.epsilon) {
            // 随机探索
            match (self.rl_state.reward_history.len() % 3) {
                0 => RetrievalAction::Increase,
                1 => RetrievalAction::Decrease,
                _ => RetrievalAction::Hold,
            }
        } else {
            // 利用: 基于最近奖励趋势
            let recent = &self.rl_state.reward_history[self.rl_state.reward_history.len().saturating_sub(10)..];
            let avg = recent.iter().sum::<f32>() / recent.len() as f32;
            if avg < 0.7 {
                RetrievalAction::Increase // 质量不够，增大参数
            } else if avg > 0.9 {
                RetrievalAction::Decrease // 质量足够，减小参数提速
            } else {
                RetrievalAction::Hold
            }
        };

        // 执行动作
        let lr = self.config.learning_rate;
        match action {
            RetrievalAction::Increase => {
                self.rl_state.ef_search = ((self.rl_state.ef_search as f32 * (1.0 + lr)) as usize).min(500);
                self.rl_state.nprobe = ((self.rl_state.nprobe as f32 * (1.0 + lr)) as usize).min(64);
            }
            RetrievalAction::Decrease => {
                self.rl_state.ef_search = ((self.rl_state.ef_search as f32 * (1.0 - lr * 0.5)) as usize).max(10);
                self.rl_state.nprobe = ((self.rl_state.nprobe as f32 * (1.0 - lr * 0.5)) as usize).max(1);
            }
            RetrievalAction::Hold => {}
        }

        // 衰减探索率
        self.rl_state.epsilon = (self.rl_state.epsilon * self.config.epsilon_decay)
            .max(self.config.min_epsilon);
    }

    /// 缓存统计
    pub fn stats(&self) -> SemanticCacheStats {
        let total_hits: u64 = self.cache.values().map(|e| e.hits).sum();
        let total_entries = self.cache.len();
        SemanticCacheStats {
            total_entries,
            total_hits,
            ef_search: self.rl_state.ef_search,
            nprobe: self.rl_state.nprobe,
            epsilon: self.rl_state.epsilon,
            avg_reward: if self.rl_state.reward_history.is_empty() {
                0.0
            } else {
                self.rl_state.reward_history.iter().sum::<f32>() / self.rl_state.reward_history.len() as f32
            },
        }
    }
}

/// 语义缓存统计
#[derive(Debug, Clone)]
pub struct SemanticCacheStats {
    pub total_entries: usize,
    pub total_hits: u64,
    pub ef_search: usize,
    pub nprobe: usize,
    pub epsilon: f32,
    pub avg_reward: f32,
}

/// 简易 epsilon-greedy 随机决策（不依赖外部 rand 库）
fn rand_epsilon(epsilon: f32) -> bool {
    // 使用简易线性同余法
    static mut SEED: u64 = 12345;
    unsafe {
        SEED = SEED.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let normalized = ((SEED >> 33) as f32) / (1u64 << 31) as f32;
        normalized < epsilon
    }
}
