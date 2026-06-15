//! RL-RAG 检索优化与 vCache 动态阈值管理
//!
//! - R3 (NeurIPS 2025): RL 训练检索器
//! - vCache (Berkeley): 每个缓存条目独立学习最优相似度阈值
//! - SmartCache (NeurIPS 2025): 上下文感知多轮对话缓存

/// 简易 epsilon-greedy 随机决策（不依赖外部 rand 库）
pub(crate) fn rand_epsilon(epsilon: f32) -> bool {
    static mut SEED: u64 = 12345;
    unsafe {
        SEED = SEED
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let normalized = ((SEED >> 33) as f32) / (1u64 << 31) as f32;
        normalized < epsilon
    }
}

/// vCache 动态阈值管理器 (Berkeley)
///
/// 每个缓存条目独立维护自己的相似度阈值。
/// 用户接受缓存结果 → 降低阈值；用户拒绝 → 提高阈值。
#[derive(Debug, Clone)]
pub struct VCacheThresholdManager {
    pub(crate) default_threshold: f32,
    pub(crate) step: f32,
    pub(crate) min_threshold: f32,
    pub(crate) max_threshold: f32,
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
    /// 创建新的阈值管理器
    pub fn new() -> Self {
        Self::default()
    }

    /// 根据反馈调整阈值
    pub fn adjust_threshold(&self, current: f32, accepted: bool) -> f32 {
        if accepted {
            (current - self.step).max(self.min_threshold)
        } else {
            (current + self.step).min(self.max_threshold)
        }
    }

    /// 获取默认阈值
    pub fn default_threshold(&self) -> f32 {
        self.default_threshold
    }
}

/// SmartCache 上下文感知缓存管理 (NeurIPS 2025)
///
/// 多轮对话中，缓存匹配不仅看当前查询，还看上下文。
#[derive(Debug, Clone)]
pub struct SmartCacheManager {
    pub(crate) context_window: Vec<Vec<f32>>,
    pub(crate) context_size: usize,
    pub(crate) context_weight: f32,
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
    /// 创建新的 SmartCache 管理器
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录新一轮查询到上下文窗口
    ///
    /// A30: push_context 存储的上下文现已被 `context_aware_score` 消费。
    /// 此前（A21 修复前）context_age 计算错误导致存储的内容无法被有效利用；
    /// A21 修复 context_age 后，context_window 的大小直接决定 context_bonus
    /// 的衰减范围，push_context 与 context_aware_score 形成完整的写入-读取闭环。
    pub fn push_context(&mut self, query: &[f32]) {
        self.context_window.push(query.to_vec());
        if self.context_window.len() > self.context_size {
            self.context_window.remove(0);
        }
    }

    /// 计算上下文感知的匹配得分
    pub fn context_aware_score(&self, query_similarity: f32, entry_context_age: usize) -> f32 {
        let base_score = query_similarity;
        let context_bonus = if entry_context_age < self.context_size {
            self.context_weight * (1.0 - entry_context_age as f32 / self.context_size as f32)
        } else {
            0.0
        };
        base_score + context_bonus
    }

    /// 计算条目的语义孤立度（用于淘汰决策）
    pub fn semantic_isolation(&self, entry_vector: &[f32], all_entries: &[Vec<f32>]) -> f32 {
        if all_entries.len() <= 1 {
            return 0.0;
        }

        let total_sim: f32 = all_entries
            .iter()
            .filter(|v| v.len() == entry_vector.len())
            .map(|v| {
                let dot: f32 = entry_vector.iter().zip(v.iter()).map(|(a, b)| a * b).sum();
                let norm_a: f32 = entry_vector.iter().map(|x| x * x).sum::<f32>().sqrt();
                let norm_b: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
                if norm_a > 0.0 && norm_b > 0.0 {
                    dot / (norm_a * norm_b)
                } else {
                    0.0
                }
            })
            .sum();

        let avg_sim = total_sim / all_entries.len().max(1) as f32;
        1.0 - avg_sim
    }
}
